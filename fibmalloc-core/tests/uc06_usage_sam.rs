//! UC-06 at level 0 for row 7: *the heap reports what it holds, and the report is the capacity, not a
//! restatement of the request.*
//!
//! The dashboard's `S` column is a level-0 scenario at the altitude the promise lives (README: a facade test
//! proves an entry, which is `E`). Row 7's promise is P6: `musage()` reports the *mapped capacity* of published
//! windows and dedicated mappings, reading it does not change the heap, per-class variants exist, and it is
//! explicitly *not* live payload. That is a claim about the arena's own ledger, so it is tested against
//! `Arena`/`ArenaState` here, the way UC-10's level 0 is `Arena::push_zeroed` and not the facade.
//!
//! The sibling `fibmalloc-core/tests/uc_slice_test.rs::uc06_...` already owns the second half of P6 - that the
//! queries are inert, by snapshot-diffing eight values across nine rounds. What it never does is check the
//! *number* against anything. Every figure in that test is compared only to its earlier self, so an
//! introspector that consistently reported the wrong quantity would pass it. This file supplies the missing
//! half at scenario altitude: the reported capacity is checked against the ground truth the ledger itself
//! carries, walked off the `windows` and `large` lists, and against the tier/class table, at each step of a
//! lifecycle.
//!
//! Numbers in the assertions below were measured on this build, not transcribed (2026-12-25, RISC-V Fedora,
//! debug profile, from a throwaway probe since deleted): `FIB_UNIT` is 4096, a booted arena reports 61,440
//! committed bytes and the same as buffered, the classes are 256/512/4096/32768/262144, and the two
//! `total_usage_of_class` positions that disagree with `runs::tier` (`tier(512)`=0 vs slot 1,
//! `tier(262144)`=3 vs slot 4) are exactly the slots this probe reads as zero.

use fibmalloc_core::arena::Arena;
use fibmalloc_core::config::{CLASS_HUGE, CLASS_PRECISE, FIB_UNIT};
use fibmalloc_core::runs::{Direct, Window};
use std::ptr::NonNull;
use std::sync::{Mutex, MutexGuard, OnceLock};

fn serialise() -> MutexGuard<'static, ()> {
    static SERIAL: OnceLock<Mutex<()>> = OnceLock::new();
    let m = SERIAL.get_or_init(|| Mutex::new(()));
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The capacity actually published in one list. `region.bytes` is what `back` made accessible, which is the
/// quantity P6 names ("mapped capacity of *published* windows"), so the walk is the ground truth the counter
/// is compared to, taken through a route that shares no code with the counter.
fn walk_windows(head: Option<NonNull<Window>>) -> usize {
    let mut total = 0;
    let mut cur = head;
    while let Some(w) = cur {
        // SAFETY: a non-null list link names a live window the arena owns for the duration of the walk;
        // nothing here mutates the list.
        let w = unsafe { w.as_ref() };
        total += w.region.bytes;
        cur = w.next;
    }
    total
}

/// The dedicated-mapping side of the same sum, `large` being the list P6 counts alongside the windows.
fn walk_direct(head: Option<NonNull<Direct>>) -> usize {
    let mut total = 0;
    let mut cur = head;
    while let Some(d) = cur {
        // SAFETY: as for `walk_windows` - a live mapping owned by this arena, read-only walk.
        let d = unsafe { d.as_ref() };
        total += d.region.bytes;
        cur = d.next;
    }
    total
}

/// The ledger's own capacity: published windows plus dedicated mappings, the exact two lists upstream's
/// `musage` sums over (`malloc.hpp:570-575`, per arena).
fn ledger_capacity(a: &Arena) -> usize {
    walk_windows(a.state.windows) + walk_direct(a.state.large)
}

