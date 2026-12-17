//! Disassembly engine: runs a real disassembler over the release rlib, parses its text output into structured
//! records with a combinator grammar, and classifies RISC-V `FENCE` instructions by decoding the printed word
//! rather than by reading the mnemonic.
//!
//! # This gate is not hermetic, and says so
//!
//! Unlike the topology gate, which parses ELF itself, this one must invoke an external binary: reading machine code
//! means running a disassembler. The engine therefore records which tool it used, the version it reported, and the
//! exit status, and it fails with a named command when no usable tool exists. A gate whose verdict silently depends
//! on whatever happens to be on `PATH` is worse than one that states the dependency, because the former turns a
//! toolchain change into something that looks like a code change.
//!
//! # Why the word is decoded instead of the mnemonic being trusted
//!
//! `llvm-objdump` renders the word `0x0100000f` as `fence w, 0`. That is not an ordering operation: it is `pause`
//! from `Zihintpause` (`fm=0, pred=W, succ=empty`), which is what `core::hint::spin_loop` emits. Counting it as a
//! fence inflates the ordering census for the current release build from 92 to 106. GNU `objdump` prints that same
//! word as `pause`, because the `-march` in play does not advertise the extension. So the mnemonic is a property of
//! the tool and the word is a property of the binary. Every classification here goes through the word, and the
//! disagreement between the two views is itself reported rather than hidden.
//!
//! # Why attribution is by section and not by label
//!
//! The retired generator listed objdump's printed symbol labels for the three `fence rw,rw` sites and got
//! `Gate21try_acquire_exclusive`, `Gate29exclusive_with_barrier_result`, and `Owner3new`. The last one is not where
//! the fence lives. `Owner::new` has no code of its own in this build, so no `.text.*Owner3new` section exists at
//! all, and the label merely names the nearest preceding symbol. Attributing that site to `Owner::new` would be
//! wrong, and it would stay wrong through any refactor that moved the fence. This engine counts per ELF section
//! name, which is the only attribution that survives inlining, and it records the label separately so the
//! divergence is visible instead of being quietly resolved.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

use nom::bytes::complete::{tag, take_until, take_until1, take_while1};
use nom::character::complete::{hex_digit1, multispace0, multispace1};
use nom::combinator::rest;
use nom::IResult;

/// A structural line of objdump output, already reduced to the part this gate needs.
///
/// The shapes must not be confused with one another, because attribution depends on which banner was seen last. A
/// label line and a section line both carry a mangled name; only the section line is evidence of where code lives,
/// which is precisely the distinction the retired generator collapsed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line<'a> {
    /// `path(member):<ws>file format elf64-littleriscv`
    Member { member: &'a str, format: &'a str },
    /// `Disassembly of section <name>:`
    Section { name: &'a str },
    /// `0000000000000000 <symbol>:`
    Label { addr: u64, symbol: &'a str },
    /// `<addr>: <word><ws><mnemonic and operands>`
    Instr { addr: u64, word: u32, text: &'a str },
    /// Anything else. Kept rather than dropped, so an unrecognised shape shows up in the tally instead of silently
    /// shrinking a count.
    Other(&'a str),
}

impl<'a> Line<'a> {
    pub fn kind(&self) -> &'static str {
        match self {
            Line::Member { .. } => "member",
            Line::Section { .. } => "section",
            Line::Label { .. } => "label",
            Line::Instr { .. } => "instr",
            Line::Other(_) => "other",
        }
    }
}

/// The field layout of a `FENCE`-opcode word: `fm` in 31:28, `pred` in 27:24, `succ` in 23:20.
///
/// Within each of `pred` and `succ`, bit 0 is W and bit 1 is R. Bit 2 is the device-order bit O, which is what
/// makes `0x0340000f` a legal `fence rw, o` rather than a stronger `rw, rw`: a near miss worth naming, because the
/// wrong reading of that bit produced a published-but-invalid `fence.tso` value in this repository's history.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FenceFields {
    pub fm: u8,
    pub pred: u8,
    pub succ: u8,
    /// Bits 19:12, which a FENCE leaves clear. Non-zero means this opcode word is some other instruction.
    pub reserved: u16,
}

/// One FENCE-class instruction as found, with both readings kept side by side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fence {
    pub member: String,
    pub section: String,
    /// objdump's nearest preceding symbol label, kept for the divergence test rather than used for attribution.
    pub label: String,
    pub addr: u64,
    pub word: u32,
    /// Everything the tool printed after the encoding: mnemonic and operands, tabs included.
    pub printed: String,
    pub fields: FenceFields,
    /// The classification derived from the encoding. This is the one any census must use.
    pub decoded: FenceKind,
}

impl Fence {
    pub fn mnemonic(&self) -> &str {
        self.printed.split_whitespace().next().unwrap_or("")
    }
}

