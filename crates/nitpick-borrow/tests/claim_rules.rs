//! Holds the estimate, and the compiler, to the marks in `claim_rules.npk`.

use std::collections::{BTreeMap, BTreeSet};

use nitpick_borrow::BorrowAnalyzer;
use nitpick_oracle::{discover_npkc, NpkcOracle};
use nitpick_proto::domain::{BorrowSwimlaneModel, NpkcAnalysisBundle, ShadowWorkspaceSnapshot};
use nitpick_proto::error::{NitpickProtoError, ProtoResult};
use nitpick_proto::ports::{BorrowModelPort, CompilerOraclePort};

const RULES: &str = include_str!("claim_rules.npk");

type Reports = BTreeSet<(u32, String)>;

fn marked() -> Reports {
    let lines = (1u32..).zip(RULES.lines());
    lines
        .filter_map(|(number, line)| {
            let (_, rule) = line.split_once("//! ")?;
            Some((number, format!("NITPICK-BORROW-{rule}")))
        })
        .collect()
}

fn every_function(
    source: &str,
    bundle: &NpkcAnalysisBundle,
) -> ProtoResult<Vec<BorrowSwimlaneModel>> {
    let analyzer = BorrowAnalyzer::with_source(source);
    let functions = analyzer.functions();
    functions
        .iter()
        .map(|f| analyzer.compute_borrow_swimlanes(bundle, "claim_rules.npk", &f.name))
        .collect()
}

fn reported(models: &[BorrowSwimlaneModel]) -> Reports {
    let all = models.iter().flat_map(|m| &m.escape_violations);
    all.map(|d| (d.range.start_line, d.code.clone())).collect()
}

/// The claims with a conflict: the line of each and the lines it names.
fn conflicts(models: &[BorrowSwimlaneModel]) -> Vec<(u32, Vec<String>)> {
    let claims = models.iter().flat_map(|m| &m.claims);
    let mut found: Vec<_> = claims
        .filter(|c| c.sigil != "@" && !c.conflicts_with.is_empty())
        .map(|c| (c.decl_line, c.conflicts_with.clone()))
        .collect();
    found.sort();
    found
}

#[test]
fn the_estimate_reports_what_the_compiler_would() -> ProtoResult<()> {
    let models = every_function(RULES, &NpkcAnalysisBundle::default())?;
    assert_eq!(reported(&models), marked());
    // Both claims on `x` are shown in conflict, not only the later one.
    let two = models.iter().find(|m| m.fn_name == "two_claims");
    let two: Vec<_> = two.into_iter().cloned().collect();
    assert_eq!(
        conflicts(&two),
        [
            (14, vec!["line:15".to_owned(), "line:18".to_owned()]),
            (15, vec!["line:14".to_owned()])
        ]
    );
    Ok(())
}

#[tokio::test]
async fn the_compiler_reports_every_mark_and_has_the_last_word() -> ProtoResult<()> {
    if discover_npkc(None).is_none() {
        nitpick_testkit::skipped("npkc");
        return Ok(());
    }
    let dir = tempfile::tempdir().map_err(|e| NitpickProtoError::StorageOrIo {
        detail: e.to_string(),
    })?;
    let compile = |source: String| {
        let snapshot = ShadowWorkspaceSnapshot {
            workspace_root: dir.path().display().to_string(),
            unsaved_buffers: BTreeMap::from([("claim_rules.npk".to_owned(), source)]),
            extra_picky_no_wildx: false,
        };
        async move {
            NpkcOracle::new("claim_rules.npk")
                .run_npkc_analysis(&snapshot)
                .await
        }
    };
    let refused = compile(RULES.to_owned()).await?;
    let said: Reports = refused
        .diagnostics
        .iter()
        .map(|d| (d.range.start_line, d.code.clone()))
        .collect();
    assert_eq!(said, marked());
    let models = every_function(RULES, &refused)?;
    assert_eq!(reported(&models), marked());
    let first = models[2].escape_violations.first();
    assert!(
        first.is_some_and(|d| d.message.contains("live until the end of the block")),
        "the compiler's own words are shown: {first:?}"
    );
    let expected = every_function(RULES, &NpkcAnalysisBundle::default())?;
    let lines = |models: &[BorrowSwimlaneModel]| -> Vec<u32> {
        conflicts(models)
            .into_iter()
            .map(|(line, _)| line)
            .collect()
    };
    for line in lines(&models) {
        assert!(lines(&expected).contains(&line), "claim on line {line}");
    }

    // Nothing is reported in a program the compiler accepts, whatever the
    // estimate makes of its text.
    let accepted = "mod:claim_rules;\npub func:f = int32() never fails {\n    int32:x = 1i32;\n    int32->:a = $$i x;\n    pass <-a;\n};\n";
    let clean = compile(accepted.to_owned()).await?;
    assert!(clean.clean_exit, "{:?}", clean.diagnostics);
    let doubtful = accepted.replace("pass <-a;", "x = 2i32; pass <-a;");
    assert_eq!(
        reported(&every_function(&doubtful, &NpkcAnalysisBundle::default())?).len(),
        1
    );
    assert!(reported(&every_function(&doubtful, &clean)?).is_empty());
    Ok(())
}
