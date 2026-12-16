//! Integration tests for the `__fib_gate` port (`fib_gate.hpp`).
//!
//! These are cross-thread on purpose: a single-threaded test cannot show that a release store in one thread is what
//! ends a spin in another, which is the whole function of the gate.
//!
//! # Why nothing here can hang the board
//!
//! Every wait is bounded by a retry count, so a broken implementation fails an assertion instead of spinning
//! forever. The pattern in each contended test:
//!
//! 1. a worker thread attempts an acquisition expected to block,
//! 2. the main thread asserts its `done` flag stays false for a bounded window,
//! 3. the main thread releases the gate, or tells the worker to,
//! 4. the main thread waits a bounded number of iterations for `done`, asserts it arrived, and only then joins.
//!
//! Step 4 is what makes the `join` safe: the thread demonstrably returned before it is waited on. A worker never
//! waits on a flag unbounded; its hold loops are bounded too, so a worker always reaches its drop.
//!
//! The `assert_stays_blocked` window cannot produce a false failure: if the gate is correct the worker can *never*
//! finish during it, and a slow thread start only moves the worker further from finishing.

use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use fibmalloc_core::gate::{Exclusive, Gate, Owner};

/// Iterations spent confirming that a blocked thread is still blocked. Long enough that a wrongly-successful
/// acquisition cannot hide behind scheduling noise; a `yield_now` is tens of nanoseconds, so this is milliseconds.
const BLOCK_WINDOW: u32 = 20_000;
/// Ceiling on any wait for progress. Exceeded only when the thing under test is broken, and then the test fails
/// with a message rather than hanging.
const PROGRESS_LIMIT: u32 = 200_000;

/// Bounded wait for a flag another thread is expected to set. Returns false on timeout.
fn wait_for(flag: &AtomicBool) -> bool {
    for _ in 0..PROGRESS_LIMIT {
        if flag.load(Ordering::Acquire) {
            return true;
        }
        std::thread::yield_now();
    }
    false
}

/// Bounded wait for the borrower's first published effect, the release store of `requested` (`:71`). Used instead
/// of waiting on the worker's completion flag, because a correctly blocked worker never reaches that.
fn wait_for_requested(gate: &Gate) -> bool {
    for _ in 0..PROGRESS_LIMIT {
        if gate.is_requested() {
            return true;
        }
        std::thread::yield_now();
    }
    false
}

/// Bounded wait for `active` to read false, used where a transient true is legal. An owner that has to back off
/// stores `active=true` at `:36` before it discovers `requested` at `:41`, so it holds the flag up for a moment on
/// the way to clearing it at `:43`. Asserting the false state immediately would race that; waiting for it is what
/// the implementation actually guarantees.
fn wait_for_inactive(gate: &Gate) -> bool {
    for _ in 0..PROGRESS_LIMIT {
        if !gate.is_active() {
            return true;
        }
        std::thread::yield_now();
    }
    false
}

/// Assert the flag stays false across a bounded window.
fn assert_stays_blocked(flag: &AtomicBool, what: &str) {
    for _ in 0..BLOCK_WINDOW {
        assert!(!flag.load(Ordering::Acquire), "{what}: expected the attempt to stay blocked");
        std::thread::yield_now();
    }
}

/// `Gate` is shared by `&` across threads, so it has to be `Sync`. If a field ever becomes non-atomic interior
/// state this stops compiling, which is the check worth having. The tokens are asserted alongside it because arena
/// code will hand out `&Owner`/`&Exclusive` the same way.
fn assert_send_sync<T: Send + Sync>() {}

#[test]
fn gate_and_tokens_are_send_and_sync() {
    assert_send_sync::<Gate>();
    assert_send_sync::<Owner<'_>>();
    assert_send_sync::<Exclusive<'_>>();
}

/// Single acquisition, the ordinary path: `owner o(gate)` (`:30`) sets `active`, `~owner` (`:52`) clears it.
#[test]
fn owner_single_acquisition_sets_and_clears_active() {
    let gate = Gate::new();
    assert!(!gate.is_active());
    let owner = gate.acquire();
    assert!(owner.is_outer(), "an uncontended acquisition is the outer one (`:34`)");
    assert!(gate.is_active());
    assert!(!gate.is_requested(), "an owner never touches requested");
    drop(owner);
    assert!(!gate.is_active(), "~owner must clear active (`:52`)");
    assert!(!gate.borrowers_locked(), "an owner never takes the borrowers guard");
}

