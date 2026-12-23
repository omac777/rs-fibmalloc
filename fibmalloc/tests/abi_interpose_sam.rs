//! Verifies the C ABI by linking the artifact, not by unit-testing its source.
//!
//! `fibmalloc-abi` cannot hold tests: its `crate-type` is `staticlib` and `cdylib` with `test = false`, because
//! building that source as a test binary would define strong `malloc`/`free` inside the process running the
//! suite, replacing the system allocator for the harness itself. The symbols are the artifact, so the artifact
//! is what gets exercised.
//!
//! The mechanism is a self-exec: this binary re-runs one of its own tests as a child with `LD_PRELOAD` pointing
//! at the built cdylib, which is the deployment the design doc picks for dynamic interposition. The test builds
//! that artifact if it cannot find a current one, because a `cargo test -p fibmalloc` does not compile the ABI
//! crate and a check that quietly skips reads exactly like a check that passed.
//!
//! The oracle discriminates by outcome, and both sides were run. Without the preload the child fails its own
//! first assertion, because glibc answers a `malloc_usable_size` question about a stack address with a nonzero
//! number rather than refusing (a hand-run variant of the same sequence faulted instead, exit 139; the C
//! contract leaves both calls undefined for a pointer libc did not return, so either outcome is legal there and
//! neither is ours). With `LD_PRELOAD` the child exits 0. A passing parent therefore proves our symbols won the
//! lookup rather than that the checks were vacuous.
//!
//! Three checks, one per claim the ABI makes about itself.
//!
//! 1. `interposed_symbols_serve_a_real_process` asks the loader to put the cdylib ahead of libc and runs the rest
//!    of these assertions inside that process.
//! 2. `published_c_surface_is_the_same_three_ways` compares the three descriptions of the entry points: the `fn`
//!    definitions, the crate's own `EXPORTED` const, and the dynamic symbol table of the built artifact. That
//!    const says it exists "so `nm -D` has something to be compared against", and nothing read it before this
//!    test existed, so it was a comment about a check rather than a check.
//! 3. `static_archive_supplies_each_entry_point_exactly_once` covers the other deployment the crate documents,
//!    linking the `.a`, by asserting the preconditions that make it work: one strong definition per entry point,
//!    coming from this crate's own object.
//!
//! Every assertion here was tested by breaking the thing it watches, because a consistency check that has never
//! failed is not yet evidence: renaming a `fn`, adding an entry to `EXPORTED` with no `fn` behind it, running
//! against an artifact built from different source, and injecting both a weak and a duplicate-strong `malloc`
//! into the archive all make the relevant test fail, each naming the offender.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Where the parent tells the child which artifact it preloaded, and what the child looks for.
const CHILD_ENV: &str = "FIBMALLOC_ABI_CHILD_SAM";
/// The one test that is a child body rather than a check in its own right.
const CHILD_TEST: &str = "abi_child_body_refuses_what_it_cannot_prove";

/// The cdylib name, which is what `crate-type = ["cdylib"]` produces on this platform.
const SO_NAME: &str = "libfibmalloc_abi.so";
/// The static archive, from the other half of the same `crate-type` list. Both land in the profile dir.
const A_NAME: &str = "libfibmalloc_abi.a";

/// Directories to search, in preference order.
///
/// The running binary can sit at `target/debug/deps/test-<hash>` or, as it does under this workspace's
/// build-dir layout, at `target/debug/build/<pkg>/<hash>/out/test-<hash>`. Walking ancestors to the first
/// directory named `debug` or `release` finds the profile dir from either shape, and that is where cargo writes
/// the cdylib belonging to the same build as this test. `CARGO_TARGET_DIR` and the repository's own `target`
/// follow, because a gate that builds into a ramdisk dir and a lane that builds in-tree are different trees.
fn searched_dirs() -> Vec<PathBuf> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors() {
            if matches!(anc.file_name().and_then(|x| x.to_str()), Some("debug") | Some("release")) {
                dirs.push(anc.to_path_buf());
                break;
            }
        }
    }
    let add_profiles = |base: PathBuf, out: &mut Vec<PathBuf>| {
        for profile in ["debug", "release"] {
            out.push(base.join(profile));
        }
    };
    if let Ok(td) = std::env::var("CARGO_TARGET_DIR") {
        add_profiles(PathBuf::from(td), &mut dirs);
    }
    if let Some(parent) = root.parent() {
        add_profiles(parent.join("target"), &mut dirs);
    }
    dirs
}

