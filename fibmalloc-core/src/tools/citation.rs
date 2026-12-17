// Citation audit engine, shared by the `citation-audit-sam` binary and the gate tests.
//
// Separate module because it has a separate purpose: it reads the repository as data, which nothing else in
// this crate does. It is compiled into the library only under `cfg(test)` and into the binary through a
// `#[path]` include, so `no_std` is untouched: an allocator still cannot depend on an allocator. One file
// behind both the command and the gate, rather than a shell tool the two would have to agree with by
// inspection.
//
// # Why this replaces the shell gate rather than joining it
//
// The retired `check-cited-drift-sam.sh` failed in a way worth naming, because the failure shaped this design.
// It collected `name.rs:NNN` with a regex, read only the FIRST citation on a line, and did not collect the
// bare `:NNN` continuation at all. Its own header admitted both limits. So a cluster written as
//
//     (`runs.rs:513`, `:494`)
//
// was checked as one coordinate and `:494` was invisible. When `runs.rs` gained lines and the cluster was
// repaired, the first number moved and the second did not, and the gate reported a clean tree. Nine such
// clusters survived a green run, and the repair pass that should have fixed them was itself driven by hand
// arithmetic, because the gate said *which* citation was stale but never *where the line had moved to*.
//
// Two properties follow, and they are the whole design:
//
//   1. the unit of parsing is the cluster, not the regex match, so continuations are represented;
//   2. a stale coordinate is reported together with its recommended new coordinate, so no mapping step and no
//      arithmetic happens outside the tool.
//
// # What it proves and what it does not
//
// From the tree alone: a coordinate past end of file, a named file that cannot be found, a range whose end is
// below its start, and a cited line whose text contains none of the identifiers the prose anchored on.
//
// Not provable here: whether the cited line still supports the *claim*. `runs.rs:555` naming
// `pub struct Direct` satisfies an anchor, and a citation intended to name `Direct::capacity` would satisfy it
// just as well while being wrong about the field. That judgement belongs to review. `--show` prints citing text
// beside target text so the comparison happens from evidence rather than from a substring test dressed up as
// semantics.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Extensions scanned for citing text. `.sh` is included because the gate scripts carry citations in their own
/// comments, and retiring one invalidated two of them before this scanner found it.
const SCAN_EXTS: &[&str] = &["rs", "md", "cpp", "sh"];

/// Directories scanned for citing text, relative to the repository root.
const SCAN_DIRS: &[&str] = &["docs-sam", "fibmalloc-core/src", "probes-sam", "scripts"];

/// Marker that exempts a line from checking. A document that quotes a deliberately fabricated citation in
/// order to refute it would otherwise be reported as containing a broken citation, which trains readers to
/// ignore the tool. This is the exact string the retired shell gate used, so the annotated lines already in the
/// corpus keep working without edits. That gate recorded the reason: a citation of `mpsc_free.hpp:490-494` <!-- citation-check:ignore -->
/// appeared in prose explaining the file is only 162 lines long, and a gate flagging that prose would have been
/// switched off rather than fixed.
pub const IGNORE_MARKER: &str = "citation-check:ignore";

/// Extensions accepted as citation targets. Upstream C++ names resolve through the upstream tree so their
/// citations get a range check too; if that tree is absent they are reported as unresolved rather than skipped,
/// because a green that silently stopped checking is the failure this corpus keeps hitting.
const TARGET_EXTS: &[&str] =
    &["rs", "md", "cpp", "hpp", "h", "cc", "cxx", "c", "toml", "txt", "sh", "py"];

/// How far from a cited line the anchor search looks. One line each way covers a signature whose attributes or
/// doc comment sit adjacent, without a window so wide that any identifier in the file matches.
pub const ANCHOR_WINDOW: i64 = 1;

/// A coordinate's role within a cluster, kept because the check differs by role: a range's second number is
/// part of one claim spanning lines, while a comma continuation is a separate claim about a separate line.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Role {
    /// `runs.rs:102`
    Single,
    /// `runs.rs:642-647`
    Start,
    /// the 647 above
    End,
    /// the 516 in (`runs.rs:513`, `:516`)
    Continuation,
}

/// One line coordinate inside a cluster.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Coord {
    pub line: u32,
    pub role: Role,
}

impl fmt::Display for Coord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let tag = match self.role {
            Role::Single => "single",
            Role::Start => "range start",
            Role::End => "range end",
            Role::Continuation => "continuation",
        };
        write!(f, ":{} ({tag})", self.line)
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
    pub fn display_path(&self, root: &Path) -> String {
        self.path.strip_prefix(root).unwrap_or(&self.path).display().to_string()
    }

    pub fn at(&self, root: &Path) -> String {
        format!("{}:{}", self.display_path(root), self.line)
    }
}

/// A citation cluster: a filename, every coordinate attached to it, and the identifiers the prose used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Citation {
    /// Basename, used for display and for the extension test that separates a missing file of ours from an
    /// unvendored C++ header.
    pub file: String,
    /// Exactly as written, including any path prefix. Needed because `fibmalloc-core/Cargo.toml` and
    /// `Cargo.toml` name different files here, and a basename search would range-check the wrong one. The retired
    /// gate hit precisely that: it matched the 22-line workspace Cargo.toml against a citation for the 26-line
    /// crate one and reported a false out-of-range.
    pub qualified: String,
    pub coords: Vec<Coord>,
    pub site: Site,
    /// Backticked spans on the citing line that look like source names, longest first. Empty means the
    /// citation carries no checkable anchor, which is counted apart from a failed anchor so an unanchored
    /// citation is never mistaken for a verified one.
    pub anchors: Vec<String>,
}

impl Citation {
    pub fn lines(&self) -> Vec<u32> {
        self.coords.iter().map(|c| c.line).collect()
    }