/// Inner re-entry performs no store at all: `:33` returns before the loop with `outer` still false, and `:52` is
/// guarded by `outer`. Two nested levels are checked because each of them independently sees `active` already set.
#[test]
fn inner_owner_reentry_stores_nothing() {
    let gate = Gate::new();
    let outer = Owner::new(&gate);
    assert!(outer.is_outer());
    {
        let inner = Owner::new(&gate);
        assert!(!inner.is_outer(), "re-entry must leave `outer` false (`:27`, `:33`)");
    }
    assert!(gate.is_active(), "an inner drop made a store it was not allowed to make");
    {
        let second = Owner::new(&gate);
        let third = Owner::new(&gate);
        assert!(!second.is_outer() && !third.is_outer(), "nesting deeper must stay inner");
    }
    assert!(gate.is_active());
    drop(outer);
    assert!(!gate.is_active());
}

/// The same "no store" property seen by the thread it actually matters to. A borrower spinning on `active` (`:78`)
/// must survive every inner token's destruction and be released exactly by the outer drop.
#[test]
fn inner_owner_drop_does_not_release_a_waiting_borrower() {
    let gate = Arc::new(Gate::new());
    let outer = Owner::new(&gate);

    let done = Arc::new(AtomicBool::new(false));
    let acquired = Arc::new(AtomicBool::new(false));
    let borrower = {
        let (gate, done, acquired) = (Arc::clone(&gate), Arc::clone(&done), Arc::clone(&acquired));
        std::thread::spawn(move || {
            let e: Option<Exclusive<'_>> = gate.try_acquire_exclusive();
            acquired.store(e.is_some(), Ordering::Release);
            drop(e);
            done.store(true, Ordering::Release);
        })
    };

    assert!(wait_for_requested(&gate), "the borrower never published requested (`:71`)");
    assert!(
        acquired_still_blocked(&done, &acquired),
        "the borrower finished while an owner held the gate"
    );

    {
        let inner = Owner::new(&gate);
        assert!(!inner.is_outer());
    }
    assert!(
        !done.load(Ordering::Acquire) && !acquired.load(Ordering::Acquire),
        "an inner owner drop released the borrower"
    );
    assert!(gate.is_active(), "active must survive the inner drop");
    assert!(wait_for_requested(&gate), "requested must stay set while the borrower waits (`:71`)");

    drop(outer);
    assert!(wait_for(&done), "the borrower never finished after the outer drop");
    borrower.join().expect("borrower thread panicked");
    assert!(acquired.load(Ordering::Acquire), "the borrower must have acquired the gate");
    assert!(!gate.is_active());
    assert!(!gate.is_requested(), "~exclusive must clear requested (`:88`)");
    assert!(!gate.borrowers_locked(), "the borrowers guard must be given back (`:64`)");
}

/// Combined check that a borrower has neither completed nor published success, kept as one condition so the
/// failure message says which of the two paths the bug took.
fn acquired_still_blocked(done: &AtomicBool, acquired: &AtomicBool) -> bool {
    for _ in 0..BLOCK_WINDOW {
        assert!(
            !done.load(Ordering::Acquire) && !acquired.load(Ordering::Acquire),
            "a borrower finished while the gate was held against it"
        );
        std::thread::yield_now();
    }
    !done.load(Ordering::Acquire) && !acquired.load(Ordering::Acquire)
}

/// `exclusive` failing to acquire while an outer `owner` is held, with both flags observed during the stall:
/// `requested` set by the borrower (`:71`), `active` still set by the owner (`:36`). That pair is exactly the state
/// the two loops are written to resolve.
#[test]
fn exclusive_fails_to_acquire_while_an_outer_owner_is_held() {
    let gate = Arc::new(Gate::new());
    let owner = Owner::new(&gate);
    let done = Arc::new(AtomicBool::new(false));
    let borrower = {
        let (gate, done) = (Arc::clone(&gate), Arc::clone(&done));
        std::thread::spawn(move || {
            let e = gate.try_acquire_exclusive();
            let ok = e.is_some();
            drop(e);
            done.store(true, Ordering::Release);
            ok
        })
    };

    assert!(wait_for_requested(&gate), "the borrower never published requested (`:71`)");
    assert!(gate.is_requested(), "requested stays set for the whole handoff");
    assert!(gate.is_active(), "the owner still holds the gate");
    assert_stays_blocked(&done, "borrower against a held owner");
    assert!(gate.is_requested() && gate.is_active(), "both flags still up after the block window");
    assert!(gate.borrowers_locked(), "the borrower holds the guard while it waits (`:64`)");

    drop(owner);
    assert!(wait_for(&done), "the borrower never acquired after the owner released");
    assert!(borrower.join().expect("borrower thread panicked"), "`~exclusive` cleared requested");
    assert!(!gate.is_active());
    assert!(!gate.is_requested());
    assert!(!gate.borrowers_locked());
}

