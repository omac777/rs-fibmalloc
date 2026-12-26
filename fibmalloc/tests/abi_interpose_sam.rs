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
//! The child body is the only place any entry point's *behaviour* is observed, because the symbols only exist in
//! a linked artifact. It started at four checks (refusal of a foreign address, foreign `free`, foreign
//! `realloc`, a live grow-and-free cycle) and now walks the whole published set: `cfree`, the aligned family
//! with the rule that separates `aligned_alloc` from `memalign`, the page-aligned pair and the round-up that
//! separates `valloc` from `pvalloc`, `posix_memalign`'s three rejection arms and its null-out-parameter rule,
//! and the pinned return conventions of `malloc_trim` and `mallopt`.
//!
//! Every assertion here was tested by breaking the thing it watches, because a consistency check that has never
//! failed is not yet evidence: renaming a `fn`, adding an entry to `EXPORTED` with no `fn` behind it, running
//! against an artifact built from different source, and injecting both a weak and a duplicate-strong `malloc`
//! into the archive all make the relevant test fail, each naming the offender.
//!
//! The behavioural mutations were run one per rebuild against the preloaded child, and 11 of 13 killed with the
//! assertion that fired named in the panic. Two survived, and both are equivalences rather than gaps, which is
//! recorded here so a later reader does not mistake a green run for a weak oracle or a red one for a regression:
//! dropping the explicit `alignment == 0` guard, and dropping `!alignment.is_power_of_two()`, both leave
//! `Layout::from_size_align` rejecting the same input with the same `EINVAL`, so no return-value probe can tell
//! the guard from the fall-through. The `Layout` behaviour is measured, not assumed. See the note at check 8 in
//! the child body.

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

/// The flag that makes an artifact emit a profile, named so a failure can point at the file that owes it.
///
/// This is a check, never an injection. Setting `RUSTFLAGS` *replaces* the `rustflags` array in
/// `.cargo/config.toml` instead of merging with it, so an injected flag silently deletes the wild linker and the
/// whole RVA22 feature list. Measured here with `cargo build -p fibmalloc-abi -vv`: with
/// `RUSTFLAGS="-C instrument-coverage"` the log carried 6 copies of `instrument-coverage` and zero of
/// `fuse-ld=wild`, zero of `target-feature=+zba`; the same build with no override carried 12 of each. Instrumentation
/// lives in that config file, where it merges and where every cargo subcommand reads it.
const INSTRUMENT_FLAG: &str = "-C instrument-coverage";
/// Where `config.toml` says profiles land, used when the variable is somehow unset. Relative to the repo root,
/// which is the parent of this crate's manifest directory.
const PROFILE_DIR: &str = "fcov-sam";

/// Whether an artifact carries LLVM coverage instrumentation, i.e. whether it can ever produce a profile.
///
/// Read the same way this file already reads symbol tables, with `nm`, rather than parsing ELF here. A file
/// without `__llvm_prf` symbols cannot write a profile no matter how much of its code runs, which is exactly how
/// an earlier coverage attempt came to report the whole ABI crate as absent instead of as untested: the run had
/// instrumented nothing the artifact could act on, and nothing noticed. Requiring it turns that silence into a
/// named failure, so a dropped line in `config.toml` cannot quietly shrink a coverage report.
fn instrumented(candidate: &Path) -> bool {
    match Command::new("nm").arg("--defined-only").arg(candidate).output() {
        Ok(out) if out.status.success() => {
            String::from_utf8_lossy(&out.stdout).contains("__llvm_prf")
        }
        _ => false,
    }
}

/// The directory profile files land in, created if needed, or `None` if there is no writable one.
///
/// Taken from `LLVM_PROFILE_FILE`, which cargo sets in the test process's environment from `config.toml`, so the
/// harness follows the project's setting instead of second-guessing it - including when a caller overrides the
/// path or when a caller's own runner points profiles at its run directory. Only the directory is reused; the
/// template is not, because the filename has to stay distinguishable per process.
fn profile_dir() -> Option<PathBuf> {
    let dir = match std::env::var("LLVM_PROFILE_FILE") {
        Ok(template) => {
            // The template's own directory is everything before the first component containing a `%` pattern.
            let path = PathBuf::from(template);
            let mut parent = path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
            while parent.components().next().is_some()
                && parent.file_name().is_some_and(|c| c.to_string_lossy().contains('%'))
            {
                parent = parent.parent().map(|p| p.to_path_buf()).unwrap_or_default();
            }
            if parent.as_os_str().is_empty() { PathBuf::from(".") } else { parent }
        }
        Err(_) => PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .map(|p| p.join(PROFILE_DIR))
            .unwrap_or_else(|| PathBuf::from(PROFILE_DIR)),
    };
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// The profile this test binary was compiled for.
///
/// The preloaded artifact must come from this profile and no other. Measured the hard way: an earlier
/// revision searched `debug` before `release` and ran the fallback build without `--release`, so a
/// `cargo test --release` run passed against a debug cdylib while reporting green, which is the same
/// class of false evidence as the weak-symbol binding below - the assertion runs, but on a build the
/// test did not ask for.
fn own_profile() -> &'static str {
    if cfg!(debug_assertions) { "debug" } else { "release" }
}

