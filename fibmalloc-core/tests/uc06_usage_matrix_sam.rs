//! UC-06 at level 1: heap introspection, drilled across the axes a caller of `musage` actually crosses.
//! Row 7's breadth evidence; `uc06_usage_sam.rs` is its level-0 capacity scenario.
//!
//! Method (the user's, 2026-12-21): *"the small test cases should map 1:1 with any use case scenario described
//! in a system requirements specification ... then drill them down into lower-level test cases for breadth."*
//!
//! # The axes
//!
//! P6 makes four separable claims, and a single-scenario test can only thread one value through each. Here
//! each claim gets its own grid so a wrong answer is attributable to one cell:
//!
//! * the footprint equals *published capacity*, not the request and not the reservation - the same quantity
//!   re-measured as the ledger moves (alloc ladder, dedicated grant, release, teardown),
//! * the per-class table reads the *positional* slot upstream's table names, including the two positions
//!   where `runs::tier` and the class table disagree - a grant can be live and absent from the slot its size
//!   "looks like",
//! * the five pointer queries give five *different* answers on six pointer kinds, and the distinctions
//!   (present vs provenance, own vs foreign-live) are the point rather than decoration,
//! * `available_buffer` is a bounded, separately-scaled quantity, not a fraction of the footprint.
//!
//! Every figure below was measured on this build (2026-12-25, RISC-V Fedora, debug, from a throwaway probe
//! since deleted), not derived: `FIB_UNIT` 4096, classes 256/512/4096/32768/262144, boot footprint 61,440 =
//! 15 pages buffered exactly. A new value here means a profile moved, which is exactly what should fail.

use fibmalloc_core::arena::Arena;
use fibmalloc_core::config::{
    CLASS_HUGE, CLASS_LARGE, CLASS_MEDIUM, CLASS_PRECISE, CLASS_SMALL, FIB_UNIT,
};
use fibmalloc_core::runs::{Direct, Window};
use std::ptr::NonNull;
use std::sync::{Mutex, MutexGuard, OnceLock};

fn serialise() -> MutexGuard<'static, ()> {
    static SERIAL: OnceLock<Mutex<()>> = OnceLock::new();
    let m = SERIAL.get_or_init(|| Mutex::new(()));
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn walk_windows(head: Option<NonNull<Window>>) -> usize {
    let mut t = 0;
    let mut cur = head;
    while let Some(w) = cur {
        // SAFETY: a live list link names a window this arena owns for the whole walk; read-only.
        let w = unsafe { w.as_ref() };
        t += w.region.bytes;
        cur = w.next;
    }
    t
}

fn walk_direct(head: Option<NonNull<Direct>>) -> usize {
    let mut t = 0;
    let mut cur = head;
    while let Some(d) = cur {
        // SAFETY: as for `walk_windows`.
        let d = unsafe { d.as_ref() };
        t += d.region.bytes;
        cur = d.next;
    }
    t
}

fn published(a: &Arena) -> usize {
    walk_windows(a.state.windows) + walk_direct(a.state.large)
}

/// The footprint-vs-published-capacity identity, re-asserted at every rung of a request ladder. The point of
/// the ladder is that the two quantities are produced by different code (`total_usage` loads one atomic; the
/// walk sums a list the atomic was maintained against), so agreement across a changing sequence is evidence
/// and not a tautology.
#[test]
fn uc06_footprint_equals_published_capacity_across_a_ladder() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    // A ladder that touches the window tier, the medium tier, and the dedicated tier, holding every grant
    // live so the footprint only ever grows.
    let mut held = Vec::new();
    for size in [32usize, 512, 4096, 100_000, 3 * 1024 * 1024] {
        let c = a.allocate(size);
        assert!(!c.ptr.is_null(), "the {size}-byte rung of the ladder was refused");
        held.push(c);
        assert_eq!(
            a.state.total_usage(),
            published(&a),
            "after a {size}-byte grant the report must equal windows plus dedicated bytes"
        );
        // Capacity is never the request: it is a sum of whole published ranges, so it is at least the
        // cumulative page count and, once the dedicated rung lands, strictly above the raw request.
        assert!(a.state.total_usage() >= size, "capacity below the request it served");
    }
    // Releasing every block returns the runs to their windows but publishes no change to capacity until the
    // ranges themselves go: the footprint must still equal the walk, not drift as grants leave.
    for c in held {
        assert!(a.pop(c.ptr, 0), "a live grant refused to release");
        assert_eq!(
            a.state.total_usage(),
            published(&a),
            "release moved footprint away from capacity"
        );
    }
    a.teardown();
    assert_eq!(a.state.total_usage(), 0, "teardown must clear the footprint");
    assert_eq!(published(&a), 0, "and the published ranges with it");
}