/// `exclusive` succeeding once no owner is held, and then blocking a second `exclusive`.
///
/// The second borrower is stopped by the `borrowers` guard (`:64`) rather than by `requested`: the guard is held for
/// the first token's whole lifetime, which is what upstream's member-init order buys.
#[test]
fn exclusive_acquires_when_idle_and_blocks_a_second_borrower() {
    let gate = Arc::new(Gate::new());
    let first = gate.try_acquire_exclusive();
    assert!(first.is_some(), "no owner holds the gate, so the borrower must get it");
    assert!(gate.is_requested());
    assert!(gate.borrowers_locked());
    assert!(!gate.is_active(), "a borrower never sets active");

    let acquired = Arc::new(AtomicBool::new(false));
    let released = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let second = {
        let (gate, acquired, released, stop) =
            (Arc::clone(&gate), Arc::clone(&acquired), Arc::clone(&released), Arc::clone(&stop));
        std::thread::spawn(move || {
            let e = gate.try_acquire_exclusive();
            acquired.store(e.is_some(), Ordering::Release);
            // Hold the token until told, bounded so a lost signal cannot hang the join.
            for _ in 0..PROGRESS_LIMIT {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                std::thread::yield_now();
            }
            drop(e);
            released.store(true, Ordering::Release);
        })
    };

    assert_stays_blocked(&acquired, "second borrower against a held exclusive");
    assert!(gate.borrowers_locked(), "the first token must still hold the guard");
    assert!(gate.is_requested(), "the first token must still hold its claim");

    drop(first);
    stop.store(true, Ordering::Release);
    assert!(wait_for(&acquired), "the second borrower never acquired after the first released");
    assert!(acquired.load(Ordering::Acquire), "the second borrower must have acquired");
    assert!(wait_for(&released), "the second borrower never released the gate");
    second.join().expect("second borrower thread panicked");
    assert!(!gate.is_requested(), "the second token cleared requested on drop (`:88`)");
    assert!(!gate.borrowers_locked(), "and released the guard after it (`:64`)");
}

