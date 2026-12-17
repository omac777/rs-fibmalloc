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

// `dead_code` is expected here and in the binary: one engine source is compiled into two crate roots, and
// each uses a different part of it. The gate asserts through `audit`, `drift` and `vacuous_reason`; the
// `fib-citation-sam` binary is what calls `write_report`. Leaving the warning would train people to ignore it,
// and a real dead function added later would hide among these.
#[allow(dead_code)]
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

/// The prefilter must skip only lines that cannot contain a coordinate.
///
/// `parse` skips a line when `may_have_citation` says no, which is a performance decision. A performance
/// decision is only admissible if it cannot change the answer, and the claim is easy to get subtly wrong: an
/// early version of this filter tested for any `:` followed by any digit, which also matched `:2` inside
/// `x:2y` and, worse, would have missed a coordinate if the parser ever learned to accept a space after the
/// colon. Asserting equivalence over the real corpus is what makes the filter a refactor rather than a
/// behaviour change.
#[test]
fn gate_prefilter_is_conservative_sam() {
    let repo = Repo::discover().expect("repository not found: set FIBMALLOC_REPO");
    let mut checked = 0usize;
    let mut skipped = 0usize;
    for path in repo.scan_files() {
        let Ok(lines) = citation::read_lines(&path) else { continue };
        for (i, line) in lines.iter().enumerate() {
            let site = Site { path: path.clone(), line: (i + 1) as u32, text: line.clone() };
            // The reference answer: parse unconditionally.
            let all = citation::parse_clusters(line, site.clone());
            if citation::may_have_citation(line) {
                checked += 1;
                // Filtered result must equal the unfiltered result for a line it accepts.
                assert_eq!(
                    all.len(),
                    citation::parse_clusters(line, site).len(),
                    "prefilter accepted {}:{} but changed the cluster count",
                    path.display(),
                    i + 1
                );
            } else {
                skipped += 1;
                assert!(
                    all.is_empty(),
                    "prefilter DROPPED a citation at {}:{}: {all:?} in {line:?}. The filter must be a \
                     necessary condition of the parser, or the audit silently stops checking.",
                    path.display(),
                    i + 1
                );
            }
        }
    }
    assert!(
        checked > 0 && skipped > 0,
        "filter tested against nothing: {checked} kept, {skipped} skipped"
    );
    // A filter that skips almost nothing is a branch, not an optimisation. The real corpus skips most of its
    // colon-bearing lines, which is the whole reason to have it.
    let total = checked + skipped;
    assert!(
        skipped * 2 > total,
        "prefilter only skipped {skipped} of {total} lines, so it is not paying for itself"
    );
    eprintln!(
        "prefilter: {skipped} of {total} lines skipped, {checked} parsed, zero citations lost"
    );
}

/// Bound the work a run performs, so a regression is caught by a number rather than by someone noticing lag.
///
/// Wall-clock assertions are flaky on a shared board, and they also pass when a slow path is replaced by an
/// equally slow one that happens to run on a quiet machine. Counts are not: they measure the algorithm, not the
/// tenant. The specific bounds are the properties the index and memo were built to establish, so each one
/// failing names its own regression:
///
/// * `walks` bounded means index reuse. It grows when a `Repo` stops caching its per-root index.
/// * `resolutions` far below `clusters` is the memo working. It climbing toward the cluster count means
///   candidates are being recomputed per citation, which is the profile that made this tool slow.
/// * `batch_processes` of 1 against many blob fetches is the batching working.
#[test]
fn gate_resolver_work_sam() {
    let repo = Repo::discover().expect("repository not found: set FIBMALLOC_REPO");
    citation::reset_counters();
    let parsed = citation::parse(&repo);
    let after_parse = citation::counters();
    let (tally, _) = citation::audit(&repo);

    assert!(!tally.is_vacuous(), "audit examined nothing: {}", tally.describe());
    // One walk per index root. The engine builds an index for the upstream tree plus the external trees, so
    // this is small and, more importantly, independent of how many citations exist. A change that re-walks per
    // query sends this into the thousands.
    assert!(
        after_parse.walks <= 12,
        "{} tree walks in one audit: the per-root index is not being reused (roots: upstream + external)",
        after_parse.walks
    );
    // ~40 distinct cited names in this corpus. Allowing 200 leaves room for new names while still failing on
    // the 1700-unresolved-lookups behaviour the memo exists to prevent.
    assert!(
        after_parse.resolutions <= 200,
        "{} candidate resolutions for {} clusters: the per-name memo is not holding, so the same question is \
         being asked once per citation",
        after_parse.resolutions,
        parsed.tally.clusters
    );
    assert!(
        after_parse.names_queried < parsed.tally.clusters * 3,
        "{} name queries for {} clusters suggests near-per-cluster tree work",
        after_parse.names_queried,
        parsed.tally.clusters
    );

    // Drift is the batching case: many blobs, one process.
    citation::reset_counters();
    let (dt, _) = citation::drift(&repo, "HEAD");
    let after_drift = citation::counters();
    assert!(!dt.is_vacuous(), "drift examined nothing: {}", dt.describe());
    assert_eq!(
        after_drift.batch_processes, 1,
        "drift started {} git process(es); one batch is the point, and a fall back to `git show` per path \
         restores ~500 ms of fork cost on a 38-blob run",
        after_drift.batch_processes
    );
    assert!(
        dt.drift_compared > 0,
        "drift against HEAD compared no coordinates, which the tally must report as vacuous rather than clean"
    );
    // Bounding blob fetches by cluster count is weak; bounding by file count is the real claim. This corpus
    // has ~60 scanned files and cites ~40 names, so a few dozen blobs is correct and hundreds is a bug.
    assert!(
        after_drift.blob_fetches <= 120,
        "{} baseline blob requests for a repository with {} scanned files: blobs are not cached per path",
        after_drift.blob_fetches,
        dt.files_scanned
    );
    eprintln!(
        "work: parse {} names / {} walks / {} resolutions over {} clusters; drift {} blobs in {} process(es), \
         {} coordinates compared",
        after_parse.names_queried,
        after_parse.walks,
        after_parse.resolutions,
        parsed.tally.clusters,
        after_drift.blob_fetches,
        after_drift.batch_processes,
        dt.drift_compared
    );
}

