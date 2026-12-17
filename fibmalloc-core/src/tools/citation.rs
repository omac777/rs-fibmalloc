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

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, OnceLock};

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
    /// Cited target files that resolved to a path but could not be read, so their coordinates were range-checked
    /// against nothing. Counted apart from `read_errors` because the two need different responses: a citing file
    /// that will not open means the scanner missed citations, while a target that will not open means found
    /// citations went unverified. Both silently reduce coverage, and both are visible here rather than inferred.
    pub target_read_errors: usize,
    /// Clusters pointing into a read-only third-party tree that could not be pinned to one file there. See
    /// `Kind::External`; the count matters because it bounds what a green audit actually proved.
    pub external: usize,
    /// Lines exempted by `IGNORE_MARKER`. Tracked because a falling hard count can otherwise be produced by a
    /// rising suppression count, and the summary has to distinguish repairs from cover-ups.
    pub ignored_lines: usize,
    /// Coordinates whose content was actually compared against a baseline revision. Only `drift` sets this.
    ///
    /// It is separate from `compared`, which counts coordinate range checks against the working tree: without
    /// it, a drift run that fetched no baseline blob at all (bad revision, no `.git`, dead batch stream)
    /// reports exactly the same numbers as a run that checked 2328 coordinates and found them all faithful.
    /// That is the vacuous-green failure in its most dangerous form, because it is indistinguishable from
    /// success in the only output a CI job reads.
    pub drift_compared: usize,
    /// True when the caller asked for a baseline comparison. Combined with `drift_compared == 0` this makes an
    /// empty drift run detectable, while a plain audit (which never compares) stays non-vacuous.
    pub drift_attempted: bool,
    /// Baseline blob requests that failed because the git stream died rather than because a path was absent.
    /// Non-zero means the comparison stopped partway, so the drift count below it is a lower bound, not a
    /// verdict.
    pub git_batch_errors: usize,
}

impl Tally {
    /// A summary that cannot be read as a pass when nothing was examined.
    ///
    /// Delegates to `vacuous_reason` so the boolean the tests assert on and the message the binary prints
    /// cannot drift apart. The earlier definition here was `clusters == 0 || compared == 0`, which contradicted
    /// the richer check below and would have failed a legitimate audit whose targets were all unvendored.
    pub fn is_vacuous(&self) -> bool {
        vacuous_reason(self).is_some()
    }