/// Mutual exclusion between the two roles, hammered across threads: an outer `owner` and a granted `exclusive`
/// must never be inside their critical sections at the same time.
///
/// This is the property the whole gate exists for, and the assertion that catches a broken pair is a shared
/// in-section counter that must never exceed one. Why that is sound to assert: an outer token implies `active`
/// stays true from its grant until its drop (the only other store of false, the back-off at `:43`, happens before
/// the token exists), and a borrower only proceeds past `:78` after observing `active` false. So the two in-section
/// windows cannot overlap, and a counter above 1 means one of those two facts is not holding.
///
/// Deliberately *not* asserted: that `requested` is false whenever an outer owner exists. Upstream checks
/// `requested` exactly once per attempt at `:41`, so a borrower may legally publish it (at `:71`) while an owner
/// already holds `active` - that is the state the owner's next iteration has to unwind, not a violation. An earlier
/// version of this test asserted the stronger thing and failed on a correct implementation, so the weaker, real
/// invariant replaces it. Also not asserted: the transient between `requested=false` and the guard's release, since
/// two independent loads can legitimately observe any interleaving. That order is argued in `gate.rs` instead.
#[test]
fn outer_owner_and_exclusive_are_mutually_exclusive() {
    const ROUNDS: usize = 4000;
    let gate = Arc::new(Gate::new());
    // 1 = owner inside, 2 = borrower inside, 3 = both, which must never appear.
    let inside = Arc::new(AtomicUsize::new(0));
    let overlap = Arc::new(AtomicUsize::new(0));

    let owner_done = Arc::new(AtomicBool::new(false));
    let borrower_done = Arc::new(AtomicBool::new(false));

    let owner = {
        let (gate, inside, overlap, owner_done) =
            (Arc::clone(&gate), Arc::clone(&inside), Arc::clone(&overlap), Arc::clone(&owner_done));
        std::thread::spawn(move || {
            for _ in 0..ROUNDS {
                let o = Owner::new(&gate);
                // One thread only ever sets `active`, so it cannot see its own flag up: every acquisition here is
                // outer. If that stops being true the borrow of `inside` below would double count.
                assert!(
                    o.is_outer(),
                    "a sole owner thread must always take the outer path (`:33` seen false)"
                );
                if inside.fetch_add(1, Ordering::AcqRel) != 0 {
                    overlap.fetch_add(1, Ordering::Relaxed);
                }
                assert!(gate.is_active(), "outer token implies active (`:36`)");
                inside.store(0, Ordering::Release);
                drop(o);
            }
            owner_done.store(true, Ordering::Release);
        })
    };
    let borrower = {
        let (gate, inside, overlap, borrower_done) = (
            Arc::clone(&gate),
            Arc::clone(&inside),
            Arc::clone(&overlap),
            Arc::clone(&borrower_done),
        );
        std::thread::spawn(move || {
            for _ in 0..ROUNDS {
                let e = gate
                    .try_acquire_exclusive()
                    .expect("only the barrier can fail, and it does not");
                if inside.fetch_add(1, Ordering::AcqRel) != 0 {
                    overlap.fetch_add(1, Ordering::Relaxed);
                }
                // `active` is NOT asserted here, unlike the owner's own window below. A backing-off owner is
                // entitled to hold it transiently: it stores true at `:36`, then discovers `requested` at `:41`
                // and clears it at `:43`, and that whole span can sit inside a granted borrower's window.
                // What cannot happen, and what the `inside` counter proves, is the borrower being in its section
                // while the owner is in *its* section.
                assert!(
                    gate.is_requested(),
                    "only this thread stores requested, so it must still be up (`:71`)"
                );
                assert!(gate.borrowers_locked(), "this token holds the guard (`:64`)");
                inside.store(0, Ordering::Release);
                drop(e);
            }
            borrower_done.store(true, Ordering::Release);
        })
    };

    // Bounded wait before joining, so a lost wakeup fails with a message instead of hanging the suite.
    assert!(wait_for(&owner_done), "the owner thread never finished");
    assert!(wait_for(&borrower_done), "the borrower thread never finished");
    owner.join().expect("owner thread panicked");
    borrower.join().expect("borrower thread panicked");

    assert_eq!(
        overlap.load(Ordering::Relaxed),
        0,
        "the two roles were inside their sections simultaneously"
    );
    assert_eq!(inside.load(Ordering::Acquire), 0);
    assert!(!gate.is_active());
    assert!(
        !gate.is_requested(),
        "every borrower token was dropped, so no claim may survive (`:88`)"
    );
    assert!(!gate.borrowers_locked(), "and every guard was released (`:64`)");
}

/// The destructor's store on the failed path (`:88`), which upstream runs even after `acquired = false` at `:75`.
/// Unreachable honestly on this kernel, because registration succeeds, so the seam injects the outcome.
#[test]
fn failed_exclusive_still_clears_requested() {
    let gate = Gate::new();
    let failed = gate.exclusive_with_barrier_result(false);
    assert!(failed.is_none(), "the injected refusal must surface as None");
    assert!(!gate.is_requested(), "`~exclusive` (`:88`) runs on the failed path too");
    assert!(!gate.borrowers_locked(), "and the guard taken at `:68` is released with it");

    // The success path reaches the same clean state, so the injected value changes only the return.
    let ok = gate.try_acquire_exclusive();
    assert!(ok.is_some());
    assert!(gate.is_requested());
    drop(ok);
    assert!(!gate.is_requested());
}

/// A failed borrower must not poison the gate: an owner and a later borrower both still work. Upstream's
/// `[[likely]]` at `:41` assumes exactly this, because the owner's back-off at `:44` waits on `requested`.
#[test]
fn failed_exclusive_leaves_the_gate_usable() {
    let gate = Gate::new();
    assert!(gate.exclusive_with_barrier_result(false).is_none());
    {
        let o = Owner::new(&gate);
        assert!(o.is_outer(), "a failed borrower must not make a later owner re-entrant");
    }
    assert!(gate.try_acquire_exclusive().is_some());
}