    pub fn is_range(&self) -> bool {
        self.coords.iter().any(|c| c.role == Role::Start)
    }

    /// True when the author wrote a path, which pins the file and forbids a basename fallback.
    pub fn is_qualified(&self) -> bool {
        self.qualified.contains('/')
    }
}

/// How a cited filename resolves to bytes on disk. Kept for `--show` style reporting; the range check itself
/// uses `Repo::candidates`, because a bare basename can legitimately mean more than one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A file in this repository.
    Ours(PathBuf),
    /// An upstream source, resolved through the upstream tree.
    Upstream(PathBuf),
    /// Cannot be found. The original spelling is kept for the report.
    Unresolved(String),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    OutOfRange,
    /// A citation naming a file of ours that is not there. Always a defect: we control these paths.
    Unresolved,
    /// A C++ header upstream includes but does not ship in the tree we hold, such as a micron header. The
    /// retired `check-citations-sam.sh` classified these as informational UNVENDORED for the same reason, and
    /// this tool keeps that line: making them a failure would mean depending on a disposable scratch checkout
    /// of micron, which would read as clean one week and as hundreds of findings the next.
    Unvendored,
    /// Target exists but no nearby identifier from the prose appears on or beside the cited line.
    AnchorMiss,
    /// A range whose end is below its start: the exact shape a half-applied coordinate repair writes, and the
    /// shape the retired gate was structurally unable to see.
    ReversedRange,
    /// The cited line no longer holds the text it held at the baseline revision, and the engine found where
    /// that text went.
    Drift,
    /// A name that is not a file of ours and resolves, if at all, only inside a read-only third-party tree
    /// (the Rust standard library, libc), where the basename matches too many files to identify one. Reported
    /// rather than failed because the author was citing external evidence we do not own, but it is counted and
    /// surfaced so an audit that skipped a thousand citations cannot read the same as one that checked them.
    External,
}

impl Kind {
    /// Unambiguous defects, safe to assert on in a gate.
    pub fn is_hard(self) -> bool {
        matches!(self, Kind::OutOfRange | Kind::Unresolved | Kind::ReversedRange)
    }

    /// Heuristic or informational, reported and counted but never a failure on its own.
    pub fn is_soft(self) -> bool {
        matches!(self, Kind::AnchorMiss | Kind::Unvendored | Kind::External)
    }

    /// Count this kind into the tally.
    pub fn count(self, t: &mut Tally) {
        match self {
            Kind::OutOfRange => t.out_of_range += 1,
            Kind::Unresolved => t.unresolved_targets += 1,
            Kind::Unvendored => t.unvendored += 1,
            Kind::AnchorMiss => t.anchor_miss += 1,
            Kind::ReversedRange => t.reversed_range += 1,
            Kind::Drift => t.drift += 1,
            Kind::External => t.external += 1,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Finding {
    pub citation: Citation,
    pub coord: Coord,
    pub kind: Kind,
    pub detail: String,
    /// Where the line's content now lives, when it could be located. Several values mean the old line was not
    /// unique and a human should choose rather than a tool guessing.
    pub suggests: Vec<u32>,
}

impl Finding {
    pub fn head(&self) -> String {
        format!("{:?} {} {}", self.kind, self.citation.file, self.coord)
    }
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.head(), self.detail)?;
        match self.suggests.len() {
            0 => {}
            1 => write!(f, " -> moved to :{}", self.suggests[0])?,
            n => write!(f, " -> {n} candidate lines, ambiguous")?,
        }
        Ok(())
    }
}

/// Counts that make a summary interpretable. A gate whose denominators are invisible cannot tell "checked
/// everything, found nothing" from "matched nothing".
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    pub files_scanned: usize,
    pub lines_scanned: usize,
    pub clusters: usize,
    pub coords: usize,
    pub with_anchor: usize,
    pub without_anchor: usize,
    pub upstream: usize,
    pub ours: usize,
    pub compared: usize,
    pub findings: usize,
    pub out_of_range: usize,
    pub unresolved_targets: usize,
    pub unvendored: usize,
    pub anchor_miss: usize,
    pub reversed_range: usize,
    pub drift: usize,
    /// Clusters whose bare name resolved to more than one real file, so the coordinate was only required to be
    /// possible rather than correct for the file the author meant. Published because a green gate with a large
    /// ambiguity count makes a weaker claim than a green gate with none, and the reader cannot tell otherwise.
    pub ambiguous: usize,
    /// Files the scanner could not read. Non-zero means the audit ran over less of the tree than it claims, so
    /// `files_scanned` alone is not a sufficient denominator for a green result.
    pub read_errors: usize,
    /// Clusters pointing into a read-only third-party tree that could not be pinned to one file there. See
    /// `Kind::External`; the count matters because it bounds what a green audit actually proved.
    pub external: usize,
    /// Lines exempted by `IGNORE_MARKER`. Tracked because a falling hard count can otherwise be produced by a
    /// rising suppression count, and the summary has to distinguish repairs from cover-ups.
    pub ignored_lines: usize,
}

impl Tally {
    /// A summary that cannot be read as a pass when nothing was examined.
    pub fn is_vacuous(&self) -> bool {
        self.clusters == 0 || self.compared == 0
    }

    pub fn describe(&self) -> String {
        format!(
            "files={} lines={} clusters={} coords={} anchored={} unanchored={} ours={} upstream={} compared={} ignored={} ambiguous={} read_errors={} | findings={} out_of_range={} unresolved={} unvendored={} external={} anchor_miss={} reversed={} drift={}",
            self.files_scanned,
            self.lines_scanned,
            self.clusters,
            self.coords,
            self.with_anchor,
            self.without_anchor,
            self.ours,
            self.upstream,
            self.compared,
            self.ignored_lines,
            self.ambiguous,
            self.read_errors,
            self.findings,
            self.out_of_range,
            self.unresolved_targets,
            self.unvendored,
            self.external,
            self.anchor_miss,
            self.reversed_range,
            self.drift
        )
    }
}

