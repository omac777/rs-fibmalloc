//! Command-line citation audit: `fib-citation-sam [options]`.
//!
//! Same engine the gates run, reached from a shell. The gate test and this binary include the identical
//! `src/tools/citation.rs` by path, so the two cannot drift apart about what a citation is or which findings
//! count as failures. That property is the reason the tool is a separate module rather than a second copy: the
//! retired shell gates existed in several divergent variants whose verdicts disagreed, which is how a stale
//! coordinate cluster survived a run that reported the tree clean.
//!
//! # Why a binary rather than only a test
//!
//! A gate test asserts, and an assertion is the right shape for CI. Repairing citations needs different output:
//! which file, which line, what it used to hold, and where it went. `--drift` prints exactly that for a chosen
//! baseline, so coordinate repair stops being hand arithmetic. The earlier repair pass in this repository did
//! that arithmetic and got it wrong often enough that follow-up commits had to narrow the resulting claims.
//!
//! # Exit codes
//!
//! `0` clean, `1` hard findings, `2` the audit did not run (repository not found, or a run that examined
//! nothing). Conflating "checked and clean" with "did not check" is the defect that made the previous gate
//! untrustworthy, and a command-line tool can hide it more easily than a test can, so it is stated here and
//! enforced by `vacuous_reason`.

// The engine is shared by path with the gate test, so each crate root compiles the whole module and uses a
// different subset of it: this one calls `write_report` and `Repo::upstream`, the test calls `is_vacuous` and
// `Citation::lines`. Marking the boundary rather than individual items is deliberate. Item-level allows would
// hide genuine dead code as the module grows, whereas this says the narrower true thing: within any one
// includer, some of a shared engine is unused by design.
#[allow(dead_code)]
#[path = "citation.rs"]
mod citation;

use citation::{Kind, Repo};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "\
fib-citation-sam - audit this repository's citations against its sources

  (no options)        structural audit: resolvable, in range, ranges not reversed
  --drift REV         also report cited lines whose content changed since REV, with new coordinates
  --baseline REV      baseline for --drift when it would otherwise default to HEAD
  --show NAME         how a bare citation name resolves: every file it could denote
  --report PATH       write findings to PATH (buffered, flushed before exit)
  --json              machine-readable summary instead of prose
  -h, --help          this text

exit: 0 clean, 1 hard findings, 2 audit did not run
";

/// Parsed options. Kept a plain struct rather than a dependency: eight flags do not warrant clap, and a
/// tooling binary that pulls a large derive tree slows the very gate it is meant to keep fast.
struct Ops {
    drift: Option<String>,
    show: Option<String>,
    report: Option<PathBuf>,
    json: bool,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let ops = match parse(&args) {
        Ok(Some(o)) => o,
        Ok(None) => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("fib-citation-sam: {e}\n\n{USAGE}");
            return ExitCode::from(2);
        }
    };

    let Some(repo) = Repo::discover() else {
        eprintln!(
            "fib-citation-sam: repository not found from the working directory; \
             set FIBMALLOC_REPO to the rs-fibmalloc checkout"
        );
        return ExitCode::from(2);
    };

    if let Some(name) = &ops.show {
        return show(&repo, name);
    }

    // Drift subsumes the structural audit, since `drift` calls `audit` and adds content comparison. Running
    // both would read and parse the whole tree twice for no extra information.
    //
    // Counters are reset here so the numbers printed below describe this run and nothing else. In the CLI that
    // is already true because the process does exactly one audit, but relying on that is how a counter starts
    // silently reporting a cumulative total when someone later adds a second pass.
    citation::reset_counters();
    let (tally, findings) = match &ops.drift {
        Some(base) => citation::drift(&repo, base),
        None => citation::audit(&repo),
    };
    let work = citation::counters();

    if ops.json {
        println!("{}", json_summary(&repo, &tally, &findings, ops.drift.as_deref(), &work));
    } else {
        report(&repo, &tally, &findings, ops.drift.is_some(), &work);
    }

    if let Some(p) = &ops.report {
        match citation::write_report(p, &findings, &tally.describe()) {
            Ok(n) => eprintln!("report: {n} finding(s) -> {}", p.display()),
            Err(e) => {
                eprintln!("fib-citation-sam: could not write report to {}: {e}", p.display());
                return ExitCode::from(2);
            }
        }
    }

    // A run that examined nothing is reported as unrun rather than as clean, and with a distinct exit code so a
    // caller cannot mistake the two. This is the failure the retired gate exhibited three times in an hour.
    if let Some(why) = citation::vacuous_reason(&tally) {
        eprintln!("fib-citation-sam: audit did not run: {why}");
        return ExitCode::from(2);
    }

    let hard = findings.iter().filter(|f| f.kind.is_hard()).count();
    if hard == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

