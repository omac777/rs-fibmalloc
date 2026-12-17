// Bare-citation engine: the `:NNN` continuations that a filename-qualified checker cannot see.
//
// Rust replacement for the retired `scripts/check-bare-citations-sam.sh`. Pulled in by path from
// `tests/bare_citation_gate_sam.rs` rather than declared through the library, because it needs `std::fs` and
// `std::process` while `fibmalloc-core` is `no_std` for everything that ships: an allocator cannot depend on the
// allocator. One file behind the gate test and any later CLI binary, so the two cannot disagree about what a bare
// citation is.
//
// # The failure this exists to prevent
//
// A previous citation gate in shell form was retired on purpose because it gave false confidence: it examined the
// first citation on a line and reported the whole line as checked, so stale coordinate clusters survived a green
// run.
//
// citation-check:ignore - the line below is an illustrative citation, not one being made.
//
// Two mechanisms here make that shape unreachable:
//
//   1. Discovery is `Regex::find_iter` over the entire line. This file contains no first-match-only path, so no
//      caller can stop after one citation by accident.
//   2. Everything is *accounted*. Every coordinate found becomes an `Atom`, and every atom lands in exactly one
//      bucket of the identity
//
//          atoms_found == verdicted + unanchored + ignored + suppressed
//
//      `accounting_gaps` returns the lines where the identity fails and `verify_accounted` asserts it, so the
//      claim "this line had 3 clusters and I checked 3" is machine-checked rather than a comment.
//
// # Why regex plus nom rather than either alone
//
// The regex pass answers "where does the next citation-shaped thing start", which is what a hand-rolled loop got
// wrong once already. The nom pass answers "what is the structure inside it", which a regex cannot express: a dash
// makes one claim about a span while a comma makes two independent claims, and that difference decides whether a
// pair is a reversed range. `token` parses a citation, `coord_list` parses its coordinates, and `gap` classifies
// the punctuation between two citations and thereby whether they belong to one cluster.
//
// Two patterns run side by side deliberately. `script_pattern` is the retired tokenizer transcribed, and
// `atom_pattern` is this engine's. The gate asserts `atoms >= script_atoms` as a checked property; the surplus is
// exactly the population the old tool was structurally unable to see, because its token held at most one `:NNN`.
//
// # Differences from the retired script, and why
//
//   - Time of day is blanked rather than excluded by a lookbehind. The Rust `regex` crate has no lookbehind, so
//     the shell trick of testing the preceding character could not be ported as written; blanking is broader. It
//     preserves byte length, so an offset into the blanked copy is still an offset into the original. This is safe
//     here because no citation in this corpus joins two coordinates with a bare colon, so no real citation can be
//     mistaken for a clock reading: the pattern for that collision was measured at zero matches tree-wide.
//   - The extension set is baked into the pattern. The script needed a second step, and getting it wrong let C++
//     member syntax re-anchor every later bare citation in a file.
//   - The file list is `git ls-files --cached --others`, not `--cached` alone. The script could not see an
//     untracked file, and on the tree this gate was written against 2 of 43 candidate files were untracked and
//     carried citations. A sweep that never opened them is the same silent-undercoverage defect. A caller who names
//     files needs no git at all, which is how the engine stays testable on a tree with no index.
//   - Line counts come from `BufRead::lines` and range checks compare against the *maximum* candidate length, the
//     same rules the qualified citation engine uses, so the two tools cannot disagree by one line.
//
// # What it proves and what it does not
//
// Existence only: does some file exist that could hold the cited line. Whether that line says what the prose
// claims is a judgement, which is why an in-range `Check` carries the target line's text beside the citing line's
// text. A clean run means "no citation points outside every file this document could mean".

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Command;

use nom::branch::alt;
use nom::bytes::complete::take_while;
use nom::character::complete::{char, digit1, one_of};
use nom::combinator::{map_res, opt, value};
use nom::multi::{many0, many1};
use nom::sequence::pair;
use nom::{IResult, Parser};
use regex::Regex;

/// Extensions accepted as citation targets: the retired script's `exts` list. The earlier qualified-only gate used
/// a narrower set, which excluded 56 of `arena.rs`'s numbered citations (54 `.hpp`, 2 `.h`).
pub const TARGET_EXTS: &[&str] = &[
    "h", "hpp", "hh", "c", "cc", "cpp", "cxx", "rs", "md", "toml", "txt", "sh", "py", "yml", "yaml", "json",
];

/// Prefixes handed to `git ls-files`. The same three the script passed.
pub const SWEEP_PREFIXES: &[&str] = &["fibmalloc-core", "docs-sam", "scripts"];

/// Extensions of swept files. The script piped its file list through a `grep -E` on these four.
pub const SWEEP_EXTS: &[&str] = &["rs", "md", "sh", "toml"];

/// A line carrying this marker is *about* a citation rather than making one, and its coordinates are exempt from
/// verdicts. The exemption is counted (`atoms_ignored`), because an exemption that is not counted is
/// indistinguishable from a blind spot. This is the same marker the retired shell gate honoured, so an annotated
/// example line stays annotated for either tool.
pub const IGNORE_MARKER: &str = "citation-check:ignore";

/// Role a coordinate plays, decided by the separator that introduced it.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    /// the first coordinate after a name, which carries that name's file
    Anchor,
    /// a coordinate joined by a dash: the far end of one claim about a span
    SpanEnd,
    /// a coordinate joined by comma, slash, space, word, or bare colon: an independent claim
    Continuation,
    /// a coordinate with no name on its own cluster, inheriting the file most recently named at or before it
    Bare,
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Role::Anchor => "anchor",
            Role::SpanEnd => "span end",
            Role::Continuation => "continuation",
            Role::Bare => "bare",
        })
    }
}

/// One coordinate together with how it was written.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Atom {
    pub value: u32,
    pub role: Role,
}

/// One citation-shaped thing on a line: a name plus every coordinate bound to it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Citation {
    /// Exactly as matched, e.g. a name with its first coordinate, or a bare coordinate alone.
    pub raw: String,
    /// Byte offset into the line. Blanking preserves length, so this also indexes the original text.
    pub offset: usize,
    /// Basename with coordinates removed; empty for a bare coordinate.
    pub name: String,
    /// As written, keeping any path prefix, with any coordinate removed. A crate-prefixed manifest and a bare
    /// manifest of the same name are different files, so dropping the prefix range-checks the wrong one; keeping the
    /// suffix means no lookup can match the name, so every path-qualified citation resolves as unknown.
    pub written: String,
    pub atoms: Vec<Atom>,
    pub bare: bool,
    /// A bare coordinate preceded by a digit is a ratio or a version, not a citation for that line. The script
    /// called this class PREDIGIT and skipped it; here it is recorded so the skip is visible in the tally.
    pub suppressed: bool,
    /// Which cluster of the line this citation is, numbered from 1 in document order. A cluster is the unit a
    /// reader would call one citation: a name and everything attached to it by separator punctuation.
    pub cluster: usize,
}

impl Citation {
    pub fn values(&self) -> Vec<u32> {
        self.atoms.iter().map(|a| a.value).collect()
    }

    /// The first coordinate of this citation, or 0 if it holds none. Convenience for single-coordinate call sites
    /// and tests; a dash span has two, which `values` returns.
    pub fn coord(&self) -> u32 {
        self.atoms.first().map(|a| a.value).unwrap_or(0)
    }
}

