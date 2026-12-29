//! Validate the compiler's sidecars before feeding any checks to Z3.
//! See docs/decisions/Q2-npkc-shadow.md for the npkc wire formats.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use nitpick_proto::domain::{
    DerivedProof, ProofScript, ProofScripts, ProofTwin, SmtObligationKind, SmtRowRecord,
};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};

fn invalid(detail: impl std::fmt::Display) -> NitpickProtoError {
    NitpickProtoError::OracleExecFailed {
        detail: format!("invalid npkc output in {detail}"),
    }
}

fn read(dir: &Path, file: &str) -> ProtoResult<String> {
    fs::read_to_string(dir.join(file)).map_err(|e| invalid(format!("{file}: {e}")))
}

/// Parse the scope and error identities that npkc lists after the --reach header.
pub fn parse_reach_file(content: &str) -> ProtoResult<Vec<String>> {
    let mut arms = Vec::new();
    for (i, line) in content.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("the identities ") {
            continue;
        }
        let malformed = || invalid(format!("reach.txt:{}: expected scope: identities", i + 1));
        let (scope, list) = line.split_once(':').ok_or_else(malformed)?;
        let scope = scope.trim();
        if scope.is_empty()
            || scope.contains(char::is_whitespace)
            || list.trim().is_empty()
            || list.contains(':')
        {
            return Err(malformed());
        }
        for err in list.split_whitespace() {
            if scope == "bare" {
                arms.push(err.to_owned());
            } else {
                arms.push(format!("{scope}.{err}"));
            }
        }
    }
    if arms.is_empty() {
        return Err(invalid("reach.txt: no error identities"));
    }
    Ok(arms)
}

pub(super) fn read_analysis(dir: &Path, clean_exit: bool) -> ProtoResult<(Vec<String>, String)> {
    let reach = read(dir, "reach.txt").and_then(|text| parse_reach_file(&text));
    let refs = read(dir, "refs.txt");
    // A lexical error can stop npkc before either file has been written.
    // Later errors such as NITPICK-REACH-002 still yield useful reachability.
    if !clean_exit {
        return Ok((reach.unwrap_or_default(), refs.unwrap_or_default()));
    }
    let reach = reach?;
    let refs = refs?;
    if refs.trim().is_empty() {
        return Err(invalid("refs.txt: empty reference dump"));
    }
    Ok((reach, refs))
}

// Example header after "; o": 2 failsafe-post <sha256> 13:28
fn site_line(header: &str, row: &[&str], marker: Option<&str>) -> Option<u32> {
    let mut fields = header.split_whitespace();
    if fields.next()? != row[1] || fields.next()? != row[2] || fields.next()? != row[3] {
        return None;
    }
    let (line, col) = fields.next()?.split_once(':')?;
    let line = line.parse::<u32>().ok()?;
    let col = col.parse::<u32>().ok()?;
    (line > 0 && col > 0 && fields.next() == marker && fields.next().is_none()).then_some(line)
}

