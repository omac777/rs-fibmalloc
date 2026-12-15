//! Tests for the VA reservation.
//!
//! Two groups, deliberately separated. The arithmetic ones are pure. The ones that actually map memory take
//! [`crate::test_lock`], because they mutate the single process-wide reservation: run concurrently, one test
//! would observe offsets another had just freed.
//!
//! A note on why several tests request two or more granules rather than one. `reuse` short-circuits to the
//! window stack whenever `want == 1`, and the stack is shared, so a one-granule request can be satisfied from
//! a slot left behind by an earlier test. Multi-granule requests skip that shortcut and hit the run search,
//! which makes offset assertions meaningful.

use super::*;
use crate::config::{
    PAGE_SIZE, SHEET_ALIGN, SHEET_ALIGN_LOG2, VA_FREE_GRANULES, VA_RESERVATION_SIZE,
};
use crate::test_lock::serialise;

/// Rounding is the arithmetic everything else depends on, so it is checked before any syscall is made.
#[test]
fn rounding_is_up_to_granule_and_leaves_aligned_input_alone() {
    assert_eq!(rounded(0), 0);
    assert_eq!(rounded(1), SHEET_ALIGN);
    assert_eq!(rounded(SHEET_ALIGN), SHEET_ALIGN);
    assert_eq!(rounded(SHEET_ALIGN + 1), 2 * SHEET_ALIGN);
    assert_eq!(rounded(SHEET_ALIGN - 1), SHEET_ALIGN);
    // A whole reservation rounds to itself, which is what keeps the table bound reachable.
    assert_eq!(rounded(VA_RESERVATION_SIZE), VA_RESERVATION_SIZE);
}

#[test]
fn the_failure_sentinel_cannot_be_a_real_offset() {
    // reuse()/bump() report failure by returning BUMP_FAIL, so the value must be unreachable for real use.
    assert!(usize::try_from(BUMP_FAIL).is_ok_and(|v| v > VA_RESERVATION_SIZE));
}

#[test]
fn granule_count_and_shift_describe_the_same_space() {
    // The table length and the shift must agree, or region lookup indexes out of bounds.
    assert_eq!(VA_FREE_GRANULES << SHEET_ALIGN_LOG2, VA_RESERVATION_SIZE);
}

/// First call maps the reservation; it must land sheet-aligned.
#[test]
fn the_reservation_base_is_sheet_aligned() {
    let _s = serialise();
    let b = base();
    assert!(!b.is_null(), "the 256 GiB PROT_NONE reservation must map on this board");
    assert_eq!(
        b as usize % SHEET_ALIGN,
        0,
        "an unaligned base breaks the granule index arithmetic in region.rs"
    );
}

#[test]
fn asking_for_the_base_twice_is_idempotent() {
    let _s = serialise();
    let first = base();
    let second = base();
    assert_eq!(first, second, "the reservation must not be re-mapped");
}

#[test]
fn contains_accepts_the_range_and_rejects_pointers_outside_it() {
    let _s = serialise();
    let b = base();
    assert!(contains(b));
    assert!(contains(unsafe { b.add(VA_RESERVATION_SIZE - 1) }));
    // One byte past the end is outside. This is the boundary the flat table relies on.
    assert!(!contains(unsafe { b.add(VA_RESERVATION_SIZE) }));
    assert!(!contains(unsafe { b.sub(1) }));
    assert!(!contains(core::ptr::null()));
}

/// A window-sized carve is one granule, the most common request the allocator will make.
#[test]
fn a_carved_range_is_aligned_inside_the_reservation_and_writable() {
    let _s = serialise();
    let p = carve(PAGE_SIZE);
    assert!(!p.is_null());
    assert_eq!(p as usize % SHEET_ALIGN, 0);
    assert!(contains(p));
    // carve() committed the pages RW, so writes must land. Reading back proves the pages are real, not merely
    // reserved: a PROT_NONE range would fault here rather than return.
    unsafe {
        core::ptr::write(p, 0x5a);
        assert_eq!(core::ptr::read(p), 0x5a);
        core::ptr::write(p.add(SHEET_ALIGN - 1), 0xa5);
        assert_eq!(core::ptr::read(p.add(SHEET_ALIGN - 1)), 0xa5);
    }
    // SAFETY: p came from carve above and nothing else refers to it.
    unsafe { release(p, SHEET_ALIGN) };
}