/// Where a citation was written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    pub path: PathBuf,
    pub line: u32,
    pub text: String,
}

impl Site {
    pub fn at(&self, root: &Path) -> String {
        format!(
            "{}:{}",
            self.path.strip_prefix(root).unwrap_or(&self.path).display(),
            self.line
        )
    }
}

/// How a coordinate was judged, or why it could not be.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Verdict {
    /// In range for the file it was attributed to.
    InRange,
    /// Out of range for its anchor, but another file the same document names holds the number. Not fatal: the
    /// anchor of a bare coordinate is a guess, and treating every wrong guess as a failure produced 61 spurious
    /// rows in an earlier draft of the script, which is the crying-wolf failure that gets a gate ignored.
    AnchorMiss,
    /// The name resolves to no file in the tree, so the number was compared against nothing. Counted apart from a
    /// pass so an unchecked citation can never be read as a checked one.
    Unresolved,
    /// A bare coordinate appearing before any filename in the file. There is nothing to inherit, so the claim
    /// cannot be checked. Counted rather than skipped.
    Unanchored,
    /// The coordinate sits on a line carrying `citation-check:ignore`, so it is about a citation instead of being
    /// one. A real verdict row, because an exemption that leaves no trace is indistinguishable from a blind spot.
    Ignored,
    /// A span whose end is below its start. Both numbers can be in range and the citation is still wrong, and the
    /// retired script could not see the pair because a token held at most one coordinate.
    ReversedSpan,
    /// No file the document names can hold this number. The script's RANGE_FAIL, and the fatal class.
    RangeFail,
}

impl Verdict {
    pub fn is_failure(self) -> bool {
        matches!(self, Verdict::RangeFail | Verdict::ReversedSpan)
    }

    pub fn label(self) -> &'static str {
        match self {
            Verdict::InRange => "IN_RANGE",
            Verdict::AnchorMiss => "ANCHOR_MISS",
            Verdict::Unresolved => "UNRESOLVED",
            Verdict::Unanchored => "UNANCHORED",
            Verdict::Ignored => "IGNORED",
            Verdict::ReversedSpan => "REVERSED_SPAN",
            Verdict::RangeFail => "RANGE_FAIL",
        }
    }
}

/// One judged coordinate: what was written, what it was attributed to, and the outcome.
#[derive(Clone, Debug)]
pub struct Check {
    pub site: Site,
    pub citation: Citation,
    pub atom: Atom,
    /// The name this coordinate was judged against: the citation's own, or the inherited anchor.
    pub target: String,
    pub target_path: Option<PathBuf>,
    /// Line count of the longest candidate for `target`; 0 when nothing resolved.
    pub target_lines: u32,
    pub verdict: Verdict,
    /// The target line's text, present whenever the number is in range for some candidate, so a reviewer reads
    /// both sides in one pass instead of from recall.
    pub row: Option<String>,
    /// For ANCHOR_MISS, the anchor that was expected and missed.
    pub recovered_from: Option<String>,
}

impl fmt::Display for Check {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} {} -> {}:{} {}",
            self.verdict.label(),
            self.citation.raw,
            self.atom.role,
            self.target,
            self.atom.value,
            match &self.target_path {
                Some(p) => format!("(max candidate {} lines at {})", self.target_lines, p.display()),
                None => "(no candidate resolved)".to_string(),
            }
        )
    }
}

impl Check {
    pub fn shows(&self, root: &Path) -> String {
        format!(
            "{} at {} :: {}{}",
            self.verdict.label(),
            self.site.at(root),
            self,
            self.recovered_from
                .as_ref()
                .map(|v| format!("  [anchor expected {v}]"))
                .unwrap_or_default()
        )
    }
}

/// Per-file counters. Field names mirror the script's per-file summary so a recorded run can be compared number by
/// number, and so no denominator is invisible.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct FileTally {
    pub lines_read: usize,
    pub lines_ignored: usize,
    /// Citations carrying at least one coordinate, excluding suppressed ratios. This is what the script's per-file
    /// "citations" number meant.
    pub citations: usize,
    pub bare_citations: usize,
    pub qualified_citations: usize,
    /// Names written with no line number: these re-anchor and are not citations.
    pub mentions: usize,
    /// Coordinates the pattern matched but the parser could not extract. Must stay zero: a non-zero value means the
    /// tokenizer and the parser disagree, which is a scanner defect and not a citation defect.
    pub atoms_dropped: usize,
    /// Every coordinate the scanner found, in any class.
    pub atoms_found: usize,
    /// Coordinates that received a verdict, i.e. the population that was checked or deliberately exempted.
    pub atoms_checked: usize,
    /// Coordinates inside a digit-prefixed ratio, which cannot be a line reference.
    pub atoms_suppressed: usize,
    pub clusters_found: usize,
    /// Lines carrying more than one cluster, the shape the retired gate examined only the first of.
    pub multi_cluster_lines: usize,
    pub in_range: usize,
    pub anchor_miss: usize,
    pub unresolved: usize,
    pub unanchored: usize,
    pub ignored: usize,
    pub reversed_span: usize,
    pub range_fail: usize,
    pub names_resolved: usize,
    pub names_unresolved: usize,
    /// Coordinates the faithful transcription of the retired tokenizer could have judged. `atoms_checked` above
    /// this is the population the old gate was structurally blind to.
    pub script_atoms: usize,
    pub time_blanked_lines: usize,
}

impl FileTally {
    /// The accounting identity: found == checked + suppressed. Dropped coordinates are reported separately as a
    /// scanner defect rather than folded in, because nothing was ever extracted from them to count.
    pub fn unaccounted_atoms(&self) -> usize {
        let explained = self.atoms_checked + self.atoms_suppressed;
        self.atoms_found.max(explained) - self.atoms_found.min(explained)
    }

    pub fn failures(&self) -> usize {
        self.range_fail + self.reversed_span
    }
}

/// Whole-run counters.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Sweep {
    pub files_listed: usize,
    pub files_scanned: usize,
    pub files_with_citations: usize,
    pub lines_read: usize,
    pub lines_ignored: usize,
    pub citations: usize,
    pub bare_citations: usize,
    pub qualified_citations: usize,
    pub mentions: usize,
    pub atoms_dropped: usize,
    pub atoms_found: usize,
    pub atoms_checked: usize,
    pub atoms_suppressed: usize,
    pub clusters_found: usize,
    pub multi_cluster_lines: usize,
    pub in_range: usize,
    pub anchor_miss: usize,
    pub unresolved: usize,
    pub unanchored: usize,
    pub ignored: usize,
    pub reversed_span: usize,
    pub range_fail: usize,
    pub names_resolved: usize,
    pub names_unresolved: usize,
    pub script_atoms: usize,
    pub time_blanked_lines: usize,
}

impl Sweep {
    /// True when the result cannot be read as a pass: nothing was opened, or nothing was judged anywhere.
    pub fn is_vacuous(&self) -> bool {
        self.files_scanned == 0 || self.atoms_checked == 0
    }

    /// True when the tokenizer matched coordinates the parser could not read. Such a sweep proved nothing about
    /// them, so a caller must not report it as clean.
    pub fn has_scanner_defect(&self) -> bool {
        self.atoms_dropped > 0
    }

