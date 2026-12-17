// Mutation engine: the Rust replacement for the retired `scripts/mutate-*.py` harnesses.
//
// Pulled in by `#[path]` from `tests/mutate_gate_sam.rs` and never from `lib.rs`. The reason is the same one
// that keeps `citation.rs` out of the library: this file needs `std::fs`, `std::process` and a regex engine,
// and an allocator cannot depend on an allocator. `fibmalloc-core` is `no_std` for everything that ships, so
// tooling that reads the repository as data is compiled only into the test target that gates it. One
// implementation behind both the gate and any future command, so they cannot disagree about what a mutant is.
//
// # The properties this ports, and the bug class behind each
//
// The twelve retired harnesses differ in their mutant lists and agree on these. Each is a defect they were
// written against, so each is a contract here:
//
//   1. A mutant is scoped to one function body. `mutate-evict-sam.py:4-8` records why: `self.hot =
//      HotSlot::default();` and `&& *slot == Some(p)` occur in BOTH `release_run` and `evict`, so an unscoped
//      first-occurrence `str.replace` edited `release_run` and reported a meaningless SURVIVED. A global
//      `true` -> `false` over a file corrupts unrelated code the same way and yields numbers that mean
//      nothing.
//   2. Coordinates are discovered, never hardcoded. `mutate-narrow-sam.py:23-27` and
//      `docs-sam/fibmalloc-arena-lane-sam.md` sections 16 and 20: a pinned `[LO, HI]` range goes stale the
//      moment a doc comment grows, and then silently lets a mutant edit prose instead of code and report a
//      false survivor. `mutate-bin-sam.py:46-50` says its first version broke twice in one session exactly
//      this way. A span here is the signature line through the brace that closes it, found by parsing.
//   3. No mutation may land on a comment line, for the same reason as (2).
//   4. killed, survived and invalid are reported separately, and semantically equivalent mutants are labelled
//      and listed rather than deleted. `mutate-temporal-key-sam.py:31-36`: the surviving line is the measured
//      proof of a claim made in prose, and keeping the mutant means a profile change that voids the claim
//      turns it into a visible gap instead of an invisible one.
//   5. Sources are restored even when the middle step fails or panics, and restoration is *verified* by
//      comparing bytes, because `restored=NO` invalidates every number printed above it.
//   6. A crash counts as a kill, not as an invalid mutant. Dropping a null guard dereferences null, the test
//      binary dies with a signal, and libtest never prints a `test result:` line. The only question that
//      separates that from an illegal edit is whether compilation succeeded (`mutate-narrow-sam.py:17-21`).
//   7. A run that measured nothing is an error, not a pass. Every one of the Python scripts would score a
//     mutant whose filter matched no test as SURVIVED with `0 passed`, i.e. a green harness that tested
//      nothing. Here `0 passed` is `Status::Invalid` with the reason "vacuous run".
//
// # Parsing
//
// `nom` combinators give the grammar (an `fn` signature line, and a brace-balanced block that skips line and
// block comments, strings, raw strings and char literals); `regex` gives the token scans over command output
// (libtest summaries, `error[Exxxx]`, the file a diagnostic names, crash markers). No hand-rolled character
// loop, because hand-rolled scanning is what produced the parse bugs in the retired shell gate, see the
// `citation.rs` header for that history.
//
// # What this engine does not claim
//
// It cannot tell you a survivor is acceptable. A survivor with no `[equiv]` label is a gap in the *test
// battery*, and closing it means writing a test, which is the lane that owns `arena_test.rs`. Nor does it
// re-derive the equivalence claims: an `[equiv]` label records a measurement about a specific profile, carried
// over from the harness that made it, and the engine's job is to notice when it stops holding.

use nom::IResult;
use nom::Parser;
use nom::branch::alt;
use nom::bytes::complete::{tag, take_until, take_while, take_while1};
use nom::character::complete::{char as nchar, space0};
use nom::combinator::{map, opt};
use nom::multi::many0;
use nom::sequence::{pair, preceded};
/// The error type every parser here uses.
///
/// nom 8 leaves the error type as an unresolved parameter on the leaf parsers, and two `ParseError` impls match
/// `&str`, so a bare call site is ambiguous rather than defaulting to one. Naming it in the helper's signature
/// is what lets the call sites below read as ordinary parser applications.
type NomErr<'a> = nom::error::Error<&'a str>;
/// A parser result with the error type pinned.
type NomRes<'a, T> = IResult<&'a str, T, NomErr<'a>>;

/// Apply a parser, pinning the error type nom 8 leaves open.
///
/// Every combinator in nom 8 returns `impl Parser` instead of a closure, so derived parsers are called through
/// `Parser::parse` rather than `(input)`. Routing the call through one function also gives the whole grammar a
/// single error type, which is what makes the type parameter resolvable at each site.
fn run<'a, T>(
    mut p: impl Parser<&'a str, Output = T, Error = NomErr<'a>>,
    i: &'a str,
) -> NomRes<'a, T> {
    p.parse(i)
}

use regex::Regex;
use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Anything that stops a sweep before it can produce a number. Surfaced as an `Result` rather than defaulted to
/// zero, because an unreadable input that reports "killed=43 survived=0" is the exact failure mode the retired
/// harnesses were afraid of: a clean run that tested nothing.
#[derive(Debug, Clone)]
pub enum EngineError {
    /// A file the round needs could not be read, decoded, or written.
    Io { path: PathBuf, action: &'static str, detail: String },
    /// A target's signature was not found exactly once, or its closing brace could not be balanced.
    Scope { target: String, detail: String },
    /// A mutant's anchor is absent from its scope, ambiguous at the requested occurrence, or lands on prose.
    Anchor { mutant: String, detail: String },
    /// The test process could not be started at all.
    Spawn { program: String, detail: String },
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EngineError::Io { path, action, detail } => {
                write!(f, "{action} {} failed: {detail}", path.display())
            }
            EngineError::Scope { target, detail } => write!(f, "cannot scope {target}: {detail}"),
            EngineError::Anchor { mutant, detail } => {
                write!(f, "invalid mutant {mutant}: {detail}")
            }
            EngineError::Spawn { program, detail } => {
                write!(f, "cannot start test runner '{program}': {detail}")
            }
        }
    }
}

impl std::error::Error for EngineError {}

impl EngineError {
    fn io(path: &Path, action: &'static str, e: io::Error) -> Self {
        EngineError::Io { path: path.to_path_buf(), action, detail: e.to_string() }
    }
}

// ---------------------------------------------------------------------------
// Span discovery: nom grammar for a signature line and a brace-balanced block
// ---------------------------------------------------------------------------

/// What a signature line says, read by the parser rather than assumed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FnSig {
    /// `pub`, `pub(crate)`, or empty for a private item.
    pub visibility: String,
    /// Whether the item is `const fn`. U5's `bin` round keys its second pass on this.
    pub is_const: bool,
    /// Whether the item is `unsafe fn`.
    pub is_unsafe: bool,
    /// The function name.
    pub name: String,
}

/// Optional literal that yields its text, or an empty slice when absent.
fn opt_lit(lit: &'static str) -> impl FnMut(&str) -> IResult<&str, &str> {
    move |i: &str| match tag::<&str, &str, nom::error::Error<&str>>(lit)(i) {
        Ok((rest, m)) => Ok((rest, m)),
        Err(nom::Err::Error(_)) => Ok((i, "")),
        Err(e) => Err(e),
    }
}

fn ident_char(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

/// Parse one line as a function signature that opens a body.
///
/// Returns `None` for prose and comments. That is what stops a doc comment quoting a signature, which
/// `arena.rs:3846-3852` does for `temporal_key`, from being mistaken for the item itself.
pub fn parse_fn_sig(line: &str) -> Option<FnSig> {
    let (rest, ws) = run(space0, line).ok()?;
    let (rest, vis) = opt_lit("pub(crate)")(rest).ok()?;
    let (rest, vis_pub) = opt_lit("pub")(rest).ok()?;
    let visibility = if !vis.is_empty() {
        "pub(crate)"
    } else if !vis_pub.is_empty() {
        "pub"
    } else {
        ""
    };
    let (rest, _) = run(space0, rest).ok()?;
    let (rest, is_const) = opt_lit("const")(rest).ok()?;
    let (rest, _) = run(space0, rest).ok()?;
    let (rest, _async) = opt_lit("async")(rest).ok()?;
    let (rest, _) = run(space0, rest).ok()?;
    let (rest, is_unsafe) = opt_lit("unsafe")(rest).ok()?;
    let (rest, _) = run(space0, rest).ok()?;
    let (rest, _) = run(tag("fn"), rest).ok()?;
    // The `fn` keyword must be a whole token. `tag("fn")` matches the first three bytes of `func`, and
    // `take_while1(ident_char)` then returns "unc", so a word starting with fn parsed as a signature naming a
    // function that does not exist. The generator's find_sig skips doc lines, which hides this on the happy
    // path; an engine that invents scopes from prose is not one to sweep a tree with.
    if rest.chars().next().is_some_and(ident_char) {
        return None;
    }
    let (rest, _) = run(space0, rest).ok()?;
    let (rest, name) = run(take_while1(ident_char), rest).ok()?;
    // Anything up to an opening brace: the parameter list and return type can be arbitrary Rust, and the only
    // thing the span search needs is the brace that starts the body. Requiring it is what rejects
    // `fn foo(&self);` prototypes and prose mentions.
    let (rest, _) = run(opt(take_while(|c| c != '{')), rest).ok()?;
    let (after, brace) = run(opt(nchar('{')), rest).ok()?;
    // The brace itself is the requirement, not what follows it. Testing `rest.is_empty()` here would reject
    // every signature whose line ends in `{`, which is the dominant shape in arena.rs.
    if brace.is_none() {
        let _ = (ws, after);
        return None;
    }
    Some(FnSig {
        visibility: visibility.to_string(),
        is_const: !is_const.is_empty(),
        is_unsafe: !is_unsafe.is_empty(),
        name: name.to_string(),
    })
}

/// Characters the lexical skipper treats as significant. Backtick is included so a stray one still consumes
/// exactly one character through the fallback branch instead of being swallowed by a run of plain text.
fn special(c: char) -> bool {
    matches!(c, '{' | '}' | '/' | '"' | '\'' | '`')
}

fn plain_run(input: &str) -> IResult<&str, usize> {
    run(map(take_while1(|c| !special(c)), |s: &str| s.len()), input)
}

/// `// ...` up to end of line. A line comment cannot contain a brace that counts.
fn line_comment(input: &str) -> IResult<&str, usize> {
    let (rest, _) = tag("//")(input)?;
    let (rest, _) = take_while(|c| c != '\n')(rest)?;
    Ok((rest, input.len() - rest.len()))
}

/// `/* ... */`, recursing through nested block comments, which Rust allows.
fn block_comment(input: &str) -> IResult<&str, usize> {
    let bytes = input.as_bytes();
    if !input.starts_with("/*") {
        return Err(nom::Err::Error(nom::error::Error::new(input, nom::error::ErrorKind::Tag)));
    }
    // Depth counted byte by byte. A combinator loop cannot do this: `many0(one_of("/*"))` eats the `*` of the
    // terminator one character at a time, and a `take_until("*/")` restart matches the `/*` that just *opened* a
    // nested comment as if it closed the outer one. Both leak the comment's braces into the balance, which truncates
    // a span in a way that looks like an inapplicable mutant rather than a broken scanner.
    let mut i = 2usize;
    let mut depth = 1usize;
    while i + 1 < bytes.len() && depth > 0 {
        if bytes[i] == b'/' && bytes[i + 1] == b'*' {
            depth += 1;
            i += 2;
        } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
            depth -= 1;
            i += 2;
        } else {
            i += 1;
        }
    }
    if depth != 0 {
        return Err(nom::Err::Error(nom::error::Error::new(input, nom::error::ErrorKind::Tag)));
    }
    Ok((&input[i..], i))
}