/// The ABI source, or the reason it cannot be read.
fn abi_source() -> Result<PathBuf, String> {
    let parent = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(|p| p.to_path_buf())
        .ok_or("manifest dir has no parent")?;
    let src = parent.join("fibmalloc-abi").join("src").join("lib.rs");
    if src.exists() { Ok(src) } else { Err(format!("no ABI source at {}", src.display())) }
}

fn mtime(p: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(p).ok().and_then(|m| m.modified().ok())
}

/// Whether `so` can stand as evidence about the current ABI source. With no comparable source timestamp a
/// candidate is judged on existence alone, since there is nothing to be stale against.
fn current(so: &Path, src_time: Option<std::time::SystemTime>) -> bool {
    match src_time {
        Some(src) => mtime(so).is_some_and(|so_time| so_time >= src),
        None => so.exists(),
    }
}

/// Find a usable ABI artifact of the requested name, building it if nothing current is present.
///
/// The build is a nested `cargo` invocation, which is safe here: cargo releases the package lock before it runs
/// tests, verified by running exactly this call from inside a test and seeing it finish rather than block. The
/// explicit `FIBMALLOC_ABI_SO` override applies to the cdylib only, and is taken on trust, staleness included,
/// because a caller that names an artifact means that artifact and silently overriding it would make the escape
/// hatch untrustworthy. The archive is deliberately not overridable: the point of reading it is to learn
/// something about *this* build, and a hand-supplied `.a` would be a different experiment.
fn artifact(name: &str) -> Result<PathBuf, String> {
    if name == SO_NAME
        && let Ok(explicit) = std::env::var("FIBMALLOC_ABI_SO")
    {
        return Ok(PathBuf::from(explicit));
    }
    let src_time = abi_source().ok().and_then(|p| mtime(&p));
    let found = || {
        searched_dirs()
            .into_iter()
            .map(|d| d.join(name))
            .filter(|p| p.exists())
            .find(|p| current(p, src_time))
    };
    if let Some(hit) = found() {
        return Ok(hit);
    }
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = Command::new(&cargo)
        .args(["build", "-p", "fibmalloc-abi"])
        .output()
        .map_err(|e| format!("`{cargo} build -p fibmalloc-abi` could not start: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "`{cargo} build -p fibmalloc-abi` failed with {}:\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    found().ok_or_else(|| {
        format!(
            "the build succeeded but no current {name} appeared in the searched paths: {}",
            searched_dirs().iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join(", ")
        )
    })
}

/// Entry-point names taken from the definition lines of the ABI source.
///
/// Only a line that actually defines a `pub extern "C" fn` counts. The crate also carries an `unsafe extern "C"`
/// block that *imports* `__errno_location`, and prose in the module docs quotes the phrase `pub extern "C"`, so a
/// search for the words alone would add libc's error slot to the export list and report a symbol the artifact
/// never defines. Comment lines are skipped for that second reason; the import block is excluded because an
/// import is not `pub`.
fn defined_in(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    for line in text.lines() {
        let line = line.trim_start();
        if line.starts_with("//") {
            continue;
        }
        for marker in ["pub unsafe extern \"C\" fn ", "pub extern \"C\" fn "] {
            if let Some(rest) = line.strip_prefix(marker) {
                let name: String =
                    rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
                if !name.is_empty() {
                    names.push(name);
                }
            }
        }
    }
    names
}

/// The `EXPORTED` const, plus the array length its declaration claims.
///
/// The two halves come from different brackets: the type reads `[&str; 13]` and the value reads `["malloc", ...]`,
/// so the split is taken at the `=` rather than at the first `[`. Getting that wrong is the obvious failure of
/// this parser, and it fails *inward*: the length then parses to `None`, and a check that compares against
/// `None` reports a mismatch on a file that is perfectly consistent.
///
/// The stated length is compared to the entries because the compiler only catches one direction. Twelve strings
/// under `[&str; 13]` will not build; thirteen strings under a const that a later edit also lists somewhere else
/// as the surface is a manifest that lies, and nothing but this comparison sees it.
fn listed_in(text: &str) -> Result<(Vec<String>, Option<usize>), String> {
    let start = text.find("pub const EXPORTED").ok_or("no EXPORTED const in the ABI source")?;
    let decl = &text[start..];
    let eq = decl.find('=').ok_or("EXPORTED has no value")?;
    let ty_close = decl[..eq].find(']').ok_or("no type bracket before the value")?;
    let claimed = decl[..ty_close]
        .rsplit(';')
        .next()
        .map(str::trim)
        .and_then(|len| len.parse::<usize>().ok());
    let val = &decl[eq + 1..];
    let body_open = val.find('[').ok_or("EXPORTED value is not an array")?;
    let body_close = val.find(']').ok_or("EXPORTED value bracket is unclosed")?;
    let names = val[body_open + 1..body_close]
        .split([',', '\n'])
        .filter_map(|entry| {
            let entry = entry.trim();
            (entry.starts_with('"') && entry.ends_with('"') && entry.len() > 1)
                .then(|| entry.trim_matches('"').to_string())
        })
        .collect();
    Ok((names, claimed))
}

/// Defined dynamic symbols of the artifact, via binutils.
///
/// `nm` is a hard requirement, not a soft one. The repository's own test-inventory doc already specifies
/// `nm -D --defined-only` as the oracle for the C surface, and a fallback that skipped when binutils was absent
/// would make the whole check conditional on the machine rather than on the code.
fn exported_by_artifact(so: &Path) -> Result<Vec<String>, String> {
    let out = Command::new("nm")
        .args(["-D", "--defined-only"])
        .arg(so)
        .output()
        .map_err(|e| format!("could not run `nm`: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "`nm -D --defined-only {}` failed with {}: {}",
            so.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    Ok(nm_defined(&text))
}

/// Names of global text symbols from `nm -D --defined-only` output.
///
/// Split out from the process call so the parsing is reachable from a unit test: `nm` prints an address column,
/// a one-letter type, and the name, and it is the type letter that distinguishes an exported definition (`T`)
/// from a data symbol (`D`, `B`, `R`) or an import (`U`, absent under `--defined-only`).
fn nm_defined(nm_output: &str) -> Vec<String> {
    nm_output
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let (Some(addr), Some(kind), Some(name), None) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                return None;
            };
            (kind == "T" && !addr.is_empty()).then(|| name.to_string())
        })
        .collect()
}

/// The published C surface must be one thing, described three ways.
///
/// The definitions, the `EXPORTED` list, and the artifact's dynamic symbol table are edited by different people
/// at different times: a renamed `fn` changes the artifact and nothing else, a stale `EXPORTED` changes the docs
/// and nothing else. The design doc also records that these symbols are *strong* where the C++ reference emits
/// weak ones, which is decision 4, so the type letter is part of the contract and not an implementation detail:
/// an interposing allocator needs `T`, and a `W` would let libc win.
#[test]
fn published_c_surface_is_the_same_three_ways() {
    let src = abi_source().expect("the ABI source to be where the manifest says it is");
    let so = artifact(SO_NAME).expect("a cdylib current with the ABI source, built if necessary");
    let text = std::fs::read_to_string(&src).expect("read the ABI source");

    let defined = defined_in(&text);
    let (listed, claimed) = listed_in(&text).expect("parse EXPORTED");
    let dynamic = exported_by_artifact(&so).expect("read the artifact's symbol table");

    let sorted = |mut v: Vec<String>| {
        v.sort();
        v.dedup();
        v
    };
    let (defined, listed, dynamic) = (sorted(defined), sorted(listed), sorted(dynamic));

    assert!(
        !defined.is_empty(),
        "found no `pub extern \"C\" fn` definitions in {}, so the parser is the thing that broke",
        src.display()
    );
    assert!(
        !listed.is_empty(),
        "EXPORTED parsed to no entries, so the parser is the thing that broke"
    );
    assert!(
        !dynamic.is_empty(),
        "{SO_NAME} exports nothing, so the artifact or the `nm` parse is the thing that broke"
    );
    // The empty-list guards above exist because three matching empty vectors would pass every equality below
    // while proving nothing, which is the failure mode a consistency check is most likely to have.
    assert_eq!(
        claimed,
        Some(listed.len()),
        "EXPORTED declares its own length as {claimed:?} but holds {} entries",
        listed.len()
    );
    // Not a drift detector: a const typed `[&str; 13]` cannot hold a different number of entries without failing
    // to compile, so a real edit to either half moves the other. This assertion exists to catch *this parser*
    // misreading the declaration, which is the failure that would otherwise show up as a mismatch in the
    // comparisons below and get blamed on the ABI instead of on the check.
    assert_eq!(
        defined, listed,
        "the ABI source defines different symbols than its own EXPORTED list names"
    );
    assert_eq!(
        listed, dynamic,
        "the built {} does not export the surface the source declares",
        SO_NAME
    );
}

/// What `nm` reports for an archive: a member name, a binding letter, and a symbol.
///
/// `nm` on a `.a` is not the same shape as on a `.so`. It prints a header line naming the member before each
/// group, and an *undefined* reference has no address column, so it is two fields (`U malloc`) where a
/// definition is three (`0000000000000000 T malloc`). Reading both with the same field offsets silently drops
/// every import, which is exactly the mistake this function exists not to make.
#[derive(Debug, PartialEq, Eq)]
struct Symbol {
    member: String,
    kind: String,
    name: String,
}

/// Parse `nm` output for an archive into (member, kind, name) triples.
fn nm_archive(nm_output: &str) -> Vec<Symbol> {
    let mut member = String::new();
    let mut out = Vec::new();
    for line in nm_output.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            continue;
        }
        // A member header is a bare token ending in a colon; symbol lines never look like that.
        if !line.starts_with(' ') && line.ends_with(':') && !line.contains(' ') {
            member = line.trim_end_matches(':').to_string();
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        let (kind, name) = match fields.as_slice() {
            [kind, name] => (*kind, *name),
            [_addr, kind, name] => (*kind, *name),
            _ => continue,
        };
        out.push(Symbol { member: member.clone(), kind: kind.to_string(), name: name.to_string() });
    }
    out
}