/// `Some` means run, `None` means the user asked for help. An unknown flag is an error rather than a silent
/// ignore, because a typo that quietly drops `--drift` produces a green audit that skipped the check.
fn parse(args: &[String]) -> Result<Option<Ops>, String> {
    let mut ops = Ops { drift: None, show: None, report: None, json: false };
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let mut take = |what: &str| -> Result<String, String> {
            let v = args.get(i + 1).cloned().ok_or_else(|| format!("{what} needs a value"))?;
            i += 1;
            Ok(v)
        };
        match a {
            "-h" | "--help" => return Ok(None),
            "--drift" => ops.drift = Some(take("--drift")?),
            "--baseline" => ops.drift = Some(take("--baseline")?),
            "--show" => ops.show = Some(take("--show")?),
            "--report" => ops.report = Some(PathBuf::from(take("--report")?)),
            "--json" => ops.json = true,
            other => return Err(format!("unknown option {other}")),
        }
        i += 1;
    }
    Ok(Some(ops))
}

fn report(
    repo: &Repo,
    t: &citation::Tally,
    findings: &[citation::Finding],
    drift: bool,
    work: &citation::Work,
) {
    println!("repo: {}", repo.root().display());
    match repo.upstream() {
        Some(u) => println!("upstream: {}", u.display()),
        // Said out loud, because citations to C++ headers are range-checked against upstream. When it is
        // missing those become unvendored rather than failing, and a summary that hid that would overstate
        // what was verified.
        None => println!("upstream: NOT FOUND (C++ citations cannot be range-checked)"),
    }
    println!("external roots: {}", repo.external_roots().len());
    println!("summary: {}", t.describe());
    // Hard findings first and in full, soft ones counted with a sample. The engine's own contract is that soft
    // kinds are heuristic and must not decide a verdict, so printing all 512 anchor misses would bury the few
    // lines that actually need fixing.
    let mut last_file = String::new();
    for f in findings.iter().filter(|f| f.kind.is_hard()) {
        let file = f.citation.site.path.display().to_string();
        if file != last_file {
            println!("\n{file}");
            last_file = file;
        }
        println!("  {}: {f}", f.citation.site.line);
    }
    let soft: Vec<_> = findings.iter().filter(|f| f.kind.is_soft()).collect();
    for f in soft.iter().take(5) {
        println!("  soft {f}");
    }
    let hard = findings.len() - soft.len();
    println!("\nhard={hard} soft={} ({} shown)", soft.len(), soft.len().min(5));
    if drift {
        // State the coverage, not just the verdict. `drift=0` is also what an unrun comparison prints, so a
        // line that only says "no drift" is the vacuous-green failure this tool exists to prevent, rendered as
        // reassurance. Naming the compared count makes an empty run visibly empty, and naming the batch process
        // count makes a run that silently fell back to one `git show` per path visible too, which no
        // wall-clock number on a corpus this small would reveal.
        println!(
            "drift: {} coordinate(s) compared against the baseline, {} changed, {} baseline blob(s) over {} \
             git batch process(es), {} batch failure(s)",
            t.drift_compared, t.drift, work.blob_fetches, work.batch_processes, t.git_batch_errors
        );
        if t.drift_compared > 0 && t.drift == 0 {
            println!("  no cited line content changed since the baseline");
        }
    }
    // Resolution work is printed on every run, not only drift runs, because "the gate got slower" is the most
    // common thing a maintainer needs to diagnose and it is answered by these counts rather than by timing.
    println!(
        "work: {} tree walk(s), {} candidate resolution(s), {} name query(s)",
        work.walks, work.resolutions, work.names_queried
    );
}