/// A `"..."` literal with backslash escapes. Braces inside it are data, not structure.
fn string_lit(input: &str) -> IResult<&str, usize> {
    let (rest, _) = nchar('"')(input)?;
    let (rest, _) = run(
        many0(alt((
            map(pair(nchar('\\'), nom::character::complete::anychar), |(_, _)| 2usize),
            map(take_while1(|c| c != '"' && c != '\\'), |s: &str| s.len()),
        ))),
        rest,
    )?;
    let (rest, _) = nchar('"')(rest)?;
    Ok((rest, input.len() - rest.len()))
}

/// `r"..."`, `r#"..."#`, and so on. The `#` count comes from the source, so a quote inside a raw string
/// cannot end it early.
fn raw_string_lit(input: &str) -> IResult<&str, usize> {
    let (rest, hashes) = run(preceded(nchar('r'), take_while(|c| c == '#')), input)?;
    let (rest, _) = nchar('"')(rest)?;
    let close = format!("\"{}", hashes);
    let (rest, _body) = run(take_until(close.as_str()), rest)?;
    let (rest, _) = run(tag(close.as_str()), rest)?;
    Ok((rest, input.len() - rest.len()))
}

/// A char or byte literal. Lifetimes fail this parser and fall through to the one-character fallback, which is
/// the point: `'a` in `&'a str` must not swallow the following text.
fn char_lit(input: &str) -> IResult<&str, usize> {
    let (rest, _) = nchar('\'')(input)?;
    // A literal's body must start at the next character with a closing quote two places on, or be a two-byte
    // escape. `take_while1` used to accept a whole lifetime-and-bound run (`'a, T>`), so the following
    // apostrophe closed a literal that never existed and the characters between them vanished from the brace
    // balance.
    match rest.chars().next() {
        // An escape is two characters wide, so only the plain case needs the closing-quote position checked.
        Some('\\') | None => {}
        Some(c) => {
            if c == '\'' || rest.chars().nth(1) != Some('\'') {
                return Err(nom::Err::Error(nom::error::Error::new(
                    input,
                    nom::error::ErrorKind::Char,
                )));
            }
        }
    }
    let (rest, _) = run(
        alt((
            map(pair(nchar('\\'), nom::character::complete::anychar), |(_, _)| 2usize),
            map(take_while1(|c| c != '\'' && c != '\\' && c != '\n'), |s: &str| s.len()),
        )),
        rest,
    )?;
    let (rest, _) = nchar('\'')(rest)?;
    Ok((rest, input.len() - rest.len()))
}

fn fallback(input: &str) -> IResult<&str, usize> {
    run(map(take_while1(|c| matches!(c, '/' | '"' | '\'' | '`')), |s: &str| s.len()), input)
}

/// One lexical chunk of a body. Deliberately does *not* accept `}`: that is how `items` stops at the close and
/// lets `group` see it.
fn chunk(input: &str) -> IResult<&str, usize> {
    run(
        alt((
            plain_run,
            group,
            line_comment,
            block_comment,
            raw_string_lit,
            string_lit,
            char_lit,
            fallback,
        )),
        input,
    )
}

fn chunks(input: &str) -> IResult<&str, usize> {
    let (rest, ns) = run(many0(chunk), input)?;
    Ok((rest, ns.iter().sum()))
}

/// A brace-balanced block starting at `input[0] == '{'`. Recursive, so a nested block cannot end the outer one.
pub fn group(input: &str) -> IResult<&str, usize> {
    let (rest, _) = nchar('{')(input)?;
    let (rest, _) = chunks(rest)?;
    let (rest, _) = nchar('}')(rest)?;
    Ok((rest, input.len() - rest.len()))
}

/// Bytes consumed by the balanced block starting at `input[0]`, or 0 when the braces do not balance.
pub fn block_len(input: &str) -> usize {
    match group(input) {
        Ok((_, n)) => n,
        Err(_) => 0,
    }
}

/// Byte offset just past the brace that closes the block opening at `input[0]`.
pub fn block_end(input: &str) -> Result<usize, String> {
    let n = block_len(input);
    if n == 0 { Err("unbalanced braces: no matching close".to_string()) } else { Ok(n) }
}

/// A 1-based, inclusive line range covering one function: signature line through the line holding the brace
/// that closes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// Signature line.
    pub start_line: usize,
    /// Closing brace line.
    pub end_line: usize,
}

impl Span {
    /// Lines covered.
    pub fn lines(&self) -> usize {
        self.end_line.saturating_sub(self.start_line) + 1
    }

    /// Whether a 1-based line is inside the span.
    pub fn contains(&self, line: usize) -> bool {
        line >= self.start_line && line <= self.end_line
    }
}

fn line_offsets(lines: &[String]) -> Vec<usize> {
    let mut offs = Vec::with_capacity(lines.len());
    let mut acc = 0usize;
    for l in lines {
        offs.push(acc);
        acc += l.len() + 1;
    }
    offs
}
/// Locate the body of the function whose signature line is `sig`.
///
/// The match is on the trimmed line: strict enough that a renamed or re-typed signature aborts the sweep
/// instead of silently mutating the wrong function, forgiving enough that rustfmt changing indentation does not
/// break a round. Uniqueness is required. The close comes from the brace-balancing parser, so a `}` inside a
/// string, a comment, or a nested block cannot end the span early.
pub fn fn_span(text: &str, sig: &str) -> Result<Span, String> {
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    let want = sig.trim();
    let hits: Vec<usize> =
        lines.iter().enumerate().filter(|(_, l)| l.trim() == want).map(|(i, _)| i).collect();
    match hits.len() {
        0 => return Err(format!("signature not found: {want}")),
        n if n > 1 => {
            return Err(format!(
                "signature found {n} times (lines {}), expected exactly one",
                hits.iter().map(|i| (i + 1).to_string()).collect::<Vec<_>>().join(", ")
            ));
        }
        _ => {}
    }
    let idx = hits[0];
    let parsed = parse_fn_sig(&lines[idx]).ok_or_else(|| {
        format!("line {} is not a parsable fn signature: {}", idx + 1, lines[idx])
    })?;
    let brace =
        lines[idx].rfind('{').ok_or_else(|| "signature line has no opening brace".to_string())?;
    let offs = line_offsets(&lines);
    let abs = offs[idx] + brace;
    let n = block_len(&text[abs..]);
    if n == 0 {
        return Err(format!(
            "could not balance the braces of {} starting at line {}",
            parsed.name,
            idx + 1
        ));
    }
    let end_abs = abs + n - 1;
    let end_line = offs.partition_point(|o| *o <= end_abs);
    if end_line < idx + 1 {
        return Err(format!(
            "internal: computed end line {end_line} precedes signature line {}",
            idx + 1
        ));
    }
    Ok(Span { start_line: idx + 1, end_line })
}

/// The span from the signature line of `from` through the closing brace of `to`, for a round that sweeps a
/// chain of adjacent functions. The retired scripts wrote these as pinned ranges (`mutate-take-parked-sam.py:32`
/// used `LO, HI = 3061, 3315`); here both ends are parsed, so the range cannot rot silently.
pub fn span_between(text: &str, from: &str, to: &str) -> Result<Span, String> {
    let a = fn_span(text, from)?;
    let b = fn_span(text, to)?;
    if b.start_line < a.start_line {
        return Err(format!(
            "scope order inverted: {to} (line {}) precedes {from} (line {})",
            b.start_line, a.start_line
        ));
    }
    Ok(Span { start_line: a.start_line, end_line: b.end_line })
}

/// Whether a line is executable body text, so a mutant cannot be paid for by editing prose.
pub fn is_code_line(line: &str) -> bool {
    let s = line.trim_start();
    !s.is_empty() && !comment_re().is_match(s)
}

fn comment_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^(?://|/\*)").expect("comment regex is valid"))
}

// ---------------------------------------------------------------------------
// Rounds: files, scopes, mutants
// ---------------------------------------------------------------------------

/// One source file a round may edit, addressed by a short key.
#[derive(Debug, Clone, Copy)]
pub struct FileSpec {
    /// Key, for messages.
    pub key: &'static str,
    /// Repository-relative path.
    pub path: &'static str,
}

/// How a scope's bounds are found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeKind {
    /// The named function's own body.
    Body,
    /// From the named signature's line through the closing brace of `until`.
    Chain,
}

/// A named scope inside one file.
#[derive(Debug, Clone, Copy)]
pub struct Target {
    /// Key referenced by `Mutant::target`.
    pub key: &'static str,
    /// Index into `Round::files`.
    pub file: usize,
    /// How the bounds are found.
    pub kind: ScopeKind,
    /// Signature line opening the scope.
    pub sig: &'static str,
    /// Signature line closing a `Chain` scope.
    pub until: Option<&'static str>,
}

impl Target {
    /// Scope to a single function body.
    pub const fn body(key: &'static str, file: usize, sig: &'static str) -> Self {
        Self { key, file, kind: ScopeKind::Body, sig, until: None }
    }

    /// Scope across a chain of adjacent functions.
    pub const fn chain(
        key: &'static str,
        file: usize,
        from: &'static str,
        to: &'static str,
    ) -> Self {
        Self { key, file, kind: ScopeKind::Chain, sig: from, until: Some(to) }
    }