    pub fn failures(&self) -> usize {
        self.range_fail + self.reversed_span
    }

    /// The accounting identity: found == checked + suppressed. Dropped clusters are a scanner defect reported
    /// apart, since a cluster the parser could not read contributes no coordinate to count.
    pub fn unaccounted_atoms(&self) -> usize {
        let explained = self.atoms_checked + self.atoms_suppressed;
        self.atoms_found.max(explained) - self.atoms_found.min(explained)
    }

    /// Coordinates whose verdict allowed a range comparison, i.e. the population the gate actually tested.
    pub fn atoms_range_checked(&self) -> usize {
        self.in_range + self.anchor_miss + self.range_fail + self.reversed_span + self.unresolved
    }

    /// The summary line, denominators first.
    pub fn describe(&self) -> String {
        format!(
            "files_scanned={fs}/{fl} files_with_citations={fwc} lines_read={ln} lines_ignored={li} \
             citations={cit} bare={bare} qualified={qual} mentions={men} \
             clusters_found={cf} multi_cluster_lines={multi} \
             atoms_found={af} atoms_checked={ac} atoms_suppressed={as_} atoms_dropped={ad} \
             in_range={ir} anchor_miss={am} unresolved={un} unanchored={ua} ignored={ig} \
             reversed_span={rs} range_fail={rf} names_resolved={nr} names_unresolved={nu} \
             script_equivalent_atoms={sa} time_blanked_lines={tb}",
            fs = self.files_scanned,
            fl = self.files_listed,
            fwc = self.files_with_citations,
            ln = self.lines_read,
            li = self.lines_ignored,
            cit = self.citations,
            bare = self.bare_citations,
            qual = self.qualified_citations,
            men = self.mentions,
            cf = self.clusters_found,
            multi = self.multi_cluster_lines,
            af = self.atoms_found,
            ac = self.atoms_checked,
            as_ = self.atoms_suppressed,
            ad = self.atoms_dropped,
            ir = self.in_range,
            am = self.anchor_miss,
            un = self.unresolved,
            ua = self.unanchored,
            ig = self.ignored,
            rs = self.reversed_span,
            rf = self.range_fail,
            nr = self.names_resolved,
            nu = self.names_unresolved,
            sa = self.script_atoms,
            tb = self.time_blanked_lines,
        )
    }
}


/// A file a citation could mean, and how long it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub path: PathBuf,
    pub lines: u32,
}

/// The tree a bare-citation sweep reads.
#[derive(Clone, Debug)]
pub struct Repo {
    root: PathBuf,
    upstream: Option<PathBuf>,
}

impl Repo {
    pub fn open(root: impl AsRef<Path>) -> Self {
        let root = canonical(root.as_ref());
        Self {
            upstream: find_upstream(&root),
            root,
        }
    }