/// Resolve a bare citation name the way the gate does, and print every file it could mean.
///
/// The point is to make ambiguity visible: `README.md` legitimately denotes our README and upstream's, and
/// knowing which candidate the range check used is the difference between a fix and a guess.
fn show(repo: &Repo, name: &str) -> ExitCode {
    let cite = citation::Citation {
        file: name.rsplit('/').next().unwrap_or(name).to_string(),
        qualified: name.to_string(),
        coords: vec![citation::Coord { line: 1, role: citation::Role::Single }],
        site: citation::Site { path: repo.root().to_path_buf(), line: 0, text: String::new() },
        anchors: Vec::new(),
    };
    let cands = repo.candidates(&cite);
    if cands.is_empty() {
        println!("{name}: no candidate file");
        return ExitCode::FAILURE;
    }
    for p in &cands {
        let n = citation::read_lines(p).map(|v| v.len()).unwrap_or(usize::MAX);
        println!("{} ({} lines)", p.display(), n);
    }
    println!("{} candidate(s), ambiguous: {}", cands.len(), cands.len() > 1);
    ExitCode::SUCCESS
}

fn json_summary(
    repo: &Repo,
    t: &citation::Tally,
    findings: &[citation::Finding],
    baseline: Option<&str>,
    work: &citation::Work,
) -> String {
    let esc = |s: &str| -> String {
        let mut e = String::with_capacity(s.len());
        for c in s.chars() {
            match c {
                '\\' => e.push_str("\\\\"),
                '"' => e.push_str("\\\""),
                '\n' => e.push_str("\\n"),
                '\r' => e.push_str("\\r"),
                '\t' => e.push_str("\\t"),
                // Anchors are copied verbatim from source, so they carry tabs and, on CRLF files, carriage
                // returns. A raw control byte inside a JSON string is invalid, and the failure is silent: the
                // consumer just cannot parse the document. Escaping everything below 0x20 keeps `--json` usable
                // regardless of what a cited line happens to contain.
                c if (c as u32) < 0x20 => e.push_str(&format!("\\u{:04x}", c as u32)),
                c => e.push(c),
            }
        }
        e
    };
    let mut out = String::new();
    out.push_str(&format!(
        "{{\"root\":\"{}\",\"upstream\":{},\"drift_baseline\":{},\"tally\":{{",
        esc(&repo.root().display().to_string()),
        match repo.upstream() {
            Some(u) => format!("\"{}\"", esc(&u.display().to_string())),
            None => "null".to_string(),
        },
        match baseline {
            Some(b) => format!("\"{}\"", esc(b)),
            None => "null".to_string(),
        },
    ));
    // Built from the engine's own field list rather than a second literal one, so `describe()` and `--json`
    // always report the same set of counters under the same names.
    let tally: Vec<String> =
        t.fields().iter().map(|(name, value)| format!("\"{name}\":{value}")).collect();
    out.push_str(&tally.join(","));
    out.push_str("},");
    // Work counters are emitted alongside the tally rather than folded into it, because they describe the cost
    // of the run instead of its verdict. A CI gate can assert on resolutions-per-cluster or blobs-per-process
    // without those numbers being confused with finding counts, and the separation keeps `Tally::fields` the
    // single list a human reads to understand what was checked.
    out.push_str(&format!(
        "\"work\":{{\"names_queried\":{},\"walks\":{},\"blob_fetches\":{},\"resolutions\":{},\
         \"batch_processes\":{}}},",
        work.names_queried, work.walks, work.blob_fetches, work.resolutions, work.batch_processes
    ));
    out.push_str("\"hard\":[");
    for (i, f) in findings.iter().filter(|f| f.kind.is_hard()).enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&format!(
            "{{\"kind\":\"{}\",\"file\":\"{}\",\"line\":{},\"site\":\"{}:{}\",\"detail\":\"{}\",\"suggests\":[{}]}}",
            kind_name(f.kind),
            esc(&f.citation.file),
            f.coord.line,
            esc(&f.citation.site.path.display().to_string()),
            f.citation.site.line,
            esc(&f.detail),
            f.suggests
                .iter()
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join(",")
        ));
    }
    out.push_str("]}");
    out
}

fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::OutOfRange => "out_of_range",
        Kind::Unresolved => "unresolved",
        Kind::Unvendored => "unvendored",
        Kind::AnchorMiss => "anchor_miss",
        Kind::ReversedRange => "reversed_range",
        Kind::Drift => "drift",
        Kind::External => "external",
    }
}