/// The static archive's own view of the C surface, which is what makes the second deployment work.
///
/// The crate doc says a consumer may link the `.a` and that this "replaces libc's malloc outright". Hand-checked
/// on riscv64: a C program built against the archive gets a `<malloc>` that branches into
/// `fibmalloc_abi::c_layout`, and the *same* program built without it aborts with 134 on a `realloc` of a stack
/// address where ours returns null. What the linker needs for that to hold, and what this asserts, is one strong
/// definition per entry point, supplied by this crate's own object rather than by a bundled one.
///
/// The archive also carries `std` and `core` objects, and `std` *imports* five of the thirteen (`malloc`, `free`,
/// `realloc`, `calloc`, `posix_memalign`, all from one member). Those imports are why replacement is observable
/// from Rust code that links the artifact, so they are expected. What must not happen is either of two things:
/// a second definition, which makes the link fail rather than pick a winner; or one of our own objects importing
/// an entry point, which is recursion through the allocator being built.
///
/// The entry-point list is read from the source rather than repeated here on purpose: `defined_in` is already
/// pinned to `EXPORTED` and to the cdylib by the test above, so restating thirteen names would add a second
/// place to edit and a third way to be inconsistent.
#[test]
fn static_archive_supplies_each_entry_point_exactly_once() {
    let src = abi_source().expect("the ABI source to be where the manifest says it is");
    let text = std::fs::read_to_string(&src).expect("read the ABI source");
    let archive =
        artifact(A_NAME).expect("a static archive current with the ABI source, built if necessary");

    let out = Command::new("nm")
        .arg(&archive)
        .output()
        .expect("run `nm` on the archive; the cdylib test already requires binutils");
    assert!(out.status.success(), "`nm {}` failed: {}", archive.display(), out.status);
    let listing = String::from_utf8_lossy(&out.stdout).into_owned();
    let symbols = nm_archive(&listing);

    let entry_points = defined_in(&text);
    assert!(
        !entry_points.is_empty(),
        "found no entry points in {}, so the source parser is the thing that broke",
        src.display()
    );

    // Member headers are what attach a symbol to its object. If none were seen, every assertion below would
    // still pass against an empty member name while telling us nothing about which object defines what.
    let listed = Command::new("ar")
        .args(["t"])
        .arg(&archive)
        .output()
        .expect("run `ar t` on the archive; it comes from the same binutils package as `nm`");
    assert!(listed.status.success(), "`ar t {}` failed", archive.display());
    let members = String::from_utf8_lossy(&listed.stdout).lines().filter(|l| !l.is_empty()).count();
    let seen_headers = nm_archive_headers(&listing);
    assert_eq!(
        seen_headers, members,
        "the parser saw {seen_headers} member headers but `ar t` lists {members} members, so the grouping below \
         is void"
    );

    for name in &entry_points {
        let defs: Vec<&Symbol> =
            symbols.iter().filter(|s| &s.name == name && s.kind == "T").collect();
        assert_eq!(defs.len(), 1, "{name}: expected one strong definition, found {defs:?}");
        // A weak definition anywhere else in the archive would let libc's win at static link, which is the
        // opposite of what the crate doc promises. `nm` spells weak-ness `W`/`w`, distinct from `T`/`t`.
        let weak: Vec<&Symbol> = symbols
            .iter()
            .filter(|s| &s.name == name && (s.kind == "W" || s.kind == "w"))
            .collect();
        assert!(
            weak.is_empty(),
            "{name} has a weak definition {weak:?}, so libc could win the link"
        );
        let def = defs[0];
        assert!(
            def.member.starts_with("fibmalloc_abi"),
            "{name} is defined by {} rather than by this crate's own object, so the artifact is not what \
             supplies the symbol",
            def.member
        );
    }

    // Self-recursion, stated over the whole archive rather than per symbol, because the per-symbol version is
    // unreachable: the equality above already proves exactly one entry exists for each name, and that entry is
    // `T`, not `U`.
    let recursive: Vec<&Symbol> = symbols
        .iter()
        .filter(|s| {
            s.kind == "U" && entry_points.contains(&s.name) && s.member.starts_with("fibmalloc_abi")
        })
        .collect();
    assert!(
        recursive.is_empty(),
        "an ABI object imports an entry point it also defines: {recursive:?}"
    );
}