/// What a `FENCE`-opcode word means, by encoding.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FenceKind {
    /// `fm=0, pred=W, succ=empty`: the `Zihintpause` hint from `spin_loop`. Orders nothing.
    Pause,
    /// `fm=0, pred=RW, succ=RW`, which is `SeqCst`.
    RwRw,
    /// `fm=0, pred=R, succ=RW`, which is `Acquire`.
    RRw,
    /// `fm=0, pred=RW, succ=W`, which is `Release`.
    RwW,
    /// `fm=8`, the TSO form.
    Tso,
    /// A FENCE-opcode word that is none of the above, including `fence.i` and any encoding with a set bit in the
    /// reserved field. Real, unpinned, and reported rather than folded into a nearby bucket.
    Other,
    /// Not a FENCE opcode at all.
    NotFence,
}

impl FenceKind {
    /// Whether this belongs in a census of ordering operations.
    ///
    /// Only `Pause` is excluded, and the reason is in the field values rather than the name: with `succ = 0` the
    /// successor set is empty, so the instruction cannot order anything after it. Folding it into a fence total
    /// would overstate how much ordering the binary performs.
    pub fn is_ordering(self) -> bool {
        !matches!(self, FenceKind::Pause | FenceKind::NotFence)
    }

    /// The spelling this repository's documents use for the form, when there is one.
    pub fn canonical(self) -> Option<&'static str> {
        Some(match self {
            FenceKind::Pause => "w, 0",
            FenceKind::RwRw => "rw, rw",
            FenceKind::RRw => "r, rw",
            FenceKind::RwW => "rw, w",
            FenceKind::Tso => ".tso",
            FenceKind::Other | FenceKind::NotFence => return None,
        })
    }

    /// The label for reports and counters.
    pub fn name(self) -> &'static str {
        match self {
            FenceKind::Pause => "pause",
            FenceKind::RwRw => "fence rw,rw",
            FenceKind::RRw => "fence r,rw",
            FenceKind::RwW => "fence rw,w",
            FenceKind::Tso => "fence.tso",
            FenceKind::Other => "other-fence-encoding",
            FenceKind::NotFence => "not-fence",
        }
    }
}

/// Split a word into its FENCE fields, or `None` when the opcode rules it out immediately.
pub fn fields(word: u32) -> Option<FenceFields> {
    if word & 0x7f != 0x0f {
        return None;
    }
    Some(FenceFields {
        fm: ((word >> 28) & 0xf) as u8,
        pred: ((word >> 24) & 0xf) as u8,
        succ: ((word >> 20) & 0xf) as u8,
        reserved: ((word >> 12) & 0xff) as u16,
    })
}

/// Classify an instruction word from its encoding alone.
///
/// The guards come before the operand decoding, and each rejects a different real instruction that shares opcode
/// `0x0F`: a non-zero `funct3` is `fence.i` or another MISC-MEM use, a non-zero `rs1` or `rd` makes the word not a
/// FENCE at all. Answering `Other` instead of guessing keeps an unexpected encoding visible in the report rather
/// than folded into a neighbouring bucket.
pub fn decode_fence(word: u32) -> FenceKind {
    let Some(f) = fields(word) else {
        return FenceKind::NotFence;
    };
    // A FENCE leaves bits 19:12 clear and rd = x0. The 19:12 field covers both funct3 (so funct3 = 001, which is
    // fence.i, is excluded here) and rs1, which is why one test handles two otherwise-distinct mistakes.
    if f.reserved != 0 || (word >> 7) & 0x1f != 0 {
        return FenceKind::Other;
    }
    match (f.fm, f.pred, f.succ) {
        (0, 0b0001, 0b0000) => FenceKind::Pause,
        (0, 0b0011, 0b0011) => FenceKind::RwRw,
        (0, 0b0010, 0b0011) => FenceKind::RRw,
        (0, 0b0011, 0b0001) => FenceKind::RwW,
        // FENCE.TSO fixes both operand sets to RW; other combinations with fm = 8 are reserved by the specification
        // and must not be counted as TSO fences, because a reserved encoding is not a guarantee of anything.
        (8, 0b0011, 0b0011) => FenceKind::Tso,
        _ => FenceKind::Other,
    }
}

/// The encodings the repository's encoding document publishes, checked against the field layout itself.
///
/// Written as (word, kind) pairs so a reader can confirm each one by hand: `0x0330000f` is `fm=0, pred=0011,
/// succ=0011` and so on. A drift here means the document and the engine disagree about the instruction set, which
/// is more urgent than any count taken from a binary.
pub const KNOWN_ENCODINGS: &[(u32, FenceKind)] = &[
    (0x0330_000f, FenceKind::RwRw),
    (0x0230_000f, FenceKind::RRw),
    (0x0310_000f, FenceKind::RwW),
    (0x8330_000f, FenceKind::Tso),
    (0x0100_000f, FenceKind::Pause),
];

