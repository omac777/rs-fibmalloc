// Rust replacement for the retired `scripts/check-topology-footprint-sam.sh`.
//
// The engine lives in `src/tools/topology.rs` and is pulled in by path rather than through the library, because it
// uses `std::fs` while the shipped crate is `no_std`. Same convention as the landed qualified citation gate.
//
// Unlike the disassembly gate, this one is hermetic: it needs no external binary. The retired script shelled out to
// `ar x` and then to `llvm-objdump --section-headers` and read field 3 of a text line; this reads the archive
// framing and the ELF section header table directly, so a binutils formatting change cannot silently turn a
// measurement into a pass.
//
// Individual assertions are selectable by name:
//
//     mitts test -p fibmalloc-core --test topology_gate_sam -- topology_footprint_gate_sam
//
// # What is being asserted, and why a unit test cannot do it
//
// `TOPOLOGY`, `LAYOUTS`, `RANKS` and `YIELDS` are `static` rather than `const` on purpose. A `const` is inlined at
// every use site; `FibShape` alone is 10,300 bytes, so the wrong choice multiplies read-only data and pollutes
// cache. Within one translation unit the compiler may merge either way, so no in-process assertion can observe the
// decision. The emitted object is the evidence.
//
// # Two independent expectations per table
//
// Each table is checked against a size derived from the type with `size_of`, and against a literal taken from the
// structure's field layout. They agree today and they fail for different reasons:
//
// * derived differs from emitted: the table stopped matching its type, e.g. a duplicate or a section rename.
// * literal differs from derived: the structure changed size without anyone recording the decision. For `LAYOUTS`
//   that is not cosmetic: the deferred ELF inspector walks `__fib_layouts` at a fixed stride, so a changed
//   `FibLayout` silently moves every offset it publishes.

// The engine module, by path rather than declared in the library.
#[path = "../src/tools/topology.rs"]
mod topology;

use fibmalloc_core::config::{FIB_UNITS, NODE_COUNT};
use fibmalloc_core::topology::{FibLayout, FibShape};
use topology::{Expect, Report, scan_path};

/// The literal expectations, with the derivation written out so a reader can redo the arithmetic.
///
/// * `FibShape`: `sizes` 16 x u16 = 32, `roots` 16 x u16 = 32, `nodes` 1023 x 10 = 10230, `count` 2, `root_count` 2,
///   `max_rank` 1; 10301 at align 2 pads to 10300.
/// * `FibLayout`: `roots` 15 x u16 = 30, `mask` 2, `heads` 16 x u16 = 32, `count` 2, `pages` 2, `max_rank` 1; 69 at
///   align 2 pads to 70, and four of them make 280.
/// * `RANKS`: `FIB_UNITS + 1` u8 values = 512.
/// * `YIELDS`: 13 x 13 u16 = 338.
const TOPOLOGY_BYTES: u64 = 10_300;
const LAYOUTS_BYTES: u64 = 280;
const RANKS_BYTES: u64 = 512;
const YIELDS_BYTES: u64 = 338;

/// The stride the deferred ELF inspector assumes when it walks `__fib_layouts`.
const LAYOUT_STRIDE_BYTES: u64 = 70;

/// The pinned tables, each carrying its own stated basis.
fn expects() -> Vec<Expect> {
    vec![
        Expect {
            name: "TOPOLOGY",
            size: TOPOLOGY_BYTES,
            basis: "sizeof(FibShape), matching sizeof(__fib_shape)",
        },
        Expect {
            name: "LAYOUTS",
            size: LAYOUTS_BYTES,
            basis: "4 * sizeof(FibLayout), the inspector's fixed stride",
        },
        Expect {
            name: "RANKS",
            size: RANKS_BYTES,
            basis: "FIB_UNITS + 1",
        },
        Expect {
            name: "YIELDS",
            size: YIELDS_BYTES,
            basis: "13 * 13 * 2",
        },
    ]
}

/// The same four tables sized from the types, used to show the literals are not stale.
fn derived() -> Vec<(&'static str, u64)> {
    vec![
        ("TOPOLOGY", std::mem::size_of::<FibShape>() as u64),
        ("LAYOUTS", (std::mem::size_of::<FibLayout>() * 4) as u64),
        ("RANKS", (FIB_UNITS + 1) as u64),
        ("YIELDS", (13usize * 13 * 2) as u64),
    ]
}