/// The repository an audit reads.
#[derive(Clone, Debug)]
pub struct Repo {
    root: PathBuf,
    src: PathBuf,
    upstream: Option<PathBuf>,
    /// Read-only source trees the documentation cites as evidence: the Rust standard library and the libc
    /// crate. These are cited constantly (`array.rs:176`, `libc .../riscv64/mod.rs:794`) and they are real
    /// files on this machine, so a coordinate pointing into them can be checked rather than waved away.
    external: Vec<PathBuf>,
}

impl Repo {
    pub fn open(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref().to_path_buf();
        Self {
            src: root.join("fibmalloc-core/src"),
            upstream: find_upstream(&root),
            external: find_external_roots(),
            root,
        }
    }

    pub fn external_roots(&self) -> &[PathBuf] {
        &self.external
    }

    /// Locate the repository from an environment variable, a cargo-provided directory, or the working
    /// directory, in that order. A gate that quietly fell back to a different tree would report a verdict
    /// about files nobody intended to check, so resolution is explicit and reported.
    pub fn discover() -> Option<Self> {
        if let Some(v) = std::env::var_os("FIBMALLOC_REPO") {
            let r = Self::open(PathBuf::from(v));
            return r.exists().then_some(r);
        }
        let mut d = std::env::current_dir().ok()?;
        loop {
            let r = Self::open(d.clone());
            if r.exists() {
                return Some(r);
            }
            if !d.pop() {
                return None;
            }
        }
    }

    fn exists(&self) -> bool {
        self.src.is_dir() && self.root.join("docs-sam").is_dir()
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn upstream(&self) -> Option<&Path> {
        self.upstream.as_deref()
    }

    /// Files whose text is scanned. Quarantined captures are excluded from the citing set: a capture records
    /// what was on screen at one moment, and its citations were true then.
    pub fn scan_files(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for dir in SCAN_DIRS {
            collect(&self.root.join(dir), &mut out);
        }
        out.sort();
        out
    }

    /// Every file a citation could mean, deduped.
    ///
    /// Two rules matter here, and both came from defects the shell gate already paid for.
    ///
    /// A name written with a path (`fibmalloc-core/Cargo.toml`) is answered only from the roots it could
    /// legitimately prefix. A basename fallback would match a same-named file elsewhere and range-check the
    /// wrong file; that is how the old tool reported a false out-of-range against a correct citation.
    ///
    /// A bare basename is checked against every file it could denote, because `README.md`, `build.rs` and
    /// `mpsc_free.hpp` exist on both sides of this project. Resolving by search order picks one root and then
    /// reports good citations as broken. The caller's invariant is that a coordinate fails only when it is
    /// impossible for all candidates, which keeps a fabricated number detectable while dropping the ambiguity.
    pub fn candidates(&self, cite: &Citation) -> Vec<PathBuf> {
        let name = &cite.file;
        let ext = name.rsplit('.').next().unwrap_or("");
        if !TARGET_EXTS.contains(&ext) {
            return Vec::new();
        }
        let mut out: Vec<PathBuf> = Vec::new();
        if cite.is_qualified() {
            let rel = cite.qualified.strip_prefix("./").unwrap_or(&cite.qualified);
            push_file(&mut out, self.root.join(rel));
            if let Some(up) = &self.upstream {
                push_file(&mut out, up.join(rel));
            }
            // Also accept the basename inside our own src, since `src/arena.rs:12` is written both ways here.
            if ext == "rs" {
                push_file(&mut out, self.src.join(name));
            }
            return out;
        }
        if ext == "rs" {
            push_file(&mut out, self.src.join(name));
        }
        for dir in ["docs-sam", "scripts", "probes-sam", "fibmalloc-core/tests", ""] {
            let p =
                if dir.is_empty() { self.root.join(name) } else { self.root.join(dir).join(name) };
            push_file(&mut out, p);
        }
        // A path-qualified name can also denote a file in a read-only third-party tree, and the qualifier is
        // specific enough to pin it: `library/core/src/ptr/mod.rs` is one file, while the bare `mod.rs` is 495
        // of them. Only the qualified form is searched here, for exactly that reason.
        if cite.is_qualified() {
            let rel = cite.qualified.strip_prefix("./").unwrap_or(&cite.qualified);
            for base in &self.external {
                push_file(&mut out, base.join(rel));
            }
        }
        // The upstream search is deliberately not filtered by extension. Limiting it to C++ looked reasonable
        // and was wrong: upstream also has README.md and scripts/check.py, and confining the search to our own
        // tree turned ten correct citations into out-of-range findings on the first full run.
        if let Some(up) = &self.upstream {
            for sub in ["src", "tests", "benches", "scripts", "external", ""] {
                let p = if sub.is_empty() { up.join(name) } else { up.join(sub).join(name) };
                push_file(&mut out, p);
            }
            // Deeper nesting, bounded: micron's headers are cited by bare basename, so a fixed probe list
            // is not enough, and an unbounded walk per name would dominate the audit's runtime.
            if out.is_empty()
                && let Some(hit) = find_by_name(up, name, 5)
            {
                push_file(&mut out, hit);
            }
        }
        out
    }
}

fn push_file(out: &mut Vec<PathBuf>, p: PathBuf) {
    if p.is_file() && !out.contains(&p) {
        out.push(p);
    }
}

/// Bounded-depth basename search, used for C++ headers whose directory shape varies.
fn find_by_name(root: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    if depth == 0 {
        return None;
    }
    let Ok(rd) = fs::read_dir(root) else {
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

fn find_upstream(root: &Path) -> Option<PathBuf> {
    if let Some(v) = std::env::var_os("UPSTREAM") {
        let p = PathBuf::from(v);
        if p.is_dir() {
            return Some(p);
        }
    }
    let mut d = Some(root.to_path_buf());
    while let Some(dir) = d {
        for cand in
            [dir.join("fibmalloc-upstream-sam"), dir.parent()?.join("fibmalloc-upstream-sam")]
        {
            if cand.is_dir() {
                return Some(cand);
            }
        }
        d = dir.parent().map(|p| p.to_path_buf());
    }
    None
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if p.file_name().is_some_and(|n| n == "vendored") {
                continue;
            }
            collect(&p, out);
            continue;
        }
        if !p.extension().is_some_and(|e| SCAN_EXTS.contains(&e.to_string_lossy().as_ref())) {
            continue;
        }
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if is_quarantined(name) {
            continue;
        }
        out.push(p);
    }
}

/// Quarantined capture names, matching the exclusion the retired shell gate used so the two scanners could not
/// disagree about scope during the transition.
fn is_quarantined(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".rs") else {
        return false;
    };
    stem.contains("wip") || stem == "arena-recovered-sam"
}

