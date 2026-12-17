//! Topology footprint engine: reads the object files inside an rlib and reports how many copies of each static
//! read-only table the compiler emitted, and how large each copy is.
//!
//! # Why this needs object files
//!
//! `TOPOLOGY`, `LAYOUTS`, `RANKS` and `YIELDS` are `static` rather than `const` deliberately. A `const` item is
//! inlined at every use site, and `FibShape` alone is 10,300 bytes, so the wrong choice multiplies read-only data
//! and pollutes cache. No unit test can observe the difference, because within one translation unit the compiler is
//! free to merge either way. The emitted object is the real evidence, so this module reads it directly instead of
//! asserting a proxy.
//!
//! # Why it is written in Rust rather than by calling a tool
//!
//! The retired shell gate shelled out to `ar x`, then to `llvm-objdump --section-headers`, then took field 3 of the
//! matching line. That couples the gate to whatever binutils is on `PATH` and makes a column change a silent pass:
//! field 3 of a reformatted table is a different number, not an error. It also extracted members to disk before
//! reading them. This module parses the archive framing and the ELF section header table in place, so the numbers
//! come from the file structure and no external binary is needed. Unlike the disassembly gate, this one is
//! hermetic.
//!
//! # Scope of the format support
//!
//! GNU-flavour `!<arch>` archives, and 64-bit little-endian ELF objects, which is all this crate emits on this
//! target. Anything outside that subset is an error naming the bytes found, never an empty result: an object
//! silently skipped yields zero sections, which is how a footprint gate starts passing for the wrong reason.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

/// One table whose emission this gate pins.
///
/// Expectations are supplied by the caller rather than baked in here, so a gate can derive them from the structures
/// themselves with `size_of` and still hold a second, independent number. Deriving from the type catches a table
/// that stops matching its structure. The independent number catches a structure that changed size without anyone
/// deciding the change was intentional, which for `LAYOUTS` silently corrupts the deferred ELF inspector: it walks
/// `__fib_layouts` at a fixed stride, so a changed `FibLayout` moves every offset it reads.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Expect {
    /// The identifier as it appears at the end of the mangled section name.
    pub name: &'static str,
    /// Bytes the single emitted copy must occupy.
    pub size: u64,
    /// Where that number came from, printed in every report so a verdict names its own evidence.
    pub basis: &'static str,
}

/// What was found for one table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Table {
    pub name: String,
    /// Matching sections, one per emitted copy, each tagged with the object it came from.
    pub copies: Vec<Found>,
}

/// One matching section, with its origin. Needed because "emitted once" is a claim about objects, not about names:
/// two copies in one object and one copy in each of two objects are different defects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub section: String,
    pub size: u64,
    pub object: String,
}

impl Table {
    pub fn copies(&self) -> usize {
        self.copies.len()
    }

    /// Distinct objects holding a copy. A single table duplicated across codegen units is the per-use-site inlining
    /// the `static` choice was meant to avoid.
    pub fn objects(&self) -> usize {
        let mut v: Vec<&str> = self.copies.iter().map(|f| f.object.as_str()).collect();
        v.sort_unstable();
        v.dedup();
        v.len()
    }

    pub fn size(&self) -> Option<u64> {
        self.copies.first().map(|f| f.size)
    }

    /// True when sizes disagree between copies, which means the copies are not the same table.
    pub fn sizes_differ(&self) -> bool {
        match self.size() {
            Some(s) => self.copies.iter().any(|f| f.size != s),
            None => false,
        }
    }

    /// Emitted exactly once at the expected size.
    pub fn matches(&self, expect: u64) -> bool {
        self.copies.len() == 1 && self.copies[0].size == expect
    }
}

/// One archive member: its name and bytes.
#[derive(Clone, Debug)]
pub struct Member {
    pub name: String,
    pub data: Vec<u8>,
}

/// One ELF section header, reduced to what this gate needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub name: String,
    pub size: u64,
    pub offset: u64,
    pub kind: u32,
}

/// The ELF magic, so a non-ELF member is rejected rather than misread.
const ELF_MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];

/// The archive framing Rust's toolchain emits on this platform.
const ARCH_MAGIC: &[u8] = b"!<arch>\n";

/// Locate the workspace root, so the gate can name the artefact it judged instead of guessing a path.
///
/// `FIBMALLOC_REPO` wins when it points at a real workspace. Otherwise the walk goes upward from the working
/// directory looking for a manifest beside a `fibmalloc-core` directory, which is the shape of this repository. A
/// gate that silently read another tree's rlib would issue a verdict about files nobody intended to check.
pub fn workspace_root() -> Result<PathBuf, String> {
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
            return Err(
                "no workspace root found: no Cargo.toml beside a fibmalloc-core directory above the working \
                 directory. Set FIBMALLOC_REPO to name the tree to check."
                    .into(),
            );
        }
    }
}