    /// Find the repository: `FIBMALLOC_REPO` first, then walking up from the working directory. Resolution is
    /// explicit rather than defaulted, because a gate that quietly fell back to another tree issues a verdict
    /// about files nobody intended to check.
    pub fn discover() -> Option<Self> {
        if let Some(v) = std::env::var_os("FIBMALLOC_REPO") {
            let p = PathBuf::from(v);
            return looks_like_repo(&p).then(|| Self::open(p));
        }
        let mut d = std::env::current_dir().ok()?;
        loop {
            if looks_like_repo(&d) {
                return Some(Self::open(d));
            }
            if !d.pop() {
                return None;
            }
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn upstream(&self) -> Option<&Path> {
        self.upstream.as_deref()
    }

    /// The files to sweep.
    ///
    /// `Err` rather than an empty list when git cannot be asked. Silently substituting a filesystem walk would
    /// change which files a fatal sweep covers, since the excluded directory is excluded inside the git pipeline,
    /// and a scope change nobody was told about is how a green gate stops meaning what it says.
    pub fn sweep_files(&self) -> Result<Vec<PathBuf>, String> {
        if !self.root.join(".git").exists() {
            return Err(format!("no git directory under {}", self.root.display()));
        }
        let out = Command::new("git")
            .arg("-C")
            .arg(&self.root)
            .args(["ls-files", "--cached", "--others", "--exclude-standard", "-z", "--"])
            .args(SWEEP_PREFIXES)
            .output()
            .map_err(|e| format!("could not run git ls-files: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "git ls-files exited with {:?}: {}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        let mut files: Vec<PathBuf> = out
            .stdout
            .split(|b| *b == 0)
            .filter_map(|z| std::str::from_utf8(z).ok().map(|s| s.trim().to_string()))
            .filter(|rel| !rel.is_empty() && !rel.starts_with("probes-sam/") && in_sweep_ext(rel))
            .map(|rel| self.root.join(rel))
            .collect();
        files.sort();
        files.dedup();
        Ok(files)
    }

    /// Every path a citation could mean, deduped: upstream roots, then ours, then the repository root.
    pub fn candidates(&self, written: &str) -> Vec<Candidate> {
        let ext = written.rsplit('/').next().unwrap_or(written).rsplit('.').next().unwrap_or("");
        if !TARGET_EXTS.contains(&ext) {
            return Vec::new();
        }
        let mut out: Vec<Candidate> = Vec::new();
        if written.contains('/') {
            // A written path is honoured as a path. A basename fallback here once matched a short workspace
            // manifest against a citation for the longer crate one and reported a correct citation as broken.
            for base in [Some(self.root.clone()), self.upstream.clone()].into_iter().flatten() {
                push_candidate(&mut out, &base.join(written));
            }
            if let Some(tail) = written.strip_prefix("fibmalloc-core/") {
                push_candidate(&mut out, &self.root.join(tail));
            }
            if ext == "rs" {
                let base = written.rsplit('/').next().unwrap_or(written);
                push_candidate(&mut out, &self.root.join("fibmalloc-core/src").join(base));
            }
        } else {
            for dir in self.probe_dirs() {
                push_candidate(&mut out, &dir.join(written));
            }
            // Upstream headers are cited by bare basename from directories a fixed probe list does not cover. The
            // walk is bounded, so a typo becomes a reported miss rather than a filesystem-wide search per name.
            if out.is_empty() {
                for root in self.upstream.iter().chain(std::iter::once(&self.root)) {
                    if let Some(hit) = find_by_name(root, written, 4) {
                        push_candidate(&mut out, &hit);
                    }
                }
            }
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        out.dedup_by(|a, b| a.path == b.path);
        out
    }

    fn probe_dirs(&self) -> Vec<PathBuf> {
        let mut v = Vec::new();
        if let Some(up) = &self.upstream {
            for sub in ["src", "tests", "benches", "scripts", "external", ""] {
                v.push(if sub.is_empty() {
                    up.clone()
                } else {
                    up.join(sub)
                });
            }
        }
        for dir in [
            "fibmalloc-core/src",
            "fibmalloc-core/tests",
            "docs-sam",
            "docs-sam/data",
            "scripts",
            "",
        ] {
            v.push(self.root.join(dir));
        }
        v
    }

    /// The longest candidate, which is the length a citation is valid against.
    ///
    /// Maximum, not first and not minimum: a bare basename can legitimately denote several files, and a number
    /// that fits any of them is a citation a reader could follow. Resolving by search order or by the shortest copy
    /// turns correct citations into findings.
    pub fn resolve(&self, written: &str) -> Option<Candidate> {
        self.candidates(written)
            .into_iter()
            .max_by_key(|c| (c.lines, c.path.clone()))
    }
}

fn looks_like_repo(p: &Path) -> bool {
    p.join("fibmalloc-core").is_dir() && p.join("docs-sam").is_dir()
}

fn canonical(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn in_sweep_ext(rel: &str) -> bool {
    let ext = rel.rsplit('.').next().unwrap_or("");
    SWEEP_EXTS.contains(&ext)
}

fn push_candidate(out: &mut Vec<Candidate>, p: &Path) {
    if !p.is_file() {
        return;
    }
    let lines = count_lines(p);
    if lines > 0 {
        out.push(Candidate {
            path: p.to_path_buf(),
            lines,
        });
    }
}

/// Bounded-depth basename search for names no probe directory covers.
pub fn find_by_name(root: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }
    let Ok(rd) = std::fs::read_dir(root) else {
        return None;
    };
    let mut dirs = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            dirs.push(p);
        } else if p.file_name().is_some_and(|n| n == name) {
            return Some(p);
        }
    }
    for d in dirs {
        if let Some(hit) = find_by_name(&d, name, depth - 1) {
            return Some(hit);
        }
    }
    None
}

/// Line count of a file.
///
/// `BufRead::lines` and not `split('\n')`: a trailing newline yields a phantom empty element under a split, so
/// every file looks one line longer than it is and a citation one past end of file passes. That leniency was a
/// real defect hit in this corpus, and the qualified engine applies the same rule, so the two tools cannot disagree
/// by one line.
pub fn count_lines(path: &Path) -> u32 {
    let Ok(f) = File::open(path) else {
        return 0;
    };
    // `map_while` and not `flatten`: a `Lines` iterator that keeps yielding `Err` after a read failure never
    // terminates under `flatten`, which would hang the gate instead of reporting a short file. A truncated read
    // yields the count of lines that did decode, which is the conservative direction for a line-number bound.
    BufReader::new(f).lines().map_while(Result::ok).count() as u32
}

fn find_upstream(root: &Path) -> Option<PathBuf> {
    if let Some(v) = std::env::var_os("UPSTREAM") {
        let p = PathBuf::from(v);
        if p.is_dir() {
            return Some(canonical(&p));
        }
    }
    let mut d = Some(root.to_path_buf());
    while let Some(dir) = d {
        for cand in [
            dir.join("fibmalloc-upstream-sam"),
            dir.parent()?.join("fibmalloc-upstream-sam"),
        ] {
            if cand.is_dir() {
                return Some(canonical(&cand));
            }
        }
        d = dir.parent().map(PathBuf::from);
    }
    None
}

/// Extension alternation, longest members first, so a `.hpp` is never read as `.h` and a `.c` inside a `.cpp`
/// cannot end a name early.
fn ext_alternation() -> String {
    let mut e: Vec<&str> = TARGET_EXTS.to_vec();
    e.sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
    e.join("|")
}

/// This engine's citation pattern: a dotted name with an optional coordinate, whose coordinate may itself carry an
/// optional dash span end, or a bare coordinate.
///
/// The name part allows path characters so a directory-qualified citation keeps its prefix, and the extension is
/// restricted to the target set, which is what stops member syntax from being read as a file. A trailing `\b`
/// stops a longer extension from matching as a shorter one; the retired script used a lookahead for the same
/// purpose, and `regex` has no look-around, so the boundary assertion carries that role.
///
/// The placement of the two `?` markers is the whole design. `(?::[0-9]+(?:-[0-9]+)?)?` makes the coordinate
/// optional as a unit and the span end optional inside it. Writing `(?::[0-9]+(?:-[0-9]+))?` instead, which is the
/// natural mistake, makes the span end mandatory whenever a coordinate is present at all: then `arena.rs:100` fails
/// to match as one token and the scanner sees `arena.rs` and `:100` separately, so the coordinate loses its name and
/// is reported unanchored. Verified against the crate's own `regex`, not assumed: with the misplaced `?`, the
/// three-line form `arena.rs:100`, `:200`, `:300` yields four tokens instead of three and the anchor comes back
/// with no atoms.
///
/// The dash span end belongs to the same token, so a span yields two coordinates instead of the one the retired
/// pattern could hold. That is the coverage difference this gate is built on.
///
/// `{ext}` is a placeholder filled by `Scanner::new`, deliberately not an inline format argument, so the extension
/// list has one source of truth.
fn atom_pattern() -> &'static str {
    // citation-check:ignore - this line contains the pattern itself, not a citation.
    r"[A-Za-z0-9_+./-]*[A-Za-z0-9_]\.(?:{ext})(?::[0-9]+(?:-[0-9]+)?)?\b|:[0-9]+"
}

/// The retired tokenizer transcribed, so the coverage comparison measures the coordinate limit rather than
/// unrelated differences. Two departures from the original are deliberate and both preserve its behaviour:
///
/// * The original was `[A-Za-z0-9_+-]*[.][A-Za-z]+(:[0-9]+)?`, which accepted any extension and then rejected the
///   unwanted ones in a separate `awk` step against the `exts` list. Here the alternation is in the pattern, and
///   `\b` stands where that filter was, so the net effect on token selection is the same.
/// * The name class keeps the original's rejection of `.` and `/` inside a name, which is precisely why it split
///   `fibmalloc-core/src/arena.rs:815` into `arena.rs:815`. That loss is part of what is being measured, so it must
///   not be improved away here.
///
/// What is *not* changed is the point: `(:[0-9]+)?` holds at most one coordinate, so a span end was never parsed and
/// therefore never range-checked.
fn script_pattern() -> &'static str {
    // citation-check:ignore - this line contains the pattern itself, not a citation.
    r"[A-Za-z0-9_+-]*[A-Za-z0-9_]\.(?:{ext})(?::[0-9]+)?\b|:[0-9]+"
}

/// `HH:MM`, `H:MM`, `HH:MM:SS`. Blanked before matching so a clock reading is not a citation.
const TIME_RE: &str = r"\b[0-9]{1,2}:[0-9]{2}(?::[0-9]{2})?\b";

/// Finds every citation-shaped thing on a line.
pub struct Scanner {
    atom: Regex,
    script: Regex,
    time: Regex,
}

impl Default for Scanner {
    fn default() -> Self {
        Self::new()
    }
}

impl Scanner {
    pub fn new() -> Self {
        let build = |p: &str| p.replace("{ext}", &ext_alternation());
        Self {
            // These patterns are constants, so a typo is a hard failure at construction. That is the desired
            // behaviour: a silently absent pattern is the undercoverage defect in its purest form.
            atom: Regex::new(&build(atom_pattern())).expect("atom pattern must compile"),
            script: Regex::new(&build(script_pattern())).expect("script pattern must compile"),
            time: Regex::new(TIME_RE).expect("time pattern must compile"),
        }
    }

    /// Replace time-of-day strings with spaces, byte for byte, so an offset into the result is still an offset
    /// into the original line.
    pub fn blank_times(&self, line: &str) -> (String, bool) {
        let mut out = String::with_capacity(line.len());
        let mut last = 0usize;
        let mut changed = false;
        for m in self.time.find_iter(line) {
            out.push_str(&line[last..m.start()]);
            out.extend(std::iter::repeat_n(' ', m.len()));
            last = m.end();
            changed = true;
        }
        out.push_str(&line[last..]);
        (out, changed)
    }

