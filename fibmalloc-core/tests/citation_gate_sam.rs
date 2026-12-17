//! Citation gate: does this repository still point at itself correctly?
//!
//! Replaces the retired shell gates (`check-citations-sam.sh`, `check-bare-citations-sam.sh`, and the deleted
//! `check-cited-drift-sam.sh`) with Rust test cases, so the checker is the same language as the code it audits
//! and its own logic is testable rather than shell-quoted.
//!
//! The engine lives in `../src/tools/citation.rs` and is pulled in by path rather than through the library:
//! `fibmalloc-core` is `no_std` for everything that ships, because an allocator cannot depend on an allocator,
//! and an audit tool that reads files with `std::fs` must not change that. Including it here compiles the same
//! source the command-line tool will use, so the gate and the tool cannot disagree about what a citation is.
//!
//! # Naming convention
//!
//! Every test in this file ends in `_sam`. Tests whose names contain `gate` assert on the state of the
//! repository and are the replacements for the shell gates; the rest are ordinary unit tests of the engine's
//! parsing. Select one set or the other:
//!
//! ```text
//! mitts test -p fibmalloc-core --test citation_gate_sam -- gate
//! mitts test -p fibmalloc-core --test citation_gate_sam -- --skip gate
//! ```

#[path = "../src/tools/citation.rs"]
mod citation;

use citation::{Citation, Coord, Repo, Role, Site, parse_clusters};
use std::path::PathBuf;

/// Build a throwaway repository skeleton with known line counts, so the detector can be proved to detect.
///
/// This exists because widening resolution to remove false positives can equally remove true positives. An
/// assertion that the real tree is clean cannot distinguish a correct audit from an audit that stopped checking,
/// and that is the failure mode which retired the previous gate. A planted defect caught here is the evidence
/// that the green gate above means something.
///
/// `tag` makes the directory unique per caller. The harness runs tests in parallel, and a shared scratch root
/// would mean one test's planted citation is visible to another's audit, so counts would depend on scheduling.
fn synth_repo_sam(tag: &str, files: &[(&str, usize)]) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "citation-sam-{}-{}-{}",
        std::process::id(),
        tag,
        files.len()
    ));
    // Start clean, because a previous aborted run leaves the skeleton behind and a stale document in it would
    // silently change what this audit sees.
    std::fs::remove_dir_all(&root).ok();
    for (rel, nlines) in files {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).expect("mkdir");
        let body: String = (1..=*nlines).map(|i| format!("line {i}\n")).collect();
        std::fs::write(&p, body).expect("write");
    }
    root
}

/// Parse one line of prose into clusters. A unit test fixture, so the same call the gate makes is what the
/// parsing tests exercise.
fn cite_sam(text: &str) -> Vec<Citation> {
    parse_clusters(
        text,
        Site { path: PathBuf::from("fixture.md"), line: 1, text: text.to_string() },
    )
}

#[test]
fn parses_single_coordinate_sam() {
    let c = cite_sam("see `runs.rs:102` for the count");
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].file, "runs.rs");
    assert_eq!(c[0].lines(), vec![102]);
    assert_eq!(c[0].coords[0].role, Role::Single);
}

#[test]
fn parses_dash_range_with_both_ends_sam() {
    let c = cite_sam("the aliasing rule (`runs.rs:642-647`).");
    assert_eq!(c[0].lines(), vec![642, 647]);
    assert_eq!(c[0].coords[0].role, Role::Start);
    assert_eq!(c[0].coords[1].role, Role::End);
    assert!(c[0].is_range());
}

/// The forms the retired drift gate parsed as a single coordinate, which is why nine clusters stayed stale
/// through a green run. Each must yield two coordinates here, or the replacement inherits the blind spot.
#[test]
fn parses_backtick_continuations_as_two_coordinates_sam() {
    for text in [
        "(`runs.rs:649`/`:652`)",
        "(`runs.rs:513`, `:516`)",
        "`runs_test.rs:245`-`:249`",
        "(runs.rs:513,:516)",
        "see `arena.rs:100`, `:200` and `:300`",
    ] {
        let c = cite_sam(text);
        let total: usize = c.iter().map(|x| x.lines().len()).sum();
        let expected = if text.contains(":300") { 3 } else { 2 };
        assert_eq!(
            total,
            expected,
            "{text:?} should yield {expected} coordinates, got {:?}",
            c.iter().map(|x| x.lines()).collect::<Vec<_>>()
        );
    }
}

#[test]
fn parses_upstream_names_as_clusters_sam() {
    let c = cite_sam("`fib_runs.hpp:308`-`:315` holds the loop");
    assert_eq!(c[0].file, "fib_runs.hpp");
    assert_eq!(c[0].lines(), vec![308, 315]);
}

