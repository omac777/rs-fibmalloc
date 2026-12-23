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

use std::path::{Path, PathBuf};
use std::process::Command;

/// Where the parent tells the child which artifact it preloaded, and what the child looks for.
const CHILD_ENV: &str = "FIBMALLOC_ABI_CHILD_SAM";
/// The one test that is a child body rather than a check in its own right.
const CHILD_TEST: &str = "abi_child_body_refuses_what_it_cannot_prove";

/// The cdylib name, which is what `crate-type = ["cdylib"]` produces on this platform.
const SO_NAME: &str = "libfibmalloc_abi.so";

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

/// The ABI source whose timestamp defines "current". Absent if the checkout is laid out unexpectedly.
fn abi_source() -> Option<PathBuf> {
    let parent = PathBuf::from(env!("CARGO_MANIFEST_DIR")).parent().map(|p| p.to_path_buf())?;
    let src = parent.join("fibmalloc-abi").join("src").join("lib.rs");
    src.exists().then_some(src)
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

/// Find a usable cdylib, building it if nothing current is present.
///
/// The build is a nested `cargo` invocation, which is safe here: cargo releases the package lock before it runs
/// tests, verified by running exactly this call from inside a test and seeing it finish rather than block. The
/// explicit `FIBMALLOC_ABI_SO` override is taken on trust, staleness included, because a caller that names an
/// artifact means that artifact and silently overriding it would make the escape hatch untrustworthy.
fn artifact() -> Result<PathBuf, String> {
    if let Ok(explicit) = std::env::var("FIBMALLOC_ABI_SO") {
        return Ok(PathBuf::from(explicit));
    }
    let src_time = abi_source().and_then(|p| mtime(&p));
    let found = || {
        searched_dirs()
            .into_iter()
            .map(|d| d.join(SO_NAME))
            .filter(|p| p.exists())
            .find(|p| current(p, src_time))
    };
    if let Some(so) = found() {
        return Ok(so);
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
            "the build succeeded but no current {SO_NAME} appeared in the searched paths: {}",
            searched_dirs().iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join(", ")
        )
    })
}

/// Ask the dynamic loader to put our artifact ahead of libc, then re-run this binary's child body.
#[test]
fn interposed_symbols_serve_a_real_process() {
    let so = artifact().expect("a cdylib current with the ABI source, built if necessary");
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