    /// Resolve this target against `text`.
    pub fn span(&self, text: &str) -> Result<Span, EngineError> {
        let r = match self.kind {
            ScopeKind::Body => fn_span(text, self.sig),
            ScopeKind::Chain => match self.until {
                Some(u) => span_between(text, self.sig, u),
                None => fn_span(text, self.sig),
            },
        };
        r.map_err(|detail| EngineError::Scope { target: self.key.to_string(), detail })
    }
}

/// Why a mutant is expected to survive, or what kill path is expected instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Labels {
    /// Semantically identical on this profile. Expected to SURVIVE; an unexpected kill means the profile moved
    /// under the claim and the claim needs re-checking.
    pub equiv: bool,
    /// Expected not to typecheck: the port cannot express the mistake. A compile failure counts as a kill, and
    /// is reported as its own bucket so "the design prevents it" stays visible instead of being filed as an
    /// invalid edit (`mutate-extent-sam.py:150-153`).
    pub compile: bool,
}

/// One single-edit wrong-logic change inside a scope.
///
/// `Copy`, because every field is a `&'static str` or a `usize`: the catalogue is static data, and a gate or a
/// test fixture that wants a modified copy of a mutant (a different occurrence index, one extra label) should
/// get one without spelling out a clone or a rebuild of the struct.
#[derive(Debug, Clone, Copy)]
pub struct Mutant {
    /// Name. The retired scripts read the token before the first `:` as the function, which is why the
    /// `ex:`/`rs:`/`wo:`/`wh:` prefixes survive here as `target`.
    pub name: &'static str,
    /// Target key this mutant is scoped to.
    pub target: &'static str,
    /// Text to find: a substring of one line, or several whole lines joined with `\n`.
    pub old: &'static str,
    /// Replacement.
    pub new: &'static str,
    /// Which in-scope occurrence to edit. Needed because the same token appears twice in one body, e.g. the two
    /// early `return 0;` arms of `extent` and the two `if found {` sites in `evict`'s walk.
    pub occ: usize,
    /// Expectation labels.
    pub labels: Labels,
}

impl Mutant {
    /// Construct an unlabelled mutant at occurrence 0.
    pub const fn new(
        name: &'static str,
        target: &'static str,
        old: &'static str,
        new: &'static str,
    ) -> Self {
        Self { name, target, old, new, occ: 0, labels: Labels { equiv: false, compile: false } }
    }

    /// Edit the n-th occurrence instead of the first.
    pub const fn occ(mut self, n: usize) -> Self {
        self.occ = n;
        self
    }

    /// Mark a measured equivalence: expected to survive.
    pub const fn equiv(mut self) -> Self {
        self.labels.equiv = true;
        self
    }

    /// Mark a mutant the type system is expected to reject.
    pub const fn compile(mut self) -> Self {
        self.labels.compile = true;
        self
    }

    /// How many of these are equivalence-labelled, for the report's asserted-equivalence tally.
    pub fn count_equiv(list: &[Mutant]) -> usize {
        list.iter().filter(|m| m.labels.equiv).count()
    }

    /// How many are compile-labelled.
    pub fn count_compile(list: &[Mutant]) -> usize {
        list.iter().filter(|m| m.labels.compile).count()
    }
}

/// A patch to a second file, applied for a confirming pass. U5's `bin` round uses this: a mutant killed at
/// const-eval is re-run with the const oracles rewritten into runtime reads, which answers the question the
/// first pass cannot (`mutate-bin-sam.py:28-33`): would the runtime battery have caught this too?
#[derive(Debug, Clone, Copy)]
pub struct Neuter {
    /// Index into `Round::files`.
    pub file: usize,
    /// Replacements applied in order, each required to be present exactly once.
    pub edits: &'static [(&'static str, &'static str)],
}

impl Neuter {
    /// Apply the patch. A missing or duplicated anchor is an error: the second pass would otherwise answer a
    /// different question than the one it claims to answer.
    pub fn apply(&self, text: &str) -> Result<String, String> {
        let mut out = text.to_string();
        for (old, new) in self.edits {
            let n = out.matches(*old).count();
            if n != 1 {
                return Err(format!("neuter anchor found {n} times, expected exactly once: {old}"));
            }
            out = out.replacen(old, new, 1);
        }
        if out == text {
            return Err("neuter patch changed nothing".to_string());
        }
        Ok(out)
    }
}

/// Which buckets a round's classifier uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Classify {
    /// KILLED-RUNTIME / SURVIVED / BAD-MUT, with a mid-run crash counted as a kill.
    Runtime,
    /// Runtime, plus KILLED-COMPILE for `[compile]`-labelled mutants.
    WithCompile,
    /// Runtime, plus KILLED-CONST / KILLED-NOTCONST split by the file a diagnostic names, for a `const fn` whose
    /// value reaches const-evaluated positions in the test file.
    ConstAware,
}

/// One sweep: the files it edits, the scopes it discovers, the filters that select the battery, and the
/// mutants.
#[derive(Debug, Clone)]
pub struct Round {
    /// Round label, e.g. `extent`.
    pub name: &'static str,
    /// Editable files, indexed by `Target::file`.
    pub files: &'static [FileSpec],
    /// Named scopes.
    pub targets: &'static [Target],
    /// libtest substring filters, ORed by the harness binary so one pass exercises a whole battery
    /// (`mutate-new-small-sam.py:8-9`). Module-anchored where the retired scripts anchored them, so a test that
    /// merely mentions the unit in a message cannot stand in for one that calls it.
    pub filters: &'static [&'static str],
    /// Classification buckets.
    pub classify: Classify,
    /// Optional confirming pass.
    pub neuter: Option<Neuter>,
    /// Mutants.
    pub mutants: &'static [Mutant],
}

impl Round {
    /// Look up a scope by key.
    pub fn target(&self, key: &str) -> Option<&Target> {
        self.targets.iter().find(|t| t.key == key)
    }

    /// The path of a file index, resolved under `root`.
    pub fn path(&self, root: &Path, idx: usize) -> PathBuf {
        root.join(self.files[idx].path)
    }

    /// A view holding only the named scopes and their mutants, so a developer can sweep one function of a
    /// multi-target round without paying for the rest.
    pub fn select_targets(&self, keys: &[&str]) -> RoundView<'_> {
        let set: BTreeSet<&str> = keys.iter().copied().collect();
        RoundView {
            round: self,
            targets: self
                .targets
                .iter()
                .filter(|t| set.is_empty() || set.contains(t.key))
                .cloned()
                .collect(),
            mutants: self
                .mutants
                .iter()
                .filter(|m| set.is_empty() || set.contains(m.target))
                .cloned()
                .collect(),
        }
    }

    /// Equivalence-labelled mutant names.
    pub fn equivalence_names(&self) -> Vec<&'static str> {
        self.mutants.iter().filter(|m| m.labels.equiv).map(|m| m.name).collect()
    }

    /// Compile-labelled mutant names.
    pub fn compile_names(&self) -> Vec<&'static str> {
        self.mutants.iter().filter(|m| m.labels.compile).map(|m| m.name).collect()
    }

    /// One-line shape used in gate failure messages.
    pub fn describe(&self) -> String {
        format!(
            "round {} ({} mutants over {} scopes in {} file(s), {} equivalences, {} compile-labelled, filters {})",
            self.name,
            self.mutants.len(),
            self.targets.len(),
            self.files.len(),
            Mutant::count_equiv(self.mutants),
            Mutant::count_compile(self.mutants),
            self.filters.join("|")
        )
    }
}

/// A target-filtered view of a round.
#[derive(Debug, Clone)]
pub struct RoundView<'a> {
    /// The round this view came from.
    pub round: &'a Round,
    /// Scopes in the selection.
    pub targets: Vec<Target>,
    /// Mutants in the selection.
    pub mutants: Vec<Mutant>,
}

impl<'a> RoundView<'a> {
    /// Look up a scope by key.
    pub fn target(&self, key: &str) -> Option<&Target> {
        self.targets.iter().find(|t| t.key == key)
    }

    /// Files the selection touches, in `Round::files` order.
    pub fn used_files(&self) -> Vec<usize> {
        let mut v: Vec<usize> = self
            .targets
            .iter()
            .map(|t| t.file)
            .chain(self.round.neuter.iter().map(|n| n.file))
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }
}

// ---------------------------------------------------------------------------
// Applying a mutant
// ---------------------------------------------------------------------------

/// Where a mutant's edit landed, and the resulting text.
#[derive(Debug, Clone)]
pub struct Applied {
    /// 1-based line the edit started on.
    pub line: usize,
    /// Whole file after the edit.
    pub text: String,
    /// The line as it read before the edit, so the report shows what was changed rather than implying it.
    pub before: String,
}

/// Find the `occ`-th occurrence of `m.old` inside `span`, on code lines only, and return the file with exactly
/// that one edit applied. Nothing outside the span can change, which is property (1).
///
/// Two anchor shapes, because the retired harnesses used both and they mean different things:
///
///   * A single-line anchor is a *substring* of one line, and the edit rewrites that substring. Every scripted
///     harness except the U3a probe used this (`mutate-evict-sam.py:23`, `mutate-extent-sam.py:72`), scanning
///     per line and taking the `occ`-th matching line, so a line with the token twice still counts once.
///   * An anchor containing `\n` is a *block*, matched verbatim including its newlines, and the edit splices the
///     bytes out. This is the U3a probe's shape (`probes-sam/mutate-u3a-sam.py`, M01 drops a guard and its line
///     break with `old` ending in `\n` and `new` empty). Matching it as a substring list would leave a blank
///     line behind where the Python left none, and a mutant that changes line counts changes the spans of every
///     mutant measured after it.
pub fn apply_in_span(text: &str, span: Span, m: &Mutant) -> Result<Applied, String> {
    let lines: Vec<&str> = text.lines().collect();
    if m.old.is_empty() {
        // An empty anchor matches at every byte, so the edit is a no-op that always "survives" and the mutant is
        // counted as measured when nothing was measured. Refusing it is the difference between a gap report and a
        // quiet inventory of fakes.
        return Err(format!("mutant {:?} has an empty anchor: it cannot change any code", m.name));
    }
    if span.start_line == 0 || span.end_line > lines.len() || span.start_line > span.end_line {
        return Err(format!(
            "span {}-{} is outside a {}-line file",
            span.start_line,
            span.end_line,
            lines.len()
        ));
    }
    let offs = line_offsets_ref(text);
    let first = span.start_line - 1;
    let last = span.end_line - 1;
    // The span's byte window: up to and including the closing brace line, so a block anchor cannot reach past
    // the function it was scoped to.
    let win_end = offs.get(last + 1).copied().unwrap_or(text.len());
    let win_start = offs[first];

    let mut hits: Vec<(usize, usize)> = Vec::new();
    if m.old.contains('\n') {
        let mut from = win_start;
        while let Some(rel) = text[from..win_end].find(m.old) {
            let at = from + rel;
            from = at + 1;
            let Some(ln) = offs.iter().position(|o| *o == at) else {
                continue;
            };
            if !is_code_line(lines[ln]) {
                continue;
            }
            if at + m.old.len() > win_end {
                continue;
            }
            hits.push((at, ln));
        }
    } else {
        for i in first..=last {
            if !is_code_line(lines[i]) {
                continue;
            }
            if let Some(rel) = lines[i].find(m.old) {
                hits.push((offs[i] + rel, i));
            }
        }
    }
    if hits.is_empty() {
        return Err(format!(
            "anchor {:?} not found on a code line in scope {} (lines {}-{})",
            m.old, m.target, span.start_line, span.end_line
        ));
    }
    if hits.len() <= m.occ {
        return Err(format!(
            "want occurrence {} of {:?} in scope {} lines {}-{}, found {} (at lines {})",
            m.occ,
            m.old,
            m.target,
            span.start_line,
            span.end_line,
            hits.len(),
            hits.iter().map(|(_, l)| (l + 1).to_string()).collect::<Vec<_>>().join(", ")
        ));
    }
    let (at, ln) = hits[m.occ];
    Ok(Applied {
        line: ln + 1,
        text: format!("{}{}{}", &text[..at], m.new, &text[at + m.old.len()..]),
        before: lines[ln].to_string(),
    })
}

