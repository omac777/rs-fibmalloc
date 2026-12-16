//! Tests for regions and address translation.
//!
//! Everything here reaches process-global state (the reservation, the flat table, the radix root), so all of
//! it takes [`crate::test_lock`]. The radix tests use a fresh local [`Radix`] rather than the real root: the
//! root must stay empty for the publish/lookup tests, and a directory is just a 4 KiB struct, so a stack-local
//! one is cheaper than a test fixture and proves the same thing.

use super::*;
use crate::config::{
    PAGE_SIZE, SHEET_ALIGN, SHEET_ALIGN_LOG2, SHEET_ALIGN_MASK, VA_RESERVATION_SIZE,
};
use crate::test_lock::serialise;
use core::ptr::NonNull;
use core::sync::atomic::Ordering;

/// A stand-in owner for tests. The real type arrives with `arena.rs` in phase 4; nothing here dereferences it,
/// so the address only has to be non-null. `NonNull::new` is const, so no runtime dance is required.
const fn owner() -> Option<Owner> {
    match NonNull::new(0x1000 as *mut core::ffi::c_void) {
        Some(p) => Some(p),
        None => unreachable!(),
    }
}

/// A region in its value-initialised state, which is the shape `back()` is expected to overwrite only on
/// success, and the shape [`Region::new`] promises.
fn blank() -> Region {
    Region::new()
}

#[test]
fn the_top_shift_matches_the_hand_computation() {
    // ((64 - 21 - 1) / 8) * 8 == 40. If a config change moves SHEET_ALIGN_LOG2 this must move with it, and a
    // test that pins the arithmetic is how a silent change gets noticed.
    assert_eq!(TOP_SHIFT, 40);
    assert_eq!(
        TOP_SHIFT,
        ((usize::BITS - SHEET_ALIGN_LOG2 - 1) / 8) * 8,
        "TOP_SHIFT drifted from its definition"
    );
}

#[test]
fn one_directory_is_exactly_one_page() {
    // The mmap in index_range asks for sizeof(Radix) with no rounding, and mmap returns page-aligned memory,
    // so being an exact multiple of PAGE_SIZE is what makes the request well-formed. It is deliberately not a
    // multiple of SHEET_ALIGN: a sheet is 2 MiB and a directory is one page, and conflating the two would
    // waste 511 pages per directory level.
    assert_eq!(size_of::<Radix>(), PAGE_SIZE);
    assert_eq!(size_of::<Radix>() % PAGE_SIZE, 0);
    assert_ne!(size_of::<Radix>(), SHEET_ALIGN);
}

#[test]
fn a_region_is_aligned_enough_to_carry_a_tag_bit() {
    // tag() sets bit 0 and lookup_outside() clears it by subtraction, which is only invertible for even
    // addresses.
    assert!(align_of::<Region>() >= 2);
    let r = blank();
    let p = core::ptr::from_ref(&r);
    assert_eq!(tag(p) & 1, 1);
    assert_eq!(tag(p) - 1, p as usize);
}

/// The value-initialised state, which is what a `__fib_window`'s inherited region looks like before `back()`.
#[test]
fn a_new_region_is_empty_and_has_no_owner() {
    let r = Region::new();
    assert!(r.owner.is_none(), "upstream value-initialises owner to null");
    assert!(r.base.is_null());
    assert_eq!(r.bytes, 0);
    assert_eq!(r.reservation, 0);
    assert!(!r.direct);
    assert!(!r.outside);
    assert!(!r.frozen.load(Ordering::Relaxed));
}

/// A fresh directory answers nothing.
#[test]
fn an_empty_directory_has_no_entries() {
    let dir = Radix::new();
    assert_eq!(dir.entry[0].load(Ordering::Relaxed), 0);
    assert!(dir.child[7].load(Ordering::Relaxed).is_null());
    // The static root starts and stays walkable; publishing nothing must not create structure.
    let _s = serialise();
    assert_eq!(OUTSIDE_ROOT.entry[0].load(Ordering::Relaxed), 0);
}

/// One whole span at the root collapses into a single tagged entry: no children should be allocated.
#[test]
fn a_fully_covering_range_writes_one_entry_and_no_children() {
    let dir = Radix::new();
    let sentinel = 0xdead0001usize; // tagged, as a leaf must be
    // A root-level span is 1 << TOP_SHIFT granules.
    // SAFETY: `dir` is live; the range is the first aligned span at the top level.
    let ok = unsafe { index_range(&dir, TOP_SHIFT, 0, 1 << TOP_SHIFT, sentinel) };
    assert!(ok);
    assert_eq!(dir.entry[0].load(Ordering::Relaxed), sentinel);
    // The whole point of the collapse: no subdirectory was needed.
    assert!(
        dir.child.iter().all(|c| c.load(Ordering::Relaxed).is_null()),
        "a range that fills a span must not materialise a lower level"
    );
}