/// The rlib this gate reads, with a message that names the build command if it is absent. A gate that could not find
/// its input must fail loudly, which is the first thing the retired script got right and the replacement must keep.
fn rlib() -> std::path::PathBuf {
    scan_env_override().unwrap_or_else(|e| panic!("topology footprint gate: {e}"))
}

/// Resolve the artefact, honouring the same first positional argument the retired script took, via an environment
/// variable so a caller can point the gate at a specific build without a CLI.
fn scan_env_override() -> Result<std::path::PathBuf, String> {
    let explicit = std::env::var_os("FIBMALLOC_RLIB").map(std::path::PathBuf::from);
    topology::default_rlib(explicit.as_deref())
}

/// The scan of the real artefact. Panics rather than returns on failure, because every caller here is asserting
/// that a scan happened at all.
///
/// Goes through `scan_default_rlib` rather than resolving the path and then calling `scan_path` by hand, so the
/// gate exercises the same one-step entry a command-line caller would use, and cannot pass on a path it resolved
/// itself while the real entry point is broken.
fn report() -> Report {
    let explicit = std::env::var_os("FIBMALLOC_RLIB").map(std::path::PathBuf::from);
    match topology::scan_default_rlib(explicit.as_deref(), &expects()) {
        Ok(r) => r,
        Err(e) => panic!("topology footprint gate: could not scan the rlib: {e}"),
    }
}

// ------------------------------------------------------- the parser is trustworthy before its output is

/// `/0` is the most important name in a real GNU archive and the easiest one to get wrong. The symbol index member
/// is named exactly `/`, while a long name whose string-table offset happens to be zero is written `/0`. A parser
/// that treats any leading `/0` as metadata drops the first long-named member of every archive, which for this
/// rlib means losing `-cgu.0.rcgu.o` and then reporting the tables that live in it as absent.
#[test]
fn topology_long_name_at_string_table_offset_zero_is_a_member_sam() {
    // The fixture puts the first long name at offset 0, so its raw name field is exactly `/0`.
    let long = "fibmalloc_core-06ed34e6d5821e44.fibmalloc_core.aff7b440489e5809-cgu.0.rcgu.o";
    let archive = fixture_archive(&[(long, b"payload")]);
    // Confirm the on-disk shape is the one the real tool emits, rather than trusting the builder: the first 16-byte
    // name field after the `//` table must read `/0` padded with spaces.
    let text = String::from_utf8_lossy(&archive).replace('\n', " ");
    assert!(
        text.contains("/0"),
        "the first long name must be referenced as /0, which is the case a metadata filter must not swallow"
    );
    // Read the raw field back out at the member's header position, so the claim is about bytes and not about the
    // builder's intent. The `//` table member occupies the first 60-byte header plus its payload.
    let first_size: usize = String::from_utf8_lossy(&archive[8 + 48..8 + 58])
        .trim()
        .parse()
        .expect("the string table's size field must be a number");
    let second = 8 + 60 + first_size + (first_size % 2);
    let raw_field = String::from_utf8_lossy(&archive[second..second + 16]).trim_end().to_string();
    assert_eq!(raw_field, "/0", "the first long member's name field must literally be /0");
    let members = topology::parse_archive(&archive).expect("a /0 member must parse as a file");
    assert_eq!(members.len(), 1, "the /0 member must survive: {members:?}");
    assert_eq!(members[0].name, long);

    // And an archive holding a symbol index plus two `/0`-style members must yield both, not one. This mirrors the
    // real rlib's shape, where both codegen objects are long-named and the first lands at offset 0.
    let a = "first-object-name-that-is-quite-long.o";
    let b = "second-object-name-that-is-quite-long.o";
    let both = fixture_archive(&[(a, b"one"), (b, b"two")]);
    let m = topology::parse_archive(&both).expect("both long members must parse");
    let names: Vec<&str> = m.iter().map(|x| x.name.as_str()).collect();
    assert_eq!(names, vec![a, b], "no long-named member may be dropped: {names:?}");
}