/// Where the target directory lives, honouring `CARGO_TARGET_DIR` because a build placed elsewhere is common in
/// CI and the retired script honoured the same variable.
pub fn target_dir(root: &Path) -> PathBuf {
    if let Some(v) = std::env::var_os("CARGO_TARGET_DIR") {
        let p = PathBuf::from(v);
        return if p.is_absolute() { p } else { root.join(p) };
    }
    root.join("target")
}

/// Choose the rlib to read.
///
/// An explicit path always wins, and a missing explicit path is an error rather than a fallback: if a caller names
/// an artefact and it is absent, silently scanning a different one would report on the wrong build. With no
/// explicit path, release is preferred because that is the configuration in which inlining decisions differ, and
/// debug is accepted so a developer who has not built release gets a real answer instead of a missing-file error.
/// The chosen path is recorded in the report, so a verdict states which artefact it describes.
pub fn default_rlib(explicit: Option<&Path>) -> Result<PathBuf, String> {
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
        tried
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

/// Parse a `!<arch>` archive into members, in file order.
///
/// The GNU layout Rust emits is: the 8-byte magic, then a 60-byte header per member giving name (16), mtime (12),
/// uid (6), gid (6), mode (8), size (10) in decimal, the two-byte backtick-newline terminator, then the payload
/// padded to an even offset. Three special members appear in a real rlib and each needs different handling:
///
/// * `/` is the symbol index. Its "name" is a count of entries, not a file, and its payload is not an object.
/// * `//` is the string table holding long names. A member whose name field reads `/<decimal>` is a byte offset
///   into that table, which is exactly how the codegen object names this gate needs are stored, since they are far
///   longer than 16 characters. A parser that ignored this would see no object files at all, and a footprint gate
///   that found nothing and reported success is the failure mode this whole rewrite exists to prevent.
/// * `lib.rmeta` and `lib.rmeta-link` are metadata, not objects, and are skipped by extension.
pub fn parse_archive(bytes: &[u8]) -> Result<Vec<Member>, String> {
    if bytes.len() < ARCH_MAGIC.len() {
        return Err(format!(
            "file is {} bytes, too short to hold the {}-byte archive magic",
            bytes.len(),
            ARCH_MAGIC.len()
        ));
    }
    if &bytes[..ARCH_MAGIC.len()] != ARCH_MAGIC {
        return Err(format!(
            "not an ar archive: starts with {:?} instead of {:?}",
            &bytes[..ARCH_MAGIC.len()],
            ARCH_MAGIC
        ));
    }
    // The string table must be read before members are named, since a name field can point into it.
    let mut strings: Vec<u8> = Vec::new();
    let mut pos = ARCH_MAGIC.len();
    while pos + 60 <= bytes.len() {
        let (raw, size, data) = match member_header(bytes, pos) {
            Ok(v) => v,
            // A corrupt or truncated tail stops the walk. The caller decides whether what was found is enough.
            Err(_) => break,
        };
        if raw == "//" {
            let end = (data + size).min(bytes.len());
            strings.extend_from_slice(&bytes[data..end]);
        }
        pos = data + size + (size % 2);
    }

    let mut out: Vec<Member> = Vec::new();
    let mut pos = ARCH_MAGIC.len();
    let mut skipped: Vec<String> = Vec::new();
    while pos + 60 <= bytes.len() {
        let (raw, size, data) = member_header(bytes, pos)?;
        let end = data + size;
        if end > bytes.len() {
            return Err(format!(
                "archive member {raw:?} claims {size} bytes at offset {data} but the file is only {} long",
                bytes.len()
            ));
        }
        let payload = &bytes[data..end];
        // The GNU symbol index member's name field is exactly `/`. A long name whose string-table offset happens to
        // be 0 renders as `/0`, so the two must not be confused: testing for a `/0` *prefix* silently deletes the
        // first long-named member in every real archive, which is how this parser first came to report one object
        // where the archive holds two, and then to report every table as missing.
        if raw == "/" {
            skipped.push("/ (symbol index)".to_string());
        } else if raw == "//" {
            skipped.push("// (long-name table)".to_string());
        } else {
            let name = member_name(&raw, &strings)?;
            out.push(Member { name, data: payload.to_vec() });
        }
        pos = end + (size % 2);
    }
    if out.is_empty() {
        return Err(format!(
            "archive has no file members, only {}; nothing could be checked",
            if skipped.is_empty() {
                "nothing at all".to_string()
            } else {
                skipped.join(", ")
            }
        ));
    }
    Ok(out)
}

/// Read one 60-byte member header, returning the raw name field, the payload size, and the payload offset.
fn member_header(bytes: &[u8], at: usize) -> Result<(String, usize, usize), String> {
    let rec = bytes
        .get(at..at + 60)
        .ok_or_else(|| format!("the member header at offset {at} runs past the end of the archive"))?;
    let field = |s: usize, e: usize| String::from_utf8_lossy(&rec[s..e]).trim_end().to_string();
    let name = field(0, 16);
    let raw_size = field(48, 58);
    let size = raw_size
        .parse::<usize>()
        .map_err(|e| format!("the member at offset {at} has size field {raw_size:?}, which is not a number: {e}"))?;
    if rec[58..60] != *b"`\n" {
        return Err(format!(
            "the member at offset {at} ends its header with {:?} rather than the ar backtick-newline terminator, \
             so the framing here is not the GNU layout this parser reads",
            String::from_utf8_lossy(&rec[58..60])
        ));
    }
    Ok((name, size, at + 60))
}

/// Turn a raw name field into a member name, following the string table when the field is an offset.
///
/// A leading slash with digits after it is a byte offset into the `//` table, and offset 0 is legal and common: it
/// is the very first long name, which in this crate's rlib is the first codegen object.
fn member_name(raw: &str, strings: &[u8]) -> Result<String, String> {
    if let Some(rest) = raw.strip_prefix('/') {
        let off = rest
            .parse::<usize>()
            .map_err(|e| format!("long-name field {raw:?} is not an offset into the string table: {e}"))?;
        let blob = strings.get(off..).ok_or_else(|| {
            format!("long-name offset {off} is past the end of the {}-byte string table", strings.len())
        })?;
        // Entries are newline-terminated; BSD archives append a slash and a timestamp, which is not part of the name.
        let end = blob.iter().position(|&b| b == b'\n' || b == b'/').unwrap_or(blob.len());
        let name = String::from_utf8_lossy(&blob[..end]).to_string();
        if name.is_empty() {
            return Err(format!("long-name offset {off} resolved to an empty name"));
        }
        return Ok(name);
    }
    // A GNU short name carries a trailing slash.
    Ok(raw.trim_end_matches('/').to_string())
}

/// Parse the section header table of a 64-bit little-endian ELF object.
///
/// Field offsets are the ELF64 ones: `e_shoff` at 0x28, `e_shentsize` 0x3a, `e_shnum` 0x3c, `e_shstrndx` 0x3e, and
/// within a header `sh_name` 0x00, `sh_type` 0x04, `sh_offset` 0x18, `sh_size` 0x20. Every bound is checked before
/// indexing, so a malformed object produces a message naming the offending number instead of a panic in a gate.
pub fn parse_elf_sections(bytes: &[u8]) -> Result<Vec<Section>, String> {
    if bytes.len() < 64 {
        return Err(format!("object is {} bytes, too short for a 64-byte ELF header", bytes.len()));
    }
    if bytes[0..4] != ELF_MAGIC {
        return Err(format!("object starts with {:?}, not the ELF magic", &bytes[0..4]));
    }
    if bytes[4] != 2 {
        return Err(format!(
            "object is ELF class {} (1 = 32-bit, 2 = 64-bit); this parser reads ELF64 only, and guessing the \
             difference would silently yield no sections",
            bytes[4]
        ));
    }
    if bytes[5] != 1 {
        return Err(format!(
            "object is little-endian flag {} (0 = big, 1 = little); this parser reads little-endian only",
            bytes[5]
        ));
    }
    let u16le = |i: usize| usize::from(u16::from_le_bytes([bytes[i], bytes[i + 1]]));
    let u32le = |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
    let u64le = |i: usize| u64::from_le_bytes(bytes[i..i + 8].try_into().expect("8 bytes checked by caller bound"));

    let sh_off = u64le(0x28) as usize;
    let sh_ent = u16le(0x3a);
    let sh_num = u16le(0x3c);
    let sh_str = u16le(0x3e);
    if sh_ent < 64 {
        return Err(format!("section header entry size is {sh_ent}; ELF64 needs at least 64"));
    }
    if sh_num == 0 {
        return Err("object declares zero section headers".into());
    }
    let table_end = sh_off + sh_ent * sh_num;
    if sh_off > bytes.len() || table_end > bytes.len() {
        return Err(format!(
            "section header table at {sh_off} with {sh_num} entries of {sh_ent} bytes needs {table_end} bytes but \
             the object is only {}",
            bytes.len()
        ));
    }
    if sh_str >= sh_num {
        return Err(format!("shstrndx {sh_str} is outside a table of {sh_num} headers"));
    }
    let str_hdr = sh_off + sh_ent * sh_str;
    let str_off = u64le(str_hdr + 0x18) as usize;
    let str_size = u64le(str_hdr + 0x20) as usize;
    if str_off + str_size > bytes.len() {
        return Err(format!(
            "the section name string table at {str_off} with {str_size} bytes runs past the end of a {}-byte \
             object",
            bytes.len()
        ));
    }
    let names = &bytes[str_off..str_off + str_size];

    let mut out = Vec::with_capacity(sh_num);
    for i in 0..sh_num {
        let h = sh_off + sh_ent * i;
        let name_off = u32le(h) as usize;
        let name = match names.get(name_off..) {
            Some(rest) => {
                let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
                String::from_utf8_lossy(&rest[..end]).to_string()
            }
            // A name past the end of the table is a malformed reference, not a section worth reporting a name for.
            None => format!("<unreadable name offset {name_off}>"),
        };
        out.push(Section {
            name,
            kind: u32le(h + 4),
            offset: u64le(h + 0x18),
            size: u64le(h + 0x20),
        });
    }
    Ok(out)
}

/// Does a section name carry the given table?
///
/// Names are mangled, for example
/// `.rodata._RNvNtCsf6FCLnrqKeH_14fibmalloc_core8topology8TOPOLOGY`. The identifier is the last component and it is
/// preceded by its own mangled length, a digit, so a suffix match is qualified by requiring the byte before it to
/// be a digit or a dot. Both halves matter: a plain substring test would count a section belonging to a different
/// object twice because its name merely mentions the table, and a split on dots finds no separator inside a mangled
/// name at all.
pub fn holds_table(section: &str, table: &str) -> bool {
    if !section.starts_with(".rodata.") || !section.ends_with(table) {
        return false;
    }
    match section.as_bytes().get(section.len() - table.len() - 1) {
        // The start of the name has no preceding byte, which means the section *is* the table name: also valid.
        None => true,
        Some(&b) => b == b'.' || b.is_ascii_digit(),
    }
}

/// Is this member an object file rather than metadata?
fn is_object(name: &str) -> bool {
    name.ends_with(".o") || name.ends_with(".obj")
}

/// Find every copy of each pinned table across every object in an archive image.
///
/// All members are examined. A per-use-site copy would land in whichever codegen unit compiled the use site, so
/// searching only the first plausible object could report a duplication as a single emission, which is the one
/// defect this gate exists to catch.
pub fn scan_archive(bytes: &[u8], expects: &[Expect]) -> Result<Report, String> {
    if expects.is_empty() {
        return Err("no tables were requested, so the scan could only ever prove nothing".into());
    }
    let members = parse_archive(bytes)?;
    let mut tables: Vec<Table> = expects.iter().map(|e| Table { name: e.name.to_string(), copies: Vec::new() }).collect();
    let mut objects = 0usize;
    let mut sections_total = 0usize;
    let mut object_names = Vec::new();
    let mut non_objects = Vec::new();
    for m in &members {
        if !is_object(&m.name) {
            non_objects.push(m.name.clone());
            continue;
        }
        let secs = parse_elf_sections(&m.data)
            .map_err(|e| format!("could not read the sections of archive member {}: {e}", m.name))?;
        objects += 1;
        sections_total += secs.len();
        object_names.push(m.name.clone());
        for s in secs {
            for (i, e) in expects.iter().enumerate() {
                if holds_table(&s.name, e.name) {
                    tables[i].copies.push(Found { section: s.name.clone(), size: s.size, object: m.name.clone() });
                }
            }
        }
    }
    if objects == 0 {
        return Err(format!(
            "the archive holds {} member(s) and none is an ELF object, so no table could be counted. Members: {}. \
             A scan that found no object is not a pass.",
            members.len(),
            members.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", ")
        ));
    }
    Ok(Report {
        tables,
        objects,
        sections_total,
        object_names,
        non_objects,
        source: String::new(),
        bytes: bytes.len(),
    })
}