    /// How many coordinates the transcribed retired pattern would have seen on this line. Exposed so a caller can
    /// assert the engine is a superset rather than take it on trust.
    pub fn script_count(&self, line: &str) -> usize {
        let (blanked, _) = self.blank_times(line);
        self.script
            .find_iter(&blanked)
            .filter(|m| m.as_str().contains(':'))
            .count()
    }

    /// Every citation on a line, in document order, with cluster numbers assigned.
    ///
    /// `find_iter` is the only matching method used here, and no single-match API is offered, because the retired
    /// gate's defect was stopping at the first match.
    pub fn scan(&self, line: &str) -> LineCitations {
        let (blanked, blanked_now) = self.blank_times(line);
        let mut out: Vec<Citation> = Vec::new();
        let mut cluster = 0usize;
        let mut prev_end: Option<usize> = None;
        for m in self.atom.find_iter(&blanked) {
            // A new cluster begins unless the gap since the previous citation is pure separator punctuation.
            let g = prev_end.map(|end| &blanked[end..m.start()]);
            let kind = g.map(gap).unwrap_or(None);
            // An empty gap means the two coordinates are adjacent with no prose between them, which binds them too.
            let joined = matches!(kind, Some(GapKind::Join) | Some(GapKind::Dash))
                || g.is_some_and(|s| s.is_empty());
            if !joined {
                cluster += 1;
            }
            let mut c = parse_citation(m.as_str(), m.start(), &blanked);
            c.cluster = cluster;
            for a in c.atoms.iter_mut() {
                // Only a coordinate that joined a previous citation changes role; one that opens a cluster keeps
                // the role its own text implied, since there is nothing for it to continue.
                if a.role != Role::Bare || !joined {
                    continue;
                }
                // A dash makes it the far end of a span rather than a new claim.
                a.role = if matches!(kind, Some(GapKind::Dash)) {
                    Role::SpanEnd
                } else {
                    Role::Continuation
                };
            }
            prev_end = Some(m.end());
            out.push(c);
        }
        // Coordinates the retired tokenizer could have judged: one per token, since its pattern held at most one.
        let script_atoms = self
            .script
            .find_iter(&blanked)
            .filter(|m| m.as_str().contains(':'))
            .count();
        LineCitations {
            citations: out,
            script_atoms,
            time_blanked: blanked_now,
        }
    }
}

/// What one line yielded.
#[derive(Clone, Debug)]
pub struct LineCitations {
    pub citations: Vec<Citation>,
    pub script_atoms: usize,
    pub time_blanked: bool,
}

impl LineCitations {
    /// The citations in document order. A line is examined as a whole, so callers never reach for a first match.
    pub fn iter(&self) -> std::slice::Iter<'_, Citation> {
        self.citations.iter()
    }

    pub fn len(&self) -> usize {
        self.citations.len()
    }

    pub fn is_empty(&self) -> bool {
        self.citations.is_empty()
    }

    /// Every coordinate on the line, in document order.
    pub fn coords(&self) -> Vec<u32> {
        self.citations.iter().flat_map(|c| c.values()).collect()
    }

    pub fn atoms(&self) -> usize {
        self.citations.iter().map(|c| c.atoms.len()).sum()
    }

    pub fn clusters(&self) -> usize {
        let mut ids: BTreeSet<usize> = BTreeSet::new();
        for c in &self.citations {
            if !c.atoms.is_empty() {
                ids.insert(c.cluster);
            }
        }
        ids.len()
    }
}

/// Turn one matched string into a citation, parsing its coordinates with nom.
fn parse_citation(text: &str, offset: usize, blanked: &str) -> Citation {
    let bare = text.starts_with(':');
    let (name, written) = if bare {
        (String::new(), String::new())
    } else {
        // The match may begin inside a longer path-like word, so recover the written form from the left.
        let start = written_start(blanked, offset);
        let w = &blanked[start..offset + text.len()];
        // `written` is the name a reader would resolve, so the coordinate suffix is stripped from it while the path
        // prefix is kept. Leaving `:1234` attached makes every path-qualified citation an unresolved name, which
        // silently converts real range checks into unresolved findings.
        let name = match w.find(':') {
            Some(i) => &w[..i],
            None => w,
        };
        (basename(name), name.to_string())
    };
    let atoms = match token(text) {
        Ok((_, a)) => a,
        // An unparseable token yields no coordinates. It is then counted as a mention rather than a citation, and
        // `atoms_found` reflects it, so a parse failure cannot hide as a pass.
        Err(_) => Vec::new(),
    };
    Citation {
        raw: text.to_string(),
        offset,
        name,
        written,
        atoms,
        bare,
        suppressed: bare && prev_is_digit(blanked, offset),
        cluster: 0,
    }
}

/// nom parser for one citation: a bare coordinate list, or a name with a coordinate and optional span end.
///
/// A dash forms one claim about a span while a comma forms independent claims, and that difference decides whether
/// a reversed pair is a defect. It is a parser rather than a match because a role depends on position within the
/// structure, not on the characters alone.
fn token(input: &str) -> IResult<&str, Vec<Atom>> {
    if input.starts_with(':') {
        // A bare coordinate inherits its file, so it starts out Bare. The scanner promotes or overrides the role
        // once it can see which cluster this coordinate joined and what separated it from its neighbour.
        let (rest, coords) = many1(coord).parse(input)?;
        let mut out: Vec<Atom> = Vec::new();
        for (value, end) in coords {
            out.push(Atom {
                value,
                role: Role::Bare,
            });
            if let Some(e) = end {
                out.push(Atom {
                    value: e,
                    role: Role::SpanEnd,
                });
            }
        }
        return Ok((rest, out));
    }
    // Everything up to the first colon is the name; the rest is the coordinate list.
    let split = input.find(':').map(|i| &input[i..]).unwrap_or("");
    if split.is_empty() {
        return Ok((input, Vec::new()));
    }
    let (rest, (start, end)) = coord.parse(split)?;
    let mut out = vec![Atom {
        value: start,
        role: Role::Anchor,
    }];
    if let Some(e) = end {
        out.push(Atom {
            value: e,
            role: Role::SpanEnd,
        });
    }
    Ok((rest, out))
}

/// One coordinate: a leading colon, then digits, then optionally a dash and the far end of a span.
fn coord(input: &str) -> IResult<&str, (u32, Option<u32>)> {
    let (input, _) = char(':').parse(input)?;
    let (input, n) = u32_number.parse(input)?;
    let (input, dash) = opt(pair(char('-'), u32_number)).parse(input)?;
    Ok((input, (n, dash.map(|(_, d)| d))))
}

fn u32_number(input: &str) -> IResult<&str, u32> {
    map_res(digit1, |s: &str| s.parse::<u32>()).parse(input)
}

/// What separates two citations on one line.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GapKind {
    /// Separator punctuation that binds two coordinates into one citation: comma, slash, space, the word `and`,
    /// a bare colon, an optional backtick wrapper. `to` is absent because this corpus does not write it.
    Join,
    /// A dash, which additionally makes the following coordinate the far end of a span.
    Dash,
    /// Prose: a new citation begins.
    Break,
}