/// Does the tool's printed text agree with what the encoding says?
///
/// Whitespace is removed before comparing because the two disassemblers differ in layout, not meaning: LLVM writes
/// `fence <tab> rw, rw` and GNU writes `fence <tab> rw,rw`. `pause` is accepted for the empty-successor encoding
/// because that is the correct reading, and `fence w, 0` is accepted as the same instruction under LLVM's spelling.
/// Treating the two spellings as a failure would make the gate depend on which binary ran.
pub fn printed_agrees(printed: &str, kind: FenceKind) -> bool {
    let p: String = printed.chars().filter(|c| !c.is_whitespace()).collect();
    match kind {
        FenceKind::Pause => p == "pause" || p == "fencew,0",
        FenceKind::RwRw => p == "fencerw,rw",
        FenceKind::RRw => p == "fencer,rw",
        FenceKind::RwW => p == "fencerw,w",
        FenceKind::Tso => p == "fence.tso",
        // Unpinned encodings have no expected spelling, so there is nothing to disagree about.
        FenceKind::Other | FenceKind::NotFence => true,
    }
}

/// A disassembler this engine can drive.
#[derive(Clone, Debug)]
pub struct Tool {
    /// The name as it will appear in messages.
    pub program: String,
    pub path: PathBuf,
    /// The first line of `--version`, recorded so a census names the toolchain that produced it. The ambient
    /// `rustc --version` can name a toolchain that never touched the artefact, which is why the tool is asked
    /// directly instead of being assumed.
    pub version: String,
    /// The dependency statement this tool implies. For a real binary the census is not hermetic; for text handed to
    /// the engine it is still not hermetic, because something else had to produce it. Keeping both wordings honest
    /// stops a recorded-input run from being mistaken for a self-contained measurement.
    pub dependency: String,
}

impl Tool {
    /// Available disassemblers in preference order.
    ///
    /// `llvm-objdump` first, because that is what the recorded artefact was generated with and it understands the
    /// RISC-V extensions this target uses. GNU `objdump` is accepted so the gate still runs where LLVM is not
    /// installed, which is exactly why the mnemonic difference is normalised above instead of being an error.
    /// `FIBMALLOC_OBJDUMP` overrides both, for a tool that lives somewhere unusual.
    pub fn find() -> Result<Tool, String> {
        if let Some(v) = std::env::var_os("FIBMALLOC_OBJDUMP") {
            return Self::from_override(Some(&v));
        }
        Self::discover(None)
    }

    /// The override path, split out so it can be tested without mutating the process environment. Reading an
    /// environment variable inside a test would race the other tests in the same binary, and a flaky gate is worse
    /// than no gate.
    ///
    /// A bare name is resolved through `PATH` and a path is used directly, so both
    /// `FIBMALLOC_OBJDUMP=objdump` and `FIBMALLOC_OBJDUMP=/opt/riscv/bin/riscv64-objdump` work. Requiring an
    /// absolute path would reject the more common way of naming a tool and push users toward quoting a prefix that
    /// changes between machines.
    pub fn from_override(value: Option<&std::ffi::OsStr>) -> Result<Tool, String> {
        let Some(v) = value else {
            return Self::discover(None);
        };
        let named = PathBuf::from(v);
        let path = if named.components().count() <= 1 {
            // A bare program name: resolve it the way a shell would, so the error can distinguish "not installed"
            // from "installed somewhere else".
            match which(&named.to_string_lossy()) {
                Some(p) => p,
                None => {
                    return Err(format!(
                        "FIBMALLOC_OBJDUMP names {v:?}, which is neither a file nor a program on PATH"
                    ));
                }
            }
        } else if named.is_file() {
            named
        } else {
            return Err(format!("FIBMALLOC_OBJDUMP names {}, which is not a file", named.display()));
        };
        let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        probe(name, path)
    }

    /// Search for a usable tool, optionally starting from a preferred name.
    fn discover(preferred: Option<&str>) -> Result<Tool, String> {
        let mut errs = Vec::new();
        let order: Vec<&str> = match preferred {
            Some(p) => vec![p, "llvm-objdump", "objdump"],
            None => vec!["llvm-objdump", "objdump"],
        };
        for name in order {
            match which(name) {
                Some(path) => match probe(name.to_string(), path) {
                    Ok(t) => return Ok(t),
                    Err(e) => errs.push(e),
                },
                None => errs.push(format!("{name}: not found on PATH")),
            }
        }
        Err(format!(
            "no usable disassembler found. This gate depends on external binary tooling and is not hermetic: it \
             cannot be replaced by parsing bytes in Rust, because instruction semantics require a real disassembler. \
             Install llvm-objdump or objdump, or point FIBMALLOC_OBJDUMP at one. Diagnostics: {}",
            errs.join("; ")
        ))
    }

