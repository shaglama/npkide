//! What the server knows about the client's workspace: which files are open,
//! what the compiler last said about them, and how to publish both together.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use lsp_server::{Message, Notification};
use nitpick_oracle::{discover_npkc, NpkcOracle, StopFlag};
use nitpick_proto::domain::{CompilerDiagnostic, NpkcAnalysisBundle, ShadowWorkspaceSnapshot};
use serde_json::{json, Value};

/// Where notifications to the client go: the server's channel in production,
/// a recording closure in tests. Cloned into the compiler's thread.
#[derive(Clone)]
pub struct ClientSink(Arc<dyn Fn(Message) -> Result<(), String> + Send + Sync>);

impl ClientSink {
    pub fn new(send: impl Fn(Message) -> Result<(), String> + Send + Sync + 'static) -> Self {
        Self(Arc::new(send))
    }

    fn send(&self, message: Message) -> Result<(), String> {
        (self.0)(message)
    }

    /// Shows the user a line of text that is no error.
    pub(crate) fn show_message(&self, text: &str) -> Result<(), String> {
        const INFO: u32 = 3;
        self.send(Message::Notification(Notification::new(
            "window/showMessage".to_owned(),
            json!({"type": INFO, "message": text}),
        )))
    }
}

impl std::fmt::Debug for ClientSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ClientSink")
    }
}

/// Turns a `file://` URI into a path. Other schemes (untitled buffers, remote
/// files) have no path the compiler could read.
pub fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let path = &rest[rest.find('/')?..];
    let mut bytes = Vec::with_capacity(path.len());
    let raw = path.as_bytes();
    let mut i = 0;
    while i < raw.len() {
        let hex = |b: u8| {
            char::from(b)
                .to_digit(16)
                .and_then(|d| u8::try_from(d).ok())
        };
        match (
            raw[i],
            raw.get(i + 1).copied().and_then(hex),
            raw.get(i + 2).copied().and_then(hex),
        ) {
            (b'%', Some(hi), Some(lo)) => {
                bytes.push(hi * 16 + lo);
                i += 3;
            }
            (b, _, _) => {
                bytes.push(b);
                i += 1;
            }
        }
    }
    let decoded = String::from_utf8(bytes).ok()?;
    // `file:///C:/work/a.npk` names `C:/work/a.npk`.
    let windows_drive = decoded.as_bytes().get(2) == Some(&b':') && decoded.starts_with('/');
    Some(PathBuf::from(if cfg!(windows) && windows_drive {
        &decoded[1..]
    } else {
        decoded.as_str()
    }))
}