/// Directories to search, in preference order.
///
/// The running binary can sit at `target/debug/deps/test-<hash>` or, as it does under this workspace's
/// build-dir layout, at `target/debug/build/<pkg>/<hash>/out/test-<hash>`. Walking ancestors to the first
/// directory named `debug` or `release` finds the profile dir from either shape, and that is where cargo writes
/// the cdylib belonging to the same build as this test. `CARGO_TARGET_DIR` and the repository's own `target`
/// follow, because a `CARGO_TARGET_DIR` build and an in-tree build are different trees.
/// Only the directory for this binary's own profile is offered, so a build left over from the other profile
/// cannot be chosen silently.
fn searched_dirs() -> Vec<PathBuf> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let profile = own_profile();
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors() {
            if matches!(anc.file_name().and_then(|x| x.to_str()), Some("debug") | Some("release")) {
                if anc.file_name().and_then(|x| x.to_str()) == Some(profile) {
                    dirs.push(anc.to_path_buf());
                }
                break;
            }
        }
    }
    let add_profile = |base: PathBuf, out: &mut Vec<PathBuf>| out.push(base.join(profile));
    if let Ok(td) = std::env::var("CARGO_TARGET_DIR") {
        add_profile(PathBuf::from(td), &mut dirs);
    }
    if let Some(parent) = root.parent() {
        add_profile(parent.join("target"), &mut dirs);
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

/// Every workspace source that links into the artifact, newest file per crate.
///
/// The artifact is not only `fibmalloc-abi`'s code: it statically contains the facade and the core, and an
/// artifact built from older copies of those measures nothing about the sources on disk. This was measured as a
/// false green rather than reasoned about: with the gate comparing only the ABI source, a mutation of the facade
/// left a previously built `.so` looking current, the child ran the *unmutated* allocator, and every facade
/// mutant in the round reported SURVIVED while a hand-run of the very same mutant killed the child. The fix
/// cannot be "let cargo decide" - the nested build below is asked for only once something is judged stale, so a
/// gate that sees too little decides whether the battery runs at all. The walk covers whole `src` trees rather
/// than named files, so a new module cannot escape it.
fn newest_link_source_time() -> Option<std::time::SystemTime> {
    let parent = PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().map(PathBuf::from)?;
    /// Newest `.rs` mtime under `dir`, visited depth first without an external walker.
    fn newest(dir: &Path) -> Option<std::time::SystemTime> {
        let entries = std::fs::read_dir(dir).ok()?;
        let mut best: Option<std::time::SystemTime> = None;
        let mut newer = |t: std::time::SystemTime| {
            if best.is_none_or(|b| t > b) {
                best = Some(t);
            }
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if let Some(t) = newest(&path) {
                    newer(t);
                }
            } else if path.extension().is_some_and(|x| x == "rs")
                && let Some(t) = mtime(&path)
            {
                newer(t);
            }
        }
        best
    }
    ["fibmalloc-abi", "fibmalloc", "fibmalloc-core"]
        .iter()
        .map(|krate| parent.join(krate).join("src"))
        .filter_map(|dir| newest(&dir))
        .max()
}