    /// Disassemble an archive in one invocation and return its stdout.
    ///
    /// `--section` is deliberately unused. Against a multi-member archive on this LLVM build it matches nothing,
    /// because section names are per member while the option is applied per input file; the retired generator
    /// worked around that by extracting members to disk first. Reading the whole archive in one call keeps member
    /// names and instruction addresses in the same output stream, so attribution cannot drift between calls.
    pub fn disassemble(&self, rlib: &Path) -> Result<String, String> {
        let out = Command::new(&self.path)
            .arg("-d")
            .arg(rlib)
            .output()
            .map_err(|e| format!("cannot run {}: {e}", self.path.display()))?;
        if !out.status.success() {
            return Err(format!(
                "{} exited with {} on {}; stderr: {}",
                self.program,
                out.status,
                rlib.display(),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        // A warning means the tool only partly understood its input, so the numbers would describe a partial read.
        let err = String::from_utf8_lossy(&out.stderr);
        if !err.trim().is_empty() {
            return Err(format!(
                "{} wrote to stderr while disassembling {} although it exited {}, so the output describes a file \
                 the tool did not fully accept: {}",
                self.program,
                rlib.display(),
                out.status,
                err.trim()
            ));
        }
        let text =
            String::from_utf8(out.stdout).map_err(|e| format!("{} emitted non-UTF-8 output: {e}", self.program))?;
        if text.lines().count() < 100 {
            return Err(format!(
                "{} produced only {} lines for {}, which is far too few to be a disassembly of a release rlib",
                self.program,
                text.lines().count(),
                rlib.display()
            ));
        }
        Ok(text)
    }
}

/// Resolve a program on `PATH` without running a shell.
fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(name)).find(|c| c.is_file())
}

/// Ask a candidate for its version and confirm it can target RISC-V.
///
/// The capability check exists because a tool that cannot decode this target prints no instruction lines at all,
/// which would arrive later as an empty fence census rather than as the clear error it is now. The two tools report
/// their targets differently and both forms are accepted: GNU objdump has a `--info` listing, while `llvm-objdump`
/// rejects that option outright and lists its build's targets under `--version`. Probing only one of the two makes
/// the gate depend on which of two standard tools happens to be installed.
fn probe(program: String, path: PathBuf) -> Result<Tool, String> {
    let out = Command::new(&path)
        .arg("--version")
        .output()
        .map_err(|e| format!("cannot run {}: {e}", path.display()))?;
    if !out.status.success() {
        return Err(format!("{} --version exited {}", program, out.status));
    }
    let version = String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or("").trim().to_string();
    let version_all = String::from_utf8_lossy(&out.stdout).into_owned();
    // `--info` may be unsupported, which is not a failure; the text is only a second place to look.
    let info = Command::new(&path)
        .arg("--info")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    if !version_all.to_lowercase().contains("riscv") && !info.to_lowercase().contains("riscv") {
        return Err(format!(
            "{program} mentions no riscv target in --version or --info, so it cannot read this binary"
        ));
    }
    Ok(Tool {
        program,
        path,
        version,
        dependency: "output came from this external binary, so the gate is not hermetic".to_string(),
    })
}

/// Classify and parse one line of objdump output.
///
/// Order matters. A member banner and a label line both begin with text that can look like an address, so the two
/// distinctive suffixes are checked before the instruction grammar is tried.
pub fn line(input: &str) -> Line<'_> {
    if let Ok((_, v)) = parse_member(input) {
        return v;
    }
    if let Ok((_, v)) = parse_section(input) {
        return v;
    }
    if let Ok((_, (addr, symbol))) = parse_label(input) {
        return Line::Label { addr, symbol };
    }
    if let Ok((_, (addr, word, text))) = parse_instr(input) {
        return Line::Instr { addr, word, text };
    }
    Line::Other(input)
}

/// `anything(member):<ws>file format <name>` or, for GNU binutils, `<member>:<ws>file format <name>`
///
/// The two tools do not announce archive members the same way. `llvm-objdump` writes
/// `path/to/lib.rlib(member.o):<tab>file format ...` while GNU `objdump` writes `member.o:<spaces>file format ...`
/// under a leading `In archive <path>:` line. Accepting only the parenthesised form attributes every GNU fence to an
/// empty member name, which silently merges two objects' worth of counts into one.
fn parse_member(i: &str) -> IResult<&str, Line<'_>> {
    let (i, member) = if let Ok((at_paren, _)) = take_until::<&str, &str, nom::error::Error<&str>>("(")(i) {
        // The path precedes the parenthesised member name, so it is skipped rather than captured: it is the
        // argument the caller passed and carries no per-member information. `take_until` leaves the input sitting on
        // the delimiter, so the parenthesis has to be consumed explicitly before the name can be read.
        let (i, _) = tag("(")(at_paren)?;
        let (i, m) = member_name(i)?;
        let (i, _) = tag(")")(i)?;
        (i, m)
    } else {
        // A bare banner must not swallow an instruction line, so a name may contain no whitespace: `lib.rmeta:` and
        // `some.cgu.o:` are names, `   2: 0310000f` is not, because the address column is indented. The trailing
        // `file format` test below is what rules out a label line, which also has no whitespace before its colon.
        member_name(i)?
    };
    let (i, _) = tag(":")(i)?;
    let (i, _) = multispace0(i)?;
    let (i, _) = tag("file format")(i)?;
    let (i, _) = multispace1(i)?;
    let (i, format) = rest(i)?;
    Ok((i, Line::Member { member, format: format.trim() }))
}