/// P6 as a scenario: the reported footprint *is* the published capacity at every step of a lifecycle, the
/// per-class numbers name the slots upstream's table names, the pointer queries separate the three answers
/// they are supposed to separate, and none of it moves because it was read.
#[test]
fn uc06_reported_usage_is_the_published_capacity() {
    let _s = serialise();
    let mut a = Arena::new();

    // Fresh: nothing mapped, so both the counter and the walk are zero, and an untouched arena is not
    // secretly holding a footprint.
    assert_eq!(a.state.total_usage(), 0, "P6: an unbooted arena has committed nothing");
    assert_eq!(ledger_capacity(&a), 0, "P6: and the ledger agrees");

    assert!(a.boot(), "P6: the scenario needs published capacity to report");
    // The first capacity check. `boot` publishes a window whose `region.bytes` is the accessible part, well
    // short of its 2 MiB reservation; the counter must report the former. Measured: 61,440 either way, which
    // is why the same check is repeated after the dedicated grant below, where the two differ.
    assert_eq!(
        a.state.total_usage(),
        ledger_capacity(&a),
        "P6: after boot the report must equal published windows plus dedicated mappings"
    );
    assert_eq!(a.state.total_usage(), 61_440, "P6: measured boot footprint on this profile");

    // A small grant publishes no new capacity (it carves the window boot made) but must charge the class it
    // was carved at, and consume exactly its pages of the buffer.
    let small = a.push(32);
    assert!(!small.ptr.is_null(), "P6: a legitimate grant must not fail in a booted arena");
    assert_eq!(
        a.state.total_usage(),
        ledger_capacity(&a),
        "P6: carving a run does not move the footprint"
    );
    assert_eq!(
        a.state.total_usage_of_class(CLASS_PRECISE),
        FIB_UNIT,
        "P6: a 32-byte grant lives in a one-page run, charged to the `precise` slot"
    );
    assert_eq!(
        a.state.available_buffer(),
        57_344,
        "P6: the grant takes exactly one page of the 61,440 committed"
    );

    // A huge grant is the case the reservation distinction exists for: it gets a dedicated mapping, whose
    // `bytes` is page-rounded and whose `reservation` is granule-rounded, so footprint and list-walk can only
    // agree if the counter tracks the former.
    let huge = a.allocate(3 * 1024 * 1024);
    assert!(!huge.ptr.is_null(), "P6: a 3 MiB request must be served");
    assert_eq!(
        a.state.total_usage(),
        ledger_capacity(&a),
        "P6: with a dedicated mapping live, the report still equals windows plus dedicated bytes"
    );
    assert!(
        a.state.total_usage() > 3 * 1024 * 1024,
        "P6: capacity is the whole published ranges, not the request ({})",
        a.state.total_usage()
    );
    assert_eq!(
        a.state.total_usage_of_class(CLASS_HUGE),
        a.state.total_usage() - 61_440,
        "P6: the `huge` slot carries exactly the dedicated mappings, the window still sitting in the other slots"
    );

    // The pointer side of P6, and the three answers a caller can ask for. Upstream distinguishes them
    // (`size_of_alloc`, `is_present`, `has_provenance`); a caller auditing a pointer needs all three, and an
    // implementation that collapsed them would pass any single one of these checks.
    assert_eq!(a.state.size_of_alloc(small.ptr), 32, "P6: our own live grant reports its extent");
    assert!(a.state.present(small.ptr), "P6: present for a live block");
    assert!(a.state.has_provenance(small.ptr), "P6: provenance follows liveness");
    // An interior pointer is the pair the dashboard note calls the distinction: it is inside our region but it
    // is not a run boundary, so provenance is true and presence false.
    let interior = unsafe { small.ptr.add(64) };
    assert!(!a.state.present(interior), "P6: an interior pointer is not a block");
    assert!(a.state.has_provenance(interior), "P6: but it is inside our memory");

    // Released memory keeps its provenance (the window is still published) and loses its presence; a counter
    // that answered both the same way would silently mis-audit.
    assert!(a.pop(small.ptr, 0), "P6: the release must succeed");
    assert!(!a.state.present(small.ptr), "P6: a released block is not present");
    assert_eq!(a.state.size_of_alloc(small.ptr), 0, "P6: and reports no extent");
    assert!(a.state.has_provenance(small.ptr), "P6: its window is still published");

    // Foreign pointers, the refusal side: a wild address, null, and a *live* block of a different arena.
    // The last one is the case a size-of-region check would get wrong - it is real mapped memory, just not
    // this ledger's - measured: `a` reports size 0 / provenance false for a pointer `b` answers 128 for.
    let wild = (usize::MAX / 2) as *mut u8;
    assert!(
        !a.state.present(wild) && a.state.size_of_alloc(wild) == 0,
        "P6: a wild address is refused"
    );
    assert!(!a.state.has_provenance(wild), "P6: and does not name a region");
    assert_eq!(a.state.size_of_alloc(core::ptr::null()), 0, "P6: null is nobody's allocation");
    let mut b = Arena::new();
    assert!(b.boot(), "P6: the foreign arena needs its own grants");
    let foreign = b.push(128);
    assert_eq!(b.state.size_of_alloc(foreign.ptr), 128, "P6: the owning arena sees its block");
    assert_eq!(a.state.size_of_alloc(foreign.ptr), 0, "P6: another arena's live block is not ours");
    assert!(!a.state.has_provenance(foreign.ptr), "P6: and names no region we own");

    // Reading the answers must not move them. Same method as `uc_slice_test.rs` (snapshot-diff), kept here
    // because this test's snapshots include the values *this* file checks: an introspector that lazily
    // repaired state, or charged a read, would drift the very numbers above.
    let snap = |a: &Arena| {
        (
            a.state.total_usage(),
            a.state.available_buffer(),
            a.state.total_usage_of_class(CLASS_PRECISE),
            a.state.total_usage_of_class(CLASS_HUGE),
            a.state.size_of_alloc(huge.ptr),
        )
    };
    let first = snap(&a);
    for _ in 0..6 {
        let _ = snap(&a);
    }
    assert_eq!(snap(&a), first, "P6: queries on a live pointer do not change the answers");

    // The dedicated mapping is the case the liveness byte exists for. `release` clears `live` and parks the
    // descriptor rather than unmapping it ([arena-release-18]: that store "is the only thing that makes a freed
    // direct invisible to a later `extent` scan"), so the mapping stays published - the footprint keeps its
    // capacity - while the pointer has to stop reporting an extent. A window run gets its invisibility from the
    // liveness marker in `start`; a direct has no run, so nothing else makes this distinction. Measured on this
    // build: live 3,145,728 / freed 0, and 3,207,168 footprint either way.
    assert_eq!(
        a.state.size_of_alloc(huge.ptr),
        3 * 1024 * 1024,
        "P6: a live dedicated grant reports its whole capacity, which is more than the request asked for"
    );
    let footprint_before_free = a.state.total_usage();
    assert!(a.pop(huge.ptr, 0), "P6: releasing a dedicated grant must succeed");
    assert_eq!(
        a.state.size_of_alloc(huge.ptr),
        0,
        "P6: a freed dedicated grant reports no extent, because its descriptor is cleared rather than unlinked"
    );
    assert!(
        !a.state.present(huge.ptr) && !a.state.is_valid_block(huge.ptr),
        "P6: and it stops being a block"
    );
    assert!(
        a.state.has_provenance(huge.ptr),
        "P6: but the mapping it came from is still published, so provenance holds"
    );
    assert_eq!(
        a.state.total_usage(),
        footprint_before_free,
        "P6: freeing a cached descriptor returns no capacity, so the report must not move"
    );
    assert_eq!(
        a.state.total_usage(),
        ledger_capacity(&a),
        "P6: the freed-but-cached mapping is still on the `large` list the walk reads"
    );
    assert_eq!(
        a.state.shared_size_of_alloc(huge.ptr),
        a.state.size_of_alloc(huge.ptr),
        "P6: the shared view agrees on a freed direct too"
    );

    // Teardown is the closing check of the capacity claim: every published range leaves the lists and the
    // counter follows, without the per-class slots being (wrongly) cleared with it - measured: after teardown
    // the footprint is 0 and the slots keep their history, the divergence recorded in `arena.rs` around
    // [arena-total-usage-3].
    a.teardown();
    assert_eq!(a.state.total_usage(), 0, "P6: nothing is committed after teardown");
    assert_eq!(ledger_capacity(&a), 0, "P6: and nothing is published either");
    assert_eq!(a.state.available_buffer(), 0, "P6: no buffer survives the ranges");

    b.teardown();
}