/// `expedited` is `const` upstream (`:21`): one value per gate, for the gate's whole life. The lazy port must be
/// just as stable, across repeated calls, repeated construction, and concurrent first use.
#[test]
fn expedited_is_stable_across_repeated_construction() {
    let first = Gate::new();
    let value = first.is_expedited();
    for _ in 0..64 {
        assert_eq!(first.is_expedited(), value, "a resolved gate must never flip");
        assert_eq!(Gate::new().is_expedited(), value, "a freshly constructed gate must agree");
    }
    // Concurrent resolution. Upstream calls membarrier once per arena construction here; the process-wide latch has
    // to yield the identical answer, or the two arms of `:72` would disagree between gates.
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let gate = Arc::new(Gate::new());
            std::thread::spawn(move || (0..64).all(|_| gate.is_expedited() == value))
        })
        .collect();
    for t in threads {
        assert!(t.join().expect("resolver thread panicked"), "a thread saw expedited change value");
    }
    // Board fact, recorded in docs-sam/fibmalloc-micron-dependency-sam.md (H4 probe table): registration succeeds
    // on kernel 7.3.8 riscv64. Note what this does *not* assert: `PRODUCTION_MEMBARRIER` is false in gate.rs, so the
    // borrower does not take this arm for ordering even when it resolves true (measured reason in
    // docs-sam/fibmalloc-gate-barrier-cost-sam.md). This test is about the kernel probe and the process-wide latch
    // being stable, not about which arm the gate uses. If `value` ever starts failing, the kernel lost the capability
    // and `failed_exclusive_*` become the only coverage of that arm.
    assert!(value, "private_expedited is available on this board");
}

/// The owner's back-off (`:43-44`): an owner that finds `requested` set must release `active`, wait for the
/// borrower to finish, and only then re-assert. Reached with the real API by having a borrower claim the gate
/// first and hold it.
#[test]
fn owner_backs_off_while_a_borrower_holds_the_claim() {
    let gate = Arc::new(Gate::new());
    let holding = Arc::new(AtomicBool::new(false));
    let released = Arc::new(AtomicBool::new(false));
    let stop = Arc::new(AtomicBool::new(false));
    let borrower = {
        let (gate, holding, released, stop) =
            (Arc::clone(&gate), Arc::clone(&holding), Arc::clone(&released), Arc::clone(&stop));
        std::thread::spawn(move || {
            let e = gate.try_acquire_exclusive();
            holding.store(e.is_some(), Ordering::Release);
            for _ in 0..PROGRESS_LIMIT {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                std::thread::yield_now();
            }
            drop(e);
            released.store(true, Ordering::Release);
        })
    };
    assert!(wait_for(&holding), "the borrower never acquired");
    assert!(holding.load(Ordering::Acquire), "the borrower must have acquired, not failed");
    assert!(gate.is_requested() && gate.borrowers_locked());
    assert!(!gate.is_active());

    let owner_done = Arc::new(AtomicBool::new(false));
    let owner_outer = Arc::new(AtomicBool::new(false));
    let acquirer = {
        let (gate, owner_done, owner_outer) =
            (Arc::clone(&gate), Arc::clone(&owner_done), Arc::clone(&owner_outer));
        std::thread::spawn(move || {
            let o = Owner::new(&gate);
            owner_outer.store(o.is_outer(), Ordering::Release);
            drop(o);
            owner_done.store(true, Ordering::Release);
        })
    };

    assert_stays_blocked(&owner_done, "owner against a live borrower claim");
    assert!(
        !owner_outer.load(Ordering::Acquire),
        "an owner cannot be outer while it is still backing off"
    );
    assert!(wait_for_inactive(&gate), "the owner must clear active while backing off (`:43`)");
    assert!(gate.is_requested(), "the borrower's claim is what the owner waits on (`:44`)");

    stop.store(true, Ordering::Release);
    assert!(wait_for(&released), "the borrower never released the claim");
    borrower.join().expect("borrower thread panicked");
    assert!(wait_for(&owner_done), "the owner never got past the borrower");
    acquirer.join().expect("owner thread panicked");
    assert!(owner_outer.load(Ordering::Acquire), "the retried acquisition must be outer (`:34`)");
    assert!(!gate.is_active(), "~owner must clear the re-asserted flag");
    assert!(!gate.is_requested());
    assert!(!gate.borrowers_locked());
}