/// Count the member headers `nm` printed for an archive.
fn nm_archive_headers(nm_output: &str) -> usize {
    nm_output
        .lines()
        .filter(|l| {
            let l = l.trim_end();
            !l.is_empty() && !l.starts_with(' ') && l.ends_with(':') && !l.contains(' ')
        })
        .count()
}

/// The source parser and the `nm` parser, checked against text rather than against a build.
///
/// Both are regex-free by choice (the facade crate carries no dependencies beyond the core), so the cases that
/// would make them wrong are worth pinning directly: an import must not count as an export, prose must not count
/// as a definition, and a symbol that is not `T` must not be reported as interposed.
#[test]
fn surface_parsers_reject_the_near_misses() {
    let sample = "\
//! prose quoting `pub extern \"C\" fn` is not a definition
unsafe extern \"C\" {
    fn __errno_location() -> *mut c_int;
}
pub unsafe extern \"C\" fn malloc(size: usize) -> *mut c_void {
    unimplemented!()
}
pub extern \"C\" fn not_mangled() {}
";
    assert_eq!(defined_in(sample), ["malloc", "not_mangled"]);

    let nm = "\
0000000000012340 T malloc
0000000000012400 W weak_malloc
0000000000020000 D some_data
         U free
0000000000012340 t local_text
";
    assert_eq!(nm_defined(nm), ["malloc"], "only a global text symbol interposes");

    // The archive form, which is the one that broke first when I read it with cdylib field offsets: an
    // undefined reference carries no address, so `U malloc` is two fields and a three-field reader drops it.
    let archive = "\
mycrate-abcd.o:
0000000000000000 T malloc
                 U free