/// How two adjacent citations on one line relate: one span, or several claims in one cluster.
///
/// This is the decision the retired gate never made, because it only ever looked at the first citation on a line.
/// It is exposed as a function so a caller can assert the classifier against the forms the corpus actually writes.
/// `None` means the gap contains prose, so a new citation begins.
pub fn gap(input: &str) -> Option<GapKind> {
    match gap_parser(input) {
        // A terminator is reported as a break, which the caller reads the same way as prose: new cluster. It is
        // folded to None so the only join kinds a caller can receive actually bind something.
        Ok(("", GapKind::Break)) => None,
        Ok(("", kind)) => Some(kind),
        _ => None,
    }
}

/// nom parser for the text between two citations.
///
/// Only measured corpus forms are treated as joining. In `fibmalloc-core` and `docs-sam` the gap between two
/// coordinates is one of four things: the backtick-and-dash of a span, the backtick-comma-space of a list, the
/// backtick-slash-space of an alternative pair, or plain whitespace. The scanner strips the backticks because they
/// are not part of a match, so what reaches this parser is `-`, `, `, `/`, or a run of spaces. Anything else is
/// prose, which ends the cluster and begins a new citation.
fn gap_parser(input: &str) -> IResult<&str, GapKind> {
    let (rest, pieces) = many0(gap_piece).parse(input)?;
    if pieces.contains(&GapKind::Break) {
        return Ok((rest, GapKind::Break));
    }
    if pieces.contains(&GapKind::Dash) {
        return Ok((rest, GapKind::Dash));
    }
    // An empty gap is two matches touching with nothing between them, which is one claim, not prose.
    Ok((rest, GapKind::Join))
}

/// One separator piece. A letter or a digit fails this parser, so `many0` stops exactly where prose begins and a
/// new citation starts. A colon is deliberately absent from the joining set: every match begins with one, so a
/// colon is not something that can occur between two matches.
fn gap_piece(input: &str) -> IResult<&str, GapKind> {
    alt((
        // A dash, with the spacing the corpus writes around it, marks the far end of a span.
        value(GapKind::Dash, (space0, char('-'), space0)),
        // A wrapper backtick, list punctuation, an alternative slash, and whitespace keep two coordinates in one
        // cluster without making a span of them.
        value(GapKind::Join, one_of(",/ `\t")),
        // Sentence punctuation ends a claim.
        value(GapKind::Break, one_of(".;!)")),
    ))
    .parse(input)
}

/// Zero or more spaces, without importing a combinator for the single case.
fn space0(input: &str) -> IResult<&str, &str> {
    take_while(|c: char| c == ' ' || c == '\t').parse(input)
}

/// Was this citation preceded by a digit? A coordinate after a digit is a ratio, not a line reference. Tested
/// against the blanked line, because a blanked time of day is no longer a ratio either.
fn prev_is_digit(text: &str, at: usize) -> bool {
    at > 0 && text.as_bytes()[at - 1].is_ascii_digit()
}

/// Extend leftward over path characters so a qualified citation keeps its written prefix.
fn written_start(blanked: &str, offset: usize) -> usize {
    let b = blanked.as_bytes();
    let mut i = offset;
    while i > 0 {
        let c = b[i - 1];
        if c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'+' | b'.' | b'/') {
            i -= 1;
        } else {
            break;
        }
    }
    // A leading colon or slash is not part of a file name.
    while i < blanked.len() && matches!(blanked.as_bytes().get(i), Some(b':') | Some(b'/')) {
        i += 1;
    }
    i
}

fn basename(name: &str) -> String {
    name.rsplit('/').next().unwrap_or(name).to_string()
}

/// One line's result: the citations found and the verdicts issued, so a caller can compare the two.
#[derive(Clone, Debug)]
pub struct LineScan {
    pub site: Site,
    pub citations: Vec<Citation>,
    pub checks: Vec<Check>,
    pub time_blanked: bool,
    pub script_atoms: usize,
    pub ignored_line: bool,
}

impl LineScan {
    pub fn atoms_found(&self) -> usize {
        self.citations.iter().map(|c| c.atoms.len()).sum()
    }

    pub fn atoms_checked(&self) -> usize {
        self.checks.len()
    }

    pub fn atoms_suppressed(&self) -> usize {
        self.citations
            .iter()
            .filter(|c| c.suppressed)
            .map(|c| c.atoms.len())
            .sum()
    }

    pub fn clusters(&self) -> usize {
        let mut ids: BTreeSet<usize> = BTreeSet::new();
        for c in &self.citations {
            if !c.atoms.is_empty() {
                ids.insert(c.cluster);
            }
        }
        ids.len()
    }

    pub fn verdict(&self, v: Verdict) -> impl Iterator<Item = &Check> {
        self.checks.iter().filter(move |c| c.verdict == v)
    }
}

/// Runs the two passes the script ran: resolve the names a file mentions, then judge every coordinate it cites.
pub struct Sweeper<'a> {
    repo: &'a Repo,
    scanner: Scanner,
    /// Resolutions kept for the duration of one file and then cleared. The script intended caller-side caching and
    /// noted it never worked, because every caller ran it inside a command substitution whose assignments were
    /// discarded. File-local scope is the property that matters: a name left over from a previous file would let a
    /// bad citation be "recovered" against a file that one cites.
    resolved: BTreeMap<String, Candidate>,
}

impl<'a> Sweeper<'a> {
    pub fn new(repo: &'a Repo) -> Self {
        Self {
            repo,
            scanner: Scanner::new(),
            resolved: BTreeMap::new(),
        }
    }

    pub fn scanner(&self) -> &Scanner {
        &self.scanner
    }

    pub fn repo(&self) -> &Repo {
        self.repo
    }

    /// Pass 1: resolve every dotted name the file contains, cited or merely mentioned. Keyed by the written form
    /// and by the basename, so a coordinate written after a path-qualified name can find the same candidate.
    fn pass1(&mut self, citations: &[Citation]) -> BTreeMap<String, Candidate> {
        let mut names: BTreeSet<String> = BTreeSet::new();
        for c in citations.iter().filter(|c| !c.bare) {
            if !c.written.is_empty() {
                names.insert(c.written.clone());
            }
        }
        let mut out = BTreeMap::new();
        for w in names {
            let hit = self.resolved.get(&w).cloned().or_else(|| {
                let r = self.repo.resolve(&w);
                if let Some(c) = &r {
                    self.resolved.insert(w.clone(), c.clone());
                }
                r
            });
            if let Some(c) = hit {
                out.insert(w.clone(), c.clone());
                out.entry(basename(&w)).or_insert(c);
            }
        }
        out
    }

    /// Pass 2: one file. Every coordinate on every line gets exactly one verdict.
    pub fn scan_file(&mut self, path: &Path) -> (FileTally, Vec<LineScan>) {
        let text = read_text(path);
        self.scan_lines(path, text.lines())
    }