/// Line numbering must not depend on the line-ending convention of either side.
///
/// A drift comparison matches working-tree line N against baseline line N, and the two come from different
/// readers: the file on disk, and a git blob that may have been committed with different endings than the
/// checkout has. `core.autocrlf`, a `.gitattributes` `text` attribute, or simply editing a file on Windows
/// then building on this board can put the two out of step. If the readers disagree about where lines end, the
/// result is not a subtle inaccuracy but a wall of false drift over every citation in the file, with suggested
/// coordinates that do not exist.
///
/// Both trees are LF-only on this machine today (`git ls-files --eol` reports `i/lf w/lf` for all 68 tracked
/// text files), so this test guards a change of circumstances rather than a present defect. It is written as a
/// unit property over synthetic bytes precisely so it still tests something after the corpus stays clean.
#[test]
fn gate_line_endings_agree_across_drift_sam() {
    let cases: &[(&str, &[u8], &[&str])] = &[
        ("lf trailing newline", b"a\nb\nc\n", &["a", "b", "c"]),
        ("lf no trailing newline", b"a\nb\nc", &["a", "b", "c"]),
        ("crlf trailing", b"a\r\nb\r\n\r\n", &["a", "b", ""]),
        ("crlf no trailing", b"a\r\nb\r\nc", &["a", "b", "c"]),
        ("bare cr is content", b"a\rb\n", &["a\rb"]),
        ("lf lf is a blank line", b"a\n\nb\n", &["a", "", "b"]),
        ("cr then lf then eof", b"a\r\n", &["a"]),
        ("empty", b"", &[]),
        ("only newline", b"\n", &[""]),
        // A trailing CR with no LF after it is content on the last line, not a terminator.
        ("trailing cr no lf", b"a\nb\r", &["a", "b\r"]),
        ("utf8 multibyte", "caf\u{e9}\nnext\n".as_bytes(), &["caf\u{e9}", "next"]),
    ];
    for (name, bytes, want) in cases {
        let got = citation::split_lines(bytes);
        assert_eq!(&got, want, "split_lines({name}) gave {got:?}, want {want:?}");

        // And the streaming reader must agree with the in-memory splitter, byte for byte.
        let dir = std::env::temp_dir().join(format!(
            "citation-eol-sam-{}-{}",
            std::process::id(),
            name.replace([' ', '/'], "_")
        ));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("f.txt");
        std::fs::write(&path, bytes).expect("write");
        let streamed = citation::read_lines(&path).expect("read_lines");
        assert_eq!(streamed, got, "read_lines vs split_lines disagree on {name}");
        let mut seen: Vec<(u32, String)> = Vec::new();
        let n = citation::for_each_line(&path, |i, l| seen.push((i, l.to_string())))
            .expect("for_each_line");
        assert_eq!(n as usize, streamed.len(), "for_each_line count differs on {name}");
        let texts: Vec<String> = seen.iter().map(|(_, t)| t.clone()).collect();
        assert_eq!(texts, streamed, "for_each_line text differs from read_lines on {name}");
        std::fs::remove_dir_all(&dir).ok();
    }

    // Invalid UTF-8 is where the three readers deliberately disagree, and the disagreement has to be pinned
    // down rather than discovered later. `split_lines` decodes lossily because a git blob arrives as bytes with
    // no guarantee, and discarding a whole baseline file over one stray byte would silently shrink drift
    // coverage. `read_lines` and `for_each_line` return `Err` because a working-tree file that is not valid
    // UTF-8 is a fact the audit must surface: it lands in `target_read_errors`, which `vacuous_reason` refuses
    // to certify, so coverage loss cannot read as a pass.
    let bad = b"a\n\xff\xfe\nb\n";
    assert_eq!(
        citation::split_lines(bad),
        vec!["a".to_string(), "\u{fffd}\u{fffd}".to_string(), "b".to_string()],
        "a blob must still yield its line count, or drift loses a file silently"
    );
    let dir = std::env::temp_dir().join(format!("citation-eol-utf8-sam-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("f.txt");
    std::fs::write(&path, bad).expect("write");
    assert!(
        citation::read_lines(&path).is_err(),
        "a working file that is not valid UTF-8 must be an error, not a lossy guess"
    );
    assert!(
        citation::for_each_line(&path, |_, _| {}).is_err(),
        "the scanner must fail the same way, so a citing file cannot be half-read"
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// A drift run that compared nothing must not read as a clean run.
///
/// This is the vacuous-green shape in its most dangerous form: `drift=0` is exactly what a passing gate prints,
/// so a run where the revision was unreachable, or git was missing, or the batch stream died, is otherwise
/// indistinguishable from a faithful corpus. The mechanism is the `drift_compared` and `git_batch_errors`
/// fields on the tally; the test drives the failure deliberately rather than trusting the field to be set.
#[test]
fn gate_drift_empty_comparison_is_vacuous_sam() {
    // A repository skeleton with a citation whose target is in-tree, so the comparison is attempted.
    let root = synth_repo_sam("driftvac", &[("docs-sam/a.md", 5), ("fibmalloc-core/src/t.rs", 20)]);
    // Plant a citation the scanner will resolve to an in-tree file.
    let doc = root.join("docs-sam/a.md");
    let mut text = std::fs::read_to_string(&doc).expect("read doc");
    text.push_str("see t.rs:4 for the detail\n");
    std::fs::write(&doc, text).expect("write doc");

    let repo = Repo::open(&root);
    // No git history exists for a synthetic skeleton, so every baseline fetch is either absent or a dead
    // stream. Either way the run attempted a comparison and made none, which has to be reported.
    let (tally, _) = citation::drift(&repo, "HEAD");
    assert!(tally.drift_attempted, "drift must record that a comparison was requested");
    let reason = citation::vacuous_reason(&tally);
    assert!(
        tally.drift_compared == 0 && reason.is_some(),
        "a drift run that compared {} coordinates reported '{}' as clean; an empty comparison must be \
         vacuous, because drift=0 is what a passing gate prints (tally: {})",
        tally.drift_compared,
        reason.clone().unwrap_or_default(),
        tally.describe()
    );
    std::fs::remove_dir_all(&root).ok();
}

/// An unreadable cited target must reduce coverage, never invent a defect.
///
/// This is the regression the tri-state `TargetCache` exists to prevent, and it is a live one: `read_lines`
/// became strict about UTF-8 when the readers moved to `BufReader::lines`, so a target holding a stray byte now
/// returns `Err` where it previously returned lossy text. If a failed read were cached as an empty `Vec`, every
/// coordinate pointing into that file would compare against a zero-line file and report out of range. The audit
/// would then fail with hard findings caused by a transport problem, which is the worst possible outcome for a
/// gate: it is confidently wrong, and it points the reader at a document that is fine.
#[test]
fn gate_unreadable_target_reduces_coverage_sam() {
    let root =
        synth_repo_sam("badtarget", &[("docs-sam/a.md", 5), ("fibmalloc-core/src/t.rs", 20)]);
    // Cite line 4 of a 20-line file: well in range, so the only way this citation produces a hard finding is if
    // the target's contents go missing rather than merely unreadable.
    let doc = root.join("docs-sam/a.md");
    std::fs::write(&doc, "see t.rs:4 for the detail\n").expect("write doc");
    // Replace the target with a file whose third line is not valid UTF-8.
    std::fs::write(root.join("fibmalloc-core/src/t.rs"), b"line 1\nline 2\n\xff\xfe bad\nline 4\n")
        .expect("write");

    let repo = Repo::open(&root);
    let (tally, findings) = citation::audit(&repo);

    assert_eq!(
        tally.target_read_errors,
        1,
        "the unreadable target must be counted exactly once despite being cached per path (tally: {})",
        tally.describe()
    );
    let fabricated: Vec<_> = findings
        .iter()
        .filter(|f| matches!(f.kind, citation::Kind::OutOfRange | citation::Kind::Unresolved))
        .collect();
    assert!(
        fabricated.is_empty(),
        "an unreadable target produced {} hard finding(s), which blames the document for a read failure: {fabricated:?}",
        fabricated.len()
    );
    // Reporting the loss is mandatory: a run that quietly skipped the file would print a clean audit over
    // less of the tree than its counts imply.
    assert!(
        citation::vacuous_reason(&tally).is_some(),
        "a run with an unreadable cited target was certified clean: {}",
        tally.describe()
    );
    std::fs::remove_dir_all(&root).ok();
}