/// Parse every citation cluster on one line.
///
/// A cluster is `name.ext:NNN` followed by any number of continuations, where a continuation is a run of
/// punctuation from the set this corpus actually uses - backtick, hyphen, slash, comma, space - and then
/// `:NNN`. Writing this as a scanner rather than a regex is what makes the continuation representable at all:
/// a regex that matches the first coordinate and stops is precisely the instrument being replaced.
pub fn parse_clusters(text: &str, site: Site) -> Vec<Citation> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < b.len() {
        let Some((name, full, name_end)) = read_file_name(text, b, i) else {
            i += 1;
            continue;
        };
        if name_end >= b.len() || b[name_end] != b':' {
            i = (name_end + 1).max(i + 1);
            continue;
        }
        let Some((first, after)) = read_u32(text, b, name_end + 1) else {
            i = (name_end + 1).max(i + 1);
            continue;
        };
        let mut c = Citation {
            file: name.to_string(),
            qualified: full.to_string(),
            coords: vec![Coord { line: first, role: Role::Single }],
            site: site.clone(),
            anchors: Vec::new(),
        };
        let mut k = after;
        loop {
            let (sep, num_at) = match read_separator(b, k) {
                Some(v) => v,
                None => break,
            };
            let Some((num, after2)) = read_u32(text, b, num_at) else {
                break;
            };
            let role = if c.coords.len() == 1 && sep.dash {
                c.coords[0].role = Role::Start;
                Role::End
            } else {
                Role::Continuation
            };
            c.coords.push(Coord { line: num, role });
            k = after2;
        }
        c.anchors = anchors(text);
        out.push(c);
        i = k.max(i + 1);
    }
    out
}

/// What separated two coordinates. `dash` marks a range, which changes both the role of the numbers and how
/// the anchor is checked: a range is one claim about a span, not two claims about two lines.
#[derive(Copy, Clone, Debug)]
struct Sep {
    dash: bool,
}

/// Consume the punctuation (and the word `and`) between coordinates, returning where the next number starts.
/// The corpus writes `` `arena.rs:151`, `:197`, `:393` and `:156` ``, so a bare-word connector is part of the
/// grammar and not noise; `to` never appears, so it is deliberately absent rather than speculative.
///
/// A range end may be written with or without a second colon. `arena.rs:29-35` is by far the most common form
/// in this corpus (479 occurrences against 168 colon-prefixed continuations), so requiring the colon would
/// silently drop the end of every one of them - the same class of blindness this tool exists to remove.
fn read_separator(b: &[u8], at: usize) -> Option<(Sep, usize)> {
    let mut i = at;
    let mut dash = false;
    loop {
        if i < b.len() && matches!(b[i], b'`' | b'/' | b',' | b' ' | b'-') {
            dash |= b[i] == b'-';
            i += 1;
            continue;
        }
        // The word `and` in either case, only as a whole word.
        if i + 3 <= b.len() && b[i..i + 3].eq_ignore_ascii_case(b"and") {
            let before_ok = i == 0 || b[i - 1] == b' ' || b[i - 1] == b'`';
            let after_ok = b.get(i + 3).is_some_and(|c| *c == b' ' || *c == b'`');
            if before_ok && after_ok {
                i += 3;
                continue;
            }
        }
        break;
    }
    // A range end may be `:16` or a bare `16`; a continuation must be colon-prefixed.
    if b.get(i) == Some(&b':') {
        return Some((Sep { dash }, i + 1));
    }
    if dash && b.get(i).is_some_and(|c| c.is_ascii_digit()) {
        return Some((Sep { dash: true }, i));
    }
    None
}

/// Every backticked span on the line that looks like a source name. Markdown code is this corpus's own marker
/// for "a name from the source", which is what makes the check mechanical instead of a guess about English.
/// Citation-shaped spans are dropped: a cluster quoting itself must not satisfy its own anchor.
fn anchors(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut inside = false;
    let mut cur = String::new();
    for ch in text.chars() {
        if ch == '`' {
            if inside {
                if is_anchor_token(&cur) && !looks_like_citation(&cur) {
                    found.push(cur.clone());
                }
                cur.clear();
            }
            inside = !inside;
            continue;
        }
        if inside {
            cur.push(ch);
        }
    }
    found.sort_by(|a, b| b.chars().count().cmp(&a.chars().count()).then(a.cmp(b)));
    found.dedup();
    found
}

/// True for spans that are themselves coordinates rather than names: `runs.rs:555`, `:647`, `arena.hpp:78`.
fn looks_like_citation(s: &str) -> bool {
    let tail = s.rsplit(':').next().unwrap_or("");
    (s.contains('.')
        && s.contains(':')
        && tail.chars().all(|c| c.is_ascii_digit())
        && !tail.is_empty())
        || (s.starts_with(':') && tail.chars().all(|c| c.is_ascii_digit()) && !tail.is_empty())
}