    /// Prose summary: every counter under its name, in the order a reader should see them.
    ///
    /// Delegates to `fields` so the prose summary and the JSON object cannot name different subsets of `Tally`.
    /// The two used to spell the names out separately, which meant a counter added to the struct could appear in
    /// the human output and silently never reach the machine-readable one.
    pub fn describe(&self) -> String {
        let mut out = String::new();
        for (name, value) in self.fields() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&format!("{name}={value}"));
        }
        out
    }

    /// Every counter on the tally, in one place. Scope first, then how much was comparable, then suppression,
    /// then findings by kind.
    ///
    /// The length is spelled out so that adding a field is a compile error here rather than a silently short
    /// array: a counter that never reaches `fields()` never reaches the report or the JSON, and a gate written
    /// against it would be asserting on a number nobody can observe.
    pub fn fields(&self) -> [(&'static str, usize); 24] {
        [
            ("files", self.files_scanned),
            ("lines", self.lines_scanned),
            ("clusters", self.clusters),
            ("coords", self.coords),
            ("anchored", self.with_anchor),
            ("unanchored", self.without_anchor),
            ("ours", self.ours),
            ("upstream", self.upstream),
            ("compared", self.compared),
            ("ignored", self.ignored_lines),
            ("ambiguous", self.ambiguous),
            ("read_errors", self.read_errors),
            ("target_read_errors", self.target_read_errors),
            ("findings", self.findings),
            ("out_of_range", self.out_of_range),
            ("unresolved", self.unresolved_targets),
            ("unvendored", self.unvendored),
            ("external", self.external),
            ("anchor_miss", self.anchor_miss),
            ("reversed", self.reversed_range),
            ("drift", self.drift),
            ("drift_compared", self.drift_compared),
            ("drift_attempted", self.drift_attempted as usize),
            ("git_batch_errors", self.git_batch_errors),
        ]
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
    /// Basename index over the upstream tree, consulted instead of walking it per citation.
    upstream_index: NameIndex,
    /// One index per external tree, for the same reason. Kept parallel to `external` rather than folded into a
    /// map so the reported root list and the consulted index list cannot disagree about which trees exist.
    external_indexes: Vec<NameIndex>,
}

impl Repo {
    pub fn open(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref().to_path_buf();
        let upstream = find_upstream(&root);
        let upstream_index = NameIndex::new(upstream.clone().unwrap_or_default());
        let external = find_external_roots();
        let external_indexes = external.iter().cloned().map(NameIndex::new).collect();
        Self {
            src: root.join("fibmalloc-core/src"),
            upstream_index,
            external_indexes,
            upstream,
            external,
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
        note_resolution();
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
            // Deeper nesting, bounded: micron's headers are cited by bare basename, so a fixed probe list is
            // not enough. Answered from the per-root index rather than a walk per name, which is what turned
            // 3886 searches over the same directories into 3886 map lookups. Depth 5 is the limit the previous
            // search used, kept so a header nested deeper than that is still treated as unresolved rather than
            // silently accepted as a target.
            if out.is_empty() {
                for hit in self.upstream_index.find(name, 5) {
                    push_file(&mut out, hit);
                }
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

/// Memoised candidate lists, keyed by the basename a citation spelled and holding the answers per qualified
/// spelling. `Arc<[PathBuf]>` so a shared answer is one increment rather than a clone of a dozen paths.
type MemoEntries = Vec<(String, Arc<[PathBuf]>)>;

/// Memo for `Repo::candidates_cached`, holding everything the resolution is allowed to read.
///
/// Both the basename and the as-written qualifier are part of the identity, because they deliberately resolve
/// differently: `arena.rs` searched bare may match several roots, while `fibmalloc-core/src/arena.rs` is
/// pinned to one. Keying on the basename alone would let the first citation seen for a name decide the answer
/// for every later spelling of it, which is the same class of bug the qualified-path check exists to prevent.
///
/// Shelved by basename with the spellings linear inside, rather than a map on a tuple key, so a lookup borrows
/// the citation's own strings. A tuple key needs an owned copy per lookup, and with ~1700 clusters against ~40
/// distinct names that is thousands of allocations made purely to discover an answer already in the map.
/// A single name is cited in only a handful of spellings, so the inner scan stays short.
///
/// The answer is handed back as an `Arc` slice instead of a borrow or a `Vec` clone because callers keep the
/// resolved list alongside its citation across two passes: parsing, then range-checking once the target files
/// are read. A borrow would fight the memo's own mutability in the first pass, and a `Vec` clone would allocate
/// on every one of the ~1700 hits, which is the cost being removed. A reference count is one increment.
#[derive(Default)]
pub struct CandidateMemo {
    by_name: BTreeMap<String, MemoEntries>,
}

impl CandidateMemo {
    /// Cached resolution: compute `f` once per distinct (basename, spelling) pair and hand back the stored
    /// list on every later sighting. An empty slice answers a name no candidate file matches, so callers can
    /// treat "nothing" uniformly without a second lookup.
    pub fn get_or_insert_with(
        &mut self,
        cite: &Citation,
        resolve: impl FnOnce(&Citation) -> Vec<PathBuf>,
    ) -> Arc<[PathBuf]> {
        // Looked up by `&str` so a hit allocates nothing. Going through `entry` would clone the basename on
        // every cluster, which is the cost this memo exists to remove; a key is built only the first time a
        // name is seen.
        let miss = self
            .by_name
            .get(cite.file.as_str())
            .is_none_or(|s| !s.iter().any(|(q, _)| q == &cite.qualified));
        if miss {
            let paths: Arc<[PathBuf]> = resolve(cite).into();
            self.by_name
                .entry(cite.file.clone())
                .or_default()
                .push((cite.qualified.clone(), paths));
        }
        self.by_name
            .get(cite.file.as_str())
            .and_then(|s| s.iter().rev().find(|(q, _)| q == &cite.qualified))
            .map_or_else(|| Arc::from(Vec::new()), |(_, p)| p.clone())
    }
}

/// Counts the work the resolver actually did, so a performance regression can be gated on a number rather
/// than on a wall-clock measurement. Timings on this machine vary by more than a factor of two between the
/// same binary and the same tree (11 ms and 520 ms were both observed for one audit as files landed), and a
/// gate that compares against a noisy threshold either flakes or is set so loose it never fires. Call counts
/// are exact, so `gate_resolver_work_sam` can assert an upper bound that only a real regression can break.
///
/// One field per mechanism whose failure mode is otherwise invisible:
///
/// * `walks`: times a tree was walked to build an index. The index is built once per root, so this stays small
///   and its growth is the signal that reuse broke.
/// * `resolutions`: candidate resolutions past the extension filter. Each costs roughly a dozen `join`
///   allocations and a dozen `is_file` stats, so this is the counter that tracks cost. The corpus has ~1800
///   clusters against ~160 distinct spellings, so a run resolving near the cluster count has thrown away the
///   memo.
/// * `blob_fetches` and `batch_processes`: counted together because the interesting quantity is their ratio.
///   Many blobs through one process is batching; one blob per process is the `git show` loop that cost ~500 ms,
///   and wall-clock alone cannot tell a small batched run from an accidentally unbatched one.
/// * `names_queried`: index lookups by name, kept because a near-per-cluster value means a caller is asking the
///   index instead of the memo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Work {
    /// Index lookups performed by name.
    pub names_queried: usize,
    /// Tree walks performed to build an index.
    pub walks: usize,
    /// Baseline blobs requested from git.
    pub blob_fetches: usize,
    /// Candidate resolutions that got past the extension filter.
    pub resolutions: usize,
    /// Batch processes started.
    pub batch_processes: usize,
}

// Counters are thread-local, which is what makes them usable as gate assertions.
//
// They were `static AtomicUsize` first, and that was wrong: the test harness runs cases on separate threads
// in one process, so a global counter sums every test that audits the tree. `gate_resolver_work_sam` then
// failed with 425 resolutions while the same test run alone reported a passing number, and the failure was
// scheduling-dependent, which is worse than no assertion at all because it teaches people to re-run rather
// than to read.
//
// Per-thread is the right scope for the quantity being measured, which is "what did this one audit do", and
// the engine never spawns a thread of its own, so an audit cannot scatter its counts across workers. Each
// increment sits on a path that already allocates or stats: an index query, a tree walk, a blob fetch, a
// process spawn. None of them run per line, so the `Cell` access is free next to the work it observes.
thread_local! {
    static COUNTERS: Cell<Work> = const { Cell::new(Work {
        names_queried: 0,
        walks: 0,
        blob_fetches: 0,
        resolutions: 0,
        batch_processes: 0,
    }) };
}

/// Add one to a single counter. `field` names which, so call sites read as intent.
fn bump(field: fn(&mut Work)) {
    COUNTERS.with(|c| {
        let mut w = c.get();
        field(&mut w);
        c.set(w);
    });
}

pub(crate) fn note_name_queried() {
    bump(|w| w.names_queried += 1);
}
pub(crate) fn note_walk() {
    bump(|w| w.walks += 1);
}
pub(crate) fn note_blob_fetch() {
    bump(|w| w.blob_fetches += 1);
}
pub(crate) fn note_resolution() {
    bump(|w| w.resolutions += 1);
}
pub(crate) fn note_batch_process() {
    bump(|w| w.batch_processes += 1);
}

/// Reset the counters for this thread, so an assertion bounds one audit instead of everything the thread has
/// done. Only meaningful immediately before the run being measured.
pub fn reset_counters() {
    COUNTERS.with(|c| c.set(Work::default()));
}

/// Snapshot of this thread's counters.
pub fn counters() -> Work {
    COUNTERS.with(Cell::get)
}

/// Basename to (depth, path) for one tree, filled on first use and shared. `Arc` so cloning an index keeps the
/// same walk rather than re-running it.
type NameEntries = BTreeMap<String, Vec<(u32, PathBuf)>>;

/// Basename-to-paths index over one directory tree, built at most once per root.
///
/// This replaced a bounded-depth recursive search that ran once per unresolved citation. The bound was the
/// wrong lever: it limited how deep a single search went, not how many searches happened. A run over this
/// repository issued 3886 of them, each re-reading the same directories, which is why an audit that should
/// cost milliseconds cost half a second. Walking once and answering from memory turns that into a lookup.
///
/// Depth is recorded per entry rather than enforced by refusing to descend, so each call site keeps its own
/// limit. The upstream search wants depth 5 and the external search wants 8; a single flat set of names would
/// have quietly widened the first into the second, and a deeper match would then be accepted as a citation
/// target where the old code would have called the citation unvendored.
///
/// All matches are kept, not the first found. The old search returned whichever hit came first in
/// `read_dir` order, which is filesystem-dependent; a name present in two directories resolved to an
/// arbitrary one, and the coordinate check then ran against a file the author may not have meant. Answering
/// with every candidate means the invariant "fails only when impossible for all of them" does the work
/// instead, which is both deterministic and less likely to report a good citation as broken.
#[derive(Clone, Debug)]
struct NameIndex {
    root: PathBuf,
    inner: Arc<OnceLock<NameEntries>>,
}

impl NameIndex {
    /// Cheap and lazy: nothing is read until the first query, because most runs never resolve a bare name
    /// outside the fixed probe directories.
    fn new(root: PathBuf) -> Self {
        Self { root, inner: Arc::new(OnceLock::new()) }
    }

    fn entries(&self) -> &BTreeMap<String, Vec<(u32, PathBuf)>> {
        self.inner.get_or_init(|| {
            note_walk();
            let mut map: BTreeMap<String, Vec<(u32, PathBuf)>> = BTreeMap::new();
            // One recursion budget for the widest use (external, depth 8). Narrower callers filter on the
            // recorded depth, so this does not change any answer, only how far the walk is willing to go.
            // The root is marked visited before the walk starts. Without that, a link anywhere in the tree
            // pointing back at the root would begin a fresh walk of it, and depth would eventually stop the
            // cycle only after duplicating most of the index.
            let mut visited = vec![self.root.canonicalize().unwrap_or_else(|_| self.root.clone())];
            walk_into(0, MAX_INDEX_DEPTH, &mut map, &self.root, &mut visited);
            map
        })
    }

    /// Paths at or above `depth` with this basename, sorted so the answer does not depend on readdir order.
    fn find(&self, name: &str, depth: u32) -> Vec<PathBuf> {
        note_name_queried();
        let mut hits: Vec<PathBuf> = self
            .entries()
            .get(name)
            .map(|v| v.iter().filter(|(d, _)| *d <= depth).map(|(_, p)| p.clone()).collect())
            .unwrap_or_default();
        hits.sort();
        hits
    }

    /// Whether the tree holds this basename at any depth, for the "is this citation about std?" question,
    /// which is a membership test rather than a resolution and so takes no position as an answer.
    fn has(&self, name: &str, depth: u32) -> bool {
        note_name_queried();
        self.entries().get(name).is_some_and(|v| v.iter().any(|(d, _)| *d <= depth))
    }
}

/// Deepest level an index is willing to record. The external trees are rooted at `.../library` and `.../libc
/// -x.y.z/src`, and the old search used depth 8 there, so this keeps the union of what callers asked for.
const MAX_INDEX_DEPTH: u32 = 8;

/// Records every file under `dir` by basename, to the depth `max`.
///
/// Recursion is bounded by `max` (eight), so depth is not a stack risk; symlink loops are, and they are
/// handled by the `visited` set rather than by depth, because a rustup toolchain reaches the standard library
/// through links and a walk that follows one back on itself never terminates.
///
/// `.git` is skipped. It is not a citation target, and including it both wasted reads on every one of the
/// thousands of former searches and let a name inside object storage count as evidence that a citation was
/// vendored somewhere. Only a `.git` *directory* is skipped: a `.git` file, which is what a submodule or a
/// linked worktree leaves behind, is still recorded, because it has a name a citation could legitimately use.
///
/// Entries are classified with `Path::is_dir`, which is one stat each. That is deliberate: `DirEntry::file_type`
/// avoids the stat by reading the `d_type` field `readdir` already returns, and it measured about a third faster
/// on the standard library tree, but it reports a symlink as a symlink rather than as what it points at, so
/// following links needs a second resolution anyway. The stat is the cheaper thing to keep than the branch is
/// to get wrong, and correctness here is not measured in milliseconds.
fn walk_into(
    depth: u32,
    max: u32,
    map: &mut NameEntries,
    dir: &Path,
    visited: &mut Vec<PathBuf>,
) {
    if depth >= max {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut subs = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        let name = match p.file_name().and_then(|n| n.to_str()) {
            Some(n) => n.to_string(),
            None => continue,
        };
        if p.is_dir() {
            if name != ".git" {
                subs.push(p);
            }
        } else {
            // Keyed on the exact file name, never a stem. `mod.rs` and a directory called `mod` must not
            // collide, and a citation always names the file it means.
            map.entry(name).or_default().push((depth + 1, p));
        }
    }
    for d in subs {
        // A directory reached by two different links is the same directory; walking it twice would double the
        // index and, for a cycle, loop forever. Canonicalising compares the target, not the path written.
        let key = d.canonicalize().unwrap_or_else(|_| d.clone());
        if visited.iter().any(|v| v == &key) {
            continue;
        }
        visited.push(key);
        walk_into(depth + 1, max, map, &d, visited);
    }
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
        while let Some((sep, num_at)) = read_separator(b, k) {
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
/// The corpus names a file once and then writes the rest of the coordinates bare, as in `arena.rs` followed by
/// `:151`, `:197`, `:393` and `:156`, so a bare-word connector is part of the grammar and not noise. `to` never
/// appears in that position, so it is deliberately absent rather than speculative.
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

/// Whether a line can possibly carry a citation, used to skip ~70% of scanned lines before any parsing.
///
/// The condition is necessary, not merely likely: `parse_clusters` only ever emits a coordinate when
/// `read_u32` succeeds at the byte immediately after a colon, and `read_u32` returns `None` unless that byte is
/// an ASCII digit. So a line with no `:` followed by a digit cannot yield a citation however the rest of the
/// line reads, and skipping it cannot hide a broken citation.
///
/// Getting this wrong would be the worst possible failure for this tool, because a prefilter that is too
/// eager produces a green run that quietly stopped checking. `gate_prefilter_is_conservative_sam` therefore
/// does not test this function directly: it runs the real parser over every scanned line with and without the
/// filter and asserts the citation sets are identical, so the claim is checked against the parser's actual
/// behaviour rather than against my reading of it.
pub fn may_have_citation(line: &str) -> bool {
    let b = line.as_bytes();
    b.windows(2).any(|w| w[0] == b':' && w[1].is_ascii_digit())
}

/// Line N, 1-based, or None past EOF.
pub fn line_at(lines: &[String], n: u32) -> Option<&str> {
    if n == 0 {
        return None;
    }
    lines.get((n - 1) as usize).map(String::as_str)
}

/// Split raw file or blob bytes into the lines a citation coordinate numbers, into a caller-owned `Vec`.
///
/// `str::lines` semantics rather than `split('\n')`: a file ending in a newline yields no trailing empty line,
/// and a trailing `\r` is dropped only when a `\n` was dropped with it. That is the same rule `BufRead::lines`
/// applies, which is what makes this agree with the two file readers by construction rather than by coincidence.
/// The agreement matters because a drift comparison matches working line N against baseline line N: it reads the
/// same file two ways, the working copy through `read_lines` and the baseline through `BlobBatch`, and any
/// disagreement about where a line ends reports drift in every citation in an affected file and points each
/// suggestion at a coordinate that does not exist. That is a contract between functions the type system cannot
/// check, so `gate_line_endings_agree_across_drift_sam` checks it, including the cases a naive trim gets wrong:
/// a bare `\r` at end of file is content, and a run of carriage returns is not a terminator repeated.
///
/// Invalid UTF-8 is decoded lossy here, deliberately unlike `read_lines`. A blob arrives from git as bytes with
/// no guarantee attached, and dropping a whole baseline file over one stray byte would silently shrink drift
/// coverage; line counting is a byte-level property, so the coordinates stay right either way.
///
/// Takes the destination so `BlobBatch` can keep one `Vec` for a whole run, whose capacity survives the clear,
/// rather than allocating a fresh one per blob.
pub fn fill_lines(bytes: &[u8], out: &mut Vec<String>) {
    out.clear();
    out.extend(String::from_utf8_lossy(bytes).lines().map(str::to_string));
}

/// Convenience wrapper over `fill_lines` for a caller that wants ownership.
pub fn split_lines(bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    fill_lines(bytes, &mut out);
    out
}

/// Read a file as lines, buffered.
///
/// Streaming through a `BufReader` rather than `read_to_string` plus `split('\n')` fixes an off-by-one as well
/// as the I/O shape. A file ending in a newline splits into one extra empty element, so `README.md`, which is
/// 136 lines, reported a length of 137 and a citation to line 137 passed as in range against a file that has no
/// such line. The gate was lenient by exactly one line on every target it checked. `lines()` agrees with
/// `sed -n 'Np'` on the last line, which is the coordinate convention citations actually use, and it strips the
/// trailing end-of-line characters from every line so the stored text is content and nothing else.
///
/// Lines are retained because a coordinate is resolved by number, which needs them resident. Each kept line
/// costs one allocation sized to that line, managed by `BufReader`.
///
/// A file that is not valid UTF-8 returns `Err` instead of decoding lossily, which is the safer contract for
/// this tool: the caller counts it in `Tally::read_errors`, and `vacuous_reason` refuses to certify a run that
/// could not read a file, so a stray binary byte cannot silently shrink coverage while the counts still look
/// green. Lossy decoding would invent line content for bytes no reader can render. The tracked scan set is
/// currently all-UTF-8 (84 files, 0 failures), so nothing real is dropped.
pub fn read_lines(path: &Path) -> io::Result<Vec<String>> {
    let file = File::open(path)?;
    BufReader::new(file).lines().collect()
}

/// Walk a file one buffered line at a time, calling `f` with the 1-based line number and its text.
///
/// The scanners never need more than one line at a time, so they should not hold a whole translated unit in
/// memory to read it a sentence at a time. Returns the line count so a caller can tell an empty file from a file
/// it failed to open, which a bare `let _ =` on this result would hide.
///
/// Iterates `BufReader::lines` exactly as `read_lines` does, so the function that finds the citations and the
/// function that reads the targets a drift run compares them against number lines identically by construction
/// rather than by two implementations that happen to agree today.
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
            let path = e.path();
            let Ok(cr) = fs::read_dir(&path) else {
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
/// Consulted from the per-root indexes. The memo that used to sit here was necessary while each query walked
/// the tree, and it is still worth keeping now that they do not, because the same handful of generic names
/// (`mod.rs`, `ptr.rs`, `mem.rs`) accounts for most of the queries and short-circuiting on the first matching
/// root is cheaper than asking all seven.
fn in_external_tree(repo: &Repo, name: &str, memo: &mut BTreeMap<String, bool>) -> bool {
    if let Some(v) = memo.get(name) {
        return *v;
    }
    // Membership, not resolution: the question is only whether the author could have meant an external file,
    // not which one, because a name this generic cannot be pinned to a single candidate without the path
    // qualifier the citation does not carry. Depth 8 is what the previous bounded search allowed.
    let hit = repo.external_indexes.iter().any(|ix| ix.has(name, 8));
    memo.insert(name.to_string(), hit);
    hit
}

/// Target contents held for one run, keyed by path so a file cited a thousand times is read once.
///
/// The value is an `Option` because "unreadable" and "empty" are different facts and collapsing them is a
/// correctness bug, not a simplification. A `Vec::new` standing in for a failed read makes every coordinate in
/// that file out of range against a file that has no lines, which turns a transport failure into fabricated hard
/// findings, the exact opposite of a conservative default. `None` records the attempt and lets the caller skip
/// the candidate, which reports reduced coverage instead of invented defects.
pub type TargetCache = BTreeMap<PathBuf, Option<Vec<String>>>;

/// One candidate target file with its contents, borrowed from the audit's read-once map.
///
/// Holds references rather than owning them. An earlier shape stored `Vec<String>` by value, which meant the
/// per-citation `Candidate` list deep-copied the whole file: for a large `arena.rs` cited hundreds of times that
/// was hundreds of full copies, and it dominated the profile under `malloc` and `memcpy`. Each target is read
/// once into `loaded` and then shared immutably, so the copy is pure overhead.
struct Candidate<'a> {
    path: &'a Path,
    lines: &'a [String],
}

/// Everything one read of the tree yields before any target file is opened.
///
/// Split out from `audit` because `drift` needs the same population. It used to run its own scan over every
/// citing line, so a combined run read and parsed the tree twice and resolved every cited name twice; the
/// duplicated work is what made the drift gate cost seconds rather than milliseconds. Sharing one parse also
/// means structural findings and drift findings provably describe the same set of citations, so the two halves
/// of a run cannot disagree about what exists to be checked.
pub struct Parsed {
    /// Counts and the name-level findings decided during the scan.
    pub tally: Tally,
    /// Findings decided without reading target contents, namely unresolved, unvendored and external names.
    /// Reversed ranges are not here; they are decided in `check`, which needs the candidate list.
    pub findings: Vec<Finding>,
    /// Citations that resolved to at least one real file, with those candidate paths attached.
    pub cites: Vec<(Citation, Arc<[PathBuf]>)>,
}

/// Read the tree, find every citation, and resolve each name to its candidate files. Target contents are not
/// read here, so a caller that only needs resolution never pays for the reads.
pub fn parse(repo: &Repo) -> Parsed {
    let mut tally = Tally::default();
    let mut findings = Vec::new();
    let mut cites: Vec<(Citation, Arc<[PathBuf]>)> = Vec::new();
    // Memoised because a miss costs a walk of the whole standard library, and the corpus cites the same absent
    // names seventeen times over.
    let mut seen_external: BTreeMap<String, bool> = BTreeMap::new();
    // One resolution per distinct (name, spelling) pair. Deciding candidates means roughly a dozen filesystem
    // probes per name, and the tree cites about 40 names across about 1700 clusters, so without this the same
    // 40 questions are asked 1700 times.
    let mut memo = CandidateMemo::default();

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
            // Skipped before a Site is built, because a Site costs two allocations (the path and the line text)
            // and roughly 70% of colon-bearing lines carry no citation at all. The predicate is a necessary
            // condition of the parser, not a guess about prose style; see `may_have_citation`.
            if !may_have_citation(line) {
                return;
            }
            let site = Site { path: path.clone(), line: lineno, text: line.to_string() };
            for cite in parse_clusters(line, site) {
                tally.clusters += 1;
                tally.coords += cite.coords.len();
                if cite.anchors.is_empty() {
                    tally.without_anchor += 1;
                } else {
                    tally.with_anchor += 1;
                }
                let cands = memo.get_or_insert_with(&cite, |c| repo.candidates(c));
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

    Parsed { tally, findings, cites }
}

/// Open each distinct target exactly once and range-check every resolved citation against it.
///
/// Contents are read here rather than during `parse` because most runs want both halves, and separating them
/// keeps the read-once property explicit: one map keyed by path, filled only for paths not seen before.
fn check_parsed(repo: &Repo, parsed: &mut Parsed) {
    let mut loaded: TargetCache = BTreeMap::new();
    check_parsed_cached(repo, parsed, &mut loaded);
}

/// `check_parsed` with the target contents supplied by the caller, so a drift run can range-check and compare
/// against one read of each file instead of two. The cache is filled lazily and survives the call.
fn check_parsed_cached(repo: &Repo, parsed: &mut Parsed, loaded: &mut TargetCache) {
    let Parsed { tally, findings, cites } = parsed;
    // One read per distinct path across every citation and every candidate.
    for (_, cands) in cites.iter() {
        for p in cands.iter() {
            if !loaded.contains_key(p) {
                // Record the attempt either way, so a target that fails to read is not retried per citation and
                // is distinguishable from one that has no lines.
                let v = read_lines(p);
                if v.is_err() {
                    tally.target_read_errors += 1;
                }
                loaded.insert(p.clone(), v.ok());
            }
        }
    }

    for (cite, cands) in cites.iter() {
        let list: Vec<Candidate<'_>> = cands
            .iter()
            .filter_map(|p| {
                loaded
                    .get(p)
                    .and_then(|o| o.as_ref())
                    .map(|lines| Candidate { path: p.as_path(), lines })
            })
            .collect();
        if list.is_empty() {
            continue;
        }
        check(repo, tally, findings, cite, &list);
    }
}

/// Audit the repository's citations for structural soundness: resolvable, in range, not reversed, anchored.
///
/// Parsing is separated from checking so each target file is read exactly once. Reading a target per citation
/// cloned a whole source file for every mention of it, which turned a few thousand citations into hundreds of
/// megabytes of copying and made the gate slower than the thing it gates.
pub fn audit(repo: &Repo) -> (Tally, Vec<Finding>) {
    let mut parsed = parse(repo);
    check_parsed(repo, &mut parsed);
    let Parsed { tally, mut findings, .. } = parsed;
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
    // A citation whose target resolved but would not open has had no coordinate checked at all. Without this the
    // run still prints its full cluster and compared counts, and only the absence of this one field tells you a
    // slice of the tree was never verified.
    if t.target_read_errors > 0 {
        return Some(format!(
            "{} cited target file(s) could not be read; their coordinates were not range-checked",
            t.target_read_errors
        ));
    }
    // A dead batch stream means the run stopped comparing partway through, so whatever `drift` count is
    // printed is a lower bound. Reported as vacuous rather than as a clean run.
    if t.git_batch_errors > 0 {
        return Some(format!(
            "{} baseline blob request(s) failed because git stopped answering; drift coverage is incomplete",
            t.git_batch_errors
        ));
    }
    if t.drift_attempted && t.drift_compared == 0 {
        return Some(
            "a baseline comparison was requested but no cited coordinate could be compared; the revision is \
             unreachable, the tree has no history for these paths, or resolution found no in-tree target"
                .to_string(),
        );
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
    cands: &[Candidate<'_>],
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
    // Built only when a finding is pushed: most citations pass, and formatting every candidate path for all
    // 2400 of them to produce a message nobody reads is work the gate should not pay for.
    let checked = || -> String {
        // Paths as well as lengths, because an out-of-range finding against an ambiguous bare name is only
        // actionable if the reader can see which files were considered. A count alone says "too far" without
        // saying too far for what, which forces back in the manual search this engine exists to remove.
        cands
            .iter()
            .map(|c| format!("{} ({} lines)", c.path.display(), c.lines.len()))
            .collect::<Vec<_>>()
            .join(", ")
    };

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
                        "{} {} exceeds every candidate [{}] (cited at {})",
                        cite.file,
                        c,
                        checked(),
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
                    .filter_map(|k| line_at(cand.lines, k))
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
                    "{} {} exceeds every candidate [{}] (cited at {})",
                    cite.file,
                    c,
                    checked(),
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
                line_at(cand.lines, (centre + off).max(1) as u32)
                    .is_some_and(|t| cite.anchors.iter().any(|a| t.contains(a.as_str())))
            })
        });
        if !hit {
            let shown =
                cands.iter().filter_map(|cand| line_at(cand.lines, c.line)).next().unwrap_or("");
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

/// One `git cat-file --batch` process asked for every baseline blob in a run.
///
/// The reason this exists rather than a `git show rev:path` per file is measured, not stylistic: every `git
/// show` is a fresh process that re-discovers the object store, re-reads the index, and builds commit
/// graphs from scratch. Drift against HEAD needs 38 distinct blobs; the loop version paid 38 of those
/// warm-ups, and `strace -c` on the old run counted 67 `execve` calls for them (PATH resolution probes are
/// part of that count, so the fork number is the smaller, honest figure). One `--batch` process pays the
/// warm-up once and keeps the object cache between requests.
///
/// Requests are strictly synchronous, one spec written and one response read, which is what keeps this free of
/// a second thread. The deadlock a batch API invites is writing all specs before reading any: git's stdout pipe
/// fills at 64 KiB, git blocks writing, and we block writing the next spec. A few blobs here are 280 KiB, so
/// buffering the whole request list would hang. Interleaving instead bounds both pipes to one object each.
///
/// The framing contract, verified against git 2.x on this machine:
///
/// ```text
/// <sha> blob <size>\n<size bytes>\n      object exists
/// <spec> missing\n                        object does not exist, or revision is unresolvable
/// ```
///
/// A zero-size object is `<sha> blob 0\n\n`, so the trailing LF is framing and not content. Non-blob objects
/// answer with their own type (`<sha> tree <size>`) followed by raw binary, which is why the type field is
/// checked before the content is consumed: reading a tree as text and comparing it line by line would report
/// drift on a citation to a directory.
#[derive(Debug)]
pub struct BlobBatch {
    child: Option<Child>,
    /// Buffer because a spec is a few dozen bytes: writing one unbuffered is a `write(2)` syscall per
    /// request, and the flush before each read is what releases git's answer.
    stdin: Option<BufWriter<ChildStdin>>,
    stdout: Option<BufReader<ChildStdout>>,
    /// Set once the stream has desynchronised or the process has died, so a caller cannot keep asking a dead
    /// pipe. Distinguishing "absent at baseline" from "git stopped answering" matters: silently returning
    /// `None` for every later lookup would read as a clean drift run.
    broken: bool,
    /// Reused across requests so a run of 40 blobs does not reallocate for the largest one each time.
    header: Vec<u8>,
    blob: Vec<u8>,
    lines: Vec<String>,
}

impl BlobBatch {
    /// Start the process. A repository without git, or without a `.git`, yields a broken batch rather than
    /// failing the audit: `drift` reports that it compared nothing, which is the honest verdict, and the
    /// structural findings still stand.
    pub fn new(root: &Path) -> Self {
        match Command::new("git")
            .arg("-C")
            .arg(root)
            // `--batch` only. NOT `--batch --buffer`, which git documents as "do not release the contents of
            // stdout and stderr until EOF on stdin". That is the shape of a deadlock for any synchronous
            // request loop: observed here as a hang in `drift` at 300 s with both this process and the child
            // sleeping in `pipe_read`, the child blocked on reading its stdin and this one on reading stdout.
            // Plain `--batch` was then measured answering the first request in 2.4 ms and each of seven more,
            // including a 286 KiB blob, in 0.1-0.4 ms, so per-response flushing is what the unadorned mode does.
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // git's diagnostics on a bad spec go to stderr, and an unread stderr pipe is a second way to
            // deadlock. Inherit it so a real problem is visible on the terminal instead of vanishing.
            .spawn()
        {
            Ok(mut child) => {
                // Buffering the writer matters: an unbuffered `ChildStdin` is one `write(2)` syscall per spec,
                // and 40 specs is 40 syscalls to move 800 bytes of text.
                let stdin = child.stdin.take().map(BufWriter::new);
                let stdout = child.stdout.take().map(BufReader::new);
                note_batch_process();
                let broken = stdin.is_none() || stdout.is_none();
                Self {
                    child: Some(child),
                    stdin,
                    stdout,
                    broken,
                    header: Vec::new(),
                    blob: Vec::new(),
                    lines: Vec::new(),
                }
            }
            Err(_) => Self {
                child: None,
                stdin: None,
                stdout: None,
                broken: true,
                header: Vec::new(),
                blob: Vec::new(),
                lines: Vec::new(),
            },
        }
    }

    /// True when no further request can succeed, so a caller can stop asking and report the gap.
    pub fn broken(&self) -> bool {
        self.broken
    }

    /// Lines of `rev:relative`. A tri-state rather than an `Option`, because "this path did not exist at the
    /// baseline" and "git stopped answering, so we do not know" have to be counted apart: the first is the
    /// normal case for a file added since the baseline, and reporting the second as the first is what would let
    /// a dead pipe print a clean drift run.
    pub fn lines_at(&mut self, rev: &str, rel: &Path) -> Blob {
        if self.broken {
            return Blob::Dead;
        }
        note_blob_fetch();
        match self.request(&format!("{rev}:{}", rel.display())) {
            Ok(()) => Blob::Lines(std::mem::take(&mut self.lines)),
            // Absent at the baseline is an ordinary answer (the file was added since), not a fault.
            Err(Reply::Missing) => Blob::Absent,
            Err(Reply::Dead) => {
                self.broken = true;
                Blob::Dead
            }
        }
    }

    /// Write one spec and read exactly one reply, leaving the stream positioned for the next.
    /// On success the parsed lines are left in `self.lines` for the caller to take, which is what lets one
    /// `Vec` serve every blob in a run instead of allocating a fresh one per file.
    fn request(&mut self, spec: &str) -> Result<(), Reply> {
        let stdin = self.stdin.as_mut().ok_or(Reply::Dead)?;
        let stdout = self.stdout.as_mut().ok_or(Reply::Dead)?;
        // Flush before reading. Our side of the pipe is a `BufWriter`, so without this the spec never leaves
        // the process and the read below blocks on a request git has never seen. git itself flushes per
        // response under plain `--batch`, which is what makes one-request-one-reply interleaving safe; see
        // the note in `new`.
        stdin
            .write_all(spec.as_bytes())
            .and_then(|()| stdin.write_all(b"\n"))
            .and_then(|()| stdin.flush())
            .map_err(|_| Reply::Dead)?;

        self.header.clear();
        let n = stdout.read_until(b'\n', &mut self.header).map_err(|_| Reply::Dead)?;
        if n == 0 {
            return Err(Reply::Dead);
        }
        let head = String::from_utf8_lossy(&self.header).into_owned();
        let head = head.strip_suffix('\n').unwrap_or(&head);
        if head.strip_suffix(" missing").unwrap_or("") == spec {
            return Err(Reply::Missing);
        }
        // "<oid> <type> <size>", all three present for an object that exists. The oid is not needed to read
        // the payload, but its presence is the check that this is a header and not a stray line.
        let mut it = head.split(' ');
        let (ty, size) = match (it.next(), it.next(), it.next()) {
            (Some(o), Some(t), Some(s)) if !o.is_empty() => (t, s),
            _ => return Err(Reply::Dead),
        };
        let Ok(size) = size.parse::<u64>() else {
            return Err(Reply::Dead);
        };
        // The payload is consumed even for a non-blob, or the next read would take object bytes for a header
        // and every later answer in the run would be garbage. `take` + `read_to_end` rather than `resize` +
        // `read_exact` because the latter has to zero the buffer first, which for a 280 KiB blob is a memset
        // whose result is thrown away; `read_to_end` grows into the retained capacity instead.
        self.blob.clear();
        let mut limited = stdout.by_ref().take(size);
        limited.read_to_end(&mut self.blob).map_err(|_| Reply::Dead)?;
        if limited.limit() != 0 {
            return Err(Reply::Dead);
        }
        let mut lf = [0u8; 1];
        stdout.read_exact(&mut lf).map_err(|_| Reply::Dead)?;
        if lf[0] != b'\n' {
            return Err(Reply::Dead);
        }
        // An object that exists but is not a blob (a tree, a commit) has no line coordinates to compare, so it
        // is answered the same as an absent path rather than as a fault. The payload was consumed above either
        // way, which is what keeps the stream usable for the next request.
        if ty != "blob" {
            return Err(Reply::Missing);
        }
        // Line splitting goes through `fill_lines`, the same rule `read_lines` applies to the working copy, so
        // the two sides of a comparison cannot disagree about the last line number. A CRLF working copy against
        // an LF blob, or the reverse, lines up because both strip one `\r\n` per line.
        fill_lines(&self.blob, &mut self.lines);
        Ok(())
    }

    /// Close stdin and reap the child. Called by every driver on the success path; the `Drop` below covers an
    /// early return, where leaving a git process running per audit would be a slow leak in a loop.
    pub fn finish(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        // Flushing before dropping matters: a buffered final spec would otherwise never reach git, and the
        // reply for it would be read by nobody, which is harmless here but wrong in general.
        if let Some(mut s) = self.stdin.take() {
            let _ = s.flush();
        }
        // stdin is closed by the `take` above, so git sees EOF and exits; waiting with the descriptor open
        // would block forever.
        if let Some(c) = self.child.as_mut() {
            let _ = c.wait();
        }
        self.stdout = None;
        self.broken = true;
    }
}

impl Drop for BlobBatch {
    fn drop(&mut self) {
        if self.child.is_some() {
            self.shutdown();
        }
    }
}

/// Why a request did not yield a blob. `Missing` is an ordinary answer (a file added after the baseline),
/// while `Dead` means the stream cannot be trusted for anything further.
enum Reply {
    Missing,
    Dead,
}

/// What a baseline blob request produced. See `BlobBatch::lines_at` for why these stay distinct.
#[derive(Debug)]
pub enum Blob {
    /// The path existed at the revision and held a blob.
    Lines(Vec<String>),
    /// No such path at that revision, or an object that is not a blob.
    Absent,
    /// The stream died; nothing further can be trusted.
    Dead,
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
/// Three things this does that the first version of this function did not, all of them measured:
///
/// It parses the tree once. It used to call `audit`, which scans every file, then run its own scan over the
/// same files and resolve every cited name a second time with no memo. That doubled `clusters`, `coords`,
/// `ignored` and every other tally field a run reported: a plain audit printed `ignored=14` and a drift run
/// printed `ignored=28` for the same corpus, because drift was counting the same lines twice.
///
/// It fetches baseline blobs from one `git cat-file --batch` process rather than forking `git show` per path,
/// which was roughly 550 ms of the ~1000 ms the gate used to cost. See `BlobBatch`.
///
/// It counts what it compared. `drift_compared` is the number of coordinates whose text was actually matched
/// against a baseline line, and `git_batch_errors` is the number of fetches that failed for a reason other
/// than the path being absent. Without those, every failure mode below (unreachable revision, no `.git`,
/// dead pipe, no in-tree candidate) prints `drift=0`, which is what a passing gate wants to see, and nobody
/// can tell it from a faithful corpus. `vacuous_reason` now refuses that shape.
pub fn drift(repo: &Repo, baseline: &str) -> (Tally, Vec<Finding>) {
    let mut parsed = parse(repo);
    // Working-tree contents, read once here and reused by the range check below. This is the only place the
    // tree's own files are opened, which is what keeps a drift run from reading every source twice.
    let mut targets: TargetCache = BTreeMap::new();
    check_parsed_cached(repo, &mut parsed, &mut targets);
    let Parsed { mut tally, mut findings, cites } = parsed;
    tally.drift_attempted = true;

    let mut batch = BlobBatch::new(repo.root());
    // One baseline blob per distinct in-tree path, held for the whole run. The corpus cites about a dozen
    // files that exist in git, against ~1640 resolved clusters, so the cache is what turns a per-citation
    // cost into a per-file one.
    let mut base_cache: BTreeMap<PathBuf, Option<Vec<String>>> = BTreeMap::new();

    for (cite, cands) in cites.iter() {
        // Drift is a comparison against this repository's own history, so only a candidate inside the working
        // tree can be diffed. An upstream or standard-library header has no blob in this object store, and
        // asking for one is a guaranteed miss that would also make the error count meaningless.
        let Some(p) = cands.iter().find(|c| c.starts_with(repo.root())) else {
            continue;
        };
        let Some(cur) = targets.get(p).and_then(|o| o.as_ref()) else { continue };
        if !base_cache.contains_key(p) {
            let rel = p.strip_prefix(repo.root()).unwrap_or(p).to_path_buf();
            let got = match batch.lines_at(baseline, &rel) {
                Blob::Lines(v) => Some(v),
                Blob::Absent => None,
                Blob::Dead => {
                    tally.git_batch_errors += 1;
                    None
                }
            };
            base_cache.insert(p.clone(), got);
        }
        let Some(base) = base_cache.get(p).and_then(|v| v.as_ref()) else {
            continue;
        };
        for c in &cite.coords {
            let (Some(b), Some(n)) = (line_at(base, c.line), line_at(cur, c.line)) else {
                continue;
            };
            // Counted before the equality test, so this is coordinates compared rather than findings, and an
            // all-faithful corpus still shows the work that was done.
            tally.drift_compared += 1;
            if b.trim() == n.trim() {
                continue;
            }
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
                suggests: relocate(base, cur, c.line),
            });
            Kind::Drift.count(&mut tally);
            tally.findings += 1;
        }
    }
    // Reap the process here rather than relying on `Drop`, so a hang in git shows up as a hang in `drift`
    // where it can be attributed, not during unwinding of whatever called it.
    batch.finish();
    findings.sort();
    (tally, findings)
}