/// The result of reading one archive.
#[derive(Clone, Debug)]
pub struct Report {
    /// One entry per requested table, in the order given.
    pub tables: Vec<Table>,
    /// Object members inspected.
    pub objects: usize,
    /// Sections read across all objects: the denominator proving the walk was not vacuous.
    pub sections_total: usize,
    pub object_names: Vec<String>,
    /// Members skipped because they are metadata rather than objects, recorded so a report shows what was ignored.
    pub non_objects: Vec<String>,
    /// The artefact read, so a verdict names its own evidence.
    pub source: String,
    pub bytes: usize,
}

impl Report {
    pub fn table(&self, name: &str) -> Option<&Table> {
        self.tables.iter().find(|t| t.name == name)
    }

    /// Tables found in more than one place: the duplication a `const` item would cause.
    pub fn duplicated(&self) -> Vec<(&str, usize)> {
        self.tables
            .iter()
            .filter(|t| t.copies() > 1)
            .map(|t| (t.name.as_str(), t.copies()))
            .collect()
    }

    /// Tables absent everywhere. Not a pass: the gate was asked to check them and could not.
    pub fn missing(&self) -> Vec<&str> {
        self.tables.iter().filter(|t| t.copies() == 0).map(|t| t.name.as_str()).collect()
    }