pub fn path_to_file_uri(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let mut uri = String::from("file://");
    if !text.starts_with('/') {
        uri.push('/');
    }
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~' | b':') {
            uri.push(char::from(b));
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// A path relative to the workspace root, with `/` separators, or `None` when
/// the file lies outside the root.
pub(crate) fn rel_path(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// The file a compiler diagnostic is about, or `None` for the entry file. It
/// comes with its workspace path, or an absolute one outside the workspace.
fn diagnostic_file(root: &Path, entry_rel: &str, named: &str) -> Option<PathBuf> {
    (named != entry_rel).then(|| root.join(named))
}

#[derive(Debug, Default)]
pub struct Published {
    /// Latest text of every open document, by URI.
    texts: BTreeMap<String, String>,
    versions: BTreeMap<String, Value>,
    /// Incremented whenever an already-open document's text changes, so
    /// imported files opened and edited mid-compile drop stale disk diagnostics.
    edit_gen: BTreeMap<String, u64>,
    /// Diagnostics by entry file, then target URI. Two open programs can
    /// report on the same imported module without clearing each other. A
    /// target whose text was edited since has none, and its entry stays.
    reports: BTreeMap<String, BTreeMap<String, Vec<Value>>>,
    /// The newest run started for each entry file; older runs are discarded.
    newest_run: BTreeMap<String, u64>,
    next_run: u64,
    /// Entry files with a compiler run in flight, and what ends each run.
    running: BTreeMap<String, StopFlag>,
    /// Entry files saved again while their run was in flight: one more run
    /// starts when that one ends, however many saves there were.
    run_again: BTreeSet<String>,
    /// The connection is ending: no run starts any more.
    closing: bool,
    /// The last finished compiler bundle per entry file, for requests that
    /// need more than diagnostics (failsafe reachability names its arms).
    bundles: BTreeMap<String, NpkcAnalysisBundle>,
    /// How long the last compiler run for each entry file took, for adaptive
    /// debounce and skipping live checks on slow programs.
    last_duration: BTreeMap<String, Duration>,
}

/// A program whose compile takes longer than this is checked on open and save
/// only, not while typing.
const LONG_COMPILE: Duration = Duration::from_secs(10);

#[derive(Debug)]
struct PendingDebounce {
    due: Instant,
    root: PathBuf,
    out: ClientSink,
}

#[derive(Debug, Default)]
struct DebounceQueue {
    closing: bool,
    started: bool,
    pending: BTreeMap<String, PendingDebounce>,
}

#[derive(Debug, Default)]
struct Debouncer {
    thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    queue: Mutex<DebounceQueue>,
    cv: Condvar,
}

impl Debouncer {
    fn schedule(
        self: &Arc<Self>,
        shared: &SharedWorkspace,
        out: &ClientSink,
        root: &Path,
        uri: &str,
        delay: Duration,
    ) {
        let mut handle_slot = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
        let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        if q.closing {
            return;
        }
        q.pending.insert(
            uri.to_owned(),
            PendingDebounce {
                due: Instant::now() + delay,
                root: root.to_path_buf(),
                out: out.clone(),
            },
        );
        let start = !q.started;
        if start {
            q.started = true;
        }
        self.cv.notify_one();
        drop(q);
        if start {
            let worker = shared.clone();
            if let Ok(handle) = std::thread::Builder::new()
                .name("npkc-debounce".to_owned())
                .spawn(move || debouncer_loop(worker))
            {
                *handle_slot = Some(handle);
            } else {
                let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
                q.started = false;
            }
        }
    }

    fn cancel(&self, uri: &str) {
        let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        if q.pending.remove(uri).is_some() {
            self.cv.notify_one();
        }
    }

    fn close(&self) {
        let handle = {
            let mut handle_slot = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
            let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
            q.closing = true;
            q.pending.clear();
            self.cv.notify_one();
            drop(q);
            handle_slot.take()
        };
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}

fn debouncer_loop(shared: SharedWorkspace) {
    loop {
        let ready = {
            let mut q = shared
                .debounce
                .queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            loop {
                if q.closing {
                    return;
                }
                let now = Instant::now();
                let next = q.pending.values().map(|p| p.due).min();
                match next {
                    None => {
                        q = shared
                            .debounce
                            .cv
                            .wait(q)
                            .unwrap_or_else(PoisonError::into_inner);
                    }
                    Some(due) if due > now => {
                        let (guard, _) = shared
                            .debounce
                            .cv
                            .wait_timeout(q, due - now)
                            .unwrap_or_else(PoisonError::into_inner);
                        q = guard;
                    }
                    Some(_) => {
                        let due_uris: Vec<String> = q
                            .pending
                            .iter()
                            .filter(|(_, p)| p.due <= now)
                            .map(|(u, _)| u.clone())
                            .collect();
                        let mut jobs = Vec::with_capacity(due_uris.len());
                        for uri in due_uris {
                            if let Some(job) = q.pending.remove(&uri) {
                                jobs.push((uri, job));
                            }
                        }
                        break jobs;
                    }
                }
            }
        };
        for (uri, job) in ready {
            shared.compile_in_background(&job.out, &job.root, &uri);
        }
    }
}

/// Bounds concurrent background `npkc` processes across distinct files so
/// saving many modules at once cannot spawn unbounded compiler instances.
#[derive(Debug)]
struct CompilePermitPool {
    available: Mutex<usize>,
    cv: Condvar,
}

impl CompilePermitPool {
    fn new(limit: usize) -> Self {
        Self {
            available: Mutex::new(limit.max(1)),
            cv: Condvar::new(),
        }
    }

    fn acquire(self: &Arc<Self>) -> CompilePermit {
        let mut guard = self
            .available
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        while *guard == 0 {
            guard = self.cv.wait(guard).unwrap_or_else(PoisonError::into_inner);
        }
        *guard -= 1;
        CompilePermit(Arc::clone(self))
    }
}

struct CompilePermit(Arc<CompilePermitPool>);

impl Drop for CompilePermit {
    fn drop(&mut self) {
        let mut guard = self
            .0
            .available
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *guard += 1;
        self.0.cv.notify_one();
    }
}

#[derive(Debug, Clone)]
pub struct SharedWorkspace {
    state: Arc<Mutex<Published>>,
    permits: Arc<CompilePermitPool>,
    debounce: Arc<Debouncer>,
    /// The unsaved text each compiler run was handed, in order (tests only).
    #[cfg(test)]
    compiled: Arc<Mutex<Vec<BTreeMap<String, String>>>>,
}

impl Default for SharedWorkspace {
    fn default() -> Self {
        Self {
            state: Arc::new(Mutex::new(Published::default())),
            permits: Arc::new(CompilePermitPool::new(2)),
            debounce: Arc::new(Debouncer::default()),
            #[cfg(test)]
            compiled: Arc::default(),
        }
    }
}

fn lexical_diagnostics(text: &str) -> Vec<Value> {
    nitpick_syntax::lex(text)
        .1
        .into_iter()
        .map(|d| {
            let r = d.range;
            json!({
                "source": "nitpickd", "code": d.code, "severity": 1, "message": d.message,
                "range": {
                    "start": {"line": r.start_line - 1, "character": r.start_col - 1},
                    "end": {"line": r.end_line - 1, "character": r.end_col - 1},
                },
            })
        })
        .collect()
}

/// The compiler reports a point. Widen it to the word that starts there so the
/// editor has something to underline.
fn compiler_diagnostic(diag: &CompilerDiagnostic, text: Option<&str>) -> Value {
    let line = diag.range.start_line.saturating_sub(1);
    let start = diag.range.start_col.saturating_sub(1);
    let word_len = text
        .and_then(|t| t.lines().nth(usize::try_from(line).unwrap_or(usize::MAX)))
        .map(|l| {
            let mut col = 0usize;
            l.chars()
                .skip_while(|ch| {
                    let before = col < start as usize;
                    col += ch.len_utf16();
                    before
                })
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .map(char::len_utf16)
                .sum::<usize>()
        })
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0)
        .max(diag.range.end_col.saturating_sub(diag.range.start_col))
        .max(1);
    // LSP severities: 1 error, 2 warning, 3 information, 4 hint. A compiler
    // note ("declared here") arrives as "info".
    let severity = match diag.severity.as_str() {
        "warning" => 2,
        "info" => 3,
        "hint" => 4,
        _ => 1,
    };
    json!({
        "source": "npkc", "code": diag.code, "severity": severity, "message": diag.message,
        "range": {
            "start": {"line": line, "character": start},
            "end": {"line": line, "character": start.saturating_add(word_len)},
        },
    })
}

impl Published {
    /// The URI of a file: the client's own spelling when it has the file open.
    fn uri_for(&self, path: &Path) -> String {
        let plain = path_to_file_uri(path);
        if self.texts.contains_key(&plain) {
            return plain;
        }
        let mut open = self.texts.keys();
        open.find(|uri| file_uri_to_path(uri).as_deref() == Some(path))
            .cloned()
            .unwrap_or(plain)
    }

    /// What a run on the entry file `uri` found, by the file it is about.
    /// `read` holds the versions of the open files whose text the run read,
    /// and `read_gen` their edit generation at compile start.
    fn by_file(
        &self,
        root: &Path,
        entry_rel: &str,
        uri: &str,
        found: &[CompilerDiagnostic],
        read: &BTreeMap<String, Value>,
        read_gen: &BTreeMap<String, u64>,
    ) -> BTreeMap<String, Vec<Value>> {
        let mut by_file: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for diag in found {
            let file = diagnostic_file(root, entry_rel, &diag.rel_path);
            let target = match &file {
                Some(path) => self.uri_for(path),
                None => uri.to_owned(),
            };
            let on_disk;
            let text = if let Some(source) = self.texts.get(&target) {
                Some(source.as_str())
            } else {
                on_disk = file.and_then(|path| std::fs::read_to_string(path).ok());
                on_disk.as_deref()
            };
            // A file that was typed in while the compiler ran is no longer
            // the one it speaks of, including one opened and edited mid-run.
            let gen_changed = read_gen.get(&target).copied().unwrap_or(0)
                != self.edit_gen.get(&target).copied().unwrap_or(0);
            let edited = gen_changed
                || match (read.get(&target), self.versions.get(&target)) {
                    (Some(read), Some(now)) => read != now,
                    _ => false,
                };
            let known = by_file.entry(target).or_default();
            if !edited {
                known.push(compiler_diagnostic(diag, text));
            }
        }
        by_file
    }

    /// Registers a compiler run for `uri` and returns its number, or `None`
    /// when one is already in flight for that file. Then the request is
    /// remembered instead: every save used to start its own compiler, so a
    /// burst of saves (an editor that saves on every pause) stacked up runs
    /// that can each take minutes, all but the last thrown away.
    fn begin_run(&mut self, uri: &str) -> Option<(u64, StopFlag)> {
        self.bundles.remove(uri);
        if self.closing {
            return None;
        }
        if self.running.contains_key(uri) {
            self.run_again.insert(uri.to_owned());
            // The run in flight read text that has been saved over.
            self.discard_run(uri);
            return None;
        }
        let stop = StopFlag::default();
        self.running.insert(uri.to_owned(), stop.clone());
        self.next_run += 1;
        self.newest_run.insert(uri.to_owned(), self.next_run);
        Some((self.next_run, stop))
    }

    /// The text a run read is no longer the file's: nobody is to see its
    /// result, so there is no reason to let it finish.
    fn discard_run(&mut self, uri: &str) {
        self.newest_run.remove(uri);
        if let Some(stop) = self.running.get(uri) {
            stop.stop();
        }
    }

    /// Marks the run for `uri` as ended. `true` when the file was saved
    /// again while it ran, so one more run is due.
    fn finish_run(&mut self, uri: &str) -> bool {
        self.running.remove(uri);
        self.run_again.remove(uri)
    }
}

/// Ends a file's compiler run when the thread doing it unwinds early, and
/// starts the one more run that is due if the file was saved meanwhile.
struct RunGuard {
    shared: SharedWorkspace,
    out: ClientSink,
    root: PathBuf,
    uri: String,
    ended: bool,
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        if self.ended {
            return;
        }
        let saved_meanwhile = self.shared.lock().finish_run(&self.uri);
        if saved_meanwhile {
            // The save that arrived during the lost run was told a run was
            // in flight and started none, so nothing else will compile it.
            self.shared
                .compile_in_background(&self.out, &self.root, &self.uri);
        }
    }
}

impl SharedWorkspace {
    fn lock(&self) -> MutexGuard<'_, Published> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The entry file's last finished compiler bundle, if a run has
    /// completed for it. `None` means requests needing compiler results
    /// must say so instead of answering from an empty bundle.
    pub fn bundle_for(&self, uri: &str) -> Option<NpkcAnalysisBundle> {
        self.lock().bundles.get(uri).cloned()
    }

    /// The version of an open document's text; null for any other file.
    pub fn version_of(&self, uri: &str) -> Value {
        self.lock().versions.get(uri).cloned().unwrap_or_default()
    }

    /// Records a document's new text (or its closing) and publishes its diagnostics.
    pub fn document_changed(
        &self,
        out: &ClientSink,
        uri: &str,
        text: Option<&str>,
        version: Option<Value>,
    ) -> Result<(), String> {
        let mut state = self.lock();
        // Never label the last run's reachability as belonging to edited
        // text. A run still processing the previous version is stale too.
        state.bundles.remove(uri);
        state.discard_run(uri);
        let stale = state.reports.remove(uri).unwrap_or_default();
        if let Some(text) = text {
            let before = state.texts.insert(uri.to_owned(), text.to_owned());
            // What other programs reported in this file is about other text
            // now. A file that is only opened is as they read it.
            if before.is_some_and(|before| before != text) {
                *state.edit_gen.entry(uri.to_owned()).or_default() += 1;
                let others = state.reports.values_mut();
                others.filter_map(|r| r.get_mut(uri)).for_each(Vec::clear);
            }
        } else {
            state.texts.remove(uri);
            state.versions.remove(uri);
            state.last_duration.remove(uri);
            // A save made while a run was in flight asked for one more run.
            // Nobody is waiting for it once the document is closed, and its
            // report would be published for a file that is not open.
            state.run_again.remove(uri);
        }
        for other in stale.keys().filter(|o| o.as_str() != uri) {
            publish(&state, out, other)?;
        }
        if let Some(v) = version {
            state.versions.insert(uri.to_owned(), v);
        }
        let published = publish(&state, out, uri);
        drop(state);
        self.debounce.cancel(uri);
        published
    }

    /// The open files in which, or in what they import, the compiler found
    /// something when they were last compiled.
    pub(crate) fn with_problems(&self) -> Vec<String> {
        let state = self.lock();
        let reports = state.reports.iter();
        reports
            .filter(|(entry, found)| !found.is_empty() && state.texts.contains_key(*entry))
            .map(|(entry, _)| entry.clone())
            .collect()
    }

    /// Schedules a background compile of `uri` after `shadow_debounce_ms`
    /// (or longer when the previous run took longer), unless live checking is
    /// disabled (`0`) or the file takes longer than [`LONG_COMPILE`].
    pub fn schedule_after_change(&self, out: &ClientSink, root: &Path, uri: &str) {
        if discover_npkc(None).is_none() {
            return;
        }
        if file_uri_to_path(uri)
            .and_then(|p| rel_path(root, &p))
            .is_none()
        {
            return;
        }
        let Ok(cfg) = super::workspace_config(root) else {
            return;
        };
        let pause = cfg.toolchain.shadow_debounce_ms;
        if pause == 0 {
            self.debounce.cancel(uri);
            return;
        }
        let took = self
            .lock()
            .last_duration
            .get(uri)
            .copied()
            .unwrap_or_default();
        if took > LONG_COMPILE {
            self.debounce.cancel(uri);
            return;
        }
        let wait = Duration::from_millis(u64::from(pause)).max(took);
        self.debounce.schedule(self, out, root, uri, wait);
    }

    /// Compiles `uri` as the entry file in a private copy of the workspace, on
    /// its own thread, and publishes what the compiler says when it is done.
    /// Unsaved text of every open document, as it is when the run gets its
    /// turn, is used in place of what is on disk.
    pub fn compile_in_background(&self, out: &ClientSink, root: &Path, uri: &str) {
        self.debounce.cancel(uri);
        let Some(entry_rel) = file_uri_to_path(uri).and_then(|p| rel_path(root, &p)) else {
            return;
        };
        if discover_npkc(None).is_none() {
            return;
        }
        let started = {
            let mut state = self.lock();
            if state.texts.contains_key(uri) {
                state.begin_run(uri)
            } else {
                None
            }
        };
        let Some((run, stop)) = started else {
            return;
        };
        // Should the compiler run panic, or its thread never start, the file
        // must not stay marked as compiling, or it would never be compiled
        // again. The guard is made here so that both cases end the run, and
        // the thread is handed the guard itself: its `Drop` is what ends a
        // run that did not get to its own last lines.
        let guard = RunGuard {
            shared: self.clone(),
            out: out.clone(),
            root: root.to_path_buf(),
            uri: uri.to_owned(),
            ended: false,
        };
        // `Builder::spawn` hands back the failure that `thread::spawn` would
        // panic on; the closure, and the guard in it, is dropped either way.
        let _ = std::thread::Builder::new()
            .name("npkc-run".to_owned())
            .spawn(move || guard.compile(run, &stop, &entry_rel));
    }

    /// Stops every compiler run and waits until each has removed its files.
    /// Otherwise the compilers outlive the server that asked for them.
    pub fn close(&self) {
        {
            let mut state = self.lock();
            state.closing = true;
            state.newest_run.clear();
            state.run_again.clear();
            state.running.values().for_each(StopFlag::stop);
        }
        self.debounce.close();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !self.lock().running.is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl RunGuard {
    /// Runs the compiler on the entry file and publishes what it says.
    fn compile(mut self, run: u64, stop: &StopFlag, entry_rel: &str) {
        let (shared, out, root, uri) = (
            self.shared.clone(),
            self.out.clone(),
            self.root.clone(),
            self.uri.clone(),
        );
        let _permit = shared.permits.acquire();
        // A run can wait a long time for its permit. If its file was edited,
        // closed or saved again meanwhile, what it found would be thrown
        // away, so it ends here without running the compiler; a save made
        // meanwhile gets its run now. Otherwise the open documents' text is
        // read now, not as it was when the run was queued.
        let (versions, edit_gen, unsaved) = {
            let mut state = shared.lock();
            if state.newest_run.get(&uri) != Some(&run) {
                self.ended = true;
                if state.finish_run(&uri) {
                    drop(state);
                    shared.compile_in_background(&out, &root, &uri);
                }
                return;
            }
            let unsaved: BTreeMap<String, String> = state
                .texts
                .iter()
                .filter_map(|(u, text)| {
                    // One outside the root, such as a library in another open
                    // folder, goes by its whole path.
                    let path = file_uri_to_path(u)?;
                    let name = rel_path(&root, &path)
                        .unwrap_or_else(|| path.to_string_lossy().into_owned());
                    Some((name, text.clone()))
                })
                .collect();
            (state.versions.clone(), state.edit_gen.clone(), unsaved)
        };
        #[cfg(test)]
        shared
            .compiled
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(unsaved.clone());
        let started = Instant::now();
        let outcome = super::workspace_config(&root).and_then(|cfg| {
            let snapshot = ShadowWorkspaceSnapshot {
                workspace_root: root.display().to_string(),
                unsaved_buffers: unsaved,
                extra_picky_no_wildx: cfg.toolchain.extra_picky_no_wildx,
            };
            NpkcOracle::new(entry_rel)
                .run_with_scripts(&snapshot, false, stop)
                .map(|(bundle, _)| bundle)
                .map_err(|e| e.to_string())
        });
        let elapsed = started.elapsed();
        let mut state = shared.lock();
        if state.texts.contains_key(&uri) {
            if stop.is_stopped() {
                let before = state.last_duration.get(&uri).copied().unwrap_or_default();
                state.last_duration.insert(uri.clone(), before.max(elapsed));
            } else {
                state.last_duration.insert(uri.clone(), elapsed);
            }
        }
        self.ended = true;
        if state.finish_run(&uri) {
            // Saved again meanwhile: this result is about older text.
            drop(state);
            shared.compile_in_background(&out, &root, &uri);
            return;
        }
        if state.newest_run.get(&uri) != Some(&run) {
            return;
        }
        let mut fresh = BTreeMap::new();
        match outcome {
            Ok(bundle) => {
                fresh = state.by_file(
                    &root,
                    entry_rel,
                    &uri,
                    &bundle.diagnostics,
                    &versions,
                    &edit_gen,
                );
                state.bundles.insert(uri.clone(), bundle);
            }
            // The compiler stopped without a diagnostic it could place
            // (a crash, a timeout): say so at the top of the file.
            Err(e) => {
                state.bundles.remove(&uri);
                let why = json!({
                    "source": "npkc", "code": "nitpickd", "severity": 2,
                    "message": format!("the compiler run did not finish: {e}"),
                    "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
                });
                fresh.insert(uri.clone(), vec![why]);
            }
        }
        let mut touched: BTreeSet<String> = fresh.keys().cloned().collect();
        if let Some(old) = state.reports.insert(uri.clone(), fresh) {
            touched.extend(old.into_keys());
        }
        touched.insert(uri);
        for target in &touched {
            let _ = publish(&state, &out, target);
        }
    }
}

fn publish(state: &Published, out: &ClientSink, uri: &str) -> Result<(), String> {
    let mut diagnostics = state
        .texts
        .get(uri)
        .map(|t| lexical_diagnostics(t))
        .unwrap_or_default();
    for report in state.reports.values() {
        if let Some(compiler) = report.get(uri) {
            for diagnostic in compiler {
                if !diagnostics.contains(diagnostic) {
                    diagnostics.push(diagnostic.clone());
                }
            }
        }
    }
    let mut params = json!({"uri": uri, "diagnostics": diagnostics});
    if let Some(v) = state.versions.get(uri) {
        params["version"] = v.clone();
    }
    out.send(Message::Notification(Notification::new(
        "textDocument/publishDiagnostics".into(),
        params,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_discard_stale_results_without_erasing_another_entrys_diagnostics() -> Result<(), String>
    {
        let workspace = SharedWorkspace::default();
        let (sender, receiver) = std::sync::mpsc::channel();
        let client = ClientSink::new(move |msg| sender.send(msg).map_err(|e| e.to_string()));
        let uri = "file:///main.npk";
        let other = "file:///other.npk";
        let dependency = "file:///lib.npk";
        {
            let mut state = workspace.lock();
            state
                .bundles
                .insert(uri.into(), NpkcAnalysisBundle::default());
            state.newest_run.insert(uri.into(), 1);
            for entry in [uri, other] {
                state.reports.insert(
                    entry.into(),
                    BTreeMap::from([(dependency.into(), vec![json!({"message": "shared error"})])]),
                );
            }
        }
        workspace.document_changed(&client, uri, Some("mod:main;"), Some(json!(2)))?;
        assert!(workspace.bundle_for(uri).is_none());
        assert!(!workspace.lock().newest_run.contains_key(uri));
        let Message::Notification(notif) = receiver.recv().map_err(|e| e.to_string())? else {
            return Err("no diagnostic publish".into());
        };
        assert_eq!(notif.params["uri"], dependency);
        assert_eq!(
            notif.params["diagnostics"],
            json!([{"message": "shared error"}])
        );
        Ok(())
    }

    /// A program is looked at again when what it imports is saved, but only
    /// if something was found, and nothing is said of a text that is gone.
    #[test]
    fn problems_in_an_imported_file_go_with_the_text_they_are_about() -> Result<(), String> {
        let workspace = SharedWorkspace::default();
        let client = ClientSink::new(|_| Ok(()));
        let (main, lib) = ("file:///ws/main.npk", "file:///ws/lib.npk");
        let problem = CompilerDiagnostic {
            code: "NITPICK-TYPE-001".into(),
            rel_path: "lib.npk".into(),
            severity: "error".into(),
            message: "expected `int32`".into(),
            range: nitpick_proto::domain::LineColRange {
                start_line: 1,
                start_col: 1,
                end_line: 1,
                end_col: 4,
            },
        };
        let reported = |read: &BTreeMap<String, Value>| {
            let mut state = workspace.lock();
            let found = [problem.clone()];
            let gen_snap = state.edit_gen.clone();
            let found = state.by_file(Path::new("/ws"), "main.npk", main, &found, read, &gen_snap);
            let in_lib = found.get(lib).map(Vec::len);
            state.reports.insert(main.into(), found);
            in_lib
        };
        let in_lib = || workspace.lock().reports[main].get(lib).map(Vec::len);
        workspace.document_changed(&client, main, Some("mod:main;"), Some(json!(1)))?;
        assert!(workspace.with_problems().is_empty());

        // Read from the disk, and then opened: the text is the same.
        let read = workspace.lock().versions.clone();
        assert_eq!(reported(&read), Some(1));
        workspace.document_changed(&client, lib, Some("mod:lib;"), Some(json!(1)))?;
        assert_eq!(in_lib(), Some(1));
        assert_eq!(reported(&read), Some(1));

        let read = workspace.lock().versions.clone();
        assert_eq!(reported(&read), Some(1));
        workspace.document_changed(&client, lib, Some("mod:lib;\n"), Some(json!(2)))?;
        assert_eq!(in_lib(), Some(0));
        // A run that began before that edit ends after it.
        assert_eq!(reported(&read), Some(0));
        assert_eq!(workspace.with_problems(), [main]);
        workspace
            .lock()
            .reports
            .insert(main.into(), BTreeMap::new());
        assert!(workspace.with_problems().is_empty());
        Ok(())
    }

    #[test]
    fn a_lost_run_frees_its_file_and_starts_the_run_that_was_waiting(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let workspace = SharedWorkspace::default();
        let client = ClientSink::new(|_| Ok(()));
        let lost = |root: &Path, uri: &str| RunGuard {
            shared: workspace.clone(),
            out: client.clone(),
            root: root.to_path_buf(),
            uri: uri.to_owned(),
            ended: false,
        };
        // A file outside the workspace root can never be compiled, so the
        // run that was waiting has nothing to start; the file is still freed.
        let outside = "file:///elsewhere/a.npk";
        {
            let mut state = workspace.lock();
            assert!(state.begin_run(outside).is_some());
            assert!(state.begin_run(outside).is_none());
        }
        drop(lost(Path::new("/ws"), outside));
        {
            let mut state = workspace.lock();
            assert!(!state.running.contains_key(outside) && !state.run_again.contains(outside));
            assert!(state.begin_run(outside).is_some());
        }
        // A run that ended as it should leaves everything to its own thread.
        let mut ended = lost(Path::new("/ws"), outside);
        ended.ended = true;
        drop(ended);
        assert!(workspace.lock().running.contains_key(outside));

        // With a compiler, the save that arrived during the lost run gets
        // its run: before, it was told one was in flight and then forgotten.
        if discover_npkc(None).is_none() {
            nitpick_testkit::skipped("npkc");
            return Ok(());
        }
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let file = root.join("main.npk");
        let text = "mod:main;\n\nfunc:main = int32(cstring[]:_~argv) {\n    exit 0i32;\n};\n\nfunc:failsafe = int32(Error:e) {\n    exit 99i32;\n};\n";
        std::fs::write(&file, text)?;
        let uri = path_to_file_uri(&file);
        workspace.document_changed(&client, &uri, Some(text), Some(json!(1)))?;
        {
            let mut state = workspace.lock();
            assert!(state.begin_run(&uri).is_some());
            assert!(state.begin_run(&uri).is_none());
        }
        drop(lost(&root, &uri));
        let started = std::time::Instant::now();
        while workspace.bundle_for(&uri).is_none() {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(60),
                "the waiting run never finished"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let state = workspace.lock();
        assert!(!state.running.contains_key(&uri) && !state.run_again.contains(&uri));
        Ok(())
    }

    #[test]
    fn closing_a_document_cancels_the_run_that_was_waiting_for_it() -> Result<(), String> {
        let workspace = SharedWorkspace::default();
        let client = ClientSink::new(|_| Ok(()));
        let uri = "file:///ws/main.npk";
        workspace.document_changed(&client, uri, Some("mod:main;"), Some(json!(1)))?;
        {
            let mut state = workspace.lock();
            // Opened, then saved while the first run was still going.
            assert!(state.begin_run(uri).is_some());
            assert!(state.begin_run(uri).is_none());
            assert!(state.run_again.contains(uri));
        }
        workspace.document_changed(&client, uri, None, None)?;
        let mut state = workspace.lock();
        // The run in flight ends with nothing due after it, and what it
        // found is not the newest word on anything.
        assert!(!state.finish_run(uri));
        assert!(!state.newest_run.contains_key(uri));
        assert!(!state.reports.contains_key(uri));
        Ok(())
    }

    #[test]
    fn a_queued_run_reads_the_text_of_when_it_starts_and_is_dropped_once_stale(
    ) -> Result<(), Box<dyn std::error::Error>> {
        if discover_npkc(None).is_none() {
            nitpick_testkit::skipped("npkc");
            return Ok(());
        }
        let workspace = SharedWorkspace::default();
        let client = ClientSink::new(|_| Ok(()));
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let main = root.join("main.npk");
        let program = "mod:main;\n\nfunc:main = int32(cstring[]:_~argv) {\n    exit 0i32;\n};\n\nfunc:failsafe = int32(Error:e) {\n    exit 99i32;\n};\n";
        std::fs::write(&main, program)?;
        std::fs::write(root.join("lib.npk"), "mod:lib;\n")?;
        let (main_uri, lib_uri) = (
            path_to_file_uri(&main),
            path_to_file_uri(&root.join("lib.npk")),
        );
        workspace.document_changed(&client, &main_uri, Some(program), Some(json!(1)))?;
        workspace.document_changed(&client, &lib_uri, Some("mod:lib; // v1\n"), Some(json!(1)))?;
        let wait_until = |done: &dyn Fn() -> bool| {
            let started = std::time::Instant::now();
            while !done() {
                assert!(
                    started.elapsed() < std::time::Duration::from_secs(60),
                    "the queued run never ended"
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        };
        let idle = || !workspace.lock().running.contains_key(&main_uri);

        // Every permit is taken, so the run waits in the queue while the
        // other open file is edited. It must compile that edit, not the
        // text of when it was queued.
        let held = (workspace.permits.acquire(), workspace.permits.acquire());
        workspace.compile_in_background(&client, &root, &main_uri);
        workspace.document_changed(&client, &lib_uri, Some("mod:lib; // v2\n"), Some(json!(2)))?;
        drop(held);
        wait_until(&idle);
        {
            let compiled = workspace
                .compiled
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            assert_eq!(compiled.len(), 1);
            assert_eq!(
                compiled[0].get("lib.npk").map(String::as_str),
                Some("mod:lib; // v2\n")
            );
        }

        // A run whose own file is edited while it waits would only be
        // thrown away: it never reaches the compiler.
        let held = (workspace.permits.acquire(), workspace.permits.acquire());
        workspace.compile_in_background(&client, &root, &main_uri);
        workspace.document_changed(&client, &main_uri, Some(program), Some(json!(2)))?;
        drop(held);
        wait_until(&idle);
        assert_eq!(
            workspace
                .compiled
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .len(),
            1
        );
        Ok(())
    }

    #[test]
    fn one_compiler_run_per_file_at_a_time_and_one_more_for_any_saves_meanwhile(
    ) -> Result<(), String> {
        let mut state = Published::default();
        let (a, b) = ("file:///a.npk", "file:///b.npk");
        // The first save starts a run; another file's save starts its own.
        let begin = |state: &mut Published, uri| state.begin_run(uri).ok_or("no run");
        let (first, first_stop) = begin(&mut state, a)?;
        let (_, other_stop) = begin(&mut state, b)?;
        assert_eq!(state.newest_run.get(a).copied(), Some(first));
        // Three more saves of `a` while it compiles start nothing, and the
        // run in flight is no longer the newest word on `a`: it is stopped.
        for _ in 0..3 {
            assert!(state.begin_run(a).is_none());
        }
        assert!(!state.newest_run.contains_key(a));
        assert!(first_stop.is_stopped() && !other_stop.is_stopped());
        // When the run ends, exactly one more is due, and it can start.
        assert!(state.finish_run(a));
        let (second, second_stop) = begin(&mut state, a)?;
        assert!(second > first && !second_stop.is_stopped());
        // That one ends with nothing waiting.
        assert!(!state.finish_run(a));
        assert!(!state.finish_run(b));
        assert!(state.running.is_empty() && state.run_again.is_empty());
        Ok(())
    }

    #[test]
    fn closing_the_connection_stops_its_compilers_and_starts_no_more() -> Result<(), String> {
        let workspace = SharedWorkspace::default();
        let uri = "file:///ws/main.npk";
        let (_, stop) = workspace.lock().begin_run(uri).ok_or("no run")?;
        // Saved again meanwhile, which would start one more run.
        assert!(workspace.lock().begin_run(uri).is_none());
        // The run's thread, as far as closing is concerned.
        let (shared, seen) = (workspace.clone(), stop.clone());
        let run = std::thread::spawn(move || {
            while !seen.is_stopped() {
                std::thread::sleep(Duration::from_millis(1));
            }
            shared.lock().finish_run(uri)
        });
        workspace.close();
        let due = run.join().map_err(|_| "the run panicked")?;
        assert!(!due, "nothing is due after closing");
        let mut state = workspace.lock();
        assert!(state.running.is_empty());
        assert!(state.begin_run(uri).is_none());
        Ok(())
    }

    #[test]
    fn file_uris_round_trip_with_spaces_and_unicode() {
        let path = file_uri_to_path("file:///home/me/my%20proj/caf%C3%A9.npk");
        assert_eq!(path, Some(PathBuf::from("/home/me/my proj/café.npk")));
        assert_eq!(
            path_to_file_uri(Path::new("/home/me/my proj/café.npk")),
            "file:///home/me/my%20proj/caf%C3%A9.npk"
        );
        assert_eq!(file_uri_to_path("untitled:Untitled-1"), None);
        assert_eq!(
            rel_path(Path::new("/ws"), Path::new("/ws/src/main.npk")).as_deref(),
            Some("src/main.npk")
        );
        assert_eq!(
            rel_path(Path::new("/ws"), Path::new("/elsewhere/a.npk")),
            None
        );
        let file = |named| diagnostic_file(Path::new("/ws"), "src/main.npk", named);
        assert_eq!(file("src/main.npk"), None);
        // Another file of the same name is not the entry file.
        assert_eq!(file("main.npk"), Some(PathBuf::from("/ws/main.npk")));
        assert_eq!(file("/opt/x.npk"), Some(PathBuf::from("/opt/x.npk")));
    }

    #[test]
    fn typing_checks_after_pause_and_respects_zero_and_long_compile(
    ) -> Result<(), Box<dyn std::error::Error>> {
        if discover_npkc(None).is_none() {
            nitpick_testkit::skipped("npkc");
            return Ok(());
        }
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        std::fs::create_dir_all(root.join(".nitpick"))?;
        std::fs::write(
            root.join(".nitpick/ide.toml"),
            "[toolchain]\nshadow_debounce_ms = 60\n",
        )?;
        let main = root.join("main.npk");
        let clean = "mod:main;\n\nfunc:main = int32(cstring[]:_~argv) {\n    exit 0i32;\n};\n\nfunc:failsafe = int32(Error:e) {\n    exit 99i32;\n};\n";
        std::fs::write(&main, clean)?;
        let uri = path_to_file_uri(&main);

        let workspace = SharedWorkspace::default();
        let (sender, receiver) = std::sync::mpsc::channel();
        let client = ClientSink::new(move |msg| sender.send(msg).map_err(|e| e.to_string()));

        // Two rapid unsaved edits coalesce into a single debounced compile of
        // the latest text, reporting the compiler diagnostic without a save.
        let broken_first = clean.replace("exit 0i32;", "int32:a = missing_one;\n    exit a;");
        let broken_second = clean.replace("exit 0i32;", "int32:a = missing_two;\n    exit a;");
        workspace.document_changed(&client, &uri, Some(&broken_first), Some(json!(1)))?;
        workspace.schedule_after_change(&client, &root, &uri);
        workspace.document_changed(&client, &uri, Some(&broken_second), Some(json!(2)))?;
        workspace.schedule_after_change(&client, &root, &uri);

        let deadline = Instant::now() + Duration::from_secs(30);
        let mut saw_second = false;
        while Instant::now() < deadline && !saw_second {
            if let Ok(Message::Notification(notif)) =
                receiver.recv_timeout(Duration::from_millis(50))
            {
                let diags = notif.params["diagnostics"].as_array().into_iter().flatten();
                if diags.into_iter().any(|d| {
                    d["source"] == "npkc"
                        && d["message"]
                            .as_str()
                            .is_some_and(|m| m.contains("missing_two"))
                }) {
                    saw_second = true;
                }
            }
        }
        assert!(saw_second, "debounced edit never produced npkc diagnostic");
        assert_eq!(
            workspace
                .compiled
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .len(),
            1,
            "rapid edits should coalesce into one compile"
        );

        // `shadow_debounce_ms = 0` disables checking while typing.
        std::fs::write(
            root.join(".nitpick/ide.toml"),
            "[toolchain]\nshadow_debounce_ms = 0\n",
        )?;
        workspace.document_changed(&client, &uri, Some(clean), Some(json!(3)))?;
        workspace.schedule_after_change(&client, &root, &uri);
        std::thread::sleep(Duration::from_millis(150));
        assert!(
            workspace
                .debounce
                .queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pending
                .is_empty(),
            "zero debounce should not schedule live checks"
        );

        // A file that took longer than LONG_COMPILE waits for save.
        std::fs::write(
            root.join(".nitpick/ide.toml"),
            "[toolchain]\nshadow_debounce_ms = 60\n",
        )?;
        workspace
            .lock()
            .last_duration
            .insert(uri.clone(), LONG_COMPILE + Duration::from_secs(1));
        workspace.document_changed(&client, &uri, Some(clean), Some(json!(4)))?;
        workspace.schedule_after_change(&client, &root, &uri);
        assert!(
            workspace
                .debounce
                .queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .pending
                .is_empty(),
            "slow programs should not schedule live checks"
        );

        workspace.close();
        Ok(())
    }

    #[test]
    fn closing_document_or_server_cancels_pending_debounce() -> Result<(), String> {
        let workspace = SharedWorkspace::default();
        let client = ClientSink::new(|_| Ok(()));
        let uri = "file:///ws/main.npk";
        workspace.document_changed(&client, uri, Some("mod:main;"), Some(json!(1)))?;
        workspace.debounce.schedule(
            &workspace,
            &client,
            Path::new("/ws"),
            uri,
            Duration::from_secs(5),
        );
        assert!(workspace
            .debounce
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pending
            .contains_key(uri));
        workspace.document_changed(&client, uri, None, None)?;
        assert!(workspace
            .debounce
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pending
            .is_empty());

        workspace.debounce.schedule(
            &workspace,
            &client,
            Path::new("/ws"),
            uri,
            Duration::from_secs(5),
        );
        let started = Instant::now();
        workspace.close();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "closing should stop the debouncer promptly"
        );
        assert!(workspace
            .debounce
            .queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pending
            .is_empty());
        Ok(())
    }

    #[test]
    fn closed_doc_does_not_compile_and_stale_import_diag_is_dropped() -> Result<(), String> {
        let workspace = SharedWorkspace::default();
        let client = ClientSink::new(|_| Ok(()));
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let root = dir.path();
        let main_path = root.join("main.npk");
        let lib_path = root.join("lib.npk");
        std::fs::write(&main_path, "mod:main;\n").map_err(|e| e.to_string())?;
        std::fs::write(&lib_path, "mod:lib;\n").map_err(|e| e.to_string())?;
        let main_uri = path_to_file_uri(&main_path);
        let lib_uri = path_to_file_uri(&lib_path);

        // Compile requested on a closed document must not register a run.
        workspace.compile_in_background(&client, root, &main_uri);
        assert!(
            !workspace.lock().running.contains_key(&main_uri),
            "closed document must not start a background compile"
        );

        // Imported file closed at compile start, then opened and edited during the run:
        // stale diagnostics from disk must not be stamped onto the edited buffer.
        workspace.document_changed(&client, &main_uri, Some("mod:main;\n"), Some(json!(1)))?;
        let (versions, edit_gen) = {
            let state = workspace.lock();
            (state.versions.clone(), state.edit_gen.clone())
        };
        workspace.document_changed(&client, &lib_uri, Some("mod:lib;\n"), Some(json!(1)))?;
        workspace.document_changed(
            &client,
            &lib_uri,
            Some("mod:lib; // edited\n"),
            Some(json!(2)),
        )?;
        let diag = CompilerDiagnostic {
            code: "NITPICK-TYPE-001".to_owned(),
            severity: "error".to_owned(),
            message: "stale".to_owned(),
            rel_path: "lib.npk".to_owned(),
            range: nitpick_proto::domain::LineColRange {
                start_line: 1,
                start_col: 1,
                end_line: 1,
                end_col: 4,
            },
        };
        let by_file =
            workspace
                .lock()
                .by_file(root, "main.npk", &main_uri, &[diag], &versions, &edit_gen);
        assert!(
            by_file.get(&lib_uri).is_none_or(Vec::is_empty),
            "stale imported diagnostic must be suppressed after open+edit: {by_file:?}"
        );
        workspace.close();
        Ok(())
    }
}