/// Only tokens that plausibly name a source entity. `pub fn back`, `Direct::capacity` and `const fn right`
/// qualify - a backticked signature with spaces is the most precise anchor the corpus offers, because it
/// cannot occur by accident. A bare number, a byte count, and prose do not.
fn is_anchor_token(s: &str) -> bool {
    let n = s.chars().count();
    if !(3..=64).contains(&n) {
        return false;
    }
    // Words must be identifier-ish: this rejects `a line no document cites` while accepting
    // `if let Err(e) = self.alloc`.
    s.split_whitespace().all(|w| {
        w.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    '_' | ':'
                        | '.'
                        | '-'
                        | '<'
                        | '>'
                        | '('
                        | ')'
                        | '['
                        | ']'
                        | '!'
                        | '*'
                        | '&'
                        | '#'
                        | '='
                )
        }) && w.chars().any(|c| c.is_ascii_alphabetic())
    })
}

/// Read a `name.ext` token. Accepts a path qualifier, so `fibmalloc-core/src/arena.rs:12` yields basename
/// `arena.rs` and qualified `fibmalloc-core/src/arena.rs`, and requires a known extension so a sentence ending
/// in `etc.:` does not become a file.
fn read_file_name<'a>(text: &'a str, b: &'a [u8], at: usize) -> Option<(&'a str, &'a str, usize)> {
    let mut e = at;
    while e < b.len() && (b[e].is_ascii_alphanumeric() || matches!(b[e], b'_' | b'-' | b'.' | b'/'))
    {
        e += 1;
    }
    if e == at {
        return None;
    }
    let tok = &text[at..e];
    let base = tok.rsplit('/').next().unwrap_or(tok);
    let dot = base.rfind('.')?;
    let ext = &base[dot + 1..];
    if !TARGET_EXTS.contains(&ext) {
        return None;
    }
    let stem = &base[..dot];
    if !stem.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') {
        return None;
    }
    // Both forms are returned: the basename for extension classification and display, the full token so a
    // path-qualified citation cannot be answered by a same-named file somewhere else in the tree.
    Some((base, tok, e))
}

fn read_u32(text: &str, b: &[u8], at: usize) -> Option<(u32, usize)> {
    let mut e = at;
    while e < b.len() && b[e].is_ascii_digit() {
        e += 1;
    }
    if e == at {
        return None;
    }
    text[at..e].parse::<u32>().ok().map(|v| (v, e))
}

/// Line N, 1-based, or None past EOF.
pub fn line_at(lines: &[String], n: u32) -> Option<&str> {
    if n == 0 {
        return None;
    }
    lines.get((n - 1) as usize).map(String::as_str)
}

/// Read a file as lines, buffered.
///
/// Streaming through `BufReader::lines` rather than `read_to_string` plus `split('\n')` fixes an off-by-one as
/// well as the I/O shape. A file ending in a newline splits into one extra empty element, so `README.md`, which
/// is 136 lines, reported a length of 137 and a citation to line 137 passed as in range against a file that has
/// no such line. The gate was lenient by exactly one line on every target it checked. `lines()` agrees with
/// `sed -n 'Np'` on the last line, which is the coordinate convention citations actually use.
pub fn read_lines(path: &Path) -> io::Result<Vec<String>> {
    let file = File::open(path)?;
    let mut out = Vec::new();
    for line in BufReader::new(file).lines() {
        out.push(line?);
    }
    Ok(out)
}

/// Walk a file one buffered line at a time, calling `f` with the 1-based line number and its text.
///
/// The scanners never need more than one line at a time, so they should not hold a whole translated unit in
/// memory to read it a sentence at a time. Returns the line count so a caller can tell an empty file from a file
/// it failed to open, which a bare `let _ =` on this result would hide.
pub fn for_each_line(path: &Path, mut f: impl FnMut(u32, &str)) -> io::Result<usize> {
    let file = File::open(path)?;
    let mut n = 0usize;
    for line in BufReader::new(file).lines() {
        let line = line?;
        n += 1;
        f(n as u32, &line);
    }
    Ok(n)
}

/// Write a report through a buffer, flushing explicitly.
///
/// `flush` is called rather than left to `Drop`, because a write error surfacing in a destructor is silently
/// discarded and a gate whose report never reached the disk has produced no evidence. The count is returned so a
/// caller can assert the report was written instead of trusting a void success.
pub fn write_report(path: &Path, findings: &[Finding], summary: &str) -> io::Result<usize> {
    let file = File::create(path)?;
    let mut w = BufWriter::new(file);
    for f in findings {
        writeln!(w, "{f}")?;
    }
    writeln!(w, "{summary}")?;
    w.flush()?;
    Ok(findings.len())
}

/// True for a name whose extension belongs to the C++ side of this project, including a dependency header we
/// are not obliged to hold.
fn is_cxx_name(name: &str) -> bool {
    matches!(name.rsplit('.').next().unwrap_or(""), "cpp" | "hpp" | "h" | "cc" | "c" | "cxx")
}