#[test]
fn path_qualified_name_yields_basename_sam() {
    let c = cite_sam("see `fibmalloc-core/src/arena.rs:1234`");
    assert_eq!(c[0].file, "arena.rs");
    assert_eq!(c[0].lines(), vec![1234]);
}

#[test]
fn bare_coordinates_without_file_are_not_clusters_sam() {
    // A lone `:NNN` has no file to inherit in a fresh parse; inventing one would fabricate a target.
    let c = cite_sam("sites `:75`, `:412` and `:1014`");
    assert!(c.is_empty(), "got {c:?}");
}

#[test]
fn anchors_exclude_citation_shapes_and_figures_sam() {
    let c = cite_sam("`pub struct Direct` lives at `runs.rs:555`");
    assert!(c[0].anchors.iter().any(|a| a.contains("Direct")), "{:?}", c[0].anchors);
    let n = cite_sam("149,568 bytes at `runs.rs:555`");
    assert!(n[0].anchors.is_empty(), "{:?}", n[0].anchors);
    // The cluster's own coordinate must not satisfy its anchor.
    let q = cite_sam("`runs.rs:555` only");
    assert!(q[0].anchors.is_empty(), "{:?}", q[0].anchors);
}

#[test]
fn coordinate_display_keeps_role_sam() {
    let c = Coord { line: 516, role: Role::Continuation };
    assert_eq!(c.to_string(), ":516 (continuation)");
}

#[test]
fn repo_discovery_fails_closed_sam() {
    // A gate that cannot find the tree must say so rather than pass over zero files.
    let r = Repo::open("/nonexistent-path-sam");
    let (tally, findings) = citation::audit(&r);
    assert_eq!(tally.files_scanned, 0);
    assert!(tally.is_vacuous());
    assert!(findings.is_empty());
}

/// Gate: no citation in this repository points past the end of its target, names a file that does not exist,
/// or writes a range that runs backwards.
///
/// These three classes are unambiguous defects and the assertion is therefore strict. Anchor misses are
/// reported without failing: an anchor is a heuristic about prose, and a gate that cries wolf on well-formed
/// citations teaches everyone to ignore it. The count is printed so a rising trend is still visible.
#[test]
fn gate_citations_in_range_sam() {
    let repo = Repo::discover().expect("repository not found: set FIBMALLOC_REPO");
    let (tally, findings) = citation::audit(&repo);
    assert!(!tally.is_vacuous(), "audit examined nothing: {}", tally.describe());

    let hard: Vec<&citation::Finding> = findings.iter().filter(|f| f.kind.is_hard()).collect();
    let soft: Vec<&citation::Finding> = findings.iter().filter(|f| f.kind.is_soft()).collect();

    eprintln!("citation audit: {}", tally.describe());
    for f in &hard {
        eprintln!("  HARD {f}");
    }
    // Soft findings are listed only on failure of the hard assertion below, to keep this gate's output
    // readable; the counts are always in the summary line.
    if !hard.is_empty() {
        for f in soft.iter().take(20) {
            eprintln!("  soft {f}");
        }
    }
    assert!(
        hard.is_empty(),
        "{} broken citation(s) of {} coordinates in {} clusters ({} soft findings reported separately)",
        hard.len(),
        tally.coords,
        tally.clusters,
        soft.len()
    );
}

/// A fabricated coordinate must still be reported, proving the clean gate result is detection not blindness.
///
/// Every change that made this tool quieter was defensible in isolation: candidate sets for ambiguous names, the
/// maximum rather than minimum line count, the exemption marker. Together they could have produced a checker that
/// passes by finding nothing. Only a planted defect tells those two outcomes apart.
#[test]
fn detects_planted_fabricated_citation_sam() {
    // `target.rs` is 10 lines, so line 99 is impossible in every candidate that name could denote.
    let root = synth_repo_sam(
        "planted",
        &[("docs-sam/planted-sam.md", 3), ("fibmalloc-core/src/target.rs", 10)],
    );
    std::fs::write(
        root.join("docs-sam/planted-sam.md"),
        "see `target.rs:99` for a claim that is not true\nand `target.rs:5-12` for a range past EOF\n",
    )
    .expect("write doc");

    let repo = Repo::open(&root);
    let (tally, findings) = citation::audit(&repo);
    let hard: Vec<_> = findings.iter().filter(|f| f.kind.is_hard()).collect();

    assert!(!tally.is_vacuous(), "synthetic tree produced a vacuous audit: {}", tally.describe());
    assert!(
        !hard.is_empty(),
        "planted out-of-range citations were NOT detected, so the gate is blind: {}",
        tally.describe()
    );
    assert!(
        hard.iter().all(|f| f.kind == citation::Kind::OutOfRange),
        "expected out-of-range findings, got {:?}",
        hard.iter().map(|f| f.head()).collect::<Vec<_>>()
    );
    std::fs::remove_dir_all(&root).ok();
}