    /// A single copy whose size is not the expected one, which is the structure-changed-without-asking case.
    pub fn mismatched<'x>(&self, expects: &[Expect]) -> Vec<(&'x str, u64, u64)> {
        let mut out = Vec::new();
        for e in expects {
            if let Some(t) = self.table(e.name)
                && t.copies() == 1
                && t.size() != Some(e.size)
            {
                out.push((e.name, t.size().unwrap_or(0), e.size));
            }
        }
        out
    }

    /// True when every requested table is emitted once at the expected size: nothing missing, duplicated, or
    /// mis-sized. A caller that wants the reasons should read the three accessors, since a boolean alone hides which
    /// kind of problem occurred.
    pub fn is_clean(&self, expects: &[Expect]) -> bool {
        self.missing().is_empty() && self.duplicated().is_empty() && self.mismatched(expects).is_empty()
    }

    /// True when the scan proved nothing: no objects, no sections, or no table found anywhere.
    pub fn is_vacuous(&self) -> bool {
        self.objects == 0 || self.sections_total == 0 || self.tables.iter().all(|t| t.copies.is_empty())
    }

    /// The report in the retired script's column layout, so a recorded run can be compared line for line, plus the
    /// denominators the script did not print.
    pub fn describe(&self, expects: &[Expect]) -> String {
        let mut out = format!(
            "TABLE      COPIES OBJECTS BYTES    EXPECT  VERDICT     ({objects} object(s), {secs} sections, \
             {bytes} bytes read from {src})",
            objects = self.objects,
            secs = self.sections_total,
            bytes = self.bytes,
            src = if self.source.is_empty() { "<memory>" } else { &self.source },
        );
        out.push('\n');
        for e in expects {
            let t = self.table(e.name);
            let copies = t.map(|t| t.copies()).unwrap_or(0);
            let objs = t.map(|t| t.objects()).unwrap_or(0);
            let bytes = t.and_then(|t| t.size()).unwrap_or(0);
            let verdict = match copies {
                0 => "MISSING",
                _ if copies > 1 => "DUPLICATED",
                _ if bytes != e.size => "SIZE_FAIL",
                _ => "ok",
            };
            out.push_str(&format!(
                "{:<10} {:<6} {:<7} {:<9} {:<7} {:<11} (expect {size} = {basis})\n",
                e.name,
                copies,
                objs,
                bytes,
                e.size,
                verdict,
                size = e.size,
                basis = e.basis,
            ));
        }
        if !self.non_objects.is_empty() {
            out.push_str(&format!("non-object members skipped: {}\n", self.non_objects.join(", ")));
        }
        if !self.object_names.is_empty() {
            out.push_str(&format!("objects read: {}\n", self.object_names.join(", ")));
        }
        out
    }
}

/// Read an archive from disk and scan it.
///
/// The whole file is loaded because the member table is walked twice, once to find the long-name string table and
/// once to resolve names, and an rlib is a few megabytes. A missing or empty file is an error, because a footprint
/// gate that read nothing must not report success.
pub fn scan_path(path: &Path, expects: &[Expect]) -> Result<Report, String> {
    let mut f = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if buf.is_empty() {
        return Err(format!("{} is empty, so nothing could be checked", path.display()));
    }
    let mut r = scan_archive(&buf, expects)?;
    r.source = path.display().to_string();
    Ok(r)
}

/// The rlib for this workspace, read and scanned in one step.
pub fn scan_default_rlib(explicit: Option<&Path>, expects: &[Expect]) -> Result<Report, String> {
    let p = default_rlib(explicit)?;
    scan_path(&p, expects)
}