// ---------------------------------------------------------------------------
// Anchor fitting
// ---------------------------------------------------------------------------

/// The verdict for one block anchor checked against a scope.
#[derive(Debug, Clone)]
pub struct AnchorFit {
    /// The anchor text that was checked.
    pub old: String,
    /// The replacement paired with `old`.
    pub new: String,
    /// 1-based line the accepted match edits.
    pub line: usize,
    /// Every code line the anchor matched, so a caller can see the ambiguity it refused to guess about.
    pub candidates: Vec<usize>,
    /// Leading separator bytes skipped when attributing the match to a line.
    pub separator: usize,
}

/// Start lines of the occurrences of `needle` that lie inside `span`.
///
/// Byte level, not line aligned: a block anchor's first component is usually `"\n    "`, which sits at the end of the
/// preceding line rather than at the start of the edited one, so the retired Python `match_start` could not see the
/// match at all. The generator worked around that by trimming leading newlines until a line-aligned match appeared;
/// here the position is exact, and a leading newline is skipped when attributing a match to a line because it is a
/// separator that both anchor halves keep identical, not content the mutant edits.
fn spanned_matches(text: &str, span: Span, needle: &str, code_only: bool) -> Vec<usize> {
    let lines: Vec<&str> = text.lines().collect();
    let offs = line_offsets_ref(text);
    let last_line = (span.end_line - 1).min(lines.len().saturating_sub(1));
    let win_end = offs.get(last_line + 1).copied().unwrap_or(text.len());
    let mut out = Vec::new();
    if needle.is_empty() {
        return out;
    }
    // Bytes of separator to skip before naming the edited line: a leading run of newlines plus the indentation that
    // follows it, which no anchor of either shape carries any meaning in.
    let skip = separator_len(needle);
    let mut from = 0usize;
    while let Some(rel) = text[from..].find(needle) {
        let at = from + rel;
        from = at + 1;
        if skip >= needle.len() {
            return out;
        }
        let ln = offs.partition_point(|o| *o <= at + skip) - 1;
        if ln + 1 < span.start_line || ln > last_line {
            continue;
        }
        if at + needle.len() > win_end {
            continue;
        }
        if code_only && !is_code_line(lines[ln]) {
            continue;
        }
        out.push(ln + 1);
    }
    out
}

/// Check a block anchor against `span` and report the single code line it edits.
///
/// Retired equivalent: `fit_anchor` in `gen-mutate-rounds-sam.py`, which trimmed a shared overhang because U3a's M21
/// was written as `"        }\n        true\n    }\n\n    /// Push a run onto the front"` — the bytes that made it
/// unique belonged to the *next* function's doc line. Trimming happened at generation time; this is the check that
/// the trimmed result is still honest about the live file: one match, inside scope, landing on code. An anchor that
/// resolves only onto prose is refused, because a mutant paid for by rewriting a comment measures nothing yet is
/// counted as measured.
///
/// Unequal lengths are legal. 6 of the catalogue's 16 block anchors delete their region outright (U3a's M01 removes
/// the `!listed` idempotence guard with an empty replacement), so an equal-length rule would reject mutants the
/// retired harness ran. The sweep resolves every span once against the base text and applies each mutant to that
/// base, so a shifted offset below an edit cannot misattribute a line.
pub fn check_block_anchor(
    text: &str,
    span: Span,
    old: &str,
    new: &str,
) -> Result<AnchorFit, String> {
    if old.is_empty() {
        return Err("empty anchor: it cannot change any code".to_string());
    }
    if old == new {
        return Err("anchor and replacement are identical: the edit is a no-op".to_string());
    }
    let code = spanned_matches(text, span, old, true);
    if code.len() == 1 {
        return Ok(AnchorFit {
            old: old.to_string(),
            new: new.to_string(),
            line: code[0],
            candidates: code,
            separator: separator_len(old),
        });
    }
    let anywhere = spanned_matches(text, span, old, false);
    if anywhere.is_empty() {
        return Err(format!(
            "anchor not found in scope lines {}-{}: {:?}",
            span.start_line,
            span.end_line,
            truncate(old, 70)
        ));
    }
    if code.is_empty() {
        return Err(format!(
            "anchor matches only comment or doc prose in scope lines {}-{} (lines {})",
            span.start_line,
            span.end_line,
            anywhere.iter().map(|l| l.to_string()).collect::<Vec<_>>().join(", ")
        ));
    }
    Err(format!(
        "anchor matches {} code lines in scope {}-{} (lines {}): the mutant cannot be attributed to one edit",
        code.len(),
        span.start_line,
        span.end_line,
        code.iter().map(|l| l.to_string()).collect::<Vec<_>>().join(", ")
    ))
}

/// Leading separator bytes in an anchor: a run of newlines and indentation that carries no meaning, because both
/// anchor halves keep it identical.
fn separator_len(needle: &str) -> usize {
    needle
        .char_indices()
        .take_while(|(_, c)| *c == '\n' || *c == ' ' || *c == '\t')
        .map(|(i, c)| i + c.len_utf8())
        .last()
        .unwrap_or(0)
}

/// Byte offset at which each line of `text` starts.
fn line_offsets_ref(text: &str) -> Vec<usize> {
    let mut offs = Vec::with_capacity(text.len() / 40 + 2);
    offs.push(0);
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            offs.push(i + 1);
        }
    }
    offs
}

/// Resolve the mutant's scope and apply it. Errors carry the mutant's name, because an inapplicable mutant is a
/// harness defect that has to be attributable.
pub fn apply_mutant<'a>(view: &RoundView<'a>, text: &str, m: &Mutant) -> Result<Applied, String> {
    let target = view.target(m.target).ok_or_else(|| format!("unknown target {:?}", m.target))?;
    let span = target.span(text).map_err(|e| e.to_string())?;
    apply_in_span(text, span, m)
}

// ---------------------------------------------------------------------------
// RAII restore
// ---------------------------------------------------------------------------

/// Restoration outcome, readable after the guard that produced it is gone.
#[derive(Debug, Clone, Default)]
pub struct GuardState {
    inner: Arc<Mutex<GuardInner>>,
}

#[derive(Debug, Default)]
struct GuardInner {
    verified: bool,
    failures: Vec<String>,
}

impl GuardState {
    /// A fresh verdict handle, shared by every guard a session captures under it.
    pub fn new() -> Self {
        Self { inner: Arc::new(Mutex::new(GuardInner::default())) }
    }

    /// True once a captured file has been written back byte-identically and no failure was recorded. Set by a
    /// successful explicit restore as well as by drop, because a sweep restores per mutant and only reports at the
    /// end: waiting for drop would ask a report whether files it already checked had been put back.
    pub fn verified(&self) -> bool {
        self.inner.lock().map(|g| g.verified && g.failures.is_empty()).unwrap_or(false)
    }

    /// Record that a file was written back byte-identically. A poisoned lock is ignored rather than propagated:
    /// losing the verdict is a reporting degradation, while panicking inside a `Drop` would abort the process and
    /// leave every captured file mutated on disk.
    fn mark_verified(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.verified = true;
        }
    }

    /// Record that a file could not be put back, or that its bytes differ.
    fn record_failure(&self, msg: String) {
        if let Ok(mut g) = self.inner.lock() {
            g.failures.push(msg);
        }
    }

    /// Files that could not be restored, or whose bytes differed.
    pub fn failures(&self) -> Vec<String> {
        self.inner.lock().map(|g| g.failures.clone()).unwrap_or_default()
    }
}

/// One file held for mutation, with its original bytes and a `Drop` that puts them back.
pub struct FileGuard {
    path: PathBuf,
    original: Vec<u8>,
    state: GuardState,
}

impl FileGuard {
    /// Read the file and remember its exact bytes.
    pub fn capture(path: &Path) -> Result<Self, EngineError> {
        Self::capture_with(path, GuardState::new())
    }

    /// Capture under a state handle the caller already owns, so several files can report one verdict. A sweep needs
    /// this: with a per-file state, `Session`'s aggregate could never see a guard's verified restore, and every
    /// report would claim the tree was left dirty.
    pub fn capture_with(path: &Path, state: GuardState) -> Result<Self, EngineError> {
        let original = fs::read(path).map_err(|e| EngineError::io(path, "read", e))?;
        Ok(Self { path: path.to_path_buf(), original, state })
    }

    /// The captured bytes as text, without touching the disk.
    pub fn base_text(&self) -> Result<String, EngineError> {
        String::from_utf8(self.original.clone()).map_err(|e| EngineError::Io {
            path: self.path.clone(),
            action: "decode",
            detail: e.to_string(),
        })
    }

    /// Write mutated text. Failures are returned, never swallowed.
    pub fn write(&mut self, text: &str) -> Result<(), EngineError> {
        fs::write(&self.path, text).map_err(|e| EngineError::io(&self.path, "write", e))
    }