/// The exemption marker must suppress exactly the line carrying it, and nothing adjacent.
///
/// Guards both directions. A marker that leaks would silence neighbouring citations, which is how a suppression
/// convention quietly turns into a way to make the finding count go away.
#[test]
fn ignore_marker_scopes_to_one_line_sam() {
    let root = synth_repo_sam(
        "marker",
        &[("docs-sam/mark-sam.md", 3), ("fibmalloc-core/src/target.rs", 10)],
    );
    std::fs::write(
        root.join("docs-sam/mark-sam.md"),
        "exempt line `target.rs:99` <!-- citation-check:ignore -->\nnormal line `target.rs:99`\n",
    )
    .expect("write doc");

    let repo = Repo::open(&root);
    let (tally, findings) = citation::audit(&repo);
    let hard: Vec<_> = findings.iter().filter(|f| f.kind.is_hard()).collect();

    assert_eq!(
        tally.ignored_lines, 1,
        "the marker should exempt exactly one line, got {}",
        tally.ignored_lines
    );
    assert_eq!(
        hard.len(),
        1,
        "only the unmarked citation should remain a finding: {:?}",
        hard.iter().map(|f| f.head()).collect::<Vec<_>>()
    );
    std::fs::remove_dir_all(&root).ok();
}

/// A run that scanned nothing has to be reported as unrun rather than as clean.
#[test]
fn rejects_vacuous_run_sam() {
    let empty = std::env::temp_dir().join(format!("citation-empty-sam-{}", std::process::id()));
    std::fs::create_dir_all(&empty).expect("mkdir");
    let repo = Repo::open(&empty);
    let (tally, _) = citation::audit(&repo);
    assert!(
        citation::vacuous_reason(&tally).is_some(),
        "an audit of an empty tree was not flagged vacuous: {}",
        tally.describe()
    );
    std::fs::remove_dir_all(&empty).ok();
}

/// Citations broken by the edits currently in the working tree, with corrected coordinates.
///
/// Scope matters here, and it is deliberately narrower than the structural gate above. Comparing the working
/// tree against HEAD is trivially zero on a clean checkout, so this is not a CI signal; it is a pre-commit
/// guard, and that is precisely where the old process hurt. Coordinate repair was hand arithmetic before this
/// engine existed, and the arithmetic was wrong often enough that commits had to be written scoping claims back
/// to what was actually measured.
///
/// Measured value: this gate caught the seven Cargo.toml citations my own dev-dependencies insertion shifted by
/// seven lines, before any of them could be committed stale, and `relocate` returned the exact new coordinates.
#[test]
fn gate_drift_against_head_sam() {
    let repo = Repo::discover().expect("repository not found: set FIBMALLOC_REPO");
    let (tally, findings) = citation::drift(&repo, "HEAD");
    assert!(!tally.is_vacuous(), "drift audit examined nothing: {}", tally.describe());

    let drift: Vec<_> = findings.iter().filter(|f| f.kind == citation::Kind::Drift).collect();
    for f in &drift {
        eprintln!("  DRIFT {f}");
    }
    assert!(
        drift.is_empty(),
        "{} cited line(s) changed in the working tree relative to HEAD; either the citation is stale and needs \
         the coordinate above, or the edit is intentional and the citing text should be re-read rather than \
         renumbered (baseline HEAD, {} coordinates compared)",
        drift.len(),
        tally.compared
    );
}

/// How much coordinate rot sits between HEAD and an older revision, for a human to read, never a failure.
///
/// Kept `#[ignore]` on purpose. The number grows with legitimate work, so asserting on it would either force a
/// repair of every historical citation before anything else could land, or train people to skip the gate.
/// Select it explicitly when surveying:
///
/// ```text
/// mitts test -p fibmalloc-core --test citation_gate_sam -- survey_drift --ignored --nocapture
/// ```
#[test]
#[ignore = "survey: reports historical drift volume, never a pass/fail"]
fn survey_drift_sam() {
    let repo = Repo::discover().expect("repo");
    for base in ["HEAD", "HEAD~5", "HEAD~10", "HEAD~20"] {
        let (t, f) = citation::drift(&repo, base);
        let n = f.iter().filter(|x| x.kind == citation::Kind::Drift).count();
        eprintln!("drift vs {base}: drift={n} | {}", t.describe());
        for x in f.iter().filter(|x| x.kind == citation::Kind::Drift).take(10) {
            eprintln!("   {x}");
        }
    }
}