/// A member name carries no `)`, no `:`, and no whitespace, since all three are structural in a banner.
fn member_name(i: &str) -> IResult<&str, &str> {
    take_while1(|c: char| c != ')' && c != ':' && !c.is_whitespace())(i)
}

/// `Disassembly of section <name>:`
fn parse_section(i: &str) -> IResult<&str, Line<'_>> {
    let (i, _) = tag("Disassembly of section ")(i)?;
    // `take_until1` rather than `take_until`, so an empty section name is refused instead of becoming a banner that
    // attributes everything after it to the empty string.
    let (i, name) = take_until1(":")(i)?;
    let (i, _) = tag(":")(i)?;
    Ok((i, Line::Section { name }))
}

/// `<hex><ws><<symbol>>:`
fn parse_label(i: &str) -> IResult<&str, (u64, &str)> {
    let (i, _) = multispace0(i)?;
    let (i, addr) = hex_to_u64(i)?;
    let (i, _) = multispace1(i)?;
    let (i, _) = tag("<")(i)?;
    let (i, sym) = take_until1(">")(i)?;
    let (i, _) = tag(">:")(i)?;
    Ok((i, (addr, sym)))
}

/// `<addr>:<ws><word><ws><text>`
fn parse_instr(i: &str) -> IResult<&str, (u64, u32, &str)> {
    let (i, _) = multispace0(i)?;
    let (i, addr) = hex_to_u64(i)?;
    let (i, _) = tag(":")(i)?;
    let (i, _) = multispace1(i)?;
    let (i, word) = hex_to_u32(i)?;
    let (i, _) = multispace1(i)?;
    let (i, text) = rest(i)?;
    Ok((i, (addr, word, text.trim())))
}

fn hex_to_u64(i: &str) -> IResult<&str, u64> {
    let (r, s) = hex_digit1(i)?;
    let v = u64::from_str_radix(s, 16)
        .map_err(|_| nom::Err::Error(nom::error::Error::new(i, nom::error::ErrorKind::MapRes)))?;
    Ok((r, v))
}

/// The encoding field is 8 hex digits for a 32-bit instruction and 4 for a compressed one. Anything else is a
/// formatting surprise and must not be accepted by truncating it.
fn hex_to_u32(i: &str) -> IResult<&str, u32> {
    let (r, s) = hex_digit1(i)?;
    if s.len() != 4 && s.len() != 8 {
        return Err(nom::Err::Error(nom::error::Error::new(i, nom::error::ErrorKind::LengthValue)));
    }
    let v = u32::from_str_radix(s, 16)
        .map_err(|_| nom::Err::Error(nom::error::Error::new(i, nom::error::ErrorKind::MapRes)))?;
    Ok((r, v))
}

/// A fence census, with the denominators that make the numbers auditable.
#[derive(Clone, Debug, Default)]
pub struct Dis {
    /// Every FENCE-opcode instruction found, in output order.
    pub fences: Vec<Fence>,
    /// Counts by decoded kind.
    pub by_kind: BTreeMap<&'static str, usize>,
    /// Counts by printed form, so the two views can be compared rather than conflated. The whole operand text is
    /// kept, because `fence rw, w` and `fence w, 0` share a mnemonic and the distinction between them is the point.
    pub by_printed: BTreeMap<String, usize>,
    /// How many lines matched each grammar rule. This is the coverage figure for the parser itself: a census that
    /// read 9,700 lines and classified 200 of them has a grammar problem even when every count looks plausible.
    pub by_line_kind: BTreeMap<&'static str, usize>,
    /// Counts of FENCE-opcode words per ELF section name. The attribution an inline-resistant census needs.
    pub by_section: BTreeMap<String, usize>,
    pub members: Vec<String>,
    pub sections: usize,
    /// Lines in the input text. Compared against `by_line_kind`, so a census states that it read everything rather
    /// than only that it found something.
    pub source_lines: usize,
    /// Every section name the tool announced, whether or not it holds a fence. Needed because the claim "each of
    /// these functions holds exactly one fence" must stay checkable when one of them holds none: a lookup limited
    /// to fence-bearing sections would report an absent function as merely zero-count.
    pub all_sections: Vec<String>,
    pub labels: usize,
    pub instructions: usize,
    /// Lines that matched no rule. Truncated, and expected to be headers and blank lines.
    pub unparsed: Vec<String>,
    pub tool: String,
    /// Where the tool was found, so a verdict names the binary rather than only its program name.
    pub tool_path: String,
    pub tool_version: String,
    /// How the input came to exist, worded so a census over supplied text cannot read as a hermetic measurement.
    pub dependency: String,
    pub source: String,
}