/// Whether `so` can stand as evidence about the sources that build it. With no comparable source timestamp a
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
/// tests, verified by running exactly this call from inside a test and seeing it finish rather than block. It
/// carries `--release` when this binary is a release build, because otherwise the fallback manufactures exactly
/// the cross-profile substitution the search order was fixed to refuse. The explicit `FIBMALLOC_ABI_SO` override
/// applies to the cdylib only, and is taken on trust, staleness and profile included, because a caller that names
/// an artifact means that artifact and silently overriding it would make the escape hatch untrustworthy. The
/// archive is deliberately not overridable: the point of reading it is to learn something about *this* build, and
/// a hand-supplied `.a` would be a different experiment.
fn artifact(name: &str) -> Result<PathBuf, String> {
    if name == SO_NAME
        && let Ok(explicit) = std::env::var("FIBMALLOC_ABI_SO")
    {
        return Ok(PathBuf::from(explicit));
    }
    let src_time = newest_link_source_time();
    // The cdylib has to be instrumented, because a run against a silent artifact measures nothing and still
    // reports five green tests. The archive is exempt: it is read for symbol definitions, never executed.
    let usable = |p: &Path| name != SO_NAME || instrumented(p);
    let found = || {
        searched_dirs()
            .into_iter()
            .map(|d| d.join(name))
            .filter(|p| p.exists())
            .find(|p| current(p, src_time) && usable(p))
    };
    if let Some(hit) = found() {
        return Ok(hit);
    }
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let mut build = vec!["build".to_string()];
    if own_profile() == "release" {
        build.push("--release".to_string());
    }
    build.extend(["-p".to_string(), "fibmalloc-abi".to_string()]);
    let shown = format!("{cargo} {}", build.join(" "));
    // No `RUSTFLAGS` here, on purpose: see INSTRUMENT_FLAG. The nested build reads the same `config.toml` as its
    // parent, so it inherits the linker, the ISA features, and the instrumentation from one place.
    let out = Command::new(&cargo)
        .args(&build)
        .output()
        .map_err(|e| format!("`{shown}` could not start: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "`{shown}` failed with {}:\n{}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    found().ok_or_else(|| {
        format!(
            "`{shown}` succeeded but no current {name}{} for the {} profile appeared in the searched paths: {}",
            if name == SO_NAME { " (instrumented)" } else { "" },
            own_profile(),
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
    let mut cmd = Command::new(std::env::current_exe().expect("this test binary"));
    cmd.arg("--exact")
        .arg(CHILD_TEST)
        .arg("--nocapture")
        .env(CHILD_ENV, &so)
        .env("LD_PRELOAD", &so);
    // No `LLVM_PROFILE_FILE` is set here. Cargo already exported it from `.cargo/config.toml`, where the template
    // carries `%p`, so parent and child each get their own file without this test inventing a second naming
    // scheme next to the project's. What the test does owe the record is proof that the child's run survived as
    // data: an instrumented artifact that writes nothing leaves the ABI crate looking absent from a coverage
    // report rather than covered, which reads exactly like a pass in a summary table.
    // `spawn` is used rather than `output` because the check below needs the child's pid to find its profile, and
    // `Output` does not carry one. That switch has a trap worth naming: `Command::output` arranges piped stdout and
    // stderr for you, while `spawn` inherits them from the parent, so the child's `child saw` line reaches the
    // console and `out.stdout` comes back empty. Measured - the first version of this assertion failed with
    // "the child never ran its checks:" while the very same run printed the child's line just above it. Piping has
    // to be stated explicitly here.
    let child = cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn the preloaded child");
    let pid = child.id();
    let out = child.wait_with_output().expect("wait for the preloaded child");
    let text =
        format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(
        out.status.success(),
        "the preloaded child exited {}; interposition or the refusal contract broke.\n{text}",
        out.status
    );
    assert!(text.contains("child saw"), "the child never ran its checks:\n{text}");
    // Forward the child's reported measurements to this test's own output. The child is spawned with piped
    // stdout and `wait_with_output` swallows it, so a line printed only there exists in no log: not on the
    // console, not in the sweep report (the sweep keeps output only from runs that fail). §26 reports the
    // alignment it actually observed rather than asserting a value no oracle can decide, so that number has to
    // reach the record through here or it is an unmeasured claim wearing the language of a measurement.
    for line in text.lines() {
        if let Some(i) = line.find("measured, not asserted:") {
            eprintln!("{}", &line[i..]);
        }
    }
    if let Some(dir) = profile_dir() {
        let wrote = std::fs::read_dir(&dir)
            .map(|entries| {
                entries.flatten().any(|e| {
                    let name = e.file_name().to_string_lossy().to_string();
                    name.contains(&format!("-{pid}-")) && e.metadata().is_ok_and(|m| m.len() > 0)
                })
            })
            .unwrap_or(false);
        assert!(
            wrote,
            "the preloaded child (pid {pid}) left no non-empty profile named after it in {}; an \
             uninstrumented artifact cannot produce one, so the ABI surface is unmeasured rather than covered \
             - check `{INSTRUMENT_FLAG}` in .cargo/config.toml",
            dir.display()
        );
    }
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
        fn aligned_alloc(alignment: usize, size: usize) -> *mut core::ffi::c_void;
        // `memalign`, `valloc`, `pvalloc`, `malloc_trim`, and `mallopt` are deliberately NOT declared
        // here. This host's glibc exports them WEAK, and in a release build the RISC-V linker relaxes a
        // direct call to a statically-bound glibc reference (zero `R_RISCV_JUMP_SLOT` entries in the
        // linked test binary), so `LD_PRELOAD` cannot override the call and the assertions below would
        // exercise glibc instead of the artifact. A debug build *does* emit a jump slot for them, which
        // is why a debug-only run is a false green. They are resolved through `dlsym` at their use sites
        // instead; the full note is at `let memalign` below. `aligned_alloc` and `posix_memalign` are
        // strong glibc exports and keep a jump slot in both profiles, so they stay as direct externs.
        fn posix_memalign(
            memptr: *mut *mut core::ffi::c_void,
            alignment: usize,
            size: usize,
        ) -> core::ffi::c_int;
        // `calloc` is deliberately NOT declared here even though it is a strong glibc export, for a reason
        // measured on this build and distinct from the weak-symbol note above. rustc gives a direct `extern
        // "C" fn calloc` the allocator non-null contract, so in a release build LLVM constant-folds an inline
        // `calloc(..).is_null()` to `false` before it ever emits the call (verified: `--emit=llvm-ir` shows
        // the whole probe body reduce to `ret i1 false`, no `call @calloc` at all). That makes an overflow
        // assertion `assert!(calloc(...).is_null())` an unconditional release-profile panic and a
        // `assert!(!calloc(...).is_null())` a vacuous `assert!(true)`. A debug build keeps the call, which is
        // the second debug-green/release-red trap on this file. Resolving `calloc` to a function-pointer
        // variable through the `dlsym` route below hides the callee name from LLVM, so the real comparison
        // survives, and it is the same global-scope lookup the obsolete family uses. `malloc`, `realloc`,
        // `free`, and `malloc_usable_size` stay direct because the assertions on them do not depend on an
        // inline `.is_null()` surviving the fold in the cases below.
        fn dlsym(
            handle: *mut core::ffi::c_void,
            symbol: *const core::ffi::c_char,
        ) -> *mut core::ffi::c_void;
        // `__errno_location` is the glibc accessor for the calling thread's `errno`. The ABI crate's
        // `set_errno` writes through this exact symbol, so reading it back is the only way a child
        // assertion can see a refused grant at all - the entry points return null on failure, and null
        // alone cannot tell an honest `ENOMEM` from a stale value left by a libc call before it. A
        // `set_errno` arm removed from the artifact is otherwise invisible to a pointer-only witness.
        fn __errno_location() -> *mut core::ffi::c_int;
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

    // 6. `cfree` is documented as an alias for `free` kept for old callers. It cannot appear in the `extern`
    // block above, and that is a measured fact rather than an oversight: this host's `libc.so.6` exports no
    // `cfree` at all (`nm -D --defined-only /lib64/lp64d/libc.so.6` finds none), so declaring it would make the
    // test binary fail to *link*. Resolving it through the global lookup scope is therefore both the only route
    // and the sharper oracle: a null here means the artifact is not what answers, and a hit proves our export
    // is serving a symbol no system library provides.
    let r = unsafe { malloc(64) };
    assert!(!r.is_null(), "the arena refused a 64 byte request");
    assert!(
        unsafe { malloc_usable_size(r) } >= 64,
        "a live 64 byte block did not report its room before cfree"
    );
    // `RTLD_DEFAULT` on glibc is the cast of -1 to a pointer: search the global scope in load order.
    let rtld_default = -1isize as *mut core::ffi::c_void;
    let cfree_name = b"cfree\0";
    let addr = unsafe { dlsym(rtld_default, cfree_name.as_ptr() as *const core::ffi::c_char) };
    assert!(
        !addr.is_null(),
        "no cfree in the running process: the artifact's export is not serving the lookup"
    );
    let cfree: extern "C" fn(*mut core::ffi::c_void) =
        unsafe { core::mem::transmute::<*mut core::ffi::c_void, extern "C" fn(_)>(addr) };
    cfree(foreign);
    cfree(r);
    assert_eq!(
        unsafe { malloc_usable_size(r) },
        0,
        "cfree returned without releasing a block we handed out"
    );

    // 6b. The obsolete aligned/page family and the two informational tunables are resolved through
    // `dlsym`, not declared in the `extern` block. This is the same route section 6 uses for `cfree`, and
    // here it is load-bearing for a measured reason: this host's glibc exports `memalign`, `valloc`,
    // `pvalloc`, `malloc_trim`, and `mallopt` as WEAK symbols. In a release build the RISC-V linker
    // resolves a direct `extern "C"` call against that static weak definition, so the test binary carries
    // zero `R_RISCV_JUMP_SLOT` relocations for them and `LD_PRELOAD` never gets a chance to override (a
    // debug build does emit the jump slot, which is the whole debug-green/release-red trap this note
    // exists to stop). A `dlsym(RTLD_DEFAULT, ...)` lookup runs at call time against the global scope in
    // load order, and the preload is first, so it returns *our* export. That makes every assertion below
    // exercise the artifact in both profiles. A null resolution would mean the artifact is not in the
    // lookup scope at all, and a fall-through to glibc is caught downstream too (measured on this host:
    // without the preload a `dlsym`-resolved `mallopt(1, 1)` returns glibc's 1, not our 0, and
    // `memalign(24, 48)` returns a live pointer, not null), so these remain load-order checks.
    let resolve = |name: *const core::ffi::c_char| -> *mut core::ffi::c_void {
        unsafe { dlsym(rtld_default, name) }
    };
    let addr_memalign = resolve(c"memalign".as_ptr());
    let addr_valloc = resolve(c"valloc".as_ptr());
    let addr_pvalloc = resolve(c"pvalloc".as_ptr());
    let addr_malloc_trim = resolve(c"malloc_trim".as_ptr());
    let addr_mallopt = resolve(c"mallopt".as_ptr());
    let addr_calloc = resolve(c"calloc".as_ptr());
    assert!(
        !addr_memalign.is_null()
            && !addr_valloc.is_null()
            && !addr_pvalloc.is_null()
            && !addr_malloc_trim.is_null()
            && !addr_mallopt.is_null()
            && !addr_calloc.is_null(),
        "a weak glibc symbol was absent from the lookup scope: the preload is not serving it"
    );
    let memalign: extern "C" fn(usize, usize) -> *mut core::ffi::c_void =
        unsafe { core::mem::transmute(addr_memalign) };
    let valloc: extern "C" fn(usize) -> *mut core::ffi::c_void =
        unsafe { core::mem::transmute(addr_valloc) };
    let pvalloc: extern "C" fn(usize) -> *mut core::ffi::c_void =
        unsafe { core::mem::transmute(addr_pvalloc) };
    let malloc_trim: extern "C" fn(usize) -> core::ffi::c_int =
        unsafe { core::mem::transmute(addr_malloc_trim) };
    let mallopt: extern "C" fn(core::ffi::c_int, core::ffi::c_int) -> core::ffi::c_int =
        unsafe { core::mem::transmute(addr_mallopt) };
    // calloc via the indirect pointer too: see the extern-block note. An indirect call has no callee name for
    // LLVM to attach the allocator non-null attribute to, so `.is_null()` is not folded away in release.
    let calloc: extern "C" fn(usize, usize) -> *mut core::ffi::c_void =
        unsafe { core::mem::transmute(addr_calloc) };

    // 6c. `malloc` and `realloc` get the same indirect binding, but for the assertion *direction*, not for
    // interposition. The note above records that a direct allocator call carries an inferred non-null return in
    // the release profile, so `assert!(malloc(n).is_null())` folds to `assert!(false)` and becomes an
    // unconditional release-profile panic, while `assert!(!malloc(n).is_null())` folds to `assert!(true)` and
    // proves nothing. §1-§16 only ever assert the positive direction on these two entry points, which is why
    // they stayed direct; §17 and onward assert that a refusal really returns null, so they must not be direct.
    // Interposition itself is unaffected either way, and §1 still detects a run where the preload did not take.
    let addr_malloc = resolve(c"malloc".as_ptr());
    let addr_realloc = resolve(c"realloc".as_ptr());
    assert!(
        !addr_malloc.is_null() && !addr_realloc.is_null(),
        "malloc/realloc were absent from the lookup scope, so the preload is not serving them"
    );
    let malloc_i: extern "C" fn(usize) -> *mut core::ffi::c_void =
        unsafe { core::mem::transmute(addr_malloc) };
    let realloc_i: extern "C" fn(*mut core::ffi::c_void, usize) -> *mut core::ffi::c_void =
        unsafe { core::mem::transmute(addr_realloc) };

    // 7. The aligned family, and the one rule that separates `aligned_alloc` from `memalign`. `aligned_alloc`
    // requires `size` to be a multiple of `alignment`; `memalign` is the older spelling and does not. The same
    // (64, 196) pair must therefore be refused by the first and served by the second, which is what pins that
    // the two entry points were not collapsed into one body.
    assert!(
        unsafe { aligned_alloc(64, 196) }.is_null(),
        "aligned_alloc accepted a size that is not a multiple of the alignment"
    );
    let a = unsafe { aligned_alloc(64, 192) };
    assert!(!a.is_null(), "aligned_alloc refused a conforming request");
    assert_eq!(a as usize % 64, 0, "aligned_alloc did not honour the alignment it accepted");
    let m = memalign(64, 196);
    assert!(!m.is_null(), "memalign refused a size only aligned_alloc restricts");
    assert_eq!(m as usize % 64, 0, "memalign did not align");
    unsafe { free(a) };
    unsafe { free(m) };

    // 7c. A zero-size *conforming* request must become a real block, not a dangling address. `aligned_alloc(64,
    // 0)` passes the C11 size rule (0 is a multiple of 64), so it reaches `allocate_aligned`, which raises the
    // size to 1 with `size.max(1)` before building the layout. Without that raise the facade's `alloc_in` sees
    // size 0 and returns the empty-layout answer: a small non-null pointer that our `malloc_usable_size` reports
    // as 0. So `usable >= 1` is the only assertion that separates "a block was granted" from "an address was
    // invented", and it is what a removed clamp breaks (the pointer stays non-null on every pointer-only check).
    let z = unsafe { aligned_alloc(64, 0) };
    assert!(!z.is_null(), "aligned_alloc(64, 0) refused where non-null was promised");
    assert!(
        unsafe { malloc_usable_size(z) } >= 1,
        "aligned_alloc(64, 0) gave a pointer with 0 usable bytes, so it is a dangling address rather than a block"
    );
    unsafe { free(z) };

    // 8. A non-power-of-two alignment is refused by both spellings, and 0 is refused rather than taken as
    // "no constraint". Note for anyone who mutates these arms and sees the test survive: they are redundant by
    // construction, not untested. `allocate_aligned` builds a `Layout`, and `Layout::from_size_align` rejects
    // every non-power-of-two alignment (measured: `from_size_align(48, 24)` is an error) and reports 0 as not a
    // power of two, so the fall-through refuses with the same `EINVAL` the guard does. No probe on the return
    // value can separate the two arms; the assertions below pin the contract, which is what a caller sees.
    assert!(
        unsafe { aligned_alloc(24, 48) }.is_null(),
        "aligned_alloc accepted a non-power-of-two alignment"
    );
    assert!(memalign(24, 48).is_null(), "memalign accepted a non-power-of-two alignment");
    assert!(memalign(0, 48).is_null(), "a zero alignment was treated as no constraint");

    // 8b. An alignment below the C floor is *raised*, not refused, which is a different policy from the one
    // above and currently unobserved. `memalign(4, 64)` is a legal C call: the contract asks for at least
    // 4-byte alignment, the implementation clamps to `C_ALIGN`, and delivering 16-byte alignment satisfies it.
    // A future edit that rejected sub-floor alignments instead of raising them would return null and fail here.
    let sub = memalign(4, 64);
    assert!(!sub.is_null(), "an alignment below the C floor was refused instead of raised");
    assert!(
        sub as usize % 4 == 0,
        "memalign(4, 64) returned a pointer that is not even 4-byte aligned"
    );
    // The floor is the whole point of this case and the assertion above cannot see it: `memalign(4, 64)` with
    // the `align.max(C_ALIGN)` clamp removed keeps a 4-byte layout, the facade honours the request exactly, and
    // the payload lands eight bytes above a 32-byte-aligned grant start - 8-aligned, satisfying `% 4 == 0`, but
    // not the documented 16. No facade test reports the loss either, because 4 is the alignment the facade was
    // asked for; only this C-floor comparison, on the entry point that is supposed to raise it, separates the
    // clamp being present from it being gone.
    assert!(
        sub as usize % 16 == 0,
        "memalign(4, 64) was not raised to the C alignment floor of 16, so `align.max(C_ALIGN)` is not happening"
    );
    assert!(
        unsafe { malloc_usable_size(sub) } >= 64,
        "the raised-alignment block is short of the request"
    );
    unsafe { free(sub) };

    // 9. The page-aligned pair. `valloc` aligns to a page without touching the size; `pvalloc` rounds the size
    // up to whole pages, and that rounding is the *only* documented difference between them, so it has to be
    // observable here or one of the two entry points is decorative. Measured on this build: `valloc(1025)`
    // reports 4096 usable and `pvalloc(1025)` reports 8192, so 1025 - one past a half page - is the input that
    // separates them. An assertion of "at least a page" would pass for both, which is why it is the strict
    // inequality that carries the claim.
    let v = valloc(1025);
    assert!(!v.is_null(), "valloc refused a small request");
    assert_eq!(v as usize % fibmalloc::config::PAGE_SIZE, 0, "valloc was not page aligned");
    let v_us = unsafe { malloc_usable_size(v) };
    assert!(v_us >= 1025, "valloc reported {v_us} bytes for a 1025 byte request");
    let pv = pvalloc(1025);
    assert!(!pv.is_null(), "pvalloc refused a small request");
    assert_eq!(pv as usize % fibmalloc::config::PAGE_SIZE, 0, "pvalloc was not page aligned");
    let pv_us = unsafe { malloc_usable_size(pv) };
    assert!(
        pv_us > v_us,
        "pvalloc(1025) gave {pv_us} usable and valloc(1025) gave {v_us}: the round-up to a whole page is \
         not happening, so the two entry points are the same function"
    );
    unsafe { free(v) };
    unsafe { free(pv) };

    // 10. The `checked_add` in `pvalloc` is load-bearing, and this input is the one that shows it. The rounding
    // is `(size + page - 1) & !(page - 1)`, so on `usize::MAX - 1` a wrapping implementation computes
    // (MAX + 4094) mod 2^64 = 4093, and `4093 & !4095` = 0. Zero is not a refusal: `allocate_aligned` clamps
    // the size with `size.max(1)`, so the wrap turns a request that cannot be satisfied into a live page-aligned
    // block of about a page. The checked version returns `None` and nulls the pointer instead, so null here is
    // what separates an honest refusal from a silent 64-bit fold. Verified by mutation: replacing `checked_add`
    // with `wrapping_add` makes this assert fail, and no other assertion in the file fires.
    assert!(
        pvalloc(usize::MAX - 1).is_null(),
        "pvalloc served a size at the top of the address space instead of refusing it"
    );

    // 11. `posix_memalign` reports a code instead of a pointer, and the documented rule is that `*memptr` is
    // nulled on *both* failures. Three separate rejection arms are distinguished: a null out-parameter (which
    // must not be written), an alignment that is a power of two but smaller than a pointer (the
    // multiple-of-`sizeof(void *)` test), and an alignment that is not a power of two at all.
    let mut out: *mut core::ffi::c_void = 0x1234 as *mut core::ffi::c_void;
    assert_eq!(
        unsafe { posix_memalign(core::ptr::null_mut(), 64, 64) },
        22,
        "posix_memalign did not reject a null out-parameter"
    );
    let rc = unsafe { posix_memalign(&mut out, 4, 64) };
    assert_eq!(rc, 22, "posix_memalign accepted a sub-pointer alignment");
    assert!(out.is_null(), "EINVAL left the out-parameter untouched");
    let mut out2: *mut core::ffi::c_void = 0x1234 as *mut core::ffi::c_void;
    assert_eq!(
        unsafe { posix_memalign(&mut out2, 24, 64) },
        22,
        "posix_memalign accepted a non-power-of-two alignment"
    );
    assert!(out2.is_null(), "a refused alignment left a junk out-parameter");
    let mut out3: *mut core::ffi::c_void = 0x1234 as *mut core::ffi::c_void;
    assert_eq!(
        unsafe { posix_memalign(&mut out3, 0, 64) },
        22,
        "posix_memalign accepted a zero alignment"
    );
    assert!(out3.is_null(), "a zero alignment left a junk out-parameter");
    let mut good: *mut core::ffi::c_void = core::ptr::null_mut();
    assert_eq!(
        unsafe { posix_memalign(&mut good, 64, 192) },
        0,
        "posix_memalign refused a conforming request"
    );
    assert!(
        !good.is_null() && good as usize % 64 == 0,
        "posix_memalign delivered an unaligned block"
    );
    unsafe { free(good) };

    // 12. `calloc(n, nmemb)` is documented to check the product, and the doc names the reason: a wrapping
    // multiply would hand back a small block plus a large zeroed region to write into. Only the second pair
    // below proves that, and the difference matters for anyone who re-runs these mutations. `usize::MAX * 2`
    // wraps to `MAX - 1`, which is still a huge size, so a wrapping build refuses it too - for the wrong reason
    // - and the assertion passes vacuously. `2^32 * 2^32` wraps to exactly 0, which `size.max(1)` turns into a
    // live one-byte block, so that is the input that separates a checked multiply from any other arithmetic.
    // Verified: replacing `checked_mul` with `wrapping_mul` fails at the second assertion and not the first.
    // Both calls go through the `calloc` function pointer resolved above, not a direct extern. That is not
    // stylistic: a direct `calloc(..).is_null()` is constant-folded to `false` by LLVM in the release profile
    // (see the extern-block note), so an inline overflow assertion would panic unconditionally and the
    // `!seed.is_null()` reuse checks below would collapse to `assert!(true)`. Bound to a pointer the call is
    // opaque, the comparison is real, and both profiles agree. Measured on this build: with the pointer form
    // the release child passes both assertions; with the direct-extern form it panicked at the first one while
    // an in-process `let stored = calloc(usize::MAX, 2)` on the very next line still reported `0x0`.
    assert!(
        calloc(usize::MAX, 2).is_null(),
        "calloc returned a block for a product that overflows"
    );
    assert!(calloc(1 << 32, 1 << 32).is_null(), "calloc wrapped a 2^64 product into an allocation");
    // Zero-fill is only evidence if the extent was reused, because a freshly mapped page is already zero. Same
    // trap recorded for the facade's `try_alloc_zeroed`: plant a pattern, free it, then ask `calloc` for the
    // identical shape and check every byte. Measured here rather than assumed - dropping `alloc_zeroed` for
    // `alloc` reports 4096 of 4096 bytes non-zero with `extent reused: true`, so the reuse did happen and the
    // assertion is not leaning on the OS handing back clean pages.
    let seed = calloc(64, 64);
    assert!(!seed.is_null(), "calloc refused a 4096 byte request");
    unsafe { std::ptr::write_bytes(seed as *mut u8, 0xA5, 4096) };
    unsafe { free(seed) };
    let cz = calloc(64, 64);
    assert!(!cz.is_null(), "the reused extent was refused by calloc");
    let bytes = unsafe { std::slice::from_raw_parts(cz as *const u8, 4096) };
    let nonzero = bytes.iter().filter(|b| **b != 0).count();
    assert_eq!(
        nonzero,
        0,
        "{} of 4096 bytes from calloc(64,64) are not zero (extent reused: {})",
        nonzero,
        cz == seed
    );
    assert!(
        unsafe { malloc_usable_size(cz) } >= 4096,
        "the calloc block is shorter than the product it was asked for"
    );
    unsafe { free(cz) };

    // 13. `realloc(p, 0)` frees and returns null. This is upstream's behaviour and the C standard's permission,
    // and it diverges from glibc, which returns a fresh minimum block - the module docs record that as a
    // decision rather than an accident, so it is pinned here or a later "compatibility fix" silently changes it.
    // The released half is what makes the null meaningful: the block must read as gone.
    let z = unsafe { malloc(96) };
    assert!(!z.is_null(), "the arena refused a 96 byte request");
    let zr = unsafe { realloc(z, 0) };
    assert!(zr.is_null(), "realloc(p, 0) returned a block instead of freeing");
    assert_eq!(
        unsafe { malloc_usable_size(z) },
        0,
        "realloc(p, 0) returned null but kept the original block live"
    );

    // 14. Alignment survives `realloc`. The ABI keeps no record of the alignment a block was created with, so it
    // derives a lower bound from the pointer's own low zero bits. The case the helper's comment calls out by
    // name is `posix_memalign(64, n)` followed by a growth: a plain realloc that re-allocated at the C default
    // would hand back an 8- or 16-aligned block and satisfy the size while breaking the alignment, which POSIX
    // forbids. Content has to come along too, so both halves are checked on the same block.
    let mut wide: *mut core::ffi::c_void = core::ptr::null_mut();
    assert_eq!(
        unsafe { posix_memalign(&mut wide, 64, 32) },
        0,
        "posix_memalign(64, 32) was refused"
    );
    unsafe { std::ptr::write_bytes(wide as *mut u8, 0x3C, 32) };
    // Grow well past the tier so this cannot succeed by staying in place.
    let rewiden = unsafe { realloc(wide, 65536) };
    assert!(!rewiden.is_null(), "realloc of an aligned block was refused");
    assert_eq!(
        rewiden as usize % 64,
        0,
        "realloc dropped the 64-byte alignment the block was created with"
    );
    assert_eq!(
        unsafe { *(rewiden as *const u8).add(31) },
        0x3C,
        "realloc of an aligned block lost its contents"
    );
    assert!(
        unsafe { malloc_usable_size(rewiden) } >= 65536,
        "the realigned block is shorter than the request"
    );
    unsafe { free(rewiden) };

    // 15. The two informational entry points have pinned return conventions: `malloc_trim` always reports 1
    // (the glibc "work was attempted" convention, and a caller that branches on 0 would take a failure path we
    // never signal) and `mallopt` rejects every option with 0, because the port has no runtime tunables. glibc
    // returns 1 for an option it knows, so this is also a load-order check rather than only a contract check.
    assert_eq!(malloc_trim(0), 1, "malloc_trim did not report the documented convention");
    // Row 7: the C contract for the introspection entry at null. glibc answers 0 for `malloc_usable_size(NULL)`
    // and the port's own Rust entry promises the same, but the facade unit's null cell reaches the Rust function,
    // not the exported symbol, so without this line the shim's null guard has no oracle through the ABI.
    assert_eq!(
        unsafe { malloc_usable_size(core::ptr::null_mut()) },
        0,
        "malloc_usable_size at null answers 0"
    );
    assert_eq!(mallopt(1, 1), 0, "mallopt accepted an option; the port has no runtime tunables");
    assert_eq!(
        mallopt(4, 8192),
        0,
        "mallopt accepted M_MMAP_THRESHOLD, which the arena cannot honour"
    );

    // 16. A grant the arena cannot satisfy is reported as `errno == ENOMEM`, not merely a null pointer. The
    // input is machine-independent. With the C-floor clamp forcing align 16, the facade asks the arena for
    // `size + TAG_SIZE + align = size + 24` bytes, and `Arena::allocate` refuses any `n > usize::MAX >> 1` at
    // its ceiling *before* it touches the address space, so this does not depend on installed RAM or VA (the
    // same reasoning as the facade's exhaustion test). `size = isize::MAX - 19` is the middle of the window
    // where the layout is still legal - its 16-rounded size `isize::MAX - 15` fits under `isize::MAX`, so
    // `Layout::from_size_align` accepts it and the refusal is not `EINVAL` - while the grant `isize::MAX + 5`
    // is over the arena ceiling, so the null comes from `ENOMEM` and not from a bad-layout rejection.
    //
    // `errno` is poisoned to 0 first: the unmutated code overwrites it with 12, while a `set_errno(ENOMEM)` arm
    // removed from the artifact leaves the 0 and fails the assertion. Without the poison a stale 12 from some
    // earlier libc call could make the mutant look killed when nothing was written.
    unsafe { *__errno_location() = 0 };
    let oom = memalign(16, isize::MAX as usize - 19);
    assert!(oom.is_null(), "memalign served a request past the arena ceiling");
    assert_eq!(
        unsafe { *__errno_location() },
        12,
        "a refused grant returned null but did not set errno to ENOMEM (12)"
    );

    // 16b. `posix_memalign` carries the same refusal as a *return code*, and the code must distinguish
    // exhaustion from a bad argument. Same ceiling input; the rc is `ENOMEM` (12), not `EINVAL` (22) and not
    // success (0), and the out-parameter is still nulled.
    let mut oom_out: *mut core::ffi::c_void = 0x1234 as *mut core::ffi::c_void;
    let rc = unsafe { posix_memalign(&mut oom_out, 16, isize::MAX as usize - 19) };
    assert_eq!(
        rc, 12,
        "posix_memalign reported {rc} for a request past the arena ceiling, expected ENOMEM (12)"
    );
    assert!(oom_out.is_null(), "posix_memalign reported ENOMEM but left the out-parameter set");

    // 17. `malloc`'s own exhaustion arm. §16 reaches `ENOMEM` through `memalign`, which is a different writer:
    // `allocate_aligned`, not `malloc`. So the entry point a C program actually calls most can lose its refusal
    // reporting and the sweep cannot see it, which is what "malloc grant failure leaves errno stale" measured.
    // Same machine-independent ceiling input as §16, so the null comes from the arena's `n > usize::MAX >> 1`
    // ceiling and not from a layout rejection.
    unsafe { *__errno_location() = 0 };
    let big = malloc_i(isize::MAX as usize - 19);
    assert!(big.is_null(), "malloc served a request past the arena ceiling");
    assert_eq!(
        unsafe { *__errno_location() },
        12,
        "malloc returned null for an unsatisfiable grant without reporting ENOMEM (12)"
    );

    // 18. An illegal layout is refused with a null address, not invented.
    //
    // Two things had to be measured before this assertion could be written as a witness for the gap named
    // "malloc invented an address for an illegal layout", and both change what it is worth.
    //
    // First, the input. Measured on this target: `Layout::from_size_align` accepts up to `0x7ffffffffffffff0` at
    // alignment 16, so `usize::MAX` is over its size limit and `c_layout` answers `None` for it. That is the arm
    // this mutant edits. It is a different arm from §17's: `isize::MAX - 19` (= `0x7fffffffffffffec`) is *inside*
    // the layout limit, which is why that request reaches the arena and is refused there, and why `isize::MAX`
    // itself would have been the wrong choice here - it is over the limit and would have tested this arm by
    // accident while leaving §17's to itself.
    //
    // The mutant's shape is what makes this assertible at all. `c_layout(1)` is
    // `Layout::from_size_align(1, C_ALIGN)`, an infallible conversion, so the `unwrap` in the replacement never
    // panics: the mutant really does return a live 1-byte block where the contract requires a refusal, and a
    // caller that trusts the null-on-failure convention writes past it. And because the replacement sits in the
    // `None` arm, a size that reaches it is already illegal and never gets to the arena, so this edit cannot
    // turn §17's legal-but-impossible request into a success. That is why 17 and 18 are separate assertions.
    assert!(
        malloc_i(usize::MAX).is_null(),
        "malloc handed out an address for a layout no one can own"
    );

    // 19. `calloc`'s overflow arm is a *distinct* writer from its grant-failure arm below. The product check
    // returns early, so nothing reaches the arena and nothing else can report for it.
    unsafe { *__errno_location() = 0 };
    let ov = calloc(usize::MAX, 2);
    assert!(ov.is_null(), "calloc returned a block for a product that overflows");
    assert_eq!(
        unsafe { *__errno_location() },
        12,
        "calloc's overflow arm returned null without reporting ENOMEM (12)"
    );

    // 20. `calloc`'s grant-failure arm, which §12 reaches only with a product that overflows. `calloc(1, n)`
    // multiplies exactly, so the product is legal and the null can only come from the ceiling.
    unsafe { *__errno_location() = 0 };
    let cg = calloc(1, isize::MAX as usize - 19);
    assert!(cg.is_null(), "calloc served a request past the arena ceiling");
    assert_eq!(
        unsafe { *__errno_location() },
        12,
        "calloc returned null for an unsatisfiable grant without reporting ENOMEM (12)"
    );

    // 21. `realloc(NULL, n)` allocates. §3 only calls `realloc` on a foreign non-null pointer, which is refused,
    // so the branch is unreachable from it and the whole C idiom could answer null - which every caller reads as
    // an allocation failure - without anything observing it. The payload is written through the returned address,
    // so a null or bogus answer faults or mismatches rather than passing quietly.
    let rn = realloc_i(core::ptr::null_mut(), 64);
    assert!(!rn.is_null(), "realloc(NULL, 64) refused instead of allocating");
    assert!(
        unsafe { malloc_usable_size(rn) } >= 64,
        "realloc(NULL, 64) gave a block shorter than the request"
    );
    unsafe { std::ptr::write_bytes(rn as *mut u8, 0x77, 64) };
    assert_eq!(unsafe { *(rn as *const u8).add(63) }, 0x77, "realloc(NULL, 64) payload is not writable");
    unsafe { free(rn) };

    // 21b. And the rule holds at zero, which is the only input that tests the branch rather than the outcome.
    // Measured from the sweep: `realloc(NULL, 64)` with the ABI's null branch deleted still returns a live block,
    // because the fall-through reaches `Allocator::realloc_ptr`, which has its *own* null-means-allocate arm at
    // `fibmalloc/src/lib.rs:486`. Two independent implementations of the same C rule, so no non-zero size can
    // tell the branch being present from the branch being absent.
    //
    // `realloc(NULL, 0)` can. Unmutated it delegates to `malloc(0)`, and §25 pins that as a usable block. Deleted,
    // the call falls to the `size == 0` arm, which frees the null argument (a no-op) and returns null. So this is
    // the input where the two routes disagree, and it is not chosen to suit the mutant: the port documents
    // `realloc(null, n)` as allocating, as C requires, and §25 documents `malloc(0)` as a block. A null answer
    // here is the two documented rules contradicting each other, which a caller reads as an allocation failure
    // for a request the same library satisfies.
    let r0 = realloc_i(core::ptr::null_mut(), 0);
    assert!(
        !r0.is_null(),
        "realloc(NULL, 0) refused where malloc(0) delivers a block, so the null branch is not delegating to \
         malloc for every size"
    );
    unsafe { free(r0) };

    // 22. A successful `realloc(p, 0)` reports nothing. The zero-size branch frees the block and answers null,
    // and the documentation states errno is *left alone* so a caller that checks errno after a null `realloc`
    // can still tell this apart from an exhaustion. §13 asserts the null and the released block, both of which
    // the branch still satisfies when the fall-through rewrites errno, so it reads no errno at all. Poisoning to
    // 0 makes a written 12 the only way this fails.
    let small = malloc_i(64);
    assert!(!small.is_null(), "the arena refused a 64 byte request");
    unsafe { *__errno_location() = 0 };
    let freed = realloc_i(small, 0);
    assert!(freed.is_null(), "realloc(p, 0) returned a block instead of freeing");
    assert_eq!(
        unsafe { *__errno_location() },
        0,
        "realloc(p, 0) reported a failure for a request it completed, so a caller cannot tell it from an \
         exhaustion"
    );

    // 23. `realloc`'s grant-failure arm on a block it really owns, which no section reaches today: §13 only
    // grows a block to 65536, a request the arena satisfies.
    let live = malloc_i(64);
    assert!(!live.is_null(), "the arena refused a 64 byte request");
    unsafe { *__errno_location() = 0 };
    let refused = realloc_i(live, isize::MAX as usize - 19);
    assert!(refused.is_null(), "realloc served a request past the arena ceiling");
    assert_eq!(
        unsafe { *__errno_location() },
        12,
        "a refused grow returned null without reporting ENOMEM (12)"
    );

    // 24. `memalign`'s bad-alignment arm reports EINVAL, not just a null.
    //
    // The reason this needs an errno read, and not the null check §8 already has, is recorded in §8's own
    // comment: `Layout::from_size_align` rejects a non-power-of-two and a zero alignment anyway, so the
    // fall-through refuses with the same null the guard does and no return-value probe can separate the two
    // arms. If the guard's `set_errno(EINVAL)` is deleted the assertions in §8 still pass, for that reason.
    // The errno read below is the only thing that can, and the sweep for "memalign bad alignment leaves errno
    // stale" is what decides whether it does.
    unsafe { *__errno_location() = 0 };
    assert!(memalign(24, 48).is_null(), "memalign accepted a non-power-of-two alignment");
    assert_eq!(
        unsafe { *__errno_location() },
        22,
        "memalign refused a non-power-of-two alignment without reporting EINVAL (22)"
    );

    // 25. `c_layout`'s `.max(1)` is what makes `malloc(0)` a block rather than the dangling address the Rust
    // path hands out for a zero-sized layout. Nothing in §1-§24 ever asked `malloc` or `calloc` for zero: §7c's
    // zero-size case is `aligned_alloc(64, 0)`, which reaches the arena through `allocate_aligned` and so never
    // touches `c_layout`.
    //
    // The size bound is deliberately `>= 1`, not `== 1`. `malloc_usable_size` reports the room left in the
    // grant, and a 1-byte request is served out of a class, so the answer is a class's worth of slack rather
    // than 1. Pinning the exact figure would fail the day the class table changes for an unrelated reason, and
    // the claim this assertion carries is only that the caller receives a block it can actually write one byte
    // into - which is what a zero-size `malloc` is for in C, and what a zero-sized Rust layout is not.
    let z0 = malloc_i(0);
    assert!(!z0.is_null(), "malloc(0) refused instead of delivering a usable block");
    assert!(
        unsafe { malloc_usable_size(z0) } >= 1,
        "malloc(0) delivered a block that cannot hold a byte"
    );
    unsafe { std::ptr::write_bytes(z0 as *mut u8, 0x11, 1) };
    assert_eq!(unsafe { *(z0 as *const u8) }, 0x11, "malloc(0) payload is not writable");
    unsafe { free(z0) };
    let z1 = calloc(0, 77);
    assert!(!z1.is_null(), "calloc(0, 77) refused instead of delivering a usable block");
    assert!(
        unsafe { malloc_usable_size(z1) } >= 1,
        "calloc(0, 77) delivered a block that cannot hold a byte"
    );
    unsafe { free(z1) };

    // 26. The alignment-preservation ceiling, measured rather than asserted.
    //
    // The gap "preserved_align clamp dropped" has no value oracle, and this section is the measurement that
    // shows why rather than a probe that quietly fails to be one. `preserved_align` clamps the alignment a
    // `realloc` will preserve into `[C_ALIGN, ALIGN_PRESERVE_MAX]`. Dropping the upper end changes the layout
    // passed to the facade, and the facade places the payload at `round_up(grant + TAG_SIZE, align)` with the
    // grant sized `size + TAG_SIZE + align`, so the payload's low bits depend on where in the arena the grant
    // landed - which a caller cannot control. §14 asserts `rewiden % 64 == 0` on a 64-byte block, which the
    // clamp cannot break in either direction, and that is why the gap register calls §14 clamp-invariant. An
    // assertion keyed to the ceiling itself would be a claim about where the grant happened to land, not about
    // the clamp: a growth past it forces a fresh grant, so any residue past the requested alignment is luck.
    //
    // So: grow a widely aligned block past the ceiling and report the answer. This asserts nothing about the
    // residue on purpose. What it earns is the distribution. It does not reach a log by itself: the parent pipes
    // the child's stdout into a string it only asserts over, and the sweep keeps output only from runs that fail.
    // So the parent forwards this line (see the loop above) and the row-12 evidence writer records it under
    // `measure`, which is the measurement a future claim about this arm has to be checked against.
    let mut tall: *mut core::ffi::c_void = core::ptr::null_mut();
    assert_eq!(
        unsafe { posix_memalign(&mut tall, 4096, 64) },
        0,
        "posix_memalign(4096, 64) was refused"
    );
    let rt = realloc_i(tall, 65536);
    assert!(!rt.is_null(), "realloc of a page-aligned block was refused");
    let mask = rt as usize & (rt as usize).wrapping_neg();
    println!(
        "measured, not asserted: realloc past ALIGN_PRESERVE_MAX (4096) kept the 4096-byte block's derived \
         alignment at lowbit {mask}; this is a distribution sample, so it is reported rather than pinned"
    );
    unsafe { free(rt) };

    println!(
        "child saw: refusal of a foreign address, a live 4096 byte block, and the full entry-point set"
    );
}