// Columns 7–12 are compiler metadata. The source location is on the
// corresponding script comment, *not* in the seventh column of rows.txt.
fn parse_row(
    line: &str,
    line_no: usize,
    file: &str,
    symbol: &str,
    ordinal: usize,
    header: &str,
) -> ProtoResult<SmtRowRecord> {
    let error = |detail: &str| invalid(format!("rows.txt:{line_no}: {detail}"));
    let cols: Vec<_> = line.split('\t').collect();
    if cols.len() != 12 {
        return Err(error(&format!(
            "expected 12 TSV columns, got {}",
            cols.len()
        )));
    }
    let row_k = cols[1]
        .parse::<u32>()
        .map_err(|_| error("invalid row number"))?;
    if cols[0] != file || row_k as usize != ordinal || cols[5] != symbol {
        return Err(error(&format!(
            "expected {file}.smt2 o{ordinal} for {symbol}"
        )));
    }
    let kind = serde_json::from_value(serde_json::Value::String(cols[2].to_owned()))
        .map_err(|_| error(&format!("unknown obligation kind {:?}", cols[2])))?;
    if cols[3].len() != 64 || !cols[3].bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(error("invalid obligation hash"));
    }
    let derived = cols[4] == "d";
    if derived != (kind == SmtObligationKind::StackDepth) {
        return Err(error("the kind and the tier do not belong together"));
    }
    let (tier, marker) = match cols[4] {
        "c" => (0, Some("checker")),
        "0" | "d" => (0, Some("unencoded")),
        raw => (
            raw.parse::<u8>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| error("invalid tier"))?,
            None,
        ),
    };

    let site_line = site_line(header, &cols, marker).ok_or_else(|| {
        error(&format!(
            "missing or mismatched site in {file}.smt2 o{row_k}"
        ))
    })?;
    Ok(SmtRowRecord {
        file_index: file.to_owned(),
        row_k,
        kind,
        hash64: cols[3].to_owned(),
        encoded: marker.is_none(),
        unencoded: marker == Some("unencoded") && !derived,
        // Filled in once every file's rows are read.
        derived: derived.then(|| DerivedProof {
            measured: false,
            rests_on: Vec::new(),
        }),
        symbol: symbol.to_owned(),
        rel_path: String::new(),
        site_line,
        tier,
        smt2_path: format!("{file}.smt2"),
    })
}

/// Read the rows emitted by `npkc --obligations DIR`, checking each source
/// location and the number of checks that belongs to each script.
pub fn parse_obligations_dir(dir: &Path) -> ProtoResult<Vec<SmtRowRecord>> {
    read_obligations(dir).map(|(rows, _)| rows)
}

pub(super) fn read_obligations(dir: &Path) -> ProtoResult<(Vec<SmtRowRecord>, ProofScripts)> {
    let content = read(dir, "rows.txt")?;
    let mut rows = content.lines();
    let mut records = Vec::new();
    let mut scripts = BTreeMap::new();
    let mut seen = BTreeSet::new();
    // For the `stack-depth` rows: each file's recursive group and whether its
    // function states a measure, and the `terminate` rows at each group's calls.
    let mut groups = BTreeMap::new();
    let mut calls: BTreeMap<u32, Vec<String>> = BTreeMap::new();
    let index = read(dir, "index.txt")?;
    for (i, entry) in index.lines().enumerate() {
        let error = |detail: &str| invalid(format!("index.txt:{}: {detail}", i + 1));
        let cols: Vec<_> = entry.split('\t').collect();
        if cols.len() != 5 {
            return Err(error("expected 5 TSV columns"));
        }
        let file = cols[0];
        if file.is_empty() || !file.bytes().all(|b| b.is_ascii_digit()) || !seen.insert(file) {
            return Err(error("invalid or duplicate file number"));
        }
        let checks = cols[2]
            .parse::<usize>()
            .map_err(|_| error("invalid check count"))?;
        let group = cols[3]
            .parse::<u32>()
            .map_err(|_| error("invalid recursive group"))?;
        groups.insert(file, (group, cols[4] == "1"));
        let script = read(dir, &format!("{file}.smt2"))?;
        // Z3 returns verdicts in script order. Consume rows in that same
        // order and reject incomplete or reordered batches before solving.
        let mut count = 0;
        let start = records.len();
        for (j, header) in script
            .lines()
            .filter_map(|line| line.strip_prefix("; o"))
            .enumerate()
        {
            let line = rows
                .next()
                .ok_or_else(|| error(&format!("rows.txt ended before {file}.smt2 o{}", j + 1)))?;
            let row = parse_row(line, records.len() + 1, file, cols[1], j + 1, header)?;
            count += usize::from(row.encoded);
            // A site in space 0 is an expression, here a call. The measure of
            // a loop is a statement's and says nothing about recursion.
            if row.kind == SmtObligationKind::Terminate
                && line.split('\t').nth(6).is_some_and(|s| s.starts_with("0:"))
            {
                calls.entry(group).or_default().push(row.id());
            }
            records.push(row);
        }
        if start == records.len() {
            return Err(error(&format!("{file}.smt2: missing obligation sites")));
        }
        let commands = script
            .lines()
            .filter(|line| line.trim() == "(check-sat)")
            .count();
        if count != checks || commands != checks {
            return Err(error(&format!(
                "{file}.smt2: expected {checks} checks, found {count} encoded rows and {commands} check-sat commands"
            )));
        }
        if checks > 0 {
            let script = ProofScript {
                text: script,
                twin: None,
            };
            scripts.insert(file.to_owned(), script);
        }
    }
    if rows.next().is_some() {
        return Err(invalid(format!(
            "rows.txt:{}: no matching obligation site",
            records.len() + 1
        )));
    }
    read_twins(dir, &mut scripts)?;
    for row in &mut records {
        let Some(derived) = &mut row.derived else {
            continue;
        };
        // Group 0 is every function that does not recurse.
        if let Some(&(group, measured)) = groups.get(row.file_index.as_str()) {
            derived.measured = measured && group != 0;
            derived.rests_on = calls.get(&group).cloned().unwrap_or_default();
        }
    }
    Ok((records, scripts))
}

