//! Row 3 (grow) breadth: the out-of-reservation degradation path.
//!
//! The RESIZE dashboard row carried `B ½` on the claim that no test exercised "a
//! grant that *fails* from real window exhaustion". That claim is false on two
//! counts, both measured 2026-12-21 and pinned here:
//!
//! 1. Reservation exhaustion does not make a grant fail. `region::back` reads a
//!    null `va::carve_reserved` as "go outside", not "give up": `region.rs:431`
//!    sets `outside` and `region.rs:432`-`:457` map real memory past the
//!    reservation. `unback` is outside-aware (`region.rs:521`-`:523`), so the
//!    degraded region is torn down with `unmap`, not `va::release`.
//! 2. `WINDOW_LIMIT` (9) never fails a grant either; it only gates *discarding*
//!    idle windows (`arena.rs:2313`). So there is no "exhaustion => null" route to
//!    test, and the honest uncovered behaviour is the degradation branch itself.
//!
//! # Why this is an integration binary, not a unit test in `arena_test.rs`
//!
//! The reservation cursor is a process-global atomic (`va.rs:56` `VA_OFFSET`) with
//! no reset hook, and libtest runs every `#[test]` of one binary in the same
//! process. Draining the reservation in a unit test would therefore starve
//! `carve_reserved` for the rest of the lib process and flip every later
//! in-reservation `va::contains` assertion in `arena_test.rs` and `va_test.rs`.
//! Putting the drain in its own binary contains the corruption to this file.
//!
//! It also keeps the RESIZE mutation baseline intact: the sweep passes `--lib`
//! (`mutate.rs:1420`-`:1422`), so a `tests/` target is never collected, and these
//! names do not start with `resize_` besides. The 16-test `resize_` baseline is
//! unchanged by adding this file.

use fibmalloc_core::arena::Arena;
use fibmalloc_core::config::{FIB_UNIT, FIB_UNITS, SHEET_ALIGN, VA_RESERVATION_SIZE};
use fibmalloc_core::region::{self, Region};
use fibmalloc_core::va;

/// In-reservation control, then a full reservation drain, then the out-of-
/// reservation degradation, all in ONE function so the order is fixed. libtest has
/// no cross-test ordering, so splitting the inside/outside halves into two tests
/// would let the drain race the control and make it fail non-deterministically.
///
/// A single `carve_reserved(VA_RESERVATION_SIZE)` is NOT a drain: `bump` rejects
/// `off + len > VA_RESERVATION_SIZE` (`va.rs:174`), so any prior carve makes the
/// whole-size request fail while the window stays mostly free. Granule-sized
/// carves do not commit (`va.rs:257`-`:275` only advances the cursor via `bump`),
/// so filling granule by granule exhausts it with no RSS cost.
#[test]
fn grow_degrades_out_of_reservation_instead_of_failing() {
    // 0. Control: with room left, a full-window back lands *inside*. This is the
    //    state the drain departs from, asserted before it so it cannot be faked by
    //    an arena that never had a reservation.
    let mut before = Region::new();
    let ok_before = region::back(&mut before, None, FIB_UNITS * FIB_UNIT, false);
    assert!(ok_before && !before.outside, "control: back lands inside");
    assert!(va::contains(before.base), "control: base is in the reservation");
    // SAFETY: `before` is unpublished and unreferenced (unback's precondition);
    // the in-reservation branch (`region.rs:524`-`:528`) hands it to va::release.
    unsafe { region::unback(&before) };

    // 1. Drain the reservation granule by granule until `carve_reserved` is null.
    //    The count is asserted loosely (> half): the control carve and any prior
    //    arena setup already moved the cursor, so the exact total is not pinned.
    let mut granules = 0usize;
    while !va::carve_reserved(SHEET_ALIGN).is_null() {
        granules += 1;
    }
    assert!(
        granules > VA_RESERVATION_SIZE / SHEET_ALIGN / 2,
        "drained most of the reservation: got {granules} granules of {}",
        VA_RESERVATION_SIZE / SHEET_ALIGN
    );
    // Sentinel: genuinely exhausted, not merely low.
    assert!(
        va::carve_reserved(SHEET_ALIGN).is_null(),
        "reservation is exhausted: another granule must be refused"
    );

    // 2. Region altitude. A full-window back now takes the degradation branch
    //    (`region.rs:432`): it succeeds and lands *outside* the reservation.
    let mut after = Region::new();
    let ok_after = region::back(&mut after, None, FIB_UNITS * FIB_UNIT, false);
    assert!(ok_after, "back degrades rather than failing on exhaustion");
    assert!(after.outside, "the degraded region is flagged outside");
    assert!(!va::contains(after.base), "its base is past the reservation");
    // SAFETY: unpublished and unreferenced; the outside branch
    // (`region.rs:522`-`:523`) munmaps exactly what back mapped.
    unsafe { region::unback(&after) };

    // 3. Grow altitude, through the real public route. `Arena::resize`'s grow arm
    //    calls `push` (`arena.rs:7188`), which provisions a window via
    //    `prepare_window` -> `region::back`. With the reservation drained, that
    //    window is an outside mapping, yet the grow still serves and copies.
    let mut a = Arena::new();
    unsafe {
        let c = a.push(4 * FIB_UNIT);
        assert!(!c.ptr.is_null(), "push grants from a degraded outside window");
        let old = a.state.size_of_alloc(c.ptr);
        // `push` rounds the grant up to the next bin/fibonacci step, so it is at
        // least the request but not necessarily equal to it. The point here is
        // that a grant exists on an outside-backed window, not its exact size.
        assert!(old >= 4 * FIB_UNIT, "the grant covers the request ({old})");
        for i in 0..old {
            core::ptr::write(c.ptr.add(i), 0x5a);
        }
        let n = old + 8 * FIB_UNIT;
        let g = a.resize(c.ptr, n, usize::MAX);
        assert!(!g.is_null(), "grow serves under reservation exhaustion");
        assert_ne!(g, c.ptr, "and it moved (a grow, not in place)");
        assert!(
            (0..old).all(|i| *g.add(i) == 0x5a),
            "the kept prefix survived the degraded-window grow"
        );
        assert!(a.pop(g, 0), "the grown block is freeable on the outside region");
    }
}