/// Read-only third-party source trees the documentation cites as evidence.
///
/// Two shapes matter. The rustup toolchains carry the `rust-src` component, which is where std and core live
/// (`library/std/src/sync/mpmc/array.rs`), and the cargo registry carries unpacked crate sources, where libc
/// lives. Both are caches that can be absent or hold several versions, so discovery is best-effort and the
/// caller treats an empty list as "external citations cannot be checked here", never as "there are none".
fn find_external_roots() -> Vec<PathBuf> {
    let mut out = Vec::new();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let Some(home) = home else {
        return out;
    };
    // Every installed toolchain's bundled source, newest first is irrelevant because the candidate check takes
    // the maximum length across all of them; more candidates only ever makes the check more permissive, which
    // is the safe direction for a tool whose failure mode is false positives.
    let tc = home.join(".rustup/toolchains");
    if let Ok(rd) = fs::read_dir(&tc) {
        for e in rd.flatten() {
            let lib = e.path().join("lib/rustlib/src/rust/library");
            if lib.is_dir() {
                out.push(lib);
            }
        }
    }
    if let Ok(rd) = fs::read_dir(home.join(".cargo/registry/src")) {
        for e in rd.flatten() {
            let Ok(cr) = fs::read_dir(&e.path()) else {
                continue;
            };
            for c in cr.flatten() {
                let n = c.file_name().to_string_lossy().into_owned();
                if n.starts_with("libc-") && c.path().is_dir() {
                    out.push(c.path().join("src"));
                }
            }
        }
    }
    out
}

/// True when a bare name exists somewhere under an external tree, meaning the citation was pointing at std or
/// libc rather than at a file we deleted.
///
/// Memoised per name. A walk of the whole standard library costs tens of milliseconds, and an audit makes
/// thousands of classification decisions, so without this the gate would be slower than the build it guards.
fn in_external_tree(repo: &Repo, name: &str, memo: &mut BTreeMap<String, bool>) -> bool {
    if let Some(v) = memo.get(name) {
        return *v;
    }
    // Depth is bounded and the search stops at the first hit: the question is only whether the author could
    // have meant an external file, not which one, because a name this generic cannot be pinned to a single
    // candidate without the path qualifier the citation does not carry.
    let hit = repo.external_roots().iter().any(|base| find_by_name(base, name, 8).is_some());
    memo.insert(name.to_string(), hit);
    hit
}

/// One candidate target file with its contents loaded.
struct Candidate {
    path: PathBuf,
    lines: Vec<String>,
}

/// Audit the repository's citations for structural soundness: resolvable, in range, not reversed, anchored.
///
/// Parsing is separated from checking so each target file is read exactly once. Reading a target per citation
/// cloned a whole source file for every mention of it, which turned a few thousand citations into hundreds of
/// megabytes of copying and made the gate slower than the thing it gates.
pub fn audit(repo: &Repo) -> (Tally, Vec<Finding>) {
    let mut tally = Tally::default();
    let mut findings = Vec::new();
    let mut cites: Vec<(Citation, Vec<PathBuf>)> = Vec::new();
    // Memoised because a miss costs a walk of the whole standard library, and the corpus cites the same absent
    // names seventeen times over.
    let mut seen_external: BTreeMap<String, bool> = BTreeMap::new();

    for path in repo.scan_files() {
        // A scan that reports files scanned but silently failed to read them is the vacuous-green failure this
        // tool exists to prevent, so read failures are counted apart from successes rather than discarded.
        match for_each_line(&path, |lineno, line| {
            if !line.contains(':') {
                return;
            }
            // An exempted line is counted rather than passed over silently, so the number of suppressions is
            // visible next to the number of findings.
            if line.contains(IGNORE_MARKER) {
                tally.ignored_lines += 1;
                return;
            }
            tally.lines_scanned += 1;
            let site = Site { path: path.clone(), line: lineno, text: line.to_string() };
            for cite in parse_clusters(line, site) {
                tally.clusters += 1;
                tally.coords += cite.coords.len();
                if cite.anchors.is_empty() {
                    tally.without_anchor += 1;
                } else {
                    tally.with_anchor += 1;
                }
                let cands = repo.candidates(&cite);
                if cands.is_empty() {
                    // Three-way, and the categories matter more than the count. A C++ header we do not hold is
                    // unvendored; a bare name that lives only deep inside std or libc cannot be pinned to one
                    // file and is external; a file of ours that is absent means a document cites something we
                    // deleted or renamed, which is the case this gate is allowed to fail on. The first two are
                    // classified by name and location rather than by whether a scratch checkout happens to
                    // exist, so the verdict does not change when someone wipes a cache directory.
                    let kind = if is_cxx_name(&cite.file) {
                        Kind::Unvendored
                    } else if in_external_tree(repo, &cite.file, &mut seen_external) {
                        Kind::External
                    } else {
                        Kind::Unresolved
                    };
                    push(
                        &mut tally,
                        &mut findings,
                        &cite,
                        cite.coords[0],
                        kind,
                        format!("no file {} (cited at {})", cite.file, cite.site.at(repo.root())),
                    );
                    continue;
                }
                tally.ours += 1;
                if cands.len() > 1 {
                    tally.ambiguous += 1;
                }
                cites.push((cite, cands));
            }
        }) {
            Ok(_) => tally.files_scanned += 1,
            Err(_) => tally.read_errors += 1,
        }
    }

    // One read per distinct path across every citation and every candidate.
    let mut loaded: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
    for (_, cands) in &cites {
        for p in cands {
            if !loaded.contains_key(p)
                && let Ok(v) = read_lines(p)
            {
                loaded.insert(p.clone(), v);
            }
        }
    }

    for (cite, cands) in &cites {
        let list: Vec<Candidate> = cands
            .iter()
            .filter_map(|p| {
                loaded.get(p).cloned().map(|lines| Candidate { path: p.clone(), lines })
            })
            .collect();
        if list.is_empty() {
            continue;
        }
        check(repo, &mut tally, &mut findings, cite, &list);
    }

    findings.sort();
    (tally, findings)
}