/// `index.t2.txt` names the scripts that have a second form, `NNNN.t2.smt2`,
/// how many checks it has, and the rows they belong to: `0001<TAB>2<TAB>3,5`.
/// A program without floating-point obligations has no such file.
fn read_twins(dir: &Path, scripts: &mut ProofScripts) -> ProtoResult<()> {
    const INDEX: &str = "index.t2.txt";
    if !dir.join(INDEX).exists() {
        return Ok(());
    }
    for (i, entry) in read(dir, INDEX)?.lines().enumerate() {
        let error = |detail: &str| invalid(format!("{INDEX}:{}: {detail}", i + 1));
        let cols: Vec<_> = entry.split('\t').collect();
        let [file, checks, rows] = cols[..] else {
            return Err(error("expected 3 TSV columns"));
        };
        let rows = rows
            .split(',')
            .map(str::parse)
            .collect::<Result<Vec<u32>, _>>()
            .map_err(|_| error("invalid row number"))?;
        let script = scripts
            .get_mut(file)
            .ok_or_else(|| error("no first form of this script"))?;
        let text = read(dir, &format!("{file}.t2.smt2"))?;
        let asked = text.lines().filter(|l| l.trim() == "(check-sat)").count();
        if checks.parse() != Ok(rows.len()) || asked != rows.len() {
            return Err(error("the number of checks does not match"));
        }
        script.twin = Some(ProofTwin { text, rows });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn clean_analysis_requires_both_dumps_but_source_errors_can_stop_early() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        assert!(matches!(read_analysis(dir, true), Err(e) if e.to_string().contains("reach.txt")));
        assert_eq!(read_analysis(dir, false)?, Default::default());
        fs::write(dir.join("reach.txt"), "bare: HeapOom\n")?;
        assert!(matches!(read_analysis(dir, true), Err(e) if e.to_string().contains("refs.txt")));
        assert_eq!(read_analysis(dir, false)?.0, ["HeapOom"]);
        fs::write(dir.join("refs.txt"), "")?;
        assert!(read_analysis(dir, true).is_err());
        fs::write(dir.join("refs.txt"), "FN 2071 main 1:3:1\n")?;
        assert_eq!(read_analysis(dir, true)?.0, ["HeapOom"]);
        fs::write(dir.join("reach.txt"), "bare: HeapOom\ncorrupt\n")?;
        assert!(
            matches!(read_analysis(dir, true), Err(e) if e.to_string().contains("reach.txt:2"))
        );
        Ok(())
    }

    const HASH: &str = "824afddf17b6e2d3d46025ff1a628ae30f2ab29ee371fc83b574c48c922da85a";
    const INDEX: &str = "0001\t@main\t1\t0\t0\n";

    fn row(k: usize, tier: &str) -> String {
        format!("0001\t{k}\tdiv-zero\t{HASH}\t{tier}\t@main\t0:6381\tguard\t6381\t1\tint\t0\n")
    }

    #[test]
    fn compiler_only_and_unencoded_obligations_do_not_consume_verdicts() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let rows = [row(1, "c"), row(2, "0"), row(3, "1")].concat();
        let script = format!(
            "; @main\n; o1 div-zero {HASH} 5:2 checker\n; o2 div-zero {HASH} 6:2 unencoded\n; o3 div-zero {HASH} 7:2\n; checks 1\n(check-sat)\n"
        );
        fs::write(dir.join("index.txt"), INDEX)?;
        fs::write(dir.join("rows.txt"), rows)?;
        fs::write(dir.join("0001.smt2"), &script)?;
        let (records, scripts) = read_obligations(dir)?;
        assert_eq!(scripts["0001"].text, script);
        assert_eq!(scripts["0001"].twin, None);
        let modes: Vec<_> = records
            .iter()
            .map(|r| (r.site_line, r.encoded, r.unencoded))
            .collect();
        assert_eq!(
            modes,
            [(5, false, false), (6, false, true), (7, true, false)]
        );
        Ok(())
    }

    #[test]
    fn a_second_form_belongs_to_the_rows_its_index_names() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        fs::write(dir.join("index.txt"), "0001\t@main\t2\t0\t0\n")?;
        fs::write(dir.join("rows.txt"), [row(1, "1"), row(2, "1")].concat())?;
        fs::write(
            dir.join("0001.smt2"),
            format!(
                "; o1 div-zero {HASH} 5:2\n; o2 div-zero {HASH} 6:2\n(check-sat)\n(check-sat)\n"
            ),
        )?;
        fs::write(dir.join("index.t2.txt"), "0001\t1\t2\n")?;
        fs::write(dir.join("0001.t2.smt2"), "; t2\n(check-sat)\n")?;
        let (_, scripts) = read_obligations(dir)?;
        let twin = scripts["0001"].twin.as_ref().ok_or("no second form")?;
        assert_eq!(twin.rows, [2]);
        assert!(twin.text.starts_with("; t2"));
        for bad in ["0001\t2\t2\n", "0001\t1\n", "0002\t1\t2\n", "0001\t1\tx\n"] {
            fs::write(dir.join("index.t2.txt"), bad)?;
            assert!(read_obligations(dir).is_err(), "{bad:?}");
        }
        Ok(())
    }

    #[test]
    fn a_stack_depth_row_rests_on_the_calls_of_its_recursive_group() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        // Two functions that call each other (group 7), one that does not
        // recurse, and one in a group of its own that states no measure.
        fs::write(
            dir.join("index.txt"),
            "0001\t@\"npk.m.ping\"\t2\t7\t1\n0002\t@\"npk.m.pong\"\t1\t7\t1\n0003\t@main\t1\t0\t0\n0004\t@\"npk.m.spin\"\t0\t9\t0\n",
        )?;
        let line = |file: &str, k: usize, kind: &str, tier: &str, symbol: &str, site: &str| {
            format!("{file}\t{k}\t{kind}\t{HASH}\t{tier}\t{symbol}\t{site}\tguard\t1\t1\tint\t0\n")
        };
        let ping = "@\"npk.m.ping\"";
        let pong = "@\"npk.m.pong\"";
        let spin = "@\"npk.m.spin\"";
        fs::write(
            dir.join("rows.txt"),
            [
                line("0001", 1, "stack-depth", "d", ping, "2:2072"),
                line("0001", 2, "terminate", "1", ping, "0:41"),
                // A loop's measure is a statement (site space 1): the group's
                // depth does not rest on it.
                line("0001", 3, "terminate", "1", ping, "1:43"),
                line("0002", 1, "terminate", "1", pong, "0:55"),
                line("0003", 1, "terminate", "1", "@main", "0:61"),
                line("0004", 1, "stack-depth", "d", spin, "2:2080"),
                line("0004", 2, "terminate", "0", spin, "0:70"),
            ]
            .concat(),
        )?;
        let site = |k: usize, kind: &str, line: u32, marker: &str| {
            format!("; o{k} {kind} {HASH} {line}:1{marker}\n")
        };
        fs::write(
            dir.join("0001.smt2"),
            [
                site(1, "stack-depth", 3, " unencoded"),
                site(2, "terminate", 4, ""),
                site(3, "terminate", 5, ""),
                "(check-sat)\n(check-sat)\n".to_owned(),
            ]
            .concat(),
        )?;
        fs::write(
            dir.join("0002.smt2"),
            [site(1, "terminate", 9, ""), "(check-sat)\n".to_owned()].concat(),
        )?;
        fs::write(
            dir.join("0003.smt2"),
            [site(1, "terminate", 14, ""), "(check-sat)\n".to_owned()].concat(),
        )?;
        fs::write(
            dir.join("0004.smt2"),
            [
                site(1, "stack-depth", 20, " unencoded"),
                site(2, "terminate", 21, " unencoded"),
            ]
            .concat(),
        )?;
        let (records, scripts) = read_obligations(dir)?;
        assert_eq!(scripts.len(), 3, "0004 has nothing to solve");
        let depth = &records[0];
        assert!(!depth.encoded && !depth.unencoded);
        assert_eq!(
            depth.derived,
            Some(DerivedProof {
                measured: true,
                rests_on: vec!["0001_2".to_owned(), "0002_1".to_owned()],
            })
        );
        assert_eq!(
            records[5].derived,
            Some(DerivedProof {
                measured: false,
                rests_on: vec!["0004_2".to_owned()],
            })
        );
        assert!(records[1].derived.is_none());

        // Only the kind the compiler derives may carry the tier.
        let rows = fs::read_to_string(dir.join("rows.txt"))?;
        fs::write(
            dir.join("rows.txt"),
            rows.replacen("stack-depth", "bounds", 1),
        )?;
        assert!(read_obligations(dir).is_err());
        Ok(())
    }

    #[test]
    fn missing_files_or_malformed_obligations_reject_the_whole_batch() -> TestResult {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let script = format!("; @main\n; o1 div-zero {HASH} 18:22\n; checks 1\n(check-sat)\n");
        let good = row(1, "1");
        let rejects = |name: &str| {
            let result = parse_obligations_dir(dir);
            assert!(
                matches!(&result, Err(e) if e.to_string().contains(name)),
                "{name}: {result:?}"
            );
        };
        rejects("rows.txt");
        fs::write(dir.join("rows.txt"), &good)?;
        rejects("index.txt");
        fs::write(dir.join("index.txt"), INDEX)?;
        rejects("0001.smt2");
        fs::write(dir.join("0001.smt2"), &script)?;
        for invalid in [
            "0001\t1\tdiv-zero\n".to_owned(),
            good.replace("div-zero", "unknown-kind"),
            good.replace("div-zero", "bounds"),
            row(2, "1"),
            row(1, "bogus"),
            row(1, "0"),
            format!("{good}{good}"),
        ] {
            fs::write(dir.join("rows.txt"), invalid)?;
            rejects("rows.txt");
        }
        fs::write(dir.join("rows.txt"), &good)?;
        for invalid in [
            script.replace("18:22", "0:22"),
            script.replace("18:22", "unknown"),
            script.replace("; o1", "; no site"),
            script.replace("(check-sat)", ""),
        ] {
            fs::write(dir.join("0001.smt2"), invalid)?;
            rejects("0001.smt2");
        }
        Ok(())
    }
}