impl Dis {
    /// Ordering operations: every FENCE-class instruction except the `pause` hint.
    pub fn ordering(&self) -> impl Iterator<Item = &Fence> {
        self.fences.iter().filter(|f| f.decoded.is_ordering())
    }

    pub fn count_kind(&self, k: FenceKind) -> usize {
        self.fences.iter().filter(|f| f.decoded == k).count()
    }

    /// Fences of one kind inside one section, matched by exact name.
    pub fn in_section(&self, section: &str, k: FenceKind) -> Vec<&Fence> {
        self.fences.iter().filter(|f| f.section == section && f.decoded == k).collect()
    }

    /// Sections whose announced name contains a fragment. The mangled prefix carries a hash that changes between
    /// builds, so matching a fragment rather than a whole name keeps the claim about the function rather than about
    /// one particular compilation.
    pub fn sections_matching(&self, fragment: &str) -> Vec<&str> {
        let mut v: Vec<&str> =
            self.all_sections.iter().filter(|s| s.contains(fragment)).map(String::as_str).collect();
        v.sort_unstable();
        v
    }

    /// Fences of any kind inside one exact section name, zero when it holds none.
    pub fn section_fence_count(&self, section: &str) -> usize {
        self.by_section.get(section).copied().unwrap_or(0)
    }

    /// Fences whose printed text contradicts their encoding.
    pub fn disagreements(&self) -> Vec<&Fence> {
        self.fences.iter().filter(|f| !printed_agrees(&f.printed, f.decoded)).collect()
    }

    /// The `pause` words this tool chose to print as a `fence`.
    ///
    /// Non-empty is the expected state for `llvm-objdump`, and it is the measured reason a mnemonic-based census is
    /// wrong. Recorded rather than assumed from the tool's name, because a future LLVM release could change the
    /// spelling without changing anything about this repository.
    pub fn pause_printed_as_fence(&self) -> Vec<&Fence> {
        self.fences
            .iter()
            .filter(|f| f.decoded == FenceKind::Pause && f.mnemonic().starts_with("fence"))
            .collect()
    }

    /// Lines whose printed mnemonic is `fence`, counting the pause words in. This is what a naive
    /// `grep -c fence`-style census reports, and the gap between it and `ordering().count()` is the size of the
    /// error that approach makes.
    pub fn printed_fence_total(&self) -> usize {
        self.fences.iter().filter(|f| f.mnemonic().starts_with("fence")).count()
    }

    /// True when the census could not have proved anything.
    pub fn is_vacuous(&self) -> bool {
        self.members.is_empty() || self.instructions == 0 || self.fences.is_empty()
    }

    /// Accounting identity: the kind buckets must sum to the population they partition. A census whose rows do not
    /// add up means something was dropped while building it, which is the failure mode that makes a green gate
    /// meaningless.
    pub fn accounting_gaps(&self) -> Vec<String> {
        let mut out = Vec::new();
        let sum: usize = self.by_kind.values().sum();
        if sum != self.fences.len() {
            out.push(format!("by_kind sums to {sum} but {} fences were recorded", self.fences.len()));
        }
        let sec: usize = self.by_section.values().sum();
        if sec != self.fences.len() {
            out.push(format!("by_section sums to {sec} but {} fences were recorded", self.fences.len()));
        }
        // The decoded kinds are exhaustive and disjoint, so the buckets must add up to the population exactly.
        let kinds: usize = [
            FenceKind::Pause,
            FenceKind::RwRw,
            FenceKind::RRw,
            FenceKind::RwW,
            FenceKind::Tso,
            FenceKind::Other,
        ]
        .iter()
        .map(|k| self.count_kind(*k))
        .sum();
        if kinds != self.fences.len() {
            out.push(format!("the decoded kind buckets sum to {kinds} but {} fences were recorded", self.fences.len()));
        }
        // Ordering plus pause is the whole population, since is_ordering is defined as "not pause".
        let ord = self.ordering().count();
        if ord + self.count_kind(FenceKind::Pause) != self.fences.len() {
            out.push(format!(
                "ordering ({ord}) plus pause ({}) does not account for all {} fences",
                self.count_kind(FenceKind::Pause),
                self.fences.len()
            ));
        }
        // A fence recorded before any section banner has no attribution, so any per-function claim about it is a
        // guess dressed as a measurement.
        let nosec = self.fences.iter().filter(|f| f.section.is_empty()).count();
        if nosec != 0 {
            out.push(format!("{nosec} fence(s) were recorded before any section banner, so they have no attribution"));
        }
        out
    }

