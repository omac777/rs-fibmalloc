//! UC-10 at miri altitude: the null branch of `Arena::push_zeroed`, judged by the interpreter
//! rather than by hardware.
//!
//! Row 5's surviving mutant is `null guard dropped`, which rewrites the guard as `if false` so the
//! zero pass runs against a grant that has no pointer. Every runtime battery leaves it alive, and
//! this file was written to find out whether the interpreter would. It does not.
//!
//! The distinction that matters is *which* null. A literal, statically provable null is rejected,
//! but by rustc's compile-time `invalid_null_arguments` lint, which aborts the build before any
//! interpreter runs: *"calling this function with a null pointer is undefined behavior, even if the
//! result of the function is unused"*. A null that reaches the call at runtime is accepted, because
//! `write_bytes(_, 0, 0)` is not an access. `push_zeroed` has the second kind - `c.ptr` comes from
//! `self.push(n)`, so the compiler cannot prove it - and measured here the mutant passes the
//! baseline assertions unchanged. An earlier draft of this note attributed the abort to miri; that
//! was a misread of a compile-time lint, corrected 2026-12-24 18:30Z and recorded in
//! `docs-sam/fibmalloc-test-harness-sam.md` under "Row 5 breadth at core altitude".
//!
//! So the guard stays load-bearing on a promise rustc states but no checker here enforces for a
//! runtime-computed null. That is a soundness gap, not an equivalence, and it is why row 5's `B`
//! remains ½ rather than rising on the strength of this file.
//!
//! # Why this file does not call `boot`
//!
//! `STATE-RUST-PORT-sam.md` records miri as a stop for this port, and the stop is real: an arena
//! that provisions maps its reservation `PROT_NONE`, and miri refuses `mmap`/`mprotect` with
//! protections other than `PROT_READ`/`PROT_READ|PROT_WRITE` (`fibmalloc-core/src/va.rs:115`).
//! That is why the level-0 scenario in `uc_slice_test.rs` cannot be interpreted at all - it boots.
//!
//! The null branch, though, is above the mapping. `push(0)` skips the small tier, which is gated
//! on `n != 0`, and falls through to `allocate(0)`, whose first arm answers the empty chunk
//! ([arena-allocate-1]) before the `provisioned || boot()` test ([arena-allocate-4]). A zeroed
//! request past the overflow bound ([arena-allocate-2]) answers the same way. Neither path maps a
//! byte, so a test that never boots reaches the guard inside the interpreter. That is what makes
//! this file the miri tier for row 5 while the rest of the suite stays outside it.
//!
//! # What is pinned, and what is not claimed
//!
//! The assertions below are the ordinary runtime contract - null in, empty chunk out - and they
//! pass unmutated on both the interpreter and the hardware. Measured `1 passed; 0 failed` on
//! `miri 0.1.0 (bd0fb336e8 2026-12-21)`, and the guard mutant was run against this same file and also passed -
//! see the control in `uc10_zeroed_miri_control_sam.rs` for what that does and does not prove. The invocation
//! is `RUSTFLAGS="" MIRIFLAGS="-Zmiri-disable-isolation" cargo +nightly miri test -p fibmalloc-core
//! --test uc10_zeroed_miri_sam`; the empty `RUSTFLAGS` is needed because the project config carries
//! `-C instrument-coverage`, which the interpreter's build cannot satisfy. The tier's value is a negative
//! result that is *checked* rather than assumed: it separates "miri cannot run here" from "miri runs, agrees
//! with the runtime batteries, and still does not flag the guard", and establishes the second. Behaviour
//! breadth lives in `fibmalloc-core/tests/uc10_zeroed_test.rs`.

use fibmalloc_core::arena::Arena;
use std::sync::{Mutex, MutexGuard, OnceLock};

fn serialise() -> MutexGuard<'static, ()> {
    static SERIAL: OnceLock<Mutex<()>> = OnceLock::new();
    let m = SERIAL.get_or_init(|| Mutex::new(()));
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The requests that answer the empty chunk without provisioning: zero, and the sizes past the
/// overflow bound. Every one of them reaches the null branch of `push_zeroed`.
const NULL_ANSWERED: &[usize] = &[0, (usize::MAX >> 1) + 1, usize::MAX];

#[test]
fn zeroed_null_answer_writes_through_no_pointer() {
    let _s = serialise();
    // Deliberately no `boot`: see the module note. A fresh Arena is struct-only, so nothing here
    // reaches `va.rs`, which is the only reason miri can interpret it at all.
    let mut a = Arena::new();
    for &n in NULL_ANSWERED {
        let c = a.push_zeroed(n);
        assert!(c.ptr.is_null(), "push_zeroed({n}) answered a pointer: {c:?}");
        assert_eq!(c.len, 0, "push_zeroed({n}) answered a length: {c:?}");
        // Deliberately no slice is formed here. `from_raw_parts(null, 0)` is itself rejected,
        // again by a compile-time lint where the null is provable, which would abort the
        // *baseline* run and make the mutant's result unreadable. The interesting case is the one
        // inside `push_zeroed`: under `null guard dropped` the zero pass writes through a null
        // grant whose pointer is computed at runtime, and this run shows the interpreter letting
        // it through (see the module note).
    }
}
