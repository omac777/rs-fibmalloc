//! Positive control for the row 5 miri tier, not a test of the allocator.
//!
//! `uc10_zeroed_miri_sam.rs` reports that the `null guard dropped` mutant passes under miri. On its own that
//! result is ambiguous between two explanations: the interpreter does not flag this class of defect, or the
//! program never reaches a shape it *would* flag. This file separates them. It is deliberately ignored by the
//! normal suite and run by hand, because it contains real undefined behaviour.
//!
//! Measured 2026-12-24 18:34Z on `miri 0.1.0 (bd0fb336e8 2026-12-21)`, same toolchain as the tier, over the
//! four shapes that matter to row 5:
//!
//! | shape | reach | outcome |
//! | --- | --- | --- |
//! | `write_bytes(null, 0, 0)` | the mutant's only reachable write | accepted - no diagnostic at all |
//! | `write_bytes(null, 0, 1)` | unreachable here | `Undefined Behavior: memory access failed: attempting to access 1 byte, but got null pointer` |
//! | `slice::from_raw_parts(null, 0)` | not constructed by the tier | rejected at compile time by `invalid_null_arguments` when the null is provable |
//! | `slice::from_raw_parts(null, 0)`, runtime null | not constructed by the tier | `Undefined Behavior: constructing invalid value of type &[u8]: encountered a null reference` |
//!
//! So the interpreter is not blind to null pointers: it diagnoses a null *access* of any non-zero length, and it
//! diagnoses a null slice base even at length zero. What it does not diagnose is a null *argument* to a write of
//! length zero, which is exactly the residual `push_zeroed` reaches after the guard is dropped ([arena-push-zeroed-3]).
//! The tier's silence on the mutant is therefore evidence about this program, not about miri's reach.
//!
//! # How to run it, and why it is ignored
//!
//! ```text
//! RUSTFLAGS="" MIRIFLAGS="-Zmiri-disable-isolation" \
//!   cargo +nightly miri test -p fibmalloc-core --test uc10_zeroed_miri_control_sam -- --ignored
//! ```
//!
//! `RUSTFLAGS=""` is required: `.cargo/config.toml` carries `-C instrument-coverage` for the hardware runs, and
//! the interpreter's build cannot satisfy it (`error[E0463]: can't find crate for profiler_builtins`).
//!
//! The expected outcome is an **abort**, not a passing test: a UB report stops the process before libtest prints
//! a result line. That is why the case is `#[ignore]`d - it cannot join a green suite without pretending a crash
//! is a pass. The body is also `#[cfg(miri)]`, so a hardware build never contains the write at all and an
//! accidental `-- --ignored` outside the interpreter cannot fault the machine.

/// Hand the pointer back through an opaque call so neither rustc nor miri can prove it is null at the use site.
/// This is the shape `push_zeroed` has: `c.ptr` arrives from `self.push(n)` ([arena-push-zeroed-1]).
#[inline(never)]
fn opaque_null(out: &mut [*mut u8; 1]) {
    out[0] = core::ptr::null_mut();
}

#[test]
#[ignore = "contains undefined behaviour; run under miri with --ignored and expect an abort"]
fn null_write_of_nonzero_length_is_diagnosed() {
    let mut boxp: [*mut u8; 1] = [core::ptr::null_mut()];
    opaque_null(&mut boxp);
    assert!(boxp[0].is_null(), "the setter stopped being opaque: {:p}", boxp[0]);

    #[cfg(miri)]
    {
        // One byte, not zero. The zero-length form is the one miri accepts and the one the mutant reaches, so
        // writing zero here would reproduce the gap instead of controlling for it.
        unsafe { core::ptr::write_bytes(boxp[0], 0, 1) };
        unreachable!("miri should abort before this line");
    }

    #[cfg(not(miri))]
    {
        // Compiled out above: on hardware this write is a segfault, not a diagnostic. Reaching this branch means
        // the file is not running under the interpreter, so there is nothing to control for.
        eprintln!("uc10_zeroed_miri_control_sam: not under miri, nothing measured");
    }
}