    /// The census plus its denominators and its dependency, so a printed verdict is auditable on its own.
    ///
    /// Every placeholder is named. Mixing implicit `{}` with named arguments makes the positional counters consume
    /// the named values in argument order, which prints a member count where a program name belongs and turns the
    /// audit line into noise.
    pub fn describe(&self) -> String {
        let mut o = format!(
            "external dependency: {tool} at {path}, version {ver}; {dep}\n\
             parsed: {members} member(s), {sections} section banner(s), {labels} label(s), {ins} instruction line(s) \
             from {src}\n\
             line shapes matched: {shapes} over {sl} input line(s)\n\
             FENCE-opcode words: {n} (of which {ord} order and {pause} are pause; {other} of the ordering set have \
             no pinned name here)\n",
            tool = self.tool,
            path = self.tool_path,
            dep = self.dependency,
            members = self.members.len(),
            sections = self.sections,
            labels = self.labels,
            ins = self.instructions,
            shapes = self
                .by_line_kind
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(", "),
            sl = self.source_lines,
            src = self.source,
            ver = self.tool_version,
            n = self.fences.len(),
            ord = self.ordering().count(),
            pause = self.count_kind(FenceKind::Pause),
            other = self.count_kind(FenceKind::Other),
        );
        // The buckets are disjoint and exhaustive, so n = ord + pause, and `other` is a subset of `ord` rather than a
        // third group: an unpinned FENCE encoding still orders something.
        for (k, v) in &self.by_kind {
            o.push_str(&format!("  decoded by {k:<20} = {v}\n"));
        }
        for (k, v) in &self.by_printed {
            o.push_str(&format!("  printed as {k:<20} = {v}\n"));
        }
        o.push_str(&format!(
            "  printed-fence total (what a mnemonic census would report) = {}\n",
            self.printed_fence_total()
        ));
        o.push_str(&format!("  pause words printed as fence = {}\n", self.pause_printed_as_fence().len()));
        o.push_str(&format!("  printed-vs-decoded disagreements = {}\n", self.disagreements().len()));
        for f in self.disagreements().iter().take(3) {
            o.push_str(&format!("    word {:#010x} printed {:?}", f.word, f.printed));
            if let Some(c) = f.decoded.canonical() {
                o.push_str(&format!(" but decoded {}", c));
            }
            o.push('\n');
        }
        let gaps = self.accounting_gaps();
        if !gaps.is_empty() {
            o.push_str(&format!("  ACCOUNTING GAPS = {}\n", gaps.len()));
            for g in &gaps {
                o.push_str(&format!("    {g}\n"));
            }
        }
        if !self.unparsed.is_empty() {
            o.push_str(&format!("  lines matched by no rule = {} (first: {:?})\n", self.unparsed.len(), self.unparsed[0]));
        }
        o
    }
}

impl fmt::Display for Dis {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.describe())
    }
}