    /// Put the original bytes back now. The guard stays armed, so a later failure still restores on drop.
    pub fn restore(&mut self) -> Result<(), EngineError> {
        fs::write(&self.path, &self.original)
            .map_err(|e| EngineError::io(&self.path, "restore", e))?;
        match fs::read(&self.path) {
            Ok(now) if now == self.original => {
                self.state.mark_verified();
                Ok(())
            }
            Ok(_) => {
                self.state.record_failure(format!(
                    "{} changed under the harness: restored bytes differ from the originals",
                    self.path.display()
                ));
                Err(EngineError::Io {
                    path: self.path.clone(),
                    action: "verify restore",
                    detail: "restored bytes differ from the originals".to_string(),
                })
            }
            Err(e) => Err(EngineError::io(&self.path, "verify restore", e)),
        }
    }

    /// Whether the file on disk equals the captured bytes. Re-reads, so it also catches a concurrent writer.
    pub fn is_clean(&self) -> bool {
        match fs::read(&self.path) {
            Ok(now) => now == self.original,
            Err(_) => false,
        }
    }

    /// The path this guard owns.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Handle to this file's restoration verdict.
    pub fn state(&self) -> GuardState {
        self.state.clone()
    }
}

impl Drop for FileGuard {
    fn drop(&mut self) {
        let result = fs::write(&self.path, &self.original)
            .map_err(|e| format!("restore of {} failed: {e}", self.path.display()))
            .and_then(|_| match fs::read(&self.path) {
                Ok(now) if now == self.original => Ok(()),
                Ok(_) => Err(format!(
                    "{} changed under the harness: restored bytes differ from the originals",
                    self.path.display()
                )),
                Err(e) => Err(format!("cannot re-read {} after restore: {e}", self.path.display())),
            });
        match result {
            Ok(()) => self.state.mark_verified(),
            Err(msg) => self.state.record_failure(msg),
        }
    }
}

/// Every file a sweep can touch, captured together, restored together.
pub struct Session {
    /// Round file index for each guard, so a narrowed view that skips a file still addresses guards correctly.
    idxs: Vec<usize>,
    guards: Vec<FileGuard>,
    /// Base text per file, captured before any mutation.
    texts: Vec<String>,
    state: GuardState,
    /// Files touched, for the report's notes.
    touched: BTreeSet<usize>,
}

impl Session {
    /// Capture the files a view touches. Fails if any is unreadable, which means the round cannot see its own
    /// input and has therefore measured nothing.
    pub fn open(view: &RoundView<'_>, root: &Path) -> Result<Self, EngineError> {
        let mut guards = Vec::new();
        let mut idxs = Vec::new();
        let agg = GuardState::new();
        for idx in view.used_files() {
            idxs.push(idx);
            guards.push(FileGuard::capture_with(&view.round.path(root, idx), agg.clone())?);
        }
        let mut texts = Vec::new();
        for g in &guards {
            texts.push(g.base_text()?);
        }
        Ok(Self { idxs, guards, texts, state: agg, touched: BTreeSet::new() })
    }

    /// Base (unmutated) text of file index `idx`.
    pub fn base_text(&self, idx: usize) -> &str {
        &self.texts[self.position(idx)]
    }

    fn position(&self, file_idx: usize) -> usize {
        self.idxs
            .iter()
            .position(|i| *i == file_idx)
            .expect("a session only addresses files the view uses")
    }

    /// The verification handle: readable after the session is dropped.
    pub fn state(&self) -> GuardState {
        self.state.clone()
    }

    /// Whether every captured file is currently byte-identical to its original.
    pub fn is_clean(&self) -> bool {
        self.guards.iter().all(|g| g.is_clean())
    }

    /// Files this sweep wrote to.
    pub fn touched(&self) -> Vec<usize> {
        self.touched.iter().copied().collect()
    }

    /// Write a mutated file, remembering that it was touched.
    pub fn write(&mut self, file_idx: usize, text: &str) -> Result<(), EngineError> {
        let pos = self.position(file_idx);
        self.guards[pos].write(text)?;
        self.touched.insert(file_idx);
        Ok(())
    }

    /// Restore one file now.
    pub fn restore(&mut self, file_idx: usize) -> Result<(), EngineError> {
        let pos = self.position(file_idx);
        self.guards[pos].restore()
    }
}

/// Restore in reverse capture order, so a derived patch (a test file) goes back before the file it reads.
/// Byte-level verification is each `FileGuard`'s own `Drop` job, because trusting the write return code is not
/// the same question as the tree being clean; the session only records outright restore failures, and callers
/// ask `is_clean`.
impl Drop for Session {
    fn drop(&mut self) {
        for g in self.guards.iter_mut().rev() {
            if let Err(e) = g.restore()
                && let Ok(mut s) = self.state.inner.lock()
            {
                s.failures.push(e.to_string());
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Running the battery
// ---------------------------------------------------------------------------

/// How to invoke the battery. `cargo` and `mitts` take the same argument shape, so one spec covers both, and
/// `FIBMALLOC_MUTATE_CMD` selects the program. No shell is involved: the program is spawned directly, so the
/// harness cannot execute a `.sh` gate or a Python script even by accident.
#[derive(Debug, Clone)]
pub struct Runner {
    /// Program name.
    pub program: String,
    /// Package to test.
    pub pkg: String,
    /// Whether to pass `--lib`.
    pub lib: bool,
    /// Pass-through build arguments, e.g. `--all-features`.
    pub extra: Vec<String>,
}

impl Default for Runner {
    fn default() -> Self {
        Self {
            program: std::env::var("FIBMALLOC_MUTATE_CMD").unwrap_or_else(|_| "mitts".to_string()),
            pkg: "fibmalloc-core".to_string(),
            lib: true,
            extra: Vec::new(),
        }
    }
}

impl Runner {
    /// Build the argument vector. Exposed so a test can assert the shape without running anything.
    pub fn args(&self, filters: &[String]) -> Vec<String> {
        let mut a = vec!["test".to_string(), "-p".to_string(), self.pkg.clone()];
        if self.lib {
            a.push("--lib".to_string());
        }
        a.extend(self.extra.iter().cloned());
        if !filters.is_empty() {
            a.push("--".to_string());
            a.extend(filters.iter().cloned());
        }
        a
    }

    /// Run the battery, returning combined stdout and stderr.
    pub fn run(&self, root: &Path, filters: &[String]) -> Result<String, EngineError> {
        let out = Command::new(&self.program)
            .args(self.args(filters))
            .current_dir(root)
            .output()
            .map_err(|e| EngineError::Spawn {
            program: self.program.clone(),
            detail: e.to_string(),
        })?;
        let mut text = String::from_utf8_lossy(&out.stdout).to_string();
        text.push_str(&String::from_utf8_lossy(&out.stderr));
        Ok(text)
    }
}

/// A test backend. Injecting it lets a gate test drive the whole write/run/classify/restore loop with canned
/// output, which is how the loop's mechanics get proven without paying one rebuild per mutant.
pub trait Backend {
    /// Run the filters and return combined output.
    fn run(&mut self, root: &Path, filters: &[String]) -> Result<String, EngineError>;
}

impl Backend for Runner {
    fn run(&mut self, root: &Path, filters: &[String]) -> Result<String, EngineError> {
        Runner::run(self, root, filters)
    }
}

/// What one mutant's run produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    /// Tests ran and at least one failed, or the process died mid-run.
    KilledRuntime,
    /// The edit does not typecheck and was labelled `[compile]`: the port cannot express the mistake.
    KilledCompile,
    /// Compile failed inside the test file's const-evaluated positions.
    KilledConst,
    /// Compile failed in the library because the mutant body cannot run in a `const fn`.
    KilledNotConst,
    /// Compiled and passed.
    Survived,
    /// Not applicable, or the run measured nothing.
    Invalid,
    /// The only tests this mutant failed were already failing on the unmutated tree, so the run measured nothing
    /// about the mutant. Distinct from `Survived`: a survivor is evidence the battery missed the edit, whereas a
    /// masked row is evidence the baseline was broken, and grading the two alike would let a red test suite make
    /// a mutant look innocent.
    Masked,
}

impl Status {
    /// Whether this counts toward `killed`.
    pub fn is_kill(self) -> bool {
        matches!(
            self,
            Status::KilledRuntime
                | Status::KilledCompile
                | Status::KilledConst
                | Status::KilledNotConst
        )
    }

    /// Column label, matching the retired harnesses so old and new numbers can be read side by side.
    pub fn label(self) -> &'static str {
        match self {
            Status::KilledRuntime => "KILLED-RUNTIME",
            Status::KilledCompile => "KILLED-COMPILE",
            Status::KilledConst => "KILLED-CONST",
            Status::KilledNotConst => "KILLED-NOTCONST",
            Status::Survived => "SURVIVED",
            Status::Invalid => "BAD-MUT",
            Status::Masked => "MASKED",
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

fn test_result_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"(?m)^test result:\s*\S*\s*(\d+) passed;\s*(\d+) failed")
            .expect("test result regex is valid")
    })
}

fn error_code_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?m)^error\[E(\d{4})\]").expect("error code regex is valid"))
}

fn diag_file_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"-->\s+(?:\S*/)?([\w.-]+\.rs)").expect("diagnostic file regex is valid")
    })
}

fn crash_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"(?m)(panicked at |^signal: |SIGSEGV|SIGABRT|core dumped|test failed)")
            .expect("crash regex is valid")
    })
}

fn compile_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"(?m)(could not compile|^error)").expect("compile failure regex is valid")
    })
}

fn failed_line_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r"(?m)^test (\S+) \.\.\. FAILED").expect("failed test regex is valid")
    })
}

/// The test names a run reported as failing, so a report can say *which* assertion bit.
pub fn failing_tests(out: &str) -> Vec<String> {
    failed_line_re().captures_iter(out).map(|c| c[1].to_string()).collect()
}