/// A summary for a run that examined nothing.
///
/// The retired shell gate hit this three times within an hour: a copy run from a directory whose root held no
/// documents printed `0 citations` and exited 0, which reads as a pass and is an unrun check. The replacement
/// has to refuse that shape structurally rather than rely on the next caller remembering to, so the condition is
/// a named function here and a gate test asserts on it.
pub fn vacuous_reason(t: &Tally) -> Option<String> {
    if t.files_scanned == 0 {
        return Some("no citing documents found; nothing was checked".to_string());
    }
    if t.clusters == 0 {
        return Some(
            "documents were read but no citation parsed; the scanner is not matching".to_string(),
        );
    }
    // Everything parsed but nothing resolved means coordinates were checked against no file at all. Absent
    // targets are a legitimate outcome, so this fires only when there were also none of those to account for
    // the clusters, which is the signature of broken resolution rather than an unvendored corpus.
    if t.compared == 0 && t.unresolved_targets == 0 && t.unvendored == 0 {
        return Some(format!(
            "{} clusters parsed but none reached a target file; resolution is broken",
            t.clusters
        ));
    }
    if t.read_errors > 0 {
        return Some(format!(
            "{} file(s) could not be read; the audit covers less of the tree than the counts imply",
            t.read_errors
        ));
    }
    None
}

/// Sort and equality use the same key: kind, then citing location, then coordinate. Equality is deliberately
/// about *identity* of a finding rather than its message, so two findings at the same place with different
/// details stay distinguishable in a sorted list while dedup by location remains meaningful.
impl PartialEq for Finding {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl Eq for Finding {}

impl Finding {
    fn key(&self) -> (Kind, String, u32, u32) {
        (
            self.kind,
            self.citation.site.path.display().to_string(),
            self.citation.site.line,
            self.coord.line,
        )
    }
}

impl Ord for Finding {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.key().cmp(&other.key())
    }
}