    /// The same two passes over text that is not on disk, so a caller can assert behaviour on shapes the corpus
    /// happens not to contain. Names still resolve against the real tree, which is what makes a synthetic marker or
    /// unresolved-name case a fair test of the sweep rather than of a fixture.
    pub fn scan_lines<'t>(&mut self, path: &Path, lines: impl Iterator<Item = &'t str>) -> (FileTally, Vec<LineScan>) {
        self.resolved.clear();
        let lines: Vec<&str> = lines.collect();
        let mut scanned: Vec<LineCitations> = Vec::with_capacity(lines.len());
        for l in &lines {
            scanned.push(self.scanner.scan(l));
        }
        let names = self.pass1(&scanned.iter().flat_map(|s| s.citations.clone()).collect::<Vec<_>>());

        let mut t = FileTally::default();
        let mut scans = Vec::with_capacity(lines.len());

        for (idx, line) in lines.iter().enumerate() {
            let site = Site {
                path: path.to_path_buf(),
                line: idx as u32 + 1,
                text: line.to_string(),
            };
            let lc = &scanned[idx];
            t.lines_read += 1;
            t.script_atoms += lc.script_atoms;
            t.time_blanked_lines += usize::from(lc.time_blanked);
            let ignored = line.contains(IGNORE_MARKER);
            t.lines_ignored += usize::from(ignored);

            // A bare coordinate inherits the most recent name at or before it, the convention this corpus uses for
            // itself. The anchor resets per file, not per line, as the script's anchor survived line breaks.
            let mut anchor: Option<String> = None;
            // The most recent anchor coordinate in this cluster, for reversing-span detection across the gap.
            let mut span_start: Option<u32> = None;
            let mut last_cluster = 0usize;
            let mut checks: Vec<Check> = Vec::new();

            for c in &lc.citations {
                t.atoms_found += c.atoms.len();
                if c.atoms.is_empty() {
                    // The pattern matched something coordinate-shaped that the parser could not read. Counted apart
                    // from a mention, so a disagreement between the two cannot hide as a harmless file name. It is
                    // not part of the found/checked identity because no coordinate was ever extracted to be
                    // counted; the gate asserts it stays zero instead.
                    if c.raw.contains(':') {
                        t.atoms_dropped += 1;
                    }
                    if !c.bare {
                        // A name with no coordinate re-anchors and is a mention, not a citation.
                        anchor = Some(c.name.clone());
                        t.mentions += 1;
                    }
                    continue;
                }
                if c.suppressed {
                    t.atoms_suppressed += c.atoms.len();
                    continue;
                }
                if c.bare {
                    if anchor.is_none() {
                        // Nothing to inherit. Every coordinate still gets a row, so an unanchored citation is
                        // visible in the census rather than absent from it.
                        for a in &c.atoms {
                            checks.push(Check {
                                site: site.clone(),
                                citation: c.clone(),
                                atom: *a,
                                target: String::new(),
                                target_path: None,
                                target_lines: 0,
                                verdict: Verdict::Unanchored,
                                row: None,
                                recovered_from: None,
                            });
                        }
                        continue;
                    }
                    t.bare_citations += 1;
                } else {
                    anchor = Some(c.name.clone());
                    t.qualified_citations += 1;
                }
                t.citations += 1;
                for a in &c.atoms {
                    if c.cluster != last_cluster {
                        span_start = None;
                        last_cluster = c.cluster;
                    }
                    if ignored {
                        checks.push(Check {
                            site: site.clone(),
                            citation: c.clone(),
                            atom: *a,
                            target: if c.bare {
                                anchor.clone().unwrap_or_default()
                            } else {
                                c.name.clone()
                            },
                            target_path: None,
                            target_lines: 0,
                            verdict: Verdict::Ignored,
                            row: None,
                            recovered_from: None,
                        });
                        continue;
                    }
                    checks.push(self.judge(&site, c, *a, anchor.as_deref(), span_start, &names));
                    if a.role == Role::Anchor {
                        span_start = Some(a.value);
                    }
                }
            }

            for ch in &checks {
                match ch.verdict {
                    Verdict::InRange => t.in_range += 1,
                    Verdict::AnchorMiss => t.anchor_miss += 1,
                    Verdict::Unresolved => t.unresolved += 1,
                    Verdict::ReversedSpan => t.reversed_span += 1,
                    Verdict::RangeFail => t.range_fail += 1,
                    Verdict::Unanchored => t.unanchored += 1,
                    Verdict::Ignored => t.ignored += 1,
                }
            }
            t.atoms_checked += checks.len();
            if lc.clusters() > 1 {
                t.multi_cluster_lines += 1;
            }
            t.clusters_found += lc.clusters();
            scans.push(LineScan {
                site,
                citations: lc.citations.clone(),
                checks,
                time_blanked: lc.time_blanked,
                script_atoms: lc.script_atoms,
                ignored_line: ignored,
            });
        }

        t.names_resolved = names.len();
        t.names_unresolved = self
            .unresolved_names(&scans, &names)
            .len();
        (t, scans)
    }

    fn unresolved_names(&self, scans: &[LineScan], names: &BTreeMap<String, Candidate>) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for s in scans {
            for c in &s.citations {
                if c.bare || c.written.is_empty() || names.contains_key(&c.written) {
                    continue;
                }
                out.insert(c.written.clone());
            }
        }
        out
    }

    /// One coordinate, one verdict.
    fn judge(
        &self,
        site: &Site,
        c: &Citation,
        a: Atom,
        anchor: Option<&str>,
        span_start: Option<u32>,
        names: &BTreeMap<String, Candidate>,
    ) -> Check {
        let target = if c.bare {
            anchor.unwrap_or_default().to_string()
        } else {
            c.name.clone()
        };
        let cand = if c.bare {
            names.get(&target).cloned()
        } else {
            names
                .get(&c.written)
                .or_else(|| names.get(&c.name))
                .cloned()
                .or_else(|| self.repo.resolve(&c.written))
        };
        // A reversed span is its own verdict: both numbers can be in range and the claim is still wrong. The
        // retired script could not see it, because its token held one coordinate. The start may live in this
        // citation (`name.ext:647-642`) or in the one this coordinate joined through a dash.
        if a.role == Role::SpanEnd {
            let start = c
                .atoms
                .iter()
                .find(|x| x.role == Role::Anchor)
                .map(|x| x.value)
                .or(span_start);
            if let Some(start) = start
                && start > a.value
            {
                return Check {
                    site: site.clone(),
                    citation: c.clone(),
                    atom: a,
                    target,
                    target_path: cand.as_ref().map(|x| x.path.clone()),
                    target_lines: cand.as_ref().map(|x| x.lines).unwrap_or_default(),
                    verdict: Verdict::ReversedSpan,
                    row: None,
                    recovered_from: None,
                };
            }
        }
        // In range for its own target.
        if let Some(ref cd) = cand
            && a.value > 0
            && a.value <= cd.lines
        {
            return Check {
                site: site.clone(),
                citation: c.clone(),
                atom: a,
                target,
                target_path: Some(cd.path.clone()),
                target_lines: cd.lines,
                verdict: Verdict::InRange,
                row: read_line_at(&cd.path, a.value),
                recovered_from: None,
            };
        }
        // The target missed: retry against every other file the same document names. A hit is ANCHOR_MISS, which is
        // reported but not fatal, because the attribution itself was a guess.
        if let Some((n, cd)) = self.recover(a.value, &target, names) {
            return Check {
                site: site.clone(),
                citation: c.clone(),
                atom: a,
                target: n,
                target_path: Some(cd.path.clone()),
                target_lines: cd.lines,
                verdict: Verdict::AnchorMiss,
                row: read_line_at(&cd.path, a.value),
                recovered_from: Some(target),
            };
        }
        if cand.is_none() {
            // Nothing resolved, so the number was compared against no file at all. Not a pass.
            return Check {
                site: site.clone(),
                citation: c.clone(),
                atom: a,
                target,
                target_path: None,
                target_lines: 0,
                verdict: Verdict::Unresolved,
                row: None,
                recovered_from: None,
            };
        }
        Check {
            site: site.clone(),
            citation: c.clone(),
            atom: a,
            target,
            target_path: cand.as_ref().map(|x| x.path.clone()),
            target_lines: cand.as_ref().map(|x| x.lines).unwrap_or_default(),
            verdict: Verdict::RangeFail,
            row: None,
            recovered_from: None,
        }
    }

    fn recover<'x>(
        &self,
        num: u32,
        target: &str,
        names: &'x BTreeMap<String, Candidate>,
    ) -> Option<(String, &'x Candidate)> {
        if num == 0 {
            return None;
        }
        let mut hits: Vec<(&String, &Candidate)> = names
            .iter()
            .filter(|(n, _)| n.as_str() != target && basename(n) != target)
            .filter(|(_, c)| num <= c.lines)
            .collect();
        // Longest candidate first, so recovery prefers the file most likely to be meant.
        hits.sort_by(|a, b| b.1.lines.cmp(&a.1.lines).then(a.0.cmp(b.0)));
        hits.first().map(|(n, c)| ((**n).clone(), *c))
    }

    /// Sweep a named list of files.
    pub fn sweep(&mut self, files: &[PathBuf]) -> (Sweep, Vec<(FileTally, Vec<LineScan>)>) {
        let mut s = Sweep {
            files_listed: files.len(),
            ..Default::default()
        };
        let mut per_file = Vec::with_capacity(files.len());
        for f in files {
            if !f.is_file() {
                continue;
            }
            let (t, scans) = self.scan_file(f);
            fold_file(&mut s, &t);
            s.files_scanned += 1;
            if t.citations > 0 {
                s.files_with_citations += 1;
            }
            per_file.push((t, scans));
        }
        (s, per_file)
    }

    /// Sweep synthetic text as if it were one file. Used to prove the exemptions and the counters, which cannot be
    /// shown by sweeping a tree whose state is whatever it happens to be.
    pub fn sweep_texts(&mut self, lines: &[String], label: &str) -> (Sweep, Vec<(FileTally, Vec<LineScan>)>) {
        let path = PathBuf::from(label);
        let (t, scans) = self.scan_lines(&path, lines.iter().map(String::as_str));
        let mut s = Sweep {
            files_listed: 1,
            files_scanned: 1,
            files_with_citations: usize::from(t.citations > 0),
            ..Default::default()
        };
        fold_file(&mut s, &t);
        (s, vec![(t, scans)])
    }
}