std-ef01.o:
                 U malloc
0000000000000010 W weak_free
";
    let parsed = nm_archive(archive);
    assert_eq!(
        parsed,
        [
            Symbol { member: "mycrate-abcd.o".into(), kind: "T".into(), name: "malloc".into() },
            Symbol { member: "mycrate-abcd.o".into(), kind: "U".into(), name: "free".into() },
            Symbol { member: "std-ef01.o".into(), kind: "U".into(), name: "malloc".into() },
            Symbol { member: "std-ef01.o".into(), kind: "W".into(), name: "weak_free".into() },
        ],
        "an import must parse, and must stay attached to the member that owns it"
    );
    assert_eq!(nm_archive_headers(archive), 2);
}

/// Ask the dynamic loader to put our artifact ahead of libc, then re-run this binary's child body.
#[test]
fn interposed_symbols_serve_a_real_process() {
    let so = artifact(SO_NAME).expect("a cdylib current with the ABI source, built if necessary");
    let out = Command::new(std::env::current_exe().expect("this test binary"))
        .arg("--exact")
        .arg(CHILD_TEST)
        .arg("--nocapture")
        .env(CHILD_ENV, &so)
        .env("LD_PRELOAD", &so)
        .output()
        .expect("spawn the preloaded child");
    let text =
        format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(
        out.status.success(),
        "the preloaded child exited {}; interposition or the refusal contract broke.\n{text}",
        out.status
    );
    assert!(text.contains("child saw"), "the child never ran its checks:\n{text}");
}