/// A range that does not fill its span must descend, and descend all the way to a leaf.
#[test]
fn a_partial_range_descends_to_a_level_zero_leaf() {
    let dir = Radix::new();
    let sentinel = 0xc0ffee01usize;
    // One granule at the top level: part(1) < span(1<<40), so it descends 5 more levels and writes a leaf.
    // SAFETY: `dir` is live and the key is within the addressable space.
    assert!(unsafe { index_range(&dir, TOP_SHIFT, 0, 1, sentinel) });

    // Walk down the spine we expect to have been created, checking each level got a child directory.
    let mut node: &Radix = &dir;
    let mut shift = TOP_SHIFT;
    let mut depth = 0;
    loop {
        let e = node.entry[0].load(Ordering::Relaxed);
        assert_ne!(e, 0, "level {depth} index 0 was left empty");
        if e & 1 != 0 {
            assert_eq!(e, sentinel, "the leaf holds the wrong value");
            assert_eq!(shift, 0, "a leaf should only appear at level 0");
            break;
        }
        // An interior entry is the address of its child, which must also be recorded in `child`.
        assert_eq!(e, node.child[0].load(Ordering::Relaxed) as usize);
        // SAFETY: `e` was stored by index_range from a successful map() of a Radix.
        node = unsafe { &*(e as *const Radix) };
        shift -= 8;
        depth += 1;
        assert!(depth <= 6, "descended past the number of levels the shift allows");
    }
    assert_eq!(depth, 5, "six levels means five descents from the root");
}

/// Two adjacent granules that straddle a lower-level boundary must not overwrite each other.
#[test]
fn neighbouring_leaves_do_not_collapse_into_one_another() {
    let dir = Radix::new();
    let (a, b) = (0x11110001usize, 0x22220001usize);
    // SAFETY: live directory, small aligned-ish keys at the bottom level.
    unsafe {
        assert!(index_range(&dir, TOP_SHIFT, 0, 1, a));
        assert!(index_range(&dir, TOP_SHIFT, 1, 1, b));
    }
    // Both are reachable, and distinct. Reading them back goes through the same walk a lookup does.
    let mut got = [0usize; 2];
    for (i, key) in [0usize, 1].iter().enumerate() {
        let mut shift = TOP_SHIFT;
        let mut node: &Radix = &dir;
        loop {
            let idx = (key >> shift) & 255;
            let e = node.entry[idx].load(Ordering::Relaxed);
            assert_ne!(e, 0, "key {key} lost its entry at shift {shift}");
            if e & 1 != 0 {
                got[i] = e - 1;
                break;
            }
            // SAFETY: interior entries are addresses of directories written by index_range.
            node = unsafe { &*(e as *const Radix) };
            shift -= 8;
        }
    }
    assert_eq!(got[0], a - 1);
    assert_eq!(got[1], b - 1);
}

/// Clearing must not destroy the tree shape a later publish relies on.
#[test]
fn clearing_a_leaf_leaves_the_spine_navigable() {
    let dir = Radix::new();
    let sentinel = 0x12340001usize;
    // SAFETY: live directory.
    unsafe {
        assert!(index_range(&dir, TOP_SHIFT, 0, 1, sentinel));
        // Clear it.
        assert!(index_range(&dir, TOP_SHIFT, 0, 1, 0));
    }
    // The bottom leaf is no longer a tagged region, so a walk finds no answer...
    let mut node: &Radix = &dir;
    let mut shift = TOP_SHIFT;
    let mut reached_leaf = false;
    loop {
        let e = node.entry[0].load(Ordering::Relaxed);
        if e & 1 != 0 {
            reached_leaf = true;
            break;
        }
        if shift == 0 {
            break;
        }
        assert_ne!(e, 0, "the spine was erased rather than cleared at the leaf");
        // SAFETY: interior entries are directory addresses from index_range.
        node = unsafe { &*(e as *const Radix) };
        shift -= 8;
    }
    assert!(!reached_leaf, "a cleared leaf still reports a region");
    // ...but the intermediate directories are intact, which is what `value == 0` repointing at `child` is for.
    assert!(
        !dir.child[0].load(Ordering::Relaxed).is_null(),
        "clearing removed the record of an allocated subdirectory"
    );
}