/// The per-class table reads positional slots, and two positions disagree with `runs::tier` on purpose
/// (`arena.rs` around [arena-total-usage-3], [arena-total-usage-of-class-2]). A grant can therefore be live
/// yet absent from the slot its size names. Pinning the divergence is the whole point: an implementation
/// "fixed" to make every class slot agree with the tier would pass a naive test and break upstream parity.
#[test]
fn uc06_class_slots_follow_the_positional_table_not_the_tier() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());

    // The classes are distinct powers of two, so each `total_usage_of_class` call selects one slot by
    // position: precise=0, small=1, medium=2, large=3, huge=4.
    assert_eq!(
        a.state.total_usage_of_class(CLASS_PRECISE),
        0,
        "nothing granted yet, so every slot is zero"
    );
    assert_eq!(
        a.state.total_usage_of_class(12345),
        0,
        "a size that is not one of the five classes names no slot and reads 0"
    );

    // A 32-byte grant: the run is one page, charged to a tier slot. It lands in `precise` (position 0),
    // measured 4096, because a 32-byte run's tier is 0.
    let _ = a.push(32);
    assert_eq!(
        a.state.total_usage_of_class(CLASS_PRECISE),
        FIB_UNIT,
        "a one-page run charges the precise slot one page"
    );

    // The trap. A 512-byte request is exactly `CLASS_SMALL`, whose slot is position 1, but its run's tier is
    // 0 (upstream's `tier` first arm is `<=`, so 512 is "at most small"). So it charges position 0, and the
    // CLASS_SMALL slot stays 0. Asserting the *obvious* `usage_of_class(CLASS_SMALL) == FIB_UNIT` here would
    // be wrong for this profile; the measured behaviour is the divergence itself.
    let _ = a.push(CLASS_SMALL);
    assert_eq!(
        a.state.total_usage_of_class(CLASS_SMALL),
        0,
        "the small slot is position 1; a 512-byte run is tier 0, so it charges precise, not small"
    );
    assert_eq!(
        a.state.total_usage_of_class(CLASS_PRECISE),
        2 * FIB_UNIT,
        "both sub-page grants now sit in the precise slot"
    );

    // The medium class agrees with its tier (`tier(4096)` is 2), so here the obvious reading holds.
    let _ = a.push(CLASS_MEDIUM);
    assert_eq!(
        a.state.total_usage_of_class(CLASS_MEDIUM),
        FIB_UNIT,
        "a 4096-byte run is tier 2, which is exactly the medium position"
    );

    // The huge class: a dedicated mapping charges slot 4 directly (`dedicated`'s `tier4` accounting),
    // measured, so the huge slot tracks dedicated bytes and nothing else.
    let big = a.allocate(3 * 1024 * 1024);
    assert!(!big.ptr.is_null(), "a 3 MiB dedicated grant must be served");
    assert_eq!(
        a.state.total_usage_of_class(CLASS_HUGE),
        a.state.total_usage() - 61_440,
        "the huge slot is exactly the dedicated mappings; the window's 61,440 stays in the low slots"
    );
    assert_eq!(
        a.state.total_usage_of_class(CLASS_LARGE),
        0,
        "the large slot (position 3) is untouched by a dedicated grant - the huge position, not large, moves"
    );
}

/// The five pointer queries on six kinds of pointer. This is the row-7 grid a caller auditing a pointer
/// walks, and each column has a distinct, measured answer. It is deliberately exhaustive over the kinds
/// because collapsing any two columns is a real defect (`present` becoming `has_provenance`, or `shared`
/// diverging from its forwarder), not a hypothetical.
#[test]
fn uc06_pointer_queries_separate_every_answer_a_caller_can_ask() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    let mut b = Arena::new();
    assert!(b.boot());

    let mine = a.push(64); // a live block of `a`
    let interior = unsafe { mine.ptr.add(96) }; // inside the run's window, not a boundary
    let foreign_chunk = b.push(64); // a live block of `b`
    let theirs = foreign_chunk.ptr;
    let wild = (usize::MAX / 2) as *mut u8;
    let null: *mut u8 = core::ptr::null_mut();

    // (size, present, is_valid_block, has_provenance, shared_size_of_alloc) for each kind, all measured.
    let own = (64, true, true, true, 64);
    let mid = (0, false, false, true, 0); // interior: provenance without presence
    let rel; // filled after release, below
    let foreign = (0, false, false, false, 0); // live elsewhere: not even provenance
    let bad = (0, false, false, false, 0); // wild
    let nope = (0, false, false, false, 0); // null

    let ask = |a: &Arena, p: *mut u8| {
        (
            a.state.size_of_alloc(p),
            a.state.present(p),
            a.state.is_valid_block(p),
            a.state.has_provenance(p),
            a.state.shared_size_of_alloc(p),
        )
    };
    assert_eq!(ask(&a, mine.ptr), own, "our live block: all five agree it is ours");
    assert_eq!(ask(&a, interior), mid, "an interior pointer: provenance yes, presence no");
    assert_eq!(ask(&a, theirs), foreign, "another arena's live block is not ours on any axis");
    assert_eq!(ask(&a, wild), bad, "a wild address is refused on every axis");
    assert_eq!(ask(&a, null), nope, "null is nobody's block");

    // `shared_size_of_alloc` is the forwarding wrapper (`arena.rs` [arena-shared-size-of-alloc-1]): it must
    // equal `size_of_alloc` on every kind, not just on ours.
    for p in [mine.ptr, interior, theirs, wild, null] {
        assert_eq!(
            a.state.shared_size_of_alloc(p),
            a.state.size_of_alloc(p),
            "the shared view must equal the direct one for {p:p}"
        );
    }
    // `is_valid_block` forwards to `present` ([arena-is-valid-block-1]): same answer everywhere.
    for p in [mine.ptr, interior, theirs, wild, null] {
        assert_eq!(a.state.is_valid_block(p), a.state.present(p), "is_valid must track present");
    }

    // Released: keeps provenance (the window is published), loses presence and size.
    assert!(a.pop(mine.ptr, 0), "release must succeed");
    rel = (0, false, false, true, 0);
    assert_eq!(ask(&a, mine.ptr), rel, "a released block: present false, provenance still true");

    // The sixth kind, and the only one whose liveness is not a run marker: a dedicated mapping. `release`
    // clears the descriptor's `live` byte instead of unlinking it ([arena-release-18]), so a freed direct
    // stays in the directory and keeps its provenance while its extent has to read as zero. Every window
    // cell above passes with the direct liveness test dropped, because none of them ever had one.
    // Measured on this build: live 3,145,728 / freed 0.
    let direct = a.allocate(3 * 1024 * 1024);
    assert!(!direct.ptr.is_null(), "a 3 MiB dedicated grant must be served");
    assert_eq!(
        ask(&a, direct.ptr),
        (3 * 1024 * 1024, true, true, true, 3 * 1024 * 1024),
        "a live dedicated grant reports its whole capacity on every axis"
    );
    assert!(a.pop(direct.ptr, 0), "releasing a dedicated grant must succeed");
    assert_eq!(
        ask(&a, direct.ptr),
        (0, false, false, true, 0),
        "a freed-but-cached dedicated grant: no extent, no presence, provenance kept, because the mapping \
         is parked rather than unmapped"
    );

    b.teardown();
    a.teardown();
}

