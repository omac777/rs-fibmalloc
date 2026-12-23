//! Public `Default` and `Debug` impls that no other test *calls*, so a function-entry coverage run counted
//! them as zero-entries even though the types are exercised everywhere.
//!
//! This is not behavioural testing of those impls: the point of the binary is that a `pub` trait method that
//! nothing invokes at runtime has an entry counter of zero, and an allocator library shipping `Default`/`Debug`
//! for its public types should be able to prove they run. Each item here was confirmed zero-entry by merging the
//! instrumented test profiles and tallying per demangled symbol, then this file is the call that raises it. Every
//! constructor used is a `const fn new()` or a field-wise `default()`, and every `Debug` impl reads only stored
//! fields or atomics (verified by reading each `fmt` body), so none of these calls issues a syscall, dereferences
//! a null, or allocates from an unbooted arena except through the normal, tested path.
//!
//! Two zero-entry symbols are deliberately *not* covered here:
//! - `region::Radix::fmt` - `Radix::new` is a private `const fn` and the only instances are the module-level
//!   statics (`OUTSIDE_ROOT`, the `REGIONS`-indexed directories). There is no public route to a `Radix` from the
//!   facade, so an integration test cannot name one. It is exercised by whatever internal code formats a
//!   directory, not by an external caller.
//! - `gate::private_expedited` - a private free function reached only through the `membarrier` path inside
//!   `Exclusive::new`. The `every_reachable_debug_impl_is_entered` test below *attempts* it via the public
//!   `try_acquire_exclusive`. Measured on this board the call returns `Some` (so `Exclusive::fmt` is entered),
//!   but `private_expedited` has no separate symbol in the merged profile; the reason is not pinned here and
//!   `docs-sam/fibmalloc-coverage-faq-sam.md` records what was and was not established. Its `Some` outcome is
//!   kernel-dependent, so the `Exclusive` assertion is guarded rather than required.

use std::hint::black_box;

use fibmalloc::arena::{Arena, ArenaState, HintTable};
use fibmalloc::gate::{Exclusive, Gate, Owner};
use fibmalloc::mpsc::MpscFreeQueue;
use fibmalloc::region::Region;
use fibmalloc::runs::{BatchMagazine, Deferred, StackMagazine};
use fibmalloc::sync::{Guard, SpinLock};
use fibmalloc::tree::FibTree;
use fibmalloc::{Heap, Run, Window};

/// Format any `Debug` value through a path the optimiser cannot fold away, and assert the impl produced
/// *something* (the empty string would mean the `fmt` returned without writing, which none of these do). The
/// return value is what keeps the call live; `black_box` keeps the value from being dropped as unused.
fn rendered<T: core::fmt::Debug>(label: &str, value: &T) -> String {
    let text = format!("{value:?}");
    black_box(&text);
    assert!(!text.is_empty(), "{label}: Debug impl wrote nothing");
    text
}

/// The twelve public types with a hand-written or derived `Default` whose `default()` entry nothing called.
/// A fresh value of each is cheap (field-wise, no allocation), so the invariant worth one assertion per type is
/// simply that the type constructs and round-trips through `Debug`.
#[test]
fn every_public_default_impl_is_entered() {
    // `Heap::default()` and `Arena::default()` both route to their `const fn new()`, which per
    // `facade_missing_entries_sam.rs` builds an arena without a syscall, so both read zero, not error.
    let heap = Heap::default();
    assert_eq!(heap.total_usage(), 0, "a default Heap has mapped nothing");
    let arena = Arena::default();
    rendered("Arena::default", &arena);

    let state = ArenaState::default();
    rendered("ArenaState::default", &state);
    let hints = HintTable::default();
    rendered("HintTable::default", &hints);

    let region = Region::default();
    rendered("Region::default", &region);
    let lock = SpinLock::default();
    assert!(rendered("SpinLock::default", &lock).contains("locked: false"));

    let tree = FibTree::default();
    rendered("FibTree::default", &tree);

    let run = Run::default();
    rendered("Run::default", &run);
    let window = Window::default();
    rendered("Window::default", &window);
    let deferred = Deferred::default();
    rendered("Deferred::default", &deferred);

    let batch = BatchMagazine::default();
    rendered("BatchMagazine::default", &batch);
    let stack = StackMagazine::default();
    rendered("StackMagazine::default", &stack);
}

/// The eight public `Debug` impls that had a zero entry count, formatted from an instance of each. The
/// non-obvious ones are the gate trio: `Gate::new()` is `const` (no syscall), `Owner::new(&gate)` is the public
/// RAII owner used throughout `gate_test.rs`, and `Exclusive` is only obtainable through `try_acquire_exclusive`,
/// whose `Some` outcome is kernel-capability dependent (this board returns `Some`), so the `Exclusive` entry is
/// guarded rather than required.
#[test]
fn every_reachable_debug_impl_is_entered() {
    let arena = Arena::new();
    assert!(rendered("Arena::fmt", &arena).starts_with("Arena"));
    let region = Region::new();
    assert!(rendered("Region::fmt", &region).contains("Region"));

    let lock = SpinLock::new();
    let before = rendered("SpinLock::fmt(unlocked)", &lock);
    {
        // `Guard::new` acquires for the guard's lifetime, so inside the block the lock reports held.
        let guard = Guard::new(&lock);
        let held = rendered("Guard::fmt", &guard);
        assert!(held.contains("held: true"), "a live guard must report itself held: {held}");
    }
    let after = rendered("SpinLock::fmt(released)", &lock);
    assert!(before.contains("false") && after.contains("false"));

    let gate = Gate::new();
    let gate_text = rendered("Gate::fmt", &gate);
    assert!(gate_text.contains("Gate"));
    // Owner is the public borrower handle; `gate_test.rs` constructs many, so this is a known-safe path.
    let owner = Owner::new(&gate);
    assert!(rendered("Owner::fmt", &owner).contains("Owner"));
    drop(owner);

    // Best-effort: the borrower's Debug and the private membarrier helper it wraps. On a kernel that answers
    // `MEMBARRIER_CMD_PRIVATE_EXPEDITED` this is `Some`; otherwise it is `None` and the entries stay zero, which
    // is why the assertion is guarded rather than required.
    let borrower: Option<Exclusive<'_>> = gate.try_acquire_exclusive();
    if let Some(exclusive) = &borrower {
        assert!(rendered("Exclusive::fmt", exclusive).contains("Exclusive"));
    }

    let queue = MpscFreeQueue::<64>::new();
    let q_text = rendered("MpscFreeQueue::fmt", &queue);
    assert!(q_text.contains("MpscFreeQueue"));
}