/// The child body. Only runs when the marker is set, so a plain `cargo test` on this binary does not claim to
/// have checked interposition when nothing was preloaded.
#[test]
fn abi_child_body_refuses_what_it_cannot_prove() {
    let Some(so) = std::env::var_os(CHILD_ENV) else {
        eprintln!(
            "skipped: not a preloaded child; driven by `interposed_symbols_serve_a_real_process`"
        );
        return;
    };
    // Under the preload these resolve to the definitions in the artifact named above, and the child's own
    // `std` allocations go to the same arena through the global allocator, which is the mixed traffic a real
    // process produces. Edition 2024 spells the block `unsafe extern`, which is the declaration that these are
    // resolved by the loader rather than checked at link time.
    unsafe extern "C" {
        fn malloc(n: usize) -> *mut core::ffi::c_void;
        fn free(p: *mut core::ffi::c_void);
        fn realloc(p: *mut core::ffi::c_void, n: usize) -> *mut core::ffi::c_void;
        fn malloc_usable_size(p: *mut core::ffi::c_void) -> usize;
    }
    assert!(
        Path::new(&so).exists(),
        "the parent named a preload that is not there: {}",
        so.display()
    );

    let mut stack_slot: u64 = 0;
    let foreign = &mut stack_slot as *mut u64 as *mut core::ffi::c_void;
    // 1. The refusal this port documents. glibc gives an unspecified answer here, so this is also the assertion
    // that detects a run where the preload did not take.
    let us = unsafe { malloc_usable_size(foreign) };
    assert_eq!(us, 0, "a stack address was recognised as one of our blocks");
    // 2. A foreign `free` is refused rather than followed, so it must return.
    unsafe { free(foreign) };
    // 3. A foreign `realloc` reports null instead of copying from an address it does not own.
    let moved = unsafe { realloc(foreign, 16) };
    assert!(moved.is_null(), "realloc followed a pointer it does not own");
    // 4. Our own memory still behaves: a live block reports room and survives a grow-and-free cycle.
    let p = unsafe { malloc(48) };
    assert!(!p.is_null(), "the arena refused a 48 byte request");
    let us = unsafe { malloc_usable_size(p) };
    assert!(us >= 48, "usable size {us} is short of the request");
    let q = unsafe { realloc(p, 4096) };
    assert!(!q.is_null() && unsafe { malloc_usable_size(q) } >= 4096, "growth lost room");
    unsafe { std::ptr::write_bytes(q as *mut u8, 0x5A, 4096) };
    assert_eq!(
        unsafe { *(q as *const u8).add(4095) },
        0x5A,
        "the grown block is shorter than reported"
    );
    unsafe { free(q) };
    // 5. A foreign pointer that was never ours stays the caller's: freeing it must not have touched the
    // stack slot it lives in.
    assert_eq!(stack_slot, 0, "free on a foreign address wrote through it");
    println!("child saw: refusal of a foreign address, and a live 4096 byte block");
}