/// Turn libtest or cargo output into a verdict.
///
/// The order mirrors `mutate-narrow-sam.py:118-131` and matters: a `test result:` line means the tests ran, so
/// its numbers decide. No summary plus a compile error means the edit was illegal, unless it carried the
/// `[compile]` label. No summary plus a crash marker means the mutant killed the process, which is a runtime
/// kill and not an invalid mutant, because "did it compile" is the only question that separates the two.
pub fn classify_output(out: &str, mode: Classify, labels: Labels) -> (Status, String) {
    let summaries: Vec<(u32, u32)> = test_result_re()
        .captures_iter(out)
        .map(|c| (c[1].parse().unwrap_or(0), c[2].parse().unwrap_or(0)))
        .collect();
    if !summaries.is_empty() {
        let passed: u32 = summaries.iter().map(|s| s.0).sum();
        let failed: u32 = summaries.iter().map(|s| s.1).sum();
        if failed > 0 {
            let names = failing_tests(out);
            let detail = if names.is_empty() {
                format!("{failed} test(s) failed, {passed} passed")
            } else {
                format!("{failed} test(s) failed: {}", names.join(", "))
            };
            return (Status::KilledRuntime, detail);
        }
        if passed == 0 {
            return (
                Status::Invalid,
                "vacuous run: no test matched the filters, so nothing was measured".to_string(),
            );
        }
        return (Status::Survived, format!("tests ran, {passed} ok"));
    }

    let codes: Vec<String> =
        error_code_re().captures_iter(out).map(|c| format!("error[E{}]", &c[1])).take(2).collect();
    let crashed = crash_re().is_match(out);
    let compile_failed = !codes.is_empty() || compile_re().is_match(out);
    let detail = if codes.is_empty() { "compile failure".to_string() } else { codes.join("; ") };

    if mode == Classify::ConstAware && compile_failed {
        // Which file the diagnostics name separates "the const oracle caught it" from "the body cannot be a
        // const fn". Same split as `mutate-bin-sam.py:188-195`.
        let files: Vec<String> = diag_file_re()
            .captures_iter(out)
            .filter_map(|c| c.get(1).map(|m| m.as_str().to_string()))
            .collect();
        if files.iter().any(|f| f.contains("test")) {
            return (Status::KilledConst, detail);
        }
        if !files.is_empty() {
            return (Status::KilledNotConst, detail);
        }
        return (Status::Invalid, format!("{detail}; no diagnostic file parsed"));
    }
    if compile_failed {
        if labels.compile {
            return (Status::KilledCompile, format!("{detail} (type system refuses the edit)"));
        }
        // A crash and a compile error together is ambiguous; `mutate-extent-sam.py:28-30` resolves it in favour
        // of the crash only when there is no compile error at all, so that ordering is kept.
        if crashed && !out.contains("could not compile") && codes.is_empty() {
            return (
                Status::KilledRuntime,
                "test process aborted (null/UB dereference or panic)".to_string(),
            );
        }
        return (Status::Invalid, detail);
    }
    if crashed {
        return (
            Status::KilledRuntime,
            "test process aborted (null/UB dereference or panic)".to_string(),
        );
    }
    (Status::Invalid, "no test result and no compile error parsed".to_string())
}

// ---------------------------------------------------------------------------
// Reporting
// ---------------------------------------------------------------------------

/// One mutant's outcome.
#[derive(Debug, Clone)]
pub struct Row {
    /// Mutant name.
    pub name: &'static str,
    /// Scope key.
    pub target: &'static str,
    /// Verdict.
    pub status: Status,
    /// Line the edit landed on, when it landed.
    pub line: Option<usize>,
    /// Mechanism, from the classifier or the applicability check.
    pub detail: String,
    /// `GAP`, `expected`, `UNEXPECTED KILL`, `INVALID EDIT`, `SKIPPED`.
    pub flag: String,
    /// Confirming-pass note, e.g. `runtime alone: KILLED-RUNTIME`.
    pub second: String,
}

impl fmt::Display for Row {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut s = format!("{:<15} {}", self.status.label(), self.name);
        if let Some(l) = self.line {
            s.push_str(&format!(" (line {l})"));
        }
        if !self.detail.is_empty() {
            s.push(' ');
            s.push_str(&self.detail);
        }
        if !self.second.is_empty() {
            s.push_str(&format!(" | {}", self.second));
        }
        if !self.flag.is_empty() {
            s.push_str(&format!(" {}", self.flag));
        }
        f.write_str(&s)
    }
}

/// The aggregate a gate asserts on. Shaped like the retired summary lines so a historical number can be
/// compared against a current one: the extent sweep reported `killed=43 survived=9 bad=0 restored=yes` with
/// `equivalences asserted: 9`.
#[derive(Debug, Clone, Default)]
pub struct Report {
    /// Round name.
    pub round: String,
    /// Rows, in application order.
    pub rows: Vec<Row>,
    /// Tests that were already failing on the unmutated tree, so their failure was not credited to any mutant.
    pub pre_existing: Vec<String>,
    /// What the baseline run said, verbatim enough to act on: `clean`, or the classification that made the tree's
    /// own failure visible before any edit was attempted.
    pub baseline_note: String,
    /// Killed, across every kill path.
    pub killed: usize,
    /// Survived.
    pub survived: usize,
    /// Invalid: unappliable edits, unclassified runs, vacuous runs.
    pub invalid: usize,
    /// Mutants whose only failed tests were already failing before the edit, so the run proved nothing.
    pub masked: usize,
    /// Mutants skipped because a file write failed.
    pub skipped: usize,
    /// Equivalences asserted by this run, i.e. `[equiv]` mutants that survived as labelled.
    pub equivalences: Vec<String>,
    /// `[equiv]` mutants that were killed: the claim no longer holds.
    pub unexpected_kills: Vec<String>,
    /// Survivors with no `[equiv]` label: real gaps in the battery.
    pub gaps: Vec<String>,
    /// Whether every touched file is byte-identical to its original now.
    pub restored: bool,
    /// Mutants in the selection.
    pub total: usize,
    /// Count per bucket.
    pub kill_paths: Vec<(Status, usize)>,
}

impl Report {
    /// The retired harnesses' summary line.
    pub fn summary_line(&self) -> String {
        format!(
            "killed={} survived={} bad={} skipped={} restored={}",
            self.killed,
            self.survived,
            self.invalid,
            self.skipped,
            if self.restored { "yes" } else { "NO" }
        )
    }

    /// The equivalence tally line.
    pub fn equivalence_line(&self) -> String {
        format!("equivalences asserted: {}", self.equivalences.len())
    }

    /// Per-bucket counts, in the retired `kill paths:` shape.
    pub fn kill_path_line(&self) -> String {
        format!(
            "kill paths: {}",
            self.kill_paths.iter().map(|(k, n)| format!("{k}={n}")).collect::<Vec<_>>().join(" ")
        )
    }

    /// Nothing needing attention.
    pub fn passes(&self) -> bool {
        self.total > 0
            && self.restored
            && self.invalid == 0
            && self.skipped == 0
            && self.gaps.is_empty()
            && self.unexpected_kills.is_empty()
            // A masked mutant was not measured, so a round that masked anything cannot claim a clean result even
            // though nothing survived: the honest reading is "we do not know about these".
            && self.masked == 0
    }

    /// What the unmutated tree did, which is the number every other verdict in this report depends on. Empty when
    /// no baseline pass ran, so a scripted or `--no-baseline` sweep prints the retired summary shape unchanged.
    pub fn baseline_line(&self) -> String {
        if self.baseline_note.is_empty() {
            String::new()
        } else {
            let mut s = format!("baseline: {}", self.baseline_note);
            if !self.pre_existing.is_empty() {
                s.push_str(&format!(" (pre-existing failures: {})", self.pre_existing.join(", ")));
            }
            if self.masked > 0 {
                s.push_str(&format!(" [{} mutant(s) masked, i.e. not measured]", self.masked));
            }
            s
        }
    }

    /// Full listing: rows, the two summary lines, and anything that needs attention.
    pub fn text(&self) -> String {
        let mut s = String::new();
        for r in &self.rows {
            s.push_str(&r.to_string());
            s.push('\n');
        }
        s.push('\n');
        s.push_str(&self.summary_line());
        s.push('\n');
        s.push_str(&self.equivalence_line());
        s.push('\n');
        s.push_str(&self.kill_path_line());
        s.push('\n');
        let bl = self.baseline_line();
        if !bl.is_empty() {
            s.push_str(&bl);
            s.push('\n');
        }
        if !self.gaps.is_empty()
            || !self.unexpected_kills.is_empty()
            || self.invalid > 0
            || self.masked > 0
        {
            s.push_str("needs attention:\n");
            for g in &self.gaps {
                s.push_str(&format!("  GAP {g}\n"));
            }
            for u in &self.unexpected_kills {
                s.push_str(&format!("  UNEXPECTED KILL {u}\n"));
            }
            for r in self.rows.iter().filter(|r| r.status == Status::Masked) {
                s.push_str(&format!("  MASKED {} : {}\n", r.name, r.detail));
            }
            for r in self.rows.iter().filter(|r| r.status == Status::Invalid) {
                s.push_str(&format!("  INVALID {} : {}\n", r.name, r.detail));
            }
        }
        if !self.restored {
            s.push_str("SOURCE NOT RESTORED: the tree may be mutated on disk\n");
        }
        s
    }

    fn tally(rows: &[Row]) -> Vec<(Status, usize)> {
        let mut order = vec![
            Status::KilledRuntime,
            Status::KilledCompile,
            Status::KilledConst,
            Status::KilledNotConst,
            Status::Survived,
            Status::Masked,
            Status::Invalid,
        ];
        order.retain(|s| rows.iter().any(|r| &r.status == s));
        order.into_iter().map(|s| (s, rows.iter().filter(|r| r.status == s).count())).collect()
    }
}

/// Options for a sweep.
#[derive(Debug, Clone, Default)]
pub struct SweepOptions {
    /// Only sweep these scope keys; empty means all of the round's scopes.
    pub targets: Vec<String>,
    /// Only sweep mutants whose name contains one of these substrings; empty means all.
    pub names: Vec<String>,
    /// Stop after this many mutants per round, so a live probe can be bounded. 0 means no limit.
    pub limit: usize,
    /// Run the battery once on the unmutated tree first, and attribute a failure only to tests that were passing
    /// before the edit. Without this, one broken test in the filtered set makes every mutant of that round look
    /// killed, which is the false-positive version of the defect the retired harnesses were written to prevent.
    /// Off by default because the scripted fixtures want one call per mutant; `options_from_env` turns it on.
    pub baseline: bool,
}

/// What the battery says about the tree before any mutant is applied.
#[derive(Debug, Clone, Default)]
pub struct Baseline {
    /// Tests already failing, so their failure cannot be credited to a mutant.
    pub failing: Vec<String>,
    /// Whether the unmutated tree failed at all: a crash, a vacuous selection, or a failing test.
    pub unclean: bool,
    /// Whether the unmutated run already carried a crash marker. A mutant that introduces a crash must stay a
    /// kill even when the only `... FAILED` line belongs to a pre-existing failure: masking is about named tests,
    /// and silently grading a newly crashing mutant as a survivor is a worse error than over-crediting a kill.
    pub crashed: bool,
    /// Whether the baseline is unusable rather than merely red: the tree does not build, or the round's filters
    /// select no test. No mutant can be measured against such a tree, so the sweep stops instead of printing a
    /// compile kill for every row it runs.
    pub unusable: bool,
}