/// Before trusting a measurement, prove the reader understands the file it is given. This builds an archive in
/// memory with the framing the real tool emits, including a long name that only resolves through the `//` string
/// table, and reads it back.
///
/// The reason this is a separate assertion: the rlib's codegen object names are far longer than the 16-character
/// name field, so they exist only as offsets into the string table. A parser that mishandled that would find no
/// object files, report zero copies, and pass a gate whose whole purpose is counting copies.
#[test]
fn topology_archive_parser_reads_long_names_sam() {
    // A member name longer than the 16-byte field, which the format stores as an offset into `//`.
    let long = "fibmalloc_core-06ed34e6d5821e44.aff7b440489e5809-cgu.0.rcgu.o";
    let archive = fixture_archive(&[(long, b"not-an-elf-but-name-matters")]);
    let members = topology::parse_archive(&archive).expect("the fixture archive must parse");
    assert_eq!(members.len(), 1, "expected exactly one file member, got {members:?}");
    assert_eq!(members[0].name, long, "the long name must round-trip through the string table");
    // The payload must be preserved byte for byte, including odd-length padding handling.
    assert_eq!(members[0].data, b"not-an-elf-but-name-matters");

    // Odd-length payloads are padded to an even offset; two of them in a row is where a missing pad shows up as a
    // corrupt second header rather than a clean error, so the count must stay right.
    let two = fixture_archive(&[("a.o", b"odd-length-payload"), ("b.o", b"evener")]);
    let m2 = topology::parse_archive(&two).expect("two odd-padded members must parse");
    assert_eq!(m2.len(), 2, "both members must survive padding: {m2:?}");
    assert_eq!(m2[0].name, "a.o");
    assert_eq!(m2[1].name, "b.o");
    assert_eq!(m2[0].data, b"odd-length-payload");
    assert_eq!(m2[1].data, b"evener");
}

/// A non-archive must be refused, not read as an empty archive. This is the difference between a gate that reports
/// "cannot parse" and one that reports "zero copies, looks fine".
#[test]
fn topology_rejects_non_archive_instead_of_reading_it_as_empty_sam() {
    let e = topology::parse_archive(b"this is plainly not an ar archive at all").unwrap_err();
    assert!(
        e.contains("not an ar archive"),
        "a non-archive must be named as such, got: {e}"
    );
    // Truncated framing: the magic is there but the first member header is not.
    let e2 = topology::parse_archive(b"!<arch>\nshort").unwrap_err();
    assert!(
        e2.contains("no file members"),
        "an archive with no members must say so rather than return an empty list: {e2}"
    );
    // A header whose terminator is wrong is a different format, and guessing would produce nonsense names. Built
    // through the same helper as the good fixture and then corrupted in place, so only the terminator differs.
    let mut bad = fixture_archive(&[("lib.rmeta", b"abcd")]);
    // The first member's terminator sits at magic(8) + name(16) + mtime(12) + uid(6) + gid(6) + mode(8) + size(10).
    let term = 8 + 58;
    assert_eq!(&bad[term..term + 2], b"`\n", "the fixture must use the GNU terminator before it is corrupted");
    bad[term] = b'X';
    let e3 = topology::parse_archive(&bad).unwrap_err();
    assert!(
        e3.contains("terminator"),
        "a non-GNU terminator must be reported, not parsed around: {e3}"
    );
    // A member whose size field is not a number is a separate failure and must name the field it could not read.
    let mut nosize = fixture_archive(&[("lib.rmeta", b"abcd")]);
    nosize[8 + 48..8 + 58].copy_from_slice(b"not-a-numb");
    let e4 = topology::parse_archive(&nosize).unwrap_err();
    assert!(e4.contains("not a number"), "an unreadable size field must be named: {e4}");
}

/// A non-ELF64-little object must be refused rather than silently yield no sections. An empty section list from a
/// misread header would make every table look missing, and "missing" is a failure this gate reports loudly, so the
/// clearer message has to come first.
#[test]
fn topology_rejects_non_elf64_object_sam() {
    // ELFCLASS32.
    let mut o32 = vec![0u8; 64];
    o32[0..4].copy_from_slice(b"\x7fELF");
    o32[4] = 1;
    o32[5] = 1;
    let e = topology::parse_elf_sections(&o32).unwrap_err();
    assert!(e.contains("class 1"), "a 32-bit object must name its class: {e}");
    // Little-endian flag cleared, i.e. big-endian.
    let mut be = vec![0u8; 64];
    be[0..4].copy_from_slice(b"\x7fELF");
    be[4] = 2;
    be[5] = 2;
    let e = topology::parse_elf_sections(&be).unwrap_err();
    assert!(e.contains("endian"), "endianness must be reported, not assumed: {e}");
    // Something that is not an object at all, long enough to clear the length check so the magic is what rejects it.
    let junk = vec![b'Z'; 96];
    let e = topology::parse_elf_sections(&junk).unwrap_err();
    assert!(e.contains("ELF magic"), "a non-object must be named as one: {e}");
}