/// Release then re-carve the same size: the freed run must be reused rather than bumping the offset.
///
/// Asserted by watching the bump pointer rather than by demanding a specific offset. Other tests release runs
/// too, and `reuse` picks the smallest eligible run, so the identity of the returned run is not guaranteed
/// even under serialisation. That the bump pointer did not move is the property that actually matters.
#[test]
fn a_released_run_is_reused_before_the_bump_pointer_advances() {
    let _s = serialise();
    let p = carve(SHEET_ALIGN * 3);
    assert!(!p.is_null());
    let bumped_after_first = VA_OFFSET.load(Ordering::Relaxed);
    // SAFETY: p is live and owned by this test alone.
    unsafe { release(p, SHEET_ALIGN * 3) };

    let q = carve(SHEET_ALIGN * 3);
    assert!(!q.is_null());
    assert!(contains(q));
    assert_eq!(
        VA_OFFSET.load(Ordering::Relaxed),
        bumped_after_first,
        "a 3-granule request should have been served from the free list, not by bumping"
    );
    // SAFETY: q is live and unshared.
    unsafe { release(q, SHEET_ALIGN * 3) };
}

/// Releasing exactly one granule pushes the window stack, and a later one-granule carve pops it.
///
/// This is deterministic even though the stack is shared with other tests: the pop is LIFO, so the entry put
/// there last (by this test) is the one that comes back out first.
#[test]
fn a_single_granule_release_round_trips_through_the_window_stack() {
    let _s = serialise();
    let p = carve(SHEET_ALIGN);
    assert!(!p.is_null());
    let off = p as usize - base() as usize;
    // SAFETY: p is live and unshared.
    unsafe { release(p, SHEET_ALIGN) };

    let q = carve(SHEET_ALIGN);
    assert!(!q.is_null());
    assert_eq!(
        q as usize - base() as usize,
        off,
        "the window stack should have returned the granule just released"
    );
    // SAFETY: q is live and unshared.
    unsafe { release(q, SHEET_ALIGN) };
}

/// A run larger than requested must be split, keeping the tail available rather than losing it.
///
/// Two 2-granule requests must be satisfiable from one freed 4-granule run without the bump pointer moving,
/// and the two results must not overlap. The specific offsets are not asserted: `reuse` scans backwards and
/// takes the smallest eligible run, and earlier tests leave runs in the same table, so our 4-run is not
/// necessarily the one chosen. Disjointness plus a stationary bump pointer is the part that cannot vary.
#[test]
fn taking_the_head_of_a_larger_run_keeps_the_remainder() {
    let _s = serialise();
    let big = carve(SHEET_ALIGN * 4);
    assert!(!big.is_null());
    let bumped_after_first = VA_OFFSET.load(Ordering::Relaxed);
    // SAFETY: big is live and unshared.
    unsafe { release(big, SHEET_ALIGN * 4) };

    let head = carve(SHEET_ALIGN * 2);
    assert!(!head.is_null());
    let tail = carve(SHEET_ALIGN * 2);
    assert!(!tail.is_null());

    assert_eq!(
        VA_OFFSET.load(Ordering::Relaxed),
        bumped_after_first,
        "two 2-granule requests should have been served from the free list without bumping"
    );
    let a = head as usize;
    let b = tail as usize;
    assert_ne!(a, b, "two live 2-granule carves returned the same range");
    assert!(
        a + 2 * SHEET_ALIGN <= b || b + 2 * SHEET_ALIGN <= a,
        "the two 2-granule carves overlap: {a:#x} and {b:#x}"
    );
    // SAFETY: head/tail are live and unshared.
    unsafe {
        release(head, SHEET_ALIGN * 2);
        release(tail, SHEET_ALIGN * 2);
    }
}

/// A release naming an address outside the reservation must be refused without disturbing the bookkeeping.
#[test]
fn releasing_an_address_outside_the_reservation_changes_nothing() {
    let _s = serialise();
    let p = carve(SHEET_ALIGN * 2);
    assert!(!p.is_null());
    // SAFETY: p is live and unshared.
    unsafe { release(p, SHEET_ALIGN * 2) };

    // Snapshot immediately before the refused call, so the comparison is independent of anything earlier
    // tests left in the shared tables.
    let off_before = VA_OFFSET.load(Ordering::Relaxed);
    let runs_before = FREE_RUN_COUNT.load(Ordering::Relaxed);
    let stack_before = WINDOW_COUNT.load(Ordering::Relaxed);

    // One granule past the end of the reservation: `si >= bi + VA_RESERVATION_SIZE` must reject it, and reject
    // it before touching memory, since no mapping of ours is there.
    // SAFETY: deliberately an address outside the reservation, which the bounds check is there to refuse.
    unsafe { release(base().add(VA_RESERVATION_SIZE), SHEET_ALIGN * 2) };
    // A null slot is also refused, by the first guard.
    // SAFETY: null, which release() documents as a no-op.
    unsafe { release(core::ptr::null_mut(), SHEET_ALIGN * 2) };

    assert_eq!(
        VA_OFFSET.load(Ordering::Relaxed),
        off_before,
        "a refused release must not move the bump pointer"
    );
    assert_eq!(
        FREE_RUN_COUNT.load(Ordering::Relaxed),
        runs_before,
        "a refused release must not add a run"
    );
    assert_eq!(
        WINDOW_COUNT.load(Ordering::Relaxed),
        stack_before,
        "a refused release must not push a window slot"
    );
}