impl Baseline {
    /// Whether `name` was already failing before the mutation.
    pub fn covers(&self, name: &str) -> bool {
        self.failing.iter().any(|f| f == name)
    }

    /// Split a mutant run's failing tests into ones the mutant caused and ones the tree already had.
    fn attribute(&self, names: &[String]) -> (Vec<String>, Vec<String>) {
        let mut fresh = Vec::new();
        let mut masked = Vec::new();
        for n in names {
            if self.covers(n) { masked.push(n.clone()) } else { fresh.push(n.clone()) }
        }
        (fresh, masked)
    }
}

/// Run the battery on the unmutated tree and record what it already fails.
///
/// This exists because the retired harnesses had no such pass and so could not tell a mutant kill from a broken
/// baseline: with one failing test inside a round's filter, every mutant of that round fails the same test, so the
/// round prints `killed=N survived=0` and reads as if the battery were airtight. `arena_test.rs:6234` is exactly
/// that case today (`whole_refuses_a_rank_past_the_tables` fails at HEAD), which would turn the `whole` round's 44
/// mutants into 44 false kills if this pass were skipped.
fn read_baseline<B: Backend>(
    backend: &mut B,
    root: &Path,
    filters: &[String],
    round: &Round,
) -> Result<(Baseline, String), String> {
    let out = backend.run(root, filters).map_err(|e| e.to_string())?;
    let (status, detail) = classify_output(&out, round.classify, Labels::default());
    let failing = failing_tests(&out);
    let note = format!("{} ({detail})", status.label());
    let unusable = matches!(
        status,
        Status::Invalid | Status::KilledCompile | Status::KilledConst | Status::KilledNotConst
    );
    Ok((
        Baseline {
            failing,
            unclean: status != Status::Survived,
            crashed: crash_re().is_match(&out),
            unusable,
        },
        note,
    ))
}

/// Take a pre-existing failure out of a runtime kill's evidence.
///
/// Only the runtime bucket is maskable. A compile or const failure is a property of the edited file rather than a
/// test that happened to be broken, and the baseline compiled, so such a failure is genuinely the mutant's.
///
/// `pub` so the gate can assert the attribution rule directly instead of only through a whole sweep. Returns the
/// verdict plus (newly failing tests, tests that were already failing).
pub fn mask_against_baseline(
    b: &Baseline,
    status: Status,
    out: &str,
) -> (Status, Vec<String>, Vec<String>) {
    if status != Status::KilledRuntime || b.failing.is_empty() {
        return (status, Vec::new(), Vec::new());
    }
    // A crash the baseline did not have is new behaviour regardless of which test lines are present.
    if !b.crashed && crash_re().is_match(out) {
        return (status, Vec::new(), Vec::new());
    }
    let names = failing_tests(out);
    if names.is_empty() {
        // A crash or a summary without test lines cannot be attributed to a named test, so nothing is masked; the
        // caller keeps the kill and the row says the attribution was impossible.
        return (status, Vec::new(), Vec::new());
    }
    let (fresh, masked) = b.attribute(&names);
    if fresh.is_empty() { (Status::Masked, fresh, masked) } else { (status, fresh, masked) }
}

/// Verify every scope and every anchor against the text on disk, without writing anything.
///
/// This is the fast gate, and it is the one that matters day to day: it catches the failure mode the retired
/// harnesses feared most (a stale coordinate that turns a mutant into a no-op and reports a false survivor) for
/// the cost of parsing one file, instead of one rebuild per mutant. Because nothing is written, it is safe to
/// run while other agents are building the crate.
pub fn dry_run(view: &RoundView<'_>, root: &Path) -> Result<Report, EngineError> {
    let round = view.round;
    let mut report =
        Report { round: round.name.to_string(), total: view.mutants.len(), ..Default::default() };
    for t in &view.targets {
        let path = round.path(root, t.file);
        let text = fs::read_to_string(&path).map_err(|e| EngineError::io(&path, "read", e))?;
        let span = t.span(&text)?;
        if span.lines() < 2 {
            return Err(EngineError::Scope {
                target: t.key.to_string(),
                detail: format!("degenerate span of {} line(s)", span.lines()),
            });
        }
        let sig = parse_fn_sig(text.lines().nth(span.start_line - 1).unwrap_or_default());
        match sig {
            Some(s) if s.name == last_ident(t.sig) || t.sig.contains(&s.name) => {}
            Some(s) => {
                return Err(EngineError::Scope {
                    target: t.key.to_string(),
                    detail: format!("span resolves to {}, not the named function", s.name),
                });
            }
            None => {
                return Err(EngineError::Scope {
                    target: t.key.to_string(),
                    detail: "signature line does not parse as an fn".to_string(),
                });
            }
        }
    }
    if let Some(n) = round.neuter {
        let path = round.path(root, n.file);
        let text = fs::read_to_string(&path).map_err(|e| EngineError::io(&path, "read", e))?;
        n.apply(&text).map_err(|detail| EngineError::Anchor {
            mutant: format!("{}:neuter", round.name),
            detail,
        })?;
    }
    for m in &view.mutants {
        let t = match view.target(m.target) {
            Some(t) => t,
            None => {
                push_invalid(
                    &mut report,
                    m.name,
                    m.target,
                    format!("unknown target {:?}", m.target),
                );
                continue;
            }
        };
        let path = round.path(root, t.file);
        let text = fs::read_to_string(&path).map_err(|e| EngineError::io(&path, "read", e))?;
        match apply_mutant(view, &text, m) {
            Ok(a) if a.text == text => push_invalid(
                &mut report,
                m.name,
                m.target,
                "edit produced no change: the mutant is not a mutation".to_string(),
            ),
            Ok(a) => report.rows.push(Row {
                name: m.name,
                target: m.target,
                status: Status::Survived,
                line: Some(a.line),
                detail: format!("applicable, edits {:?}", truncate(&a.before, 60)),
                flag: if m.labels.equiv {
                    "equiv".to_string()
                } else if m.labels.compile {
                    "compile".to_string()
                } else {
                    String::new()
                },
                second: String::new(),
            }),
            Err(d) => push_invalid(&mut report, m.name, m.target, d),
        }
    }
    report.invalid = report.rows.iter().filter(|r| r.status == Status::Invalid).count();
    report.killed = 0;
    report.survived = report.rows.len() - report.invalid;
    report.equivalences =
        view.mutants.iter().filter(|m| m.labels.equiv).map(|m| m.name.to_string()).collect();
    report.kill_paths = Report::tally(&report.rows);
    report.restored = true;
    Ok(report)
}

/// The function name a signature line declares, used to check that a scope resolved where it claims to.
///
/// Parsing is what makes this correct for the shapes the catalogue actually holds: `pub(crate) fn evict(...)` has
/// `pub` before its first paren, and `fn sync<'a, T>(&'a self)` has `T` before its first angle bracket, so a
/// positional guess returns the wrong token for both. Prose declares no name and yields an empty string, which makes
/// a scope that resolved onto a comment fail its check instead of matching the function it merely mentions.
pub fn last_ident(sig: &str) -> String {
    parse_fn_sig(sig).map_or_else(String::new, |parsed| parsed.name)
}

fn truncate(s: &str, n: usize) -> String {
    if s.len() <= n { s.trim().to_string() } else { format!("{}...", s[..n].trim_end()) }
}

fn push_invalid(report: &mut Report, name: &'static str, target: &'static str, detail: String) {
    report.rows.push(Row {
        name,
        target,
        status: Status::Invalid,
        line: None,
        detail,
        flag: "INVALID EDIT".to_string(),
        second: String::new(),
    });
}