/// Turn objdump text into a census.
///
/// Exposed separately from `scan` so a caller can feed recorded output through the same parser the live tool drives.
/// That distinction matters here: the engine reads a tool's output, so its own correctness has to be testable
/// without depending on a particular binary being installed.
pub fn analyse(text: &str, tool: &Tool, source: &Path) -> Result<Dis, String> {
    let mut d = Dis {
        tool: tool.program.clone(),
        tool_path: tool.path.display().to_string(),
        tool_version: tool.version.clone(),
        dependency: tool.dependency.clone(),
        source: source.display().to_string(),
        ..Default::default()
    };
    let mut member = String::new();
    let mut section = String::new();
    let mut label = String::new();
    // Section names repeat only across members, so a set keeps the announced list faithful without double-counting
    // a name that legitimately appears in two objects.
    let mut seen_sections: HashSet<String> = HashSet::new();
    // Counted once up front: the loop below classifies as it goes, and comparing the two totals afterwards is what
    // proves no line vanished between being read and being tallied.
    let source_lines = text.lines().count();
    for raw in text.lines() {
        let parsed = line(raw);
        *d.by_line_kind.entry(parsed.kind()).or_insert(0) += 1;
        match parsed {
            Line::Member { member: m, .. } => {
                member = m.to_string();
                if !d.members.contains(&member) {
                    d.members.push(member.clone());
                }
                // Sections and labels are per member, so both must reset: carrying a name across a member boundary
                // would attribute a fence to a function in a different object file.
                section.clear();
                label.clear();
            }
            Line::Section { name } => {
                section = name.to_string();
                d.sections += 1;
                if seen_sections.insert(name.to_string()) {
                    d.all_sections.push(name.to_string());
                }
            }
            Line::Label { symbol, .. } => {
                label = symbol.to_string();
                d.labels += 1;
            }
            Line::Instr { addr, word, text: t } => {
                d.instructions += 1;
                let decoded = decode_fence(word);
                if decoded == FenceKind::NotFence {
                    continue;
                }
                *d.by_kind.entry(decoded.name()).or_insert(0) += 1;
                // The whole printed form is keyed, not just the mnemonic, because `fence rw, w` and `fence w, 0` are
                // different instructions that a mnemonic-only tally would merge into one row.
                let printed_form = t.trim().to_string();
                *d.by_printed.entry(printed_form).or_insert(0) += 1;
                if !section.is_empty() {
                    *d.by_section.entry(section.clone()).or_insert(0) += 1;
                }
                d.fences.push(Fence {
                    member: member.clone(),
                    section: section.clone(),
                    label: label.clone(),
                    addr,
                    word,
                    printed: t.to_string(),
                    fields: fields(word).unwrap_or(FenceFields { fm: 0, pred: 0, succ: 0, reserved: 0 }),
                    decoded,
                });
            }
            Line::Other(s) => {
                let t = s.trim();
                // Empty separators between members are normal, as is GNU's `In archive <path>:` prelude, which names
                // the file rather than a member. Anything else with text that matched no rule is a gap in the
                // grammar, and a grammar gap that drops an instruction line silently shrinks the census.
                if !t.is_empty() && !t.starts_with("In archive ") {
                    d.unparsed.push(t.to_string());
                }
            }
        }
    }
    // Bounded, because the list is for diagnosis and the whole file would be tens of thousands of header lines.
    d.unparsed.truncate(40);
    d.source_lines = source_lines;
    let classified: usize = d.by_line_kind.values().sum();
    if classified != source_lines {
        return Err(format!(
            "only {classified} of {source_lines} lines reached the tally, so the census describes part of the output \
             and every count in it is short by an unknown amount"
        ));
    }
    if d.members.is_empty() {
        return Err(format!(
            "no member banner appeared in {} lines of output, so no instruction could be attributed to an object",
            text.lines().count()
        ));
    }
    if d.instructions == 0 {
        return Err(format!(
            "{} produced {} lines but not one parsed instruction, so the grammar does not match this tool's output \
             shape; the first lines were {:?}",
            tool.program,
            text.lines().count(),
            text.lines().take(4).collect::<Vec<_>>()
        ));
    }
    Ok(d)
}

/// The artefact to read, resolved by the same rules the topology gate uses so both describe one build.
pub fn rlib(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(p) = explicit {
        let abs = if p.is_absolute() { p.to_path_buf() } else { workspace_root()?.join(p) };
        if !abs.is_file() {
            return Err(format!("no archive at {} (named explicitly, so no fallback was tried)", abs.display()));
        }
        return Ok(abs);
    }
    let root = workspace_root()?;
    let tdir = target_dir(&root);
    let mut tried = Vec::new();
    for dir in ["release", "debug"] {
        let p = tdir.join(dir).join("libfibmalloc_core.rlib");
        if p.is_file() {
            return Ok(p);
        }
        tried.push(p);
    }
    Err(format!(
        "no rlib found. Build one first, e.g. `mitts build -v --release`. Looked in: {}",
        tried.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
    ))
}

fn workspace_root() -> Result<PathBuf, String> {
    if let Some(v) = std::env::var_os("FIBMALLOC_REPO") {
        let p = PathBuf::from(v);
        if p.join("Cargo.toml").is_file() && p.join("fibmalloc-core").is_dir() {
            return Ok(p);
        }
    }
    let mut d = std::env::current_dir().map_err(|e| format!("cannot read the working directory: {e}"))?;
    loop {
        if d.join("Cargo.toml").is_file() && d.join("fibmalloc-core").is_dir() {
            return Ok(d);
        }
        if !d.pop() {
            return Err("no workspace root found above the working directory; set FIBMALLOC_REPO".into());
        }
    }
}

fn target_dir(root: &Path) -> PathBuf {
    if let Some(v) = std::env::var_os("CARGO_TARGET_DIR") {
        let p = PathBuf::from(v);
        return if p.is_absolute() { p } else { root.join(p) };
    }
    root.join("target")
}

/// Find a tool, find the artefact, run it, parse it, count it.
pub fn scan(explicit_rlib: Option<&Path>) -> Result<Dis, String> {
    let tool = Tool::find()?;
    let path = rlib(explicit_rlib)?;
    let text = tool.disassemble(&path)?;
    analyse(&text, &tool, &path)
}

/// The same, over recorded output text instead of a live tool. Kept for tests that must not require a binary.
pub fn scan_recorded(text: &str, explicit_rlib: Option<&Path>) -> Result<Dis, String> {
    let tool = Tool {
        program: "<no binary invoked>".into(),
        path: PathBuf::from("<input supplied as text>"),
        version: "not applicable".into(),
        dependency: "input was supplied as text; it is objdump output either way, so the gate is not hermetic"
            .into(),
    };
    let src = explicit_rlib.unwrap_or(Path::new("<memory>"));
    analyse(text, &tool, src)
}
