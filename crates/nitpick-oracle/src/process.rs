//! Ending a program together with everything it started.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

#[cfg(unix)]
use rustix::process::{kill_process, kill_process_group, Pid, Signal};

/// How long a killed program may take to go.
const GONE_WITHIN: Duration = Duration::from_secs(1);

/// Kills a child and every process below it when dropped, unless the child
/// has finished. A request that goes away takes its program with it.
///
/// The process group is not enough. A debugger puts its server, and the
/// program under it, in groups of their own, and those lived on.
#[derive(Debug)]
pub struct ProcessTree {
    root: Option<u32>,
}

impl ProcessTree {
    /// `pid` is a child that leads its own process group.
    #[must_use]
    pub fn new(pid: Option<u32>) -> Self {
        Self { root: pid }
    }

    /// The child has ended and been waited for, so its number may already
    /// belong to somebody else.
    pub fn finished(&mut self) {
        self.root = None;
    }

    pub fn kill(&mut self) {
        let Some(root) = self.root.take() else {
            return;
        };
        let mut found = BTreeSet::from([root]);
        let mut held = BTreeSet::new();
        // Each process is held still before its children are listed, so that
        // it cannot start one more in between.
        loop {
            let new: Vec<u32> = found.difference(&held).copied().collect();
            if new.is_empty() {
                break;
            }
            for pid in &new {
                stop(*pid);
            }
            held.extend(new);
            found.extend(descendants(root, &children_by_parent()));
        }
        end_group(root);
        for pid in found {
            end(pid);
        }
    }

    /// Kills the tree and waits for `child`, its root. Not for ever: a program
    /// that has become another user's cannot be killed, and whoever asked for
    /// the run still gets an answer.
    pub async fn end(&mut self, child: &mut tokio::process::Child) {
        self.kill();
        let _ = tokio::time::timeout(GONE_WITHIN, child.wait()).await;
    }
}

impl Drop for ProcessTree {
    fn drop(&mut self) {
        self.kill();
    }
}

// A process that is gone by now, or not ours to signal, is left at that.
#[cfg(unix)]
fn stop(pid: u32) {
    let _ = numbered(pid).map(|pid| kill_process(pid, Signal::STOP));
}

#[cfg(unix)]
fn end(pid: u32) {
    let _ = numbered(pid).map(|pid| kill_process(pid, Signal::KILL));
}

#[cfg(unix)]
fn end_group(leader: u32) {
    let _ = numbered(leader).map(|pid| kill_process_group(pid, Signal::KILL));
}

/// 0 stands for the caller's own group and 1 for everybody, so neither is
/// ever a process to signal.
#[cfg(unix)]
fn numbered(pid: u32) -> Option<Pid> {
    let pid = i32::try_from(pid).ok().filter(|pid| *pid > 1)?;
    Pid::from_raw(pid)
}

#[cfg(not(unix))]
fn stop(_pid: u32) {}

#[cfg(not(unix))]
fn end(_pid: u32) {}

#[cfg(not(unix))]
fn end_group(_leader: u32) {}

/// Every process by its parent, as `/proc` has them. Empty where there is no
/// `/proc`; the process group is then all that is ended.
fn children_by_parent() -> BTreeMap<u32, Vec<u32>> {
    let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    let Ok(processes) = std::fs::read_dir("/proc") else {
        return children;
    };
    for process in processes.flatten() {
        let Some(pid) = process.file_name().to_str().and_then(|n| n.parse().ok()) else {
            continue;
        };
        let Ok(stat) = std::fs::read(process.path().join("stat")) else {
            continue;
        };
        if let Some(parent) = parent_in(&String::from_utf8_lossy(&stat)) {
            children.entry(parent).or_default().push(pid);
        }
    }
    children
}

/// The parent in a line of `/proc/<pid>/stat`: `17 (name) S 4 …`. The name can
/// hold anything, spaces and brackets included.
fn parent_in(stat: &str) -> Option<u32> {
    let (_, after_name) = stat.rsplit_once(')')?;
    after_name.split_whitespace().nth(1)?.parse().ok()
}

fn descendants(root: u32, children: &BTreeMap<u32, Vec<u32>>) -> BTreeSet<u32> {
    let mut found = BTreeSet::new();
    let mut pending = vec![root];
    while let Some(pid) = pending.pop() {
        for child in children.get(&pid).into_iter().flatten() {
            if found.insert(*child) {
                pending.push(*child);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[test]
    fn finds_every_generation_below_a_process() {
        assert_eq!(parent_in("17 (a) b (c)) S 4 17 17 0"), Some(4));
        assert_eq!(parent_in("nonsense"), None);
        let children = BTreeMap::from([(1, vec![2, 9]), (2, vec![3]), (3, vec![4]), (9, vec![1])]);
        assert_eq!(descendants(2, &children), BTreeSet::from([3, 4]));
        assert_eq!(descendants(1, &children), BTreeSet::from([1, 2, 3, 4, 9]));
        assert!(descendants(7, &children).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn only_a_process_of_its_own_is_signalled() {
        assert_eq!(numbered(0), None, "the daemon's own group");
        assert_eq!(numbered(1), None, "every process there is");
        assert_eq!(numbered(u32::MAX), None);
        assert!(numbered(2).is_some());
    }

    /// Nothing here ends the program, as if it could not be killed.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_program_that_stays_is_not_waited_for() -> std::io::Result<()> {
        let mut child = tokio::process::Command::new("sleep")
            .arg("60")
            .kill_on_drop(true)
            .spawn()?;
        let asked = std::time::Instant::now();
        ProcessTree::new(None).end(&mut child).await;
        assert!(child.try_wait()?.is_none(), "it still runs");
        assert!(asked.elapsed() >= GONE_WITHIN);
        // One that can be killed is gone when the answer is given.
        ProcessTree::new(child.id()).end(&mut child).await;
        assert!(child.try_wait()?.is_some());
        Ok(())
    }

    /// `setsid` moves the grandchild out of the group, as LLDB does with the
    /// program it runs.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_grandchild_in_a_session_of_its_own_ends_too() -> std::io::Result<()> {
        use std::os::unix::process::CommandExt;
        let dir = tempfile::tempdir()?;
        let pid_file = dir.path().join("pid");
        let mut child = Command::new("sh")
            .args([
                "-c",
                "setsid sh -c 'echo $$ > \"$0.new\"; mv \"$0.new\" \"$0\"; sleep 60' \"$0\" & wait",
            ])
            .arg(&pid_file)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let mut tree = ProcessTree::new(Some(child.id()));
        let mut grandchild = String::new();
        for _ in 0..500 {
            if let Ok(pid) = std::fs::read_to_string(&pid_file) {
                pid.trim().clone_into(&mut grandchild);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let stat = format!("/proc/{grandchild}/stat");
        let is_running = || {
            std::fs::read_to_string(&stat)
                .is_ok_and(|s| !s.rsplit_once(')').is_some_and(|(_, s)| s.starts_with(" Z")))
        };
        assert!(!grandchild.is_empty() && is_running(), "{grandchild:?}");
        tree.kill();
        child.wait()?;
        for _ in 0..500 {
            if !is_running() {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Err(std::io::Error::other(format!(
            "process {grandchild} still runs"
        )))
    }
}