/// Run a round for real: for each mutant, write the file, run the selected filters, classify, restore.
///
/// Restoration is owned by `Session`, so a panic inside the backend still leaves the tree clean, and the
/// returned `Report` carries the verified verdict. Failures to write are counted as skips rather than aborting,
/// because a partial sweep is still evidence as long as it says how much of it ran.
pub fn sweep<B: Backend>(
    view: &RoundView<'_>,
    root: &Path,
    opts: &SweepOptions,
    backend: &mut B,
) -> Report {
    let round = view.round;
    let mut report =
        Report { round: round.name.to_string(), total: view.mutants.len(), ..Default::default() };
    let filters: Vec<String> = round.filters.iter().map(|s| s.to_string()).collect();
    let session = match Session::open(view, root) {
        Ok(s) => s,
        Err(e) => {
            report.invalid = view.mutants.len();
            report.rows.push(Row {
                name: "capture",
                target: round.name,
                status: Status::Invalid,
                line: None,
                detail: e.to_string(),
                flag: "NOT RUN".to_string(),
                second: String::new(),
            });
            report.kill_paths = Report::tally(&report.rows);
            return report;
        }
    };
    let mut session = session;
    let mut ran = 0usize;
    let mut baseline = Baseline::default();
    // Spans are resolved once against the base text rather than per mutant, both for speed and so a mutant
    // cannot be measured against coordinates a previous mutant shifted.
    let spans: std::collections::HashMap<&'static str, Span> = match view
        .targets
        .iter()
        .map(|t| -> Result<(&'static str, Span), String> {
            let text = session.base_text(t.file);
            let text = text.to_string();
            t.span(&text).map(|s| (t.key, s)).map_err(|e| e.to_string())
        })
        .collect::<Result<Vec<_>, _>>()
    {
        Ok(v) => v.into_iter().collect(),
        Err(e) => {
            report.invalid = view.mutants.len();
            report.rows.push(Row {
                name: "scope",
                target: round.name,
                status: Status::Invalid,
                line: None,
                detail: e,
                flag: "NOT RUN".to_string(),
                second: String::new(),
            });
            // Nothing was written, but the report still has to say whether the tree is clean, because a caller
            // that gates on `restored` would otherwise see the default `false` and hunt for a leak that never
            // happened — or, worse, a caller that ignored it would miss a real one.
            let clean = session.is_clean();
            drop(session);
            report.restored = clean;
            report.kill_paths = Report::tally(&report.rows);
            return report;
        }
    };

    // Measure the tree before touching it. Every status the round can print depends on this one number: a test
    // that already fails would otherwise be credited to each mutant in turn, and a round whose baseline cannot
    // even build or select nothing has no battery to measure against.
    if opts.baseline {
        match read_baseline(backend, root, &filters, round) {
            Ok((b, note)) if b.unusable => {
                // The tree cannot build, or the filters selected nothing. Running mutants would grade each one
                // against a baseline that never worked, so the round reports one row and stops.
                report.invalid = view.mutants.len();
                report.baseline_note = note.clone();
                report.pre_existing = b.failing.clone();
                report.rows.push(Row {
                    name: "baseline",
                    target: round.name,
                    status: Status::Invalid,
                    line: None,
                    detail: format!("unmutated tree is not measurable: {note}"),
                    flag: "NOT RUN".to_string(),
                    second: String::new(),
                });
                let clean = session.is_clean();
                drop(session);
                report.restored = clean;
                report.kill_paths = Report::tally(&report.rows);
                return report;
            }
            Ok((b, note)) => {
                report.baseline_note = note;
                report.pre_existing = b.failing.clone();
                baseline = b;
            }
            Err(e) => {
                report.invalid = view.mutants.len();
                report.baseline_note = format!("baseline run failed: {e}");
                report.rows.push(Row {
                    name: "baseline",
                    target: round.name,
                    status: Status::Invalid,
                    line: None,
                    detail: e,
                    flag: "NOT RUN".to_string(),
                    second: String::new(),
                });
                let clean = session.is_clean();
                drop(session);
                report.restored = clean;
                report.kill_paths = Report::tally(&report.rows);
                return report;
            }
        }
    }

    for m in &view.mutants {
        if opts.limit != 0 && ran >= opts.limit {
            break;
        }
        if !opts.names.is_empty() && !opts.names.iter().any(|n| m.name.contains(n.as_str())) {
            continue;
        }
        let t = match view.target(m.target) {
            Some(t) => t,
            None => {
                push_invalid(&mut report, m.name, m.target, "unknown target".to_string());
                continue;
            }
        };
        let Some(span) = spans.get(t.key) else {
            push_invalid(&mut report, m.name, m.target, "scope unresolved".to_string());
            continue;
        };
        let base = session.base_text(t.file).to_string();
        let applied = match apply_in_span(&base, *span, m) {
            Ok(a) if a.text == base => {
                push_invalid(&mut report, m.name, m.target, "edit produced no change".to_string());
                continue;
            }
            Ok(a) => a,
            Err(d) => {
                push_invalid(&mut report, m.name, m.target, d);
                continue;
            }
        };
        if let Err(e) = session.write(t.file, &applied.text) {
            report.skipped += 1;
            report.rows.push(Row {
                name: m.name,
                target: m.target,
                status: Status::Invalid,
                line: Some(applied.line),
                detail: e.to_string(),
                flag: "SKIPPED".to_string(),
                second: String::new(),
            });
            continue;
        }
        ran += 1;
        let out = match backend.run(root, &filters) {
            Ok(o) => o,
            Err(e) => {
                let _ = session.restore(t.file);
                push_invalid(&mut report, m.name, m.target, e.to_string());
                continue;
            }
        };
        let (mut status, mut detail) = classify_output(&out, round.classify, m.labels);
        // Remove failures the tree already had, then rewrite the row so it states what was actually measured.
        let (masked, fresh, _masked_names) = mask_against_baseline(&baseline, status, &out);
        if masked != status {
            status = masked;
            detail = format!("only pre-existing failures; masked: {}", baseline.failing.join(", "));
        } else if status == Status::KilledRuntime
            && !fresh.is_empty()
            && !baseline.failing.is_empty()
        {
            detail = format!("{} new test(s) failed: {}", fresh.len(), fresh.join(", "));
            detail.push_str(&format!(" ({} pre-existing excluded)", baseline.failing.len()));
        }
        let mut second = String::new();
        if let Some(n) = round.neuter
            && round.classify == Classify::ConstAware
            && matches!(status, Status::KilledConst | Status::KilledNotConst)
        {
            let ntext = session.base_text(n.file).to_string();
            match n.apply(&ntext) {
                Ok(neutered) => {
                    if session.write(n.file, &neutered).is_ok() {
                        if let Ok(o2) = backend.run(root, &filters) {
                            let (s2, d2) = classify_output(&o2, Classify::Runtime, m.labels);
                            second = format!("runtime alone: {s2} ({d2})");
                        }
                        let _ = session.restore(n.file);
                    }
                }
                Err(d) => second = format!("neuter patch failed: {d}"),
            }
        }
        let _ = session.restore(t.file);

        let mut flag = String::new();
        if status.is_kill() {
            report.killed += 1;
            if m.labels.equiv {
                flag = "UNEXPECTED KILL".to_string();
                report.unexpected_kills.push(m.name.to_string());
            }
        } else if status == Status::Survived {
            report.survived += 1;
            if m.labels.equiv {
                flag = "expected".to_string();
                report.equivalences.push(m.name.to_string());
            } else {
                flag = "GAP".to_string();
                report.gaps.push(m.name.to_string());
            }
        } else if status == Status::Masked {
            // Not a survivor, and not an equivalence asserted by this run: the battery never got to answer the
            // question. A labelled equivalence must not be banked as evidence from a run that measured nothing.
            report.masked += 1;
            flag = "BASELINE".to_string();
        } else {
            report.invalid += 1;
            flag = "INVALID EDIT".to_string();
        }
        report.rows.push(Row {
            name: m.name,
            target: m.target,
            status,
            line: Some(applied.line),
            detail,
            flag,
            second,
        });
    }

    let clean = session.is_clean();
    let state = session.state();
    let wrote_anything = !session.touched().is_empty();
    drop(session);
    // A sweep that never wrote cannot have leaked a mutation, so demanding a verified restore from it would report
    // the tree as dirty when every mutant turned out to be invalid. Once anything was written, the byte comparison
    // from the restore path is what the verdict rests on.
    report.restored =
        clean && (!wrote_anything || (state.verified() && state.failures().is_empty()));
    if !report.restored {
        for f in state.failures() {
            report.rows.push(Row {
                name: "restore",
                target: round.name,
                status: Status::Invalid,
                line: None,
                detail: f,
                flag: "SOURCE NOT RESTORED".to_string(),
                second: String::new(),
            });
        }
    }
    report.kill_paths = Report::tally(&report.rows);
    report
}

// ---------------------------------------------------------------------------
// Selection helpers used by the gates
// ---------------------------------------------------------------------------

/// Read `FIBMALLOC_MUTATE_ROUND`, so one round can be swept without a rebuild.
pub fn rounds_from_env() -> Vec<String> {
    std::env::var("FIBMALLOC_MUTATE_ROUND")
        .unwrap_or_default()
        .split([' ', ','])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Read `FIBMALLOC_MUTATE_TARGET`, so one function inside a multi-target round can be swept alone.
pub fn targets_from_env() -> Vec<String> {
    std::env::var("FIBMALLOC_MUTATE_TARGET")
        .unwrap_or_default()
        .split([' ', ','])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Read `FIBMALLOC_MUTATE_LIMIT`, the per-round mutant cap for a bounded live probe.
pub fn limit_from_env() -> usize {
    std::env::var("FIBMALLOC_MUTATE_LIMIT").ok().and_then(|s| s.parse().ok()).unwrap_or(0)
}

/// Whether full live sweeps are enabled. `FIBMALLOC_MUTATE_FULL` unset means dry gates only, which is what a
/// shared tree needs: a live sweep rewrites `arena.rs` between builds, so it must never run as a side effect of
/// someone else's `mitts test`.
pub fn full_sweeps_enabled() -> bool {
    match std::env::var("FIBMALLOC_MUTATE_FULL") {
        Ok(v) => !v.is_empty() && v != "0",
        Err(_) => false,
    }
}

/// Whether `name` is selected by `FIBMALLOC_MUTATE_ROUND`. An empty selector means every round, which is what
/// `FIBMALLOC_MUTATE_FULL=1` implies.
pub fn round_selected(name: &str) -> bool {
    let sel = rounds_from_env();
    sel.is_empty() || sel.iter().any(|r| r == name)
}

/// Repository root for the gates: `FIBMALLOC_REPO`, else the nearest ancestor holding `fibmalloc-core`.
pub fn repo_root() -> PathBuf {
    if let Some(v) = std::env::var_os("FIBMALLOC_REPO") {
        let p = PathBuf::from(v);
        if p.is_dir() {
            return p;
        }
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut probe: &Path = &cwd;
    loop {
        if probe.join("fibmalloc-core").join("Cargo.toml").is_file() {
            return probe.to_path_buf();
        }
        match probe.parent() {
            Some(p) => probe = p,
            None => return cwd,
        }
    }
}

/// Build sweep options from the environment, for a gate that sweeps one round.
pub fn options_from_env() -> SweepOptions {
    SweepOptions {
        targets: targets_from_env(),
        names: Vec::new(),
        limit: limit_from_env(),
        // On unless asked off. A live sweep is the only place the retired harnesses could mistake a broken test
        // for a kill, and one extra build per round is cheap against a whole round of false kills: `whole` alone
        // has 44 mutants that would all be credited to `whole_refuses_a_rank_past_the_tables`.
        baseline: baseline_from_env(),
    }
}

/// Read `FIBMALLOC_MUTATE_NO_BASELINE`. Set it to a non-zero value to skip the pre-mutation run, which is the
/// escape hatch for a tree that is deliberately red: with no baseline the sweep reproduces the retired harnesses'
/// arithmetic exactly, false kills included.
pub fn baseline_from_env() -> bool {
    match std::env::var("FIBMALLOC_MUTATE_NO_BASELINE") {
        Ok(v) => v.is_empty() || v == "0",
        Err(_) => true,
    }
}

/// A backend that returns canned output in order, and records the filters it was called with. Used by the
/// engine's own unit tests and by the loop-shape gate.
///
/// Not `#[cfg(test)]`: this module reaches the compiler through `#[path]` from an integration test, and cargo
/// does not set `cfg(test)` for `tests/` targets. Gating it that way would make the loop-shape test the only
/// thing in the repository that cannot run, which is a confusing way to discover the bug.
#[derive(Debug, Default)]
pub struct Scripted {
    /// Canned outputs, repeated if exhausted.
    pub outs: Vec<String>,
    /// Calls made.
    pub calls: Vec<Vec<String>>,
}

impl Scripted {
    /// New scripted backend.
    pub fn new(outs: &[&str]) -> Self {
        Self { outs: outs.iter().map(|s| s.to_string()).collect(), calls: Vec::new() }
    }
}

impl Backend for Scripted {
    fn run(&mut self, _root: &Path, filters: &[String]) -> Result<String, EngineError> {
        let i = self.calls.len();
        self.calls.push(filters.to_vec());
        Ok(self.outs.get(i % self.outs.len().max(1)).cloned().unwrap_or_default())
    }
}