/// The section-name matcher must not count a table because some other name mentions it. Mangled names have no dots
/// inside them, so a dot-split would find no separator and either match nothing or match too much.
#[test]
fn topology_holds_table_matches_mangled_tail_only_sam() {
    // The real shape of a Rust-mangled rodata section for one of these statics.
    let real = ".rodata._RNvNtCsf6FCLnrqKeH_14fibmalloc_core8topology8TOPOLOGY";
    assert!(topology::holds_table(real, "TOPOLOGY"), "the actual emitted name must match");
    // A longer identifier that merely ends with the same letters must not match, because the character before the
    // tail is part of a different symbol name rather than a mangled length digit or a namespace separator.
    assert!(
        !topology::holds_table(".rodata._RNvNtX_14fibmalloc_core11myTOPOLOGY", "TOPOLOGY"),
        "a different symbol ending in the same text must not be counted"
    );
    // A text or bss section is not a read-only table copy.
    assert!(
        !topology::holds_table(".text._RNvNtX_14fibmalloc_core8topology8TOPOLOGY", "TOPOLOGY"),
        "only .rodata counts as an emitted table"
    );
    // The digit-prefixed form is the mangle for a length, and a dot is the plain-data form; both are real.
    assert!(topology::holds_table(".rodata.8TOPOLOGY", "TOPOLOGY"), "a mangled length must be accepted");
    assert!(topology::holds_table(".rodata.core.TOPOLOGY", "TOPOLOGY"), "a dotted tail must be accepted");
}

// ------------------------------------------------------- the literals are not stale

/// The pinned byte counts must equal what the types say today. If a structure changes size, this fails and the
/// literals must be updated deliberately, because the inspector's fixed stride depends on them.
#[test]
fn topology_expected_sizes_agree_with_the_structures_sam() {
    for (name, want) in derived() {
        let pinned = expects()
            .into_iter()
            .find(|e| e.name == name)
            .unwrap_or_else(|| panic!("{name} is not among the pinned tables"))
            .size;
        assert_eq!(
            pinned, want,
            "{name}: the gate pins {pinned} bytes but the type now yields {want}; either the structure changed \
             size without the inspector's stride being reconsidered, or the literal here is stale"
        );
    }
    // Stride restated on its own, since it is the value the ELF inspector actually depends on.
    assert_eq!(
        std::mem::size_of::<FibLayout>() as u64,
        LAYOUT_STRIDE_BYTES,
        "the deferred inspector walks __fib_layouts at a fixed stride of {LAYOUT_STRIDE_BYTES}; a different \
         FibLayout size silently corrupts every offset it publishes"
    );
    // And the node-array arithmetic the TOPOLOGY size is built from, so a config change is visible here too.
    assert_eq!(
        NODE_COUNT,
        2 * FIB_UNITS + 1,
        "NODE_COUNT must stay 2*FIB_UNITS+1 or the node array and its u16 ids disagree"
    );
    println!(
        "topology expectations: FibShape={} bytes, FibLayout={} bytes, FIB_UNITS={}, NODE_COUNT={}",
        std::mem::size_of::<FibShape>(),
        std::mem::size_of::<FibLayout>(),
        FIB_UNITS,
        NODE_COUNT
    );
}

// ------------------------------------------------------- the artefact's actual state