impl PartialOrd for Finding {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Check one citation against every file its name could denote.
///
/// The whole function is written as "report only what is true of all candidates", because an ambiguous basename
/// is normal here: `README.md:229` might mean upstream's or ours, and a finding that is only true of one of them
/// is not a defect, it is the tool having guessed. A fabricated coordinate fails against every candidate, so
/// this rule keeps the signal and drops the noise.
fn check(
    repo: &Repo,
    tally: &mut Tally,
    findings: &mut Vec<Finding>,
    cite: &Citation,
    cands: &[Candidate],
) {
    // Reversed ranges need no target at all: `:648`-`:630` is wrong wherever it is written, and this is the
    // class the retired gate was structurally blind to because it never parsed the second coordinate.
    if let (Some(s), Some(e)) = (
        cite.coords.iter().find(|c| c.role == Role::Start),
        cite.coords.iter().find(|c| c.role == Role::End),
    ) && e.line < s.line
    {
        push(
            tally,
            findings,
            cite,
            *e,
            Kind::ReversedRange,
            format!(
                "{} range runs backwards :{} to :{} (cited at {})",
                cite.file,
                s.line,
                e.line,
                cite.site.at(repo.root())
            ),
        );
    }

    // A coordinate is broken only when it is past the end of EVERY file the name could denote, which is the
    // invariant `candidates` exists to establish: a fabricated line number fails whichever file the author
    // meant, while an ambiguous name such as `README.md` stops producing a false positive. Taking the minimum
    // size instead, as an earlier draft of this function did, makes the check stricter than its own contract and
    // re-imports exactly the ambiguity bug the candidate list was built to remove.
    let longest = cands.iter().map(|c| c.lines.len()).max().unwrap_or(0);
    let sizes: Vec<usize> = cands.iter().map(|c| c.lines.len()).collect();

    // A range is one claim spanning several lines, so its anchor must appear somewhere in the span rather than
    // at each endpoint: `runs.rs:642-647` describing a function whose closing brace carries no identifier is
    // still correct. A comma continuation is a separate claim about a separate line, so there each coordinate
    // is checked on its own. Collapsing the two into "check every number independently" reports correct ranges
    // as stale, which is how a gate gets ignored.
    if cite.is_range() {
        for c in &cite.coords {
            tally.compared += 1;
            if c.line as usize > longest {
                push(
                    tally,
                    findings,
                    cite,
                    *c,
                    Kind::OutOfRange,
                    format!(
                        "{} {} exceeds every candidate (line counts {:?}) (cited at {})",
                        cite.file,
                        c,
                        sizes,
                        cite.site.at(repo.root())
                    ),
                );
            }
        }
        if !cite.anchors.is_empty() {
            let lo = cite.coords.iter().map(|c| c.line).min().unwrap_or(1);
            let hi = cite.coords.iter().map(|c| c.line).max().unwrap_or(1);
            let hit = cands.iter().any(|cand| {
                (lo.max(1)..=hi.min(cand.lines.len() as u32))
                    .filter_map(|k| line_at(&cand.lines, k))
                    .any(|t| cite.anchors.iter().any(|a| t.contains(a.as_str())))
            });
            if !hit {
                // Report against the range start, the coordinate a reader lands on first.
                if let Some(start) = cite.coords.iter().find(|c| c.role == Role::Start).copied() {
                    push(
                        tally,
                        findings,
                        cite,
                        start,
                        Kind::AnchorMiss,
                        format!(
                            "{} range :{}..:{} holds none of {:?} in {} candidate file(s) (cited at {})",
                            cite.file,
                            lo,
                            hi,
                            cite.anchors,
                            cands.len(),
                            cite.site.at(repo.root())
                        ),
                    );
                }
            }
        }
        return;
    }

    for c in &cite.coords {
        tally.compared += 1;
        if c.line as usize > longest {
            push(
                tally,
                findings,
                cite,
                *c,
                Kind::OutOfRange,
                format!(
                    "{} {} exceeds every candidate (line counts {:?}) (cited at {})",
                    cite.file,
                    c,
                    sizes,
                    cite.site.at(repo.root())
                ),
            );
            continue;
        }
        if cite.anchors.is_empty() {
            continue;
        }
        let centre = c.line as i64;
        let hit = cands.iter().any(|cand| {
            (-ANCHOR_WINDOW..=ANCHOR_WINDOW).any(|off| {
                line_at(&cand.lines, (centre + off).max(1) as u32)
                    .is_some_and(|t| cite.anchors.iter().any(|a| t.contains(a.as_str())))
            })
        });
        if !hit {
            let shown =
                cands.iter().filter_map(|cand| line_at(&cand.lines, c.line)).next().unwrap_or("");
            push(
                tally,
                findings,
                cite,
                *c,
                Kind::AnchorMiss,
                format!(
                    "{} {} reads {:?}; none of {:?} appears within {ANCHOR_WINDOW} line(s) of it in {} candidate file(s) (cited at {})",
                    cite.file,
                    c,
                    trimmed(shown),
                    cite.anchors,
                    cands.len(),
                    cite.site.at(repo.root())
                ),
            );
        }
    }
}

fn push(
    tally: &mut Tally,
    findings: &mut Vec<Finding>,
    cite: &Citation,
    coord: Coord,
    kind: Kind,
    detail: String,
) {
    findings.push(Finding { citation: cite.clone(), coord, kind, detail, suggests: Vec::new() });
    kind.count(tally);
    tally.findings += 1;
}

pub fn trimmed(s: &str) -> String {
    let t = s.trim();
    let n = t.chars().count();
    if n > 60 {
        let cut: String = t.chars().take(60).collect();
        format!("{cut}...")
    } else {
        t.to_string()
    }
}

/// Contents of a path at a revision. None covers both a bad revision and a file added after it, which is the
/// case where there is nothing to have drifted.
pub fn git_show(repo: &Repo, rev: &str, path: &Path) -> Option<Vec<String>> {
    let rel = path.strip_prefix(repo.root()).unwrap_or(path);
    let spec = format!("{rev}:{}", rel.display());
    let out = Command::new("git").arg("-C").arg(repo.root()).args(["show", &spec]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    // Counted with `lines()` semantics rather than `split('\n')`, to match `read_lines`: the two sides of a
    // drift comparison must agree on what the last line number is, or every citation to a file's final line
    // reads as a change. Mixing the two would report phantom drift on unchanged files.
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    Some(text.lines().map(str::to_string).collect())
}

/// Where a line of text now lives, given where it used to be. This is the capability whose absence drove the
/// hand arithmetic that produced the bad repairs.
///
/// Matching is on trimmed text. When the old line is not unique the candidate nearest the original coordinate
/// wins, because a pure insertion above moves every later line down by a constant; an identical short line such
/// as `}` elsewhere in the file is noise, not a destination.
pub fn relocate(old_lines: &[String], new_lines: &[String], n: u32) -> Vec<u32> {
    let Some(needle) = line_at(old_lines, n).map(|s| s.trim().to_string()) else {
        return Vec::new();
    };
    if needle.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<u32> = new_lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.trim() == needle)
        .map(|(i, _)| (i + 1) as u32)
        .collect();
    if hits.len() > 1 {
        hits.sort_by_key(|h| (h.abs_diff(n), *h));
        hits.truncate(1);
    }
    hits
}

/// Compare each cited coordinate against a baseline revision and report the coordinate it should now hold.
/// Unlike the retired gate, which flagged a stale citation and stopped, this returns an actionable suggestion
/// per finding, which is the difference between an audit and a chore.
///
/// Both the working tree and the baseline blob are read once per distinct target and reused, because a
/// repository of this size cites the same half dozen sources thousands of times.
pub fn drift(repo: &Repo, baseline: &str) -> (Tally, Vec<Finding>) {
    let (mut tally, mut findings) = audit(repo);
    let mut cur_cache: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
    let mut base_cache: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
    for path in repo.scan_files() {
        let Ok(text) = read_lines(&path) else {
            continue;
        };
        for (i, line) in text.iter().enumerate() {
            let line = line.as_str();
            if !line.contains(':') {
                continue;
            }
            // Drift honours the same exemption as the structural audit: a line refuting a fabricated citation
            // has no meaningful baseline comparison, and scoring such lines as stale is part of how the retired
            // drift stage earned its false confidence.
            if line.contains(IGNORE_MARKER) {
                tally.ignored_lines += 1;
                continue;
            }
            let site = Site { path: path.clone(), line: (i + 1) as u32, text: line.to_string() };
            for cite in parse_clusters(line, site) {
                // Drift is a comparison against this repository's own history, so only a candidate inside the
                // working tree can be diffed; an upstream header has no blob in this git object store.
                let Some(p) =
                    repo.candidates(&cite).into_iter().find(|c| c.starts_with(repo.root()))
                else {
                    continue;
                };
                if !cur_cache.contains_key(&p) {
                    let Some(v) = read_lines(&p).ok() else { continue };
                    cur_cache.insert(p.clone(), v);
                }
                if !base_cache.contains_key(&p)
                    && let Some(v) = git_show(repo, baseline, &p)
                {
                    base_cache.insert(p.clone(), v);
                }
                let (Some(cur), Some(base)) = (cur_cache.get(&p), base_cache.get(&p)) else {
                    continue;
                };
                for c in &cite.coords {
                    let (Some(b), Some(n)) = (line_at(&base, c.line), line_at(&cur, c.line)) else {
                        continue;
                    };
                    if b.trim() == n.trim() {
                        continue;
                    }
                    tally.compared += 1;
                    let suggests = relocate(&base, &cur, c.line);
                    findings.push(Finding {
                        citation: cite.clone(),
                        coord: *c,
                        kind: Kind::Drift,
                        detail: format!(
                            "{} {} held {:?} at {baseline}, now {:?} (cited at {})",
                            cite.file,
                            c,
                            trimmed(b),
                            trimmed(n),
                            cite.site.at(repo.root())
                        ),
                        suggests,
                    });
                    Kind::Drift.count(&mut tally);
                    tally.findings += 1;
                }
            }
        }
    }
    findings.sort();
    (tally, findings)
}