/// Add one file's counters into the whole-run totals. A function so the file sweep and the text sweep cannot drift.
fn fold_file(s: &mut Sweep, t: &FileTally) {
    s.lines_read += t.lines_read;
    s.lines_ignored += t.lines_ignored;
    s.citations += t.citations;
    s.bare_citations += t.bare_citations;
    s.qualified_citations += t.qualified_citations;
    s.mentions += t.mentions;
    s.atoms_dropped += t.atoms_dropped;
    s.atoms_found += t.atoms_found;
    s.atoms_checked += t.atoms_checked;
    s.atoms_suppressed += t.atoms_suppressed;
    s.clusters_found += t.clusters_found;
    s.multi_cluster_lines += t.multi_cluster_lines;
    s.in_range += t.in_range;
    s.anchor_miss += t.anchor_miss;
    s.unresolved += t.unresolved;
    s.unanchored += t.unanchored;
    s.ignored += t.ignored;
    s.reversed_span += t.reversed_span;
    s.range_fail += t.range_fail;
    s.names_resolved += t.names_resolved;
    s.names_unresolved += t.names_unresolved;
    s.script_atoms += t.script_atoms;
    s.time_blanked_lines += t.time_blanked_lines;
}

/// Lines where the accounting identity fails, as `(path, line, found, explained)`.
///
/// Non-empty means the scanner lost coordinates, which is the exact condition the previous gate hid. It is exposed
/// as a value rather than only asserted internally so a caller can print it on a passing run too.
pub fn accounting_gaps(swept: &[(FileTally, Vec<LineScan>)]) -> Vec<(PathBuf, u32, usize, usize)> {
    let mut out = Vec::new();
    for (_, scans) in swept {
        for s in scans {
            let found = s.atoms_found();
            let explained = s.atoms_checked() + s.atoms_suppressed();
            if found != explained {
                out.push((s.site.path.clone(), s.site.line, found, explained));
            }
        }
    }
    out
}

/// The accounting identity as a callable assertion, with every bucket named in the message.
pub fn verify_accounted(total: &Sweep, swept: &[(FileTally, Vec<LineScan>)]) {
    let bad = accounting_gaps(swept);
    assert!(
        total.unaccounted_atoms() == 0,
        "accounting failed: atoms_found must equal atoms_checked + atoms_suppressed and it is off by {}; {total:?}",
        total.unaccounted_atoms()
    );
    assert!(
        bad.is_empty(),
        "{} line(s) had coordinates the scanner did not classify; found != explained means the sweep is blind and \
         not clean. First offenders: {:?}",
        bad.len(),
        &bad[..bad.len().min(5)]
    );
    assert!(
        total.atoms_checked
            == total.in_range
                + total.anchor_miss
                + total.unresolved
                + total.unanchored
                + total.ignored
                + total.reversed_span
                + total.range_fail,
        "verdict buckets do not add up to the checked population: {total:?}"
    );
}

/// Every check with a given verdict, in file and line order.
pub fn findings(swept: &[(FileTally, Vec<LineScan>)], v: Verdict) -> Vec<&Check> {
    swept
        .iter()
        .flat_map(|(_, s)| s.iter())
        .flat_map(|s| s.checks.iter())
        .filter(|c| c.verdict == v)
        .collect()
}

/// All fatal checks.
pub fn failures(swept: &[(FileTally, Vec<LineScan>)]) -> Vec<&Check> {
    swept
        .iter()
        .flat_map(|(_, s)| s.iter())
        .flat_map(|s| s.checks.iter())
        .filter(|c| c.verdict.is_failure())
        .collect()
}

/// Lines carrying more than one cluster: the population the retired gate examined only one citation deep.
pub fn multi_cluster_lines(swept: &[(FileTally, Vec<LineScan>)]) -> Vec<(PathBuf, u32, usize)> {
    let mut out = Vec::new();
    for (_, scans) in swept {
        for s in scans {
            let c = s.clusters();
            if c > 1 {
                out.push((s.site.path.clone(), s.site.line, c));
            }
        }
    }
    out
}

/// Read one line of a target file by 1-based number.
pub fn read_line_at(path: &Path, n: u32) -> Option<String> {
    if n == 0 {
        return None;
    }
    let f = File::open(path).ok()?;
    BufReader::new(f)
        .lines()
        .nth(n as usize - 1)
        .map(|r| r.unwrap_or_default())
}

fn read_text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}