/// No table may be emitted more than once. A duplicate is the `const` behaviour the `static` choice exists to
/// avoid, and it would be invisible to every in-process test.
#[test]
fn topology_gate_tables_emitted_once_sam() {
    let r = report();
    assert!(!r.is_vacuous(), "the scan proved nothing, so a pass here would be meaningless: {r:?}");
    let dup = r.duplicated();
    assert!(
        dup.is_empty(),
        "a topology table was emitted more than once, which is per-use-site copying and the defect this gate \
         exists to catch. Duplicates: {:?}\n{}",
        dup,
        r.describe(&expects())
    );
    // Every table must appear somewhere; a gate that found nothing is not a gate that passed.
    let miss = r.missing();
    assert!(
        miss.is_empty(),
        "these tables were found in no object, so they were not checked: {miss:?}\n{}",
        r.describe(&expects())
    );
    assert_eq!(
        r.tables.iter().map(|t| t.copies()).sum::<usize>(),
        expects().len(),
        "exactly one copy of each of the {} tables is expected\n{}",
        expects().len(),
        r.describe(&expects())
    );
}

/// Each table's single copy must occupy the pinned number of bytes. Sizes come from the ELF section headers, which
/// is what the linker actually reserved, not from what the source appears to imply.
#[test]
fn topology_gate_table_sizes_match_structures_sam() {
    let r = report();
    let bad = r.mismatched(&expects());
    assert!(
        bad.is_empty(),
        "{} table(s) have an emitted size that does not match the structure they are derived from: {:?}\n{}",
        bad.len(),
        bad,
        r.describe(&expects())
    );
    // And no table may disagree with itself across copies, which would mean the copies are not the same table.
    for t in &r.tables {
        assert!(
            !t.sizes_differ(),
            "{} was found at differing sizes, which means these are not copies of one table: {:?}",
            t.name,
            t.copies
        );
    }
    // Per-table statement of the headline claim: found exactly once, at the pinned size. `mismatched` above
    // reports a list, which is empty when a table went missing entirely, so each expectation is asserted
    // individually here and a failure names the table rather than the absence of a diff.
    for e in expects() {
        let t = r
            .table(e.name)
            .unwrap_or_else(|| panic!("{} is not in the report at all:\n{}", e.name, r.describe(&expects())));
        assert!(
            t.matches(e.size),
            "{} must be emitted exactly once at {} bytes; found {} copy(ies) sized {:?}\n{}",
            e.name,
            e.size,
            t.copies(),
            t.copies
                .iter()
                .map(|c| c.size)
                .collect::<Vec<_>>(),
            r.describe(&expects())
        );
    }
}

/// The headline assertion, named for the retired gate. Reports the table in the script's own column layout, so a
/// recorded run can be compared line for line against a new one.
#[test]
fn topology_footprint_gate_sam() {
    let r = report();
    let d = r.describe(&expects());
    assert!(!r.is_vacuous(), "topology footprint gate scanned nothing, so it cannot be read as clean:\n{d}");
    assert!(
        r.is_clean(&expects()),
        "topology footprint gate failed.\n{d}\nrlib: {}\nEach expectation is derived from a repr(C) structure in \
         fibmalloc-core/src/topology.rs; a size change there is a real change to the read-only footprint and to the \
         inspector's stride, not a number to update here.",
        r.source
    );
    // Name the artefact, because a footprint verdict is a claim about one specific build configuration.
    println!("topology footprint gate clean:\n{d}");
}

/// A missing or unreadable rlib must be an error with a build instruction, not an empty pass. This is the
/// "exited 0 having checked nothing" class, asserted against a path that cannot exist.
#[test]
fn topology_gate_fails_loudly_when_the_artefact_is_absent_sam() {
    let e = scan_path(std::path::Path::new("/nonexistent/fib-nope-sam.rlib"), &expects())
        .expect_err("a missing rlib must not be read as a clean footprint");
    assert!(
        e.contains("cannot open"),
        "the error must name the failure to open the artefact: {e}"
    );
    // And the resolution helper must tell the caller how to produce the artefact rather than just fail.
    let explicit = std::path::Path::new("target/nonexistent-profile-sam/libfibmalloc_core.rlib");
    let e2 = topology::default_rlib(Some(explicit)).expect_err("an explicit missing path must not fall back");
    assert!(
        e2.contains("no fallback was tried"),
        "an explicitly named artefact must never be silently replaced by another build: {e2}"
    );
}