/// `available_buffer` is `free_pages * FIB_UNIT`, a separately-scaled quantity from the footprint. The
/// invariants that hold by construction, measured across states: buffer never exceeds footprint; boot leaves
/// the whole window buffered; a dedicated grant (which reserves its own range) does not touch the window's
/// buffer; teardown zeroes both.
#[test]
fn uc06_available_buffer_is_separately_scaled_and_bounded() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    assert_eq!(
        a.state.available_buffer(),
        a.state.total_usage(),
        "a freshly booted window is entirely free pages and entirely committed, so buffer equals footprint"
    );

    // A grant consumes whole pages from the buffer and nothing from the footprint (the window is already
    // published), so the two move in opposite directions and then settle.
    let c = a.push(64);
    assert!(
        a.state.available_buffer() < a.state.total_usage(),
        "the grant took buffer but published nothing"
    );
    assert!(
        a.state.available_buffer() <= a.state.total_usage(),
        "{} buffered exceeds {} committed",
        a.state.available_buffer(),
        a.state.total_usage()
    );

    // A dedicated grant maps its own range, so it raises the footprint (new published bytes) without drawing
    // from the window's buffer - the two quantities have independent sources.
    let before_buf = a.state.available_buffer();
    let before_used = a.state.total_usage();
    let big = a.allocate(2 * 1024 * 1024);
    assert!(!big.ptr.is_null(), "a 2 MiB dedicated grant must be served");
    assert_eq!(
        a.state.available_buffer(),
        before_buf,
        "a dedicated grant must not touch the window buffer"
    );
    assert!(a.state.total_usage() > before_used, "and it must add committed bytes");
    assert!(
        a.state.available_buffer() <= a.state.total_usage(),
        "buffer still bounded by footprint"
    );

    // The buffer is a page count in bytes: it is always a whole multiple of FIB_UNIT.
    assert_eq!(
        a.state.available_buffer() % FIB_UNIT,
        0,
        "available_buffer is free_pages * FIB_UNIT, so never a partial page"
    );

    let _ = a.pop(c.ptr, 0);
    a.teardown();
    assert_eq!(a.state.available_buffer(), 0, "teardown releases every buffered page too");
}

/// Breadth-side inertness: the whole pointer grid and both counters, re-read across nine rounds, must not
/// move - the level-1 counterpart of the scenario's snapshot-diff, over more inputs.
#[test]
fn uc06_the_whole_grid_is_side_effect_free() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    let mine = a.push(96);
    let interior = unsafe { mine.ptr.add(128) };
    let snap = |a: &Arena| {
        (
            a.state.total_usage(),
            a.state.available_buffer(),
            a.state.size_of_alloc(mine.ptr),
            a.state.has_provenance(interior),
            a.state.present(interior),
            a.state.total_usage_of_class(CLASS_PRECISE),
        )
    };
    let first = snap(&a);
    for _ in 0..9 {
        let _ = snap(&a);
    }
    assert_eq!(snap(&a), first, "nine rounds of the grid moved none of the six values");
    a.teardown();
}