/// A full backing cycle: back(), publish(), lookup() at both ends, unpublish(), and the bounds rejection.
#[test]
fn a_backed_and_published_region_is_found_inside_and_rejected_outside() {
    let _s = serialise();
    let mut r = blank();
    // Two granules' worth of accessible bytes, so the reservation is 2 sheets plus the guard rounding.
    assert!(back(&mut r, owner(), 2 * SHEET_ALIGN, false));
    assert_eq!(r.bytes, 2 * SHEET_ALIGN);
    assert!(!r.outside);
    assert_eq!(r.base as usize % SHEET_ALIGN, 0);
    assert!(r.reservation >= r.bytes);

    // SAFETY: r is live for the whole block and nothing else refers to it.
    assert!(unsafe { publish(&r, true) });

    let found = lookup(r.base);
    assert!(!found.is_null());
    // SAFETY: lookup returned a published, live region.
    assert_eq!(unsafe { (*found).bytes }, r.bytes);
    assert_eq!(found, core::ptr::from_ref(&r));
    // Interior pointer resolves to the same region.
    assert_eq!(
        lookup(unsafe { r.base.add(r.bytes / 2) }),
        found,
        "an interior address must map to the same region"
    );
    // The last accessible byte is inside...
    assert_eq!(lookup(unsafe { r.base.add(r.bytes - 1) }), found);
    // ...and the first byte past it is not, even though the reservation may extend further. This is the
    // membership test that makes the table hit meaningful.
    assert!(lookup(unsafe { r.base.add(r.bytes) }).is_null());

    // A foreign address that no region claims must also miss.
    assert!(lookup(unsafe { va::base().sub(PAGE_SIZE) }).is_null());

    // SAFETY: unpublishing while `r` is still live.
    assert!(unsafe { publish(&r, false) });
    assert!(
        lookup(r.base).is_null(),
        "unpublished slots must still read the whole range as unknown"
    );
    // SAFETY: r is unpublished and unreferenced from here on.
    unsafe { unback(&r) };
}

/// Unpublishing must clear every slot the region was published across, not just the first.
#[test]
fn unpublishing_clears_the_whole_range() {
    let _s = serialise();
    let mut r = blank();
    let granules = 4;
    assert!(back(&mut r, owner(), granules * SHEET_ALIGN, false));
    assert!(unsafe { publish(&r, true) });

    let first = (r.base as usize - va::base() as usize) >> SHEET_ALIGN_LOG2;
    let count = r.reservation >> SHEET_ALIGN_LOG2;
    assert!(count >= granules);
    // Every slot across the reservation should read the region while published. Zipping the index range with
    // the slice keeps the reported slot number meaningful without indexing by a loop counter.
    let want = core::ptr::from_ref(&r) as usize;
    for (i, slot) in (first..first + count).zip(&REGIONS[first..first + count]) {
        assert_eq!(slot.load(Ordering::Acquire) as usize, want, "slot {i} was not published");
    }
    assert!(unsafe { publish(&r, false) });
    for (i, slot) in (first..first + count).zip(&REGIONS[first..first + count]) {
        assert!(slot.load(Ordering::Acquire).is_null(), "slot {i} survived the unpublish");
    }
    // SAFETY: unpublished and unreferenced.
    unsafe { unback(&r) };
}

/// A direct region differs only in the flag; the lookup machinery must treat it identically.
#[test]
fn a_direct_region_round_trips_the_flag_and_is_lookupable() {
    let _s = serialise();
    let mut r = blank();
    assert!(back(&mut r, owner(), PAGE_SIZE, true));
    assert!(r.direct, "the direct flag must survive construction");
    assert!(unsafe { publish(&r, true) });
    assert_eq!(lookup(r.base), core::ptr::from_ref(&r));
    assert!(unsafe { publish(&r, false) });
    // SAFETY: unpublished, unreferenced.
    unsafe { unback(&r) };
}

/// `back` must reject a size whose rounding would wrap, rather than mapping a small range and writing it.
#[test]
fn an_absurd_size_fails_rather_than_wrapping() {
    let _s = serialise();
    let mut r = blank();
    assert!(
        !back(&mut r, owner(), usize::MAX, true),
        "usize::MAX must fail the checked add, not wrap into a tiny mapping"
    );
    assert!(
        !back(&mut r, owner(), usize::MAX - SHEET_ALIGN_MASK, true),
        "a size one below the wrap point must also fail"
    );
    // A failed back() leaves its argument alone, which is what makes the null base above the right check.
    assert!(r.base.is_null());
}

#[test]
fn the_reservation_size_is_the_one_the_table_was_sized_for() {
    // region.rs indexes REGIONS by (addr - base) >> SHEET_ALIGN_LOG2 and bounds it by VA_FREE_GRANULES, which
    // is VA_RESERVATION_SIZE / SHEET_ALIGN. If those ever disagree the bound is wrong.
    assert_eq!(VA_RESERVATION_SIZE / SHEET_ALIGN, VA_FREE_GRANULES);
    assert_eq!(SHEET_ALIGN - 1, SHEET_ALIGN_MASK);
}