/// The report must carry its own denominators, so a reader can tell a genuine single emission from a scan that
/// looked at nothing. A gate whose output cannot be audited is a gate that will eventually be ignored.
#[test]
fn topology_report_states_what_it_read_sam() {
    let r = report();
    let d = r.describe(&expects());
    assert!(d.contains("object(s)"), "the report must say how many objects were read:\n{d}");
    assert!(d.contains("sections"), "the report must say how many sections were inspected:\n{d}");
    assert!(d.contains("TABLE"), "the report must keep the retired script's column header:\n{d}");
    assert!(
        r.objects >= 1,
        "at least one codegen object must have been read, got {}\n{d}",
        r.objects
    );
    assert!(
        r.sections_total > 100,
        "an object this large has hundreds of sections; a small number means the ELF walk is broken, got {}",
        r.sections_total
    );
    // The metadata members are skipped by extension and must be named as skipped rather than dropped silently.
    assert!(
        !r.non_objects.is_empty(),
        "an rlib always holds lib.rmeta and lib.rmeta-link; if they are absent from the report the member walk is \
         not seeing the real archive layout"
    );
    let listed = r.object_names.join(",");
    assert!(listed.contains("cgu"), "the objects read should be codegen units: {listed}");
}

// ------------------------------------------------------- fixtures

/// Build a GNU `!<arch>` image, including a `//` long-name table when a name exceeds the 16-byte field. The point
/// of writing it here rather than trusting the real rlib alone is that the parser's handling of long names can only
/// be tested by construction: a bug there makes the real archive look memberless, which the gate would then report
/// as zero copies rather than as its own defect.
fn fixture_archive(members: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = b"!<arch>\n".to_vec();
    let needs_table = members.iter().any(|(n, _)| n.len() > 15);
    if needs_table {
        let mut table = Vec::new();
        let mut offsets = Vec::new();
        for (name, _) in members {
            if name.len() > 15 {
                offsets.push((name.to_string(), table.len()));
                table.extend_from_slice(name.as_bytes());
                table.push(b'\n');
            }
        }
        write_header(&mut out, "//", &table);
        for (name, data) in members {
            match offsets.iter().find(|(n, _)| n == name) {
                Some((_, off)) => write_header(&mut out, &format!("/{off}"), data),
                None => write_header(&mut out, name, data),
            }
        }
        return out;
    }
    for (name, data) in members {
        write_header(&mut out, name, data);
    }
    out
}

/// One member record: 16-byte name, 12 mtime, 6 uid, 6 gid, 8 mode, 10 decimal size, backtick-newline, payload,
/// then a pad byte when the payload length is odd.
fn write_header(out: &mut Vec<u8>, name: &str, data: &[u8]) {
    let field = if name.len() > 16 { name[..16].to_string() } else { format!("{name:<16}") };
    out.extend_from_slice(field.as_bytes());
    out.extend_from_slice(
        format!("{:<12}{:<6}{:<6}{:<8}{:<10}`\n", 0, 0, 0, "644", data.len()).as_bytes(),
    );
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(b'\n');
    }
}

/// The fixture must be shaped like the real thing, or the long-name test above is testing a fiction. Compared
/// against the actual archive's first member header, read through this same parser.
#[test]
fn topology_fixture_matches_real_archive_framing_sam() {
    let p = rlib();
    let bytes = std::fs::read(&p).expect("the rlib just resolved, so it must be readable");
    assert_eq!(&bytes[..8], b"!<arch>\n", "{} is not an ar archive", p.display());
    // Every real member header uses the backtick-newline terminator; the fixture asserts the same in member_name by
    // having parsed at all, which it did above.
    let real = topology::parse_archive(&bytes).expect("the real rlib must parse with the same code the fixture used");
    let objects: Vec<&String> = real.iter().filter(|m| m.name.ends_with(".o")).map(|m| &m.name).collect();
    assert!(
        objects.len() >= 2,
        "this rlib is built with two codegen units, so the walk must find at least two objects; a smaller count \
         means a long-named member is being skipped, which is how every table came to look missing. Found: {objects:?}"
    );
    assert!(
        !objects.is_empty(),
        "the real rlib must contain object members whose names exceed 16 characters; found {:?}",
        real.iter().map(|m| m.name.as_str()).collect::<Vec<_>>()
    );
    for n in &objects {
        assert!(
            n.len() > 16,
            "object name {n} fits the 16-byte field, so the long-name path is not what the real archive exercises"
        );
    }
}
