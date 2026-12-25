//! UC-09 at level 1: teardown, drilled across the shapes a dropped arena actually arrives in.
//! Row 9's breadth evidence; `uc09_arena_teardown_returns_its_memory` in `uc_slice_test.rs` is its level-0 scenario.
//!
//! Method (the user's, 2026-12-21): *"the small test cases should map 1:1 with any use case scenario described
//! in a system requirements specification ... then drill them down into lower-level test cases for breadth."*
//!
//! # The axes
//!
//! The hand-back promise is one sentence with six separable acts inside it. A single scenario threads one value
//! through all six and cannot say which act failed, which is why the row sat at 75: the scenario passes, the
//! mechanism passes, and nothing drilled the entry against alternatives. Each cell here isolates one act:
//!
//! * the window walk hands back *every* published window, not just the head,
//! * the parked spare is released, read where it lives (the `spare` field, and RSS for the pages),
//! * the dedicated list is drained and its range returned,
//! * the half-prepared standby is released - the one list `discard_window` cannot reach, so it needs its own arm,
//! * the idle descriptor lists are unmapped, and the two arms have twin shapes with different lengths,
//! * a second pass and a bare `Drop` are both safe (idempotence, and the destructor reaching the body).
//!
//! # Oracles, and which act each one can see
//!
//! Measured on this build (2026-12-25, throwaway probes since deleted), and re-asserted below so the row's claims
//! are witnesses and not prose:
//!
//! * **`/proc/self/maps`** sees the *descriptor* mappings the standby and idle arms unmap. Those come from
//!   `region::map(size_of::<..>(), ..)` outside the reservation, so a live `unmap` removes them and a body that
//!   skips the unmap leaves the address mapped. Addresses are carved uniquely, so a `maps` read at a given
//!   pointer is stable under the parallel test run and these cells are not `#[ignore]`d.
//! * **RSS** (`/proc/self/statm`) sees the *spare's backing*, which `maps` cannot. The parked spare is a region
//!   inside the reservation: `release_spare` unbacks it (dropping the resident pages, measured -2044kB for a 2MiB
//!   spare, control 0kB) but the reservation mapping persists, so `maps` still reads it as present either way.
//!   RSS is process-global, so those cells are `#[ignore]`d and run with `--test-threads=1`.
//! * The **`spare` field** (`spare.base`, `spare.bytes`, the rest of the `Region`) is the in-process readback that
//!   does not depend on RSS: a body that never clears it is caught here, and a body that clears it without
//!   unbacking is caught by RSS, not here. The two together separate the two failure modes.
//! * **`window_count` / `total_usage` / the lists themselves** see the walk and the drain, in-process and parallel-
//!   safe. `drop_direct` credits `mapped_bytes` back, so a dedicated range whose release is skipped leaves a
//!   non-zero footprint - the counter, not an address, is the reliable dedicated-oracle here (a fresh arena does
//!   not necessarily re-grant a released VA, measured earlier).
//!
//! # Figures
//!
//! Measured, not derived: `FIB_UNIT` 4096, boot footprint 61,440 with `window_count` 1 already provisioned, a
//! window's `bytes` = `FIB_UNITS * FIB_UNIT` = 2,093,056, `size_of::<Window>()` 149,552, `size_of::<Direct>()` 136,
//! a dedicated grant needs a request above `FIB_DIRECT_LIMIT` (262,144) to land on `large`, and a `recycle =
//! false` discard parks the descriptor on `idle_window` - but only while the list is empty, so back-to-back
//! discards with no intervening `prepare_window` stack it to depth 2 (measured on this build). A prepare reuses
//! the head, so the depth is transient and a test must park both descriptors before tearing down. A different
//! number below means a profile moved, which is what should fail.

use fibmalloc_core::arena::Arena;
use fibmalloc_core::config::{FIB_UNIT, FIB_UNITS};
use fibmalloc_core::runs::{Direct, Window};
use fibmalloc_core::va;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, MutexGuard, OnceLock};

/// A dedicated request large enough to reach the `large` list rather than the rank tier (262,144 is the boundary;
/// 1 MiB is a rank-free grant measured to land on `large`).
const DEDICATED: usize = 1 << 20;

fn serialise() -> MutexGuard<'static, ()> {
    static SERIAL: OnceLock<Mutex<()>> = OnceLock::new();
    let m = SERIAL.get_or_init(|| Mutex::new(()));
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// RSS in KiB from `/proc/self/statm` (field 2, resident pages).
fn resident_kb() -> usize {
    let s = std::fs::read_to_string("/proc/self/statm").expect("statm readable");
    s.split_whitespace()
        .nth(1)
        .expect("resident field")
        .parse::<usize>()
        .expect("resident is a number")
        * 4
}

/// Is `p` inside any mapping still live in this process?
fn mapped(p: *const u8) -> bool {
    let want = p as usize;
    std::fs::read_to_string("/proc/self/maps").expect("maps readable").lines().any(|l| {
        let Some(r) = l.split_whitespace().next() else { return false };
        let mut it = r.split('-');
        let lo = it.next().and_then(|s| usize::from_str_radix(s, 16).ok());
        let hi = it.next().and_then(|s| usize::from_str_radix(s, 16).ok());
        matches!((lo, hi), (Some(lo), Some(hi)) if want >= lo && want < hi)
    })
}

/// Walk a `NonNull` list of descriptors and count it, read-only.
fn list_len<T>(
    head: Option<std::ptr::NonNull<T>>,
    next: fn(*const T) -> Option<std::ptr::NonNull<T>>,
) -> usize {
    let mut n = 0;
    let mut cur = head;
    while let Some(p) = cur {
        n += 1;
        cur = next(p.as_ptr());
    }
    n
}

/// The address `region::release` (via `unback`) hands back to the process reservation's LIFO free stack, read
/// back without touching the pages. A released reservation-backed region is the top of that stack, so the very
/// next `va::carve` returns exactly its base. This is the deterministic sibling of the RSS cells: an empty
/// `release_spare` / standby arm that skips `region::unback` but still clears the field passes the field read and
/// the RSS control, yet leaves the stack untouched so this carve returns a *different* address. `#[test]`ed only
/// under `serialise()`, because the reservation stack is process-global and a concurrent arena could interleave a
/// release between ours and the carve.
fn va_reuses(addr: *mut u8) -> bool {
    va::carve(FIB_UNIT) == addr
}

fn window_next(w: *const Window) -> Option<std::ptr::NonNull<Window>> {
    // SAFETY: caller guarantees a live list link.
    unsafe { (*w).next }
}
fn direct_next(d: *const Direct) -> Option<std::ptr::NonNull<Direct>> {
    // SAFETY: caller guarantees a live list link.
    unsafe { (*d).next }
}

/// Park a spare on `a` by making a window trim-eligible and discarding it with `recycle = true`.
///
/// `discard_window`'s spare arm needs `recycle && trim && !frozen && spare empty && bytes == FIB_UNITS * FIB_UNIT`
/// (all five measured), and only the unit layer sets `trim` (after `INITIAL_WINDOWS + 8` windows), so this helper
/// sits at the one altitude that can reach it. Returns the parked region's `(base, bytes)`.
///
/// # Safety
/// The caller passes a booted arena; `head` is the window `prepare_window` just linked, and this discards it,
/// the preconditions `discard_window` documents (a live published window, the owner thread).
unsafe fn park_spare(a: &mut Arena) -> (*mut u8, usize) {
    assert!(a.state.prepare_window(FIB_UNITS, 12u8), "the spare cell needs a window");
    let mut head = a.state.windows.expect("prepare_window links the window it published");
    // SAFETY: `head` is the just-published window of this arena, live, owner thread.
    unsafe {
        let w = head.as_mut();
        let base = w.region.base;
        let bytes = w.region.bytes;
        w.trim = true;
        a.state.discard_window(w, true);
        (base, bytes)
    }
}

/// The window walk hands back *every* published window, not just the head. A body that dropped only the first
/// would leave the rest on the list and keep their bytes accounted; the scenario threads one window and cannot
/// see it. `boot` provisions one window, so this adds fifteen more and expects the drain of all sixteen.
#[test]
fn uc09_walk_drains_every_window_not_just_the_head() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    assert_eq!(a.state.window_count, 1, "boot provisions one window");
    for _ in 0..15 {
        assert!(a.state.prepare_window(FIB_UNITS, 12u8), "the ladder needs a window each round");
    }
    assert_eq!(a.state.window_count, 16, "sixteen windows are on the list");
    assert!(a.state.total_usage() > 0, "and a footprint to hand back");

    a.teardown();

    assert!(a.state.windows.is_none(), "no window survives the walk");
    assert_eq!(
        list_len(a.state.windows, window_next),
        0,
        "and the list is empty, not just unheaded"
    );
    assert_eq!(a.state.total_usage(), 0, "none keeps its accounting");
    assert_eq!(a.state.window_count, 0, "the count is released with the list");
    assert!(a.state.spare.base.is_null(), "a dropped arena retains no backing");
}

/// The spare is released, read where it lives. This is the leg the existing scenario's `spare.base.is_null()`
/// never exercised: it asserted on an arena that parked nothing, so removing the release from `teardown` passed.
#[test]
fn uc09_release_clears_a_parked_spare() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    let (base, bytes) = unsafe { park_spare(&mut a) };
    assert!(!a.state.spare.base.is_null(), "the spare is parked before release");
    assert_eq!(a.state.spare.base, base, "the parked spare is the window just discarded");
    assert_eq!(a.state.spare.bytes, bytes, "with its whole backing retained");

    a.release_spare();

    assert!(a.state.spare.base.is_null(), "`spare` still names an address");
    assert_eq!(a.state.spare.bytes, 0, "`spare` still names a length");
    // `Region::new()` is an all-zero region, so pinning the *other* fields shows the whole struct was reset and
    // not only its first word; a partial clear leaves one of these behind.
    assert_eq!(a.state.spare.reservation, 0, "the reservation length survives a drop");
    assert!(!a.state.spare.direct, "the direct flag survives a drop");
    assert!(!a.state.spare.outside, "the outside flag survives a drop");
    assert!(a.state.spare.owner.is_none(), "the owner token survives a drop");
    assert!(!a.state.spare.frozen.load(Ordering::Relaxed), "the frozen flag survives a drop");
    a.teardown();
}

/// Clearing the field is not the promise, handing the pages back is. RSS is the only oracle that sees the unback,
/// so this cell measures it: a parked 2 MiB spare is resident, and releasing it drops RSS while an empty release
/// does not. `#[ignore]`d because RSS is process-global.
#[test]
#[ignore = "process-global RSS: run with --test-threads=1"]
fn uc09_release_hands_the_pages_back() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    let (base, bytes) = unsafe { park_spare(&mut a) };
    // SAFETY: the parked spare region, live and mapped until this returns.
    unsafe { core::ptr::write_bytes(base, 0xA5, bytes) };
    let before = resident_kb();
    a.release_spare();
    let after = resident_kb();
    let released_kb = bytes / 1024;
    assert!(
        before > after && before - after > released_kb * 3 / 4,
        "release_spare did not drop RSS: {before}kB -> {after}kB, expected a fall near {released_kb}kB. A body \
         that cleared `spare` without unbacking passes the field-read cell and fails here."
    );
    // Control: the same call with nothing parked moves nothing, so the fall above is the release and not ambient
    // noise. Without this the measurement is not attributable.
    let c_before = resident_kb();
    a.release_spare();
    let c_after = resident_kb();
    assert!(
        c_before.abs_diff(c_after) < 128,
        "an empty release moved RSS {c_before}kB -> {c_after}kB; the control is not quiet, so the fall above \
         could be noise"
    );
    a.teardown();
}

/// Releasing an empty spare changes no accounting and stays null: the release path must not touch
/// `mapped_bytes` and must be safe to call twice. A body that unbacked the reservation regardless of whether a
/// spare was parked would corrupt the ledger of a live arena, and the RSS cell above cannot see that (it runs on
/// a parked spare); this is the empty-spare side.
#[test]
fn uc09_release_of_an_empty_spare_moves_no_accounting() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    assert!(a.state.spare.base.is_null(), "a fresh arena parks nothing");
    let usage = a.state.total_usage();
    assert!(usage > 0, "the check runs against a live footprint, not a vacuous 0 == 0");
    a.release_spare();
    a.release_spare();
    assert!(a.state.spare.base.is_null(), "a double release stays null");
    assert_eq!(a.state.total_usage(), usage, "an empty release changes no accounting");
    a.teardown();
}

/// The dedicated list is drained, and each range's backing is returned, seen through the ledger rather than an
/// address: `drop_direct` credits `mapped_bytes` back, so a range whose release is skipped leaves a non-zero
/// footprint after teardown even though the list was unlinked.
#[test]
fn uc09_teardown_drains_the_dedicated_list() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    let mut dropped = 0;
    for _ in 0..3 {
        let c = a.allocate(DEDICATED);
        assert!(!c.ptr.is_null(), "the cell needs a dedicated grant above the direct limit");
        // SAFETY: this arena's own grant, live for the touch.
        unsafe { core::ptr::write_bytes(c.ptr, 0xC3, 64) };
        // Release one of the three mid-test so the drain is not a single-take, and the walk reads a list.
        if dropped == 0 {
            if let Some(d) = a.state.large {
                a.state.drop_direct(d);
                dropped += 1;
            }
        }
    }
    let on_list = list_len(a.state.large, direct_next);
    assert!(on_list >= 1, "dedicated grants remain on `large` to be drained, measured {on_list}");
    assert!(a.state.total_usage() > 0, "a dedicated grant is a footprint teardown must clear");

    a.teardown();

    assert!(a.state.large.is_none(), "no dedicated range survives");
    assert_eq!(list_len(a.state.large, direct_next), 0, "the list is empty, not just unheaded");
    assert_eq!(
        a.state.total_usage(),
        0,
        "and every range's credit was released, not just unlinked"
    );
    assert!(a.state.spare.base.is_null(), "teardown holds no spare");
    // The mid-test `drop_direct` fired (the later grants reuse its descriptor, so it is not on the idle list at
    // teardown; the release-side proof here is that the ledger still reads zero after a partial release plus a
    // full drain, which the previous two lines carry).
    assert_eq!(dropped, 1, "one dedicated grant was released before teardown");
}

/// The standby is the list `discard_window` cannot reach (it never landed on `windows`), so it has its own arm.
/// The arm unbacks the region *and* unmaps the descriptor; the descriptor mapping is outside the reservation, so
/// only the unmap removes it, which is what `maps` checks here. `boot + prepare_window(8, 0)` is the port's own
/// documented seam (measured: it leaves `standby` set and `windows` at boot's one).
#[test]
fn uc09_teardown_releases_a_half_prepared_standby() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    // A partial call leaves the seam open: 8 units requested, less than a window, so the publish is deferred and
    // `standby` holds the mapped descriptor.
    assert!(a.state.prepare_window(8, 0), "the partial call is still progress");
    let s = a.state.standby.expect("the partial seam leaves standby holding the window");
    let ptr = s.as_ptr() as *const u8;
    assert!(mapped(ptr), "the standby descriptor is mapped before teardown, measured {ptr:p}");

    a.teardown();

    assert!(a.state.standby.is_none(), "no standby survives the arm");
    assert!(
        !mapped(ptr),
        "the standby descriptor at {ptr:p} is still mapped: the standby unmap did not run"
    );
}

/// The standby's *backing* is released, not just unlinked: the region it held is inside the reservation, so
/// `unback` returns it to the free list (the mapping persists, as with the spare) and only RSS sees the pages
/// being handed back. `#[ignore]`d because RSS is process-global. This is the standby side of the same split the
/// spare cells make between the field/list read (parallel) and the page release (RSS, serial).
#[test]
#[ignore = "process-global RSS for a standby's backing: run with --test-threads=1"]
fn uc09_standby_backing_is_released() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    assert!(a.state.prepare_window(8, 0));
    let s = a.state.standby.expect("seam open");
    // SAFETY: a live standby descriptor this arena mapped and owns; read-only here.
    let (base, bytes) = unsafe { (s.as_ref().region.base, s.as_ref().region.bytes) };
    // SAFETY: the standby region is live and backed until teardown.
    unsafe { core::ptr::write_bytes(base, 0x3C, bytes) };
    let before = resident_kb();
    a.teardown();
    let after = resident_kb();
    assert!(
        before > after && before - after >= bytes / 1024 / 2,
        "teardown did not release the standby backing: {before}kB -> {after}kB for a {bytes}-byte region (the \
         standby arm's unback did not run)"
    );
    // A second teardown is a no-op, not a double unmap of the freed range.
    a.teardown();
    assert!(a.state.standby.is_none(), "the seam stays closed across a second pass");
}

/// The idle window list is a parked descriptor, and a dropping arena unmaps it rather than leaking it. The
/// descriptor comes from `region::map(size_of::<Window>(), ..)` outside the reservation and only the `unmap`
/// removes it, so `maps` is the oracle.
#[test]
fn uc09_teardown_unmaps_the_idle_window_descriptor() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    assert!(a.state.prepare_window(FIB_UNITS, 12u8));
    let mut head = a.state.windows.expect("linked");
    // SAFETY: the head of this arena's own windows list, live, owner thread. `recycle` false parks the descriptor.
    let p = unsafe {
        let ptr = head.as_ptr() as *const u8;
        a.state.discard_window(head.as_mut(), false);
        ptr
    };
    assert_eq!(
        list_len(a.state.idle_window, window_next),
        1,
        "one descriptor parked on idle_window"
    );
    assert!(mapped(p), "idle descriptor {p:p} is mapped before teardown");

    a.teardown();

    assert!(a.state.idle_window.is_none(), "the idle window list is emptied");
    assert!(!mapped(p), "idle descriptor {p:p} survives teardown - its unmap did not run");
}

/// The `idle_direct` twin, on its own list and with its own length (`size_of::<Direct>()` = 136, not the window's
/// 149,552). A body that reused the window arm's length, or drained only one list, is caught by the `Direct`
/// descriptor's mapping at its own address.
#[test]
fn uc09_teardown_unmaps_the_idle_direct_descriptor() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    let c = a.allocate(DEDICATED);
    assert!(!c.ptr.is_null(), "the cell needs a dedicated grant");
    // SAFETY: this arena's own grant, live for the touch.
    unsafe { core::ptr::write_bytes(c.ptr, 0x11, 64) };
    let d = a.state.large.expect("the grant put a Direct on `large`");
    // drop_direct releases the region and parks the descriptor on idle_direct (measured).
    a.state.drop_direct(d);
    let dp = a.state.idle_direct.expect("drop_direct parked the descriptor on idle_direct");
    let ptr = dp.as_ptr() as *const u8;
    assert!(mapped(ptr), "the idle direct descriptor is mapped, measured {ptr:p}");

    a.teardown();

    assert!(a.state.idle_direct.is_none(), "the idle direct list is emptied");
    assert!(!mapped(ptr), "the idle direct descriptor at {ptr:p} is still mapped");
}

/// The two idle arms are twins with different lengths, so a body that drains one list leaves the other mapped.
/// This cell builds both states on one arena and requires both descriptors gone after a single teardown.
#[test]
fn uc09_teardown_drains_both_idle_lists_together() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    // idle_window
    assert!(a.state.prepare_window(FIB_UNITS, 12u8));
    let mut head = a.state.windows.expect("linked");
    let wp = unsafe {
        let ptr = head.as_ptr() as *const u8;
        a.state.discard_window(head.as_mut(), false);
        ptr
    };
    // idle_direct
    let c = a.allocate(DEDICATED);
    assert!(!c.ptr.is_null());
    let d = a.state.large.expect("dedicated grant on large");
    a.state.drop_direct(d);
    let dp = a.state.idle_direct.expect("descriptor parked on idle_direct");
    let dp = dp.as_ptr() as *const u8;
    assert!(mapped(wp) && mapped(dp), "both idle descriptors mapped before teardown");

    a.teardown();

    assert!(a.state.idle_window.is_none() && a.state.idle_direct.is_none(), "both lists emptied");
    assert!(!mapped(wp), "idle_window descriptor {wp:p} still mapped - that arm did not run");
    assert!(!mapped(dp), "idle_direct descriptor {dp:p} still mapped - that arm did not run");
}

/// Idempotence at the altitude the promise is used: an explicit call and then scope exit, which is what happens
/// when a caller tears a live arena down and then drops it. Every list is empty, so the second pass must be a
/// no-op rather than a second unmap of a freed range.
#[test]
fn uc09_teardown_twice_is_safe_after_the_drain() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    let _ = a.allocate(DEDICATED);
    let _ = unsafe { park_spare(&mut a) };
    a.teardown();
    let mid = a.state.total_usage();
    a.teardown();
    assert_eq!(mid, 0, "the first pass left the footprint at zero");
    assert_eq!(a.state.total_usage(), 0, "and the second kept it there");
    assert!(a.state.windows.is_none() && a.state.large.is_none());
    assert!(a.state.standby.is_none());
    assert!(a.state.idle_window.is_none() && a.state.idle_direct.is_none());
    assert!(a.state.spare.base.is_null());
}

/// The destructor reaches the body, and the release it performs is the real one: RSS falls when a booted arena
/// holding a parked spare is dropped with no explicit call. `#[ignore]`d because RSS is process-global. The
/// earlier scenario's Drop leg leaned on address reuse (measured not to be a reliable oracle), so the hand-back
/// is checked where it is actually visible.
#[test]
#[ignore = "process-global RSS after a scope-exit drop: run with --test-threads=1"]
fn uc09_drop_releases_a_parked_spare() {
    let _s = serialise();
    assert!(
        core::mem::needs_drop::<Arena>(),
        "UC-09: scope-exit handback needs a destructor; without it nothing below runs"
    );
    // A baseline arena that also holds a spare, kept alive so ambient harness RSS is present in both readings.
    let mut a = Arena::new();
    assert!(a.boot());
    let (base, bytes) = unsafe { park_spare(&mut a) };
    // SAFETY: the parked region, live and mapped until dropped.
    unsafe { core::ptr::write_bytes(base, 0x9E, bytes) };
    let before = resident_kb();
    drop(a); // runs teardown with no explicit call
    let after = resident_kb();
    let released_kb = bytes / 1024;
    assert!(
        before > after && before - after > released_kb * 3 / 4,
        "dropping an arena with a parked spare did not release its pages: {before}kB -> {after}kB, expected a \
         fall near {released_kb}kB (the destructor's release path did not run)"
    );
}

/// A dropped arena must not reach into a still-live one. Two arenas share the process reservation, so a body that
/// unbacked the wrong range shows up as a corrupted payload or a lost footprint on the keeper.
#[test]
fn uc09_a_drop_does_not_reach_a_live_arena() {
    let _s = serialise();
    let mut keeper = Arena::new();
    assert!(keeper.boot());
    let p = keeper.allocate(FIB_UNIT);
    assert!(!p.ptr.is_null());
    // SAFETY: this arena's own grant.
    unsafe { core::ptr::write_bytes(p.ptr, 0x4D, FIB_UNIT) };
    let before = keeper.state.total_usage();

    {
        let mut a = Arena::new();
        assert!(a.boot());
        let _ = unsafe { park_spare(&mut a) };
        let _ = a.allocate(DEDICATED);
        // Dropped mid-test: the handback must stay inside `a`.
    }

    // SAFETY: the grant is still the keeper's; the keeper is alive.
    assert_eq!(unsafe { *p.ptr }, 0x4D, "a dropped arena corrupted a live one's payload");
    assert!(
        keeper.state.total_usage() >= before,
        "the live arena's footprint shrank across an unrelated drop"
    );
    assert!(keeper.state.present(p.ptr), "and the grant is still reported live");
    keeper.teardown();
}

/// The address a released reservation-backed region returns to: `region::unback` hands it to `va`'s LIFO free
/// stack, so the next `va::carve` yields exactly the freed base. This is the deterministic (non-RSS, parallel-safe
/// under `serialise`) twin of `uc09_release_hands_the_pages_back`. A `drop_spare` that cleared `spare` but skipped
/// `region::unback` passes the field cell and the RSS control, yet never pushes the address, so the carve here
/// differs. This is the oracle that kills the skip-unback mutant without a page measurement.
#[test]
fn uc09_release_returns_the_spare_address_to_the_stack() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    let (base, _bytes) = unsafe { park_spare(&mut a) };
    assert!(!base.is_null(), "a spare is parked before release");
    a.release_spare();
    assert!(a.state.spare.base.is_null(), "field cleared");
    assert!(
        va_reuses(base),
        "the released spare base {base:p} was not handed back to the va stack: region::unback did not run \
         (a body that clears `spare` without unbacking passes the field cell and fails here)"
    );
    a.teardown();
}

/// `teardown` calls `release_spare`, so a full teardown must also return the parked spare's address. If the
/// `release_spare` leg were dropped from the teardown body the field would survive on a later read and the address never
/// re-appears on the stack; here the spare base is only reachable through that leg, so the carve witnesses the leg
/// ran rather than merely that `spare` read empty afterwards.
#[test]
fn uc09_teardown_returns_the_spare_address() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    let (base, _bytes) = unsafe { park_spare(&mut a) };
    a.teardown();
    assert!(
        va_reuses(base),
        "teardown did not release the spare's address {base:p} back to the va stack (the release_spare leg of \
         teardown did not run its unback)"
    );
}

/// The destructor routes through `teardown`, so a dropped arena's spare address is handed back with no explicit
/// call. This is the deterministic Drop witness that replaces the scenario's unreliable address-reuse leg: it needs
/// no RSS and no `#[ignore]`, only `serialise` (the reservation stack is process-global).
#[test]
fn uc09_drop_returns_the_spare_address() {
    let _s = serialise();
    assert!(core::mem::needs_drop::<Arena>(), "scope-exit handback needs a destructor");
    let mut a = Arena::new();
    assert!(a.boot());
    let (base, _bytes) = unsafe { park_spare(&mut a) };
    drop(a); // runs teardown -> release_spare -> drop_spare -> unback
    assert!(
        va_reuses(base),
        "dropping an arena with a parked spare did not return its address {base:p}: the destructor's release \
         path did not run (no RSS needed, unlike the ignored drop cell)"
    );
}

/// The standby's backing is reservation-internal, so `unback` (not `maps`, which still sees the reservation) is
/// only visible through the address the region returns to. A standby arm that unlinked `standby` but skipped
/// `unback` keeps the descriptor's address off the stack, so the carve differs.
#[test]
fn uc09_teardown_returns_the_standby_address() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    assert!(a.state.prepare_window(8, 0), "the partial seam leaves standby holding the window");
    let s = a.state.standby.expect("standby set");
    // SAFETY: a live standby descriptor this arena mapped and owns; read-only.
    let base = unsafe { s.as_ref().region.base };
    a.teardown();
    assert!(
        va_reuses(base),
        "teardown did not release the standby backing's address {base:p}: the standby arm's unback did not run"
    );
}

/// The idle window descriptor's mapping is `size_of::<Window>()` (149,552, spanning ~37 pages), so both its base
/// page and its final byte page are mapped before teardown. If a teardown arm reused the `Direct` arm's
/// `size_of::<Direct>()` (136, one page) for the window, the `unmap` would free only the head page and the tail
/// page would stay mapped. This cell checks the tail explicitly, which the existing head-only `maps` check misses.
#[test]
fn uc09_idle_window_descriptor_tail_is_unmapped() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    assert!(a.state.prepare_window(FIB_UNITS, 12u8));
    let mut head = a.state.windows.expect("linked");
    // SAFETY: this arena's own head window, live, owner thread; recycle false parks the descriptor.
    let (base, tail) = unsafe {
        let b = head.as_ptr() as usize;
        let t = b + core::mem::size_of::<Window>() - 1;
        a.state.discard_window(head.as_mut(), false);
        (b, t)
    };
    assert!(
        mapped(base as *const u8) && mapped(tail as *const u8),
        "both pages of the window descriptor mapped before teardown: base={} tail={}",
        base,
        tail
    );
    a.teardown();
    assert!(!mapped(base as *const u8), "idle window descriptor base still mapped after teardown");
    assert!(
        !mapped(tail as *const u8),
        "idle window descriptor tail (base + size_of::<Window>() - 1) still mapped after teardown: the unmap used \
         a length shorter than the descriptor (an over/under-map mutant the head-only check cannot see)"
    );
}

/// A `while` -> `if` in the idle_window arm drains one descriptor and leaves the rest mapped. `idle_window` stacks
/// to depth 2, measured here by the `depth >= 2` precondition: two `recycle = false` discards back-to-back after
/// two `prepare_window` calls park both descriptors before any third prepare can reuse the head. A
/// single-descriptor cell cannot see a partial drain, so this is the cell that makes the walk observable.
#[test]
fn uc09_teardown_drains_a_multi_node_idle_window_list() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    // Two grants so two windows exist, then two rec=false discards back-to-back so both descriptors land on the
    // idle list. `boot` provisions one window, `prepare_window` adds the second.
    assert!(a.state.prepare_window(FIB_UNITS, 12u8));
    assert!(a.state.prepare_window(FIB_UNITS, 12u8));
    assert_eq!(list_len(a.state.windows, window_next), 3, "boot + two prepares = three windows");
    let mut parked = Vec::new();
    for _ in 0..2 {
        let mut h = a.state.windows.expect("a window to discard");
        // SAFETY: this arena's own head window, live, owner thread; recycle false parks the descriptor.
        let p = unsafe {
            let ptr = h.as_ptr() as *const u8;
            a.state.discard_window(h.as_mut(), false);
            ptr
        };
        parked.push(p);
    }
    let depth = list_len(a.state.idle_window, window_next);
    assert!(
        depth >= 2,
        "idle_window must stack past one for this cell to test the walk, measured {depth}",
    );
    a.teardown();
    assert!(a.state.idle_window.is_none(), "the whole idle_window list drained, not just the head");
    for p in &parked {
        assert!(!mapped(*p), "idle_window descriptor {p:p} survived a partial drain");
    }
}

/// `idle_direct` can hold more than one descriptor (measured: three `drop_direct` calls with no intervening grant
/// park depth 3). A teardown body whose `idle_direct` loop drained only the head (`while` -> one-take) leaves the
/// tail of the list mapped and the head non-null. The scenario and the single-descriptor cells never build depth
/// > 1, so only this cell proves the loop walks the whole list.
#[test]
fn uc09_teardown_drains_a_multi_node_idle_direct_list() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    // Three grants first (no drops in between, or a later grant reuses the just-parked descriptor and the list
    // never stacks past depth 1, measured), then release all three so idle_direct accumulates a real multi-node
    // list to walk.
    for _ in 0..3 {
        let c = a.allocate(DEDICATED);
        assert!(!c.ptr.is_null(), "the cell needs three dedicated grants");
    }
    let mut ptrs = Vec::new();
    for _ in 0..3 {
        if let Some(d) = a.state.large {
            ptrs.push(d.as_ptr() as *const u8);
            a.state.drop_direct(d);
        }
    }
    assert!(
        list_len(a.state.idle_direct, direct_next) >= 2,
        "idle_direct must stack for this cell to test the walk, measured {}",
        list_len(a.state.idle_direct, direct_next)
    );
    a.teardown();
    assert!(a.state.idle_direct.is_none(), "the whole idle_direct list drained, not just the head");
    for p in &ptrs {
        assert!(!mapped(*p), "idle_direct descriptor {p:p} survived a partial drain");
    }
}

/// The header's numbers, pinned. The cells use `size_of` expressions, so a layout change must surface as a
/// concrete figure here; the "the two descriptor lengths differ" fact is what makes swapping the idle unmap
/// lengths a detectable edit rather than an equivalence.
#[test]
fn uc09_the_measured_layout_numbers_hold() {
    let _s = serialise();
    assert_eq!(core::mem::size_of::<Window>(), 149_552, "the standby/idle window unmap length");
    assert_eq!(core::mem::size_of::<Direct>(), 136, "the idle direct unmap length");
    assert_ne!(
        core::mem::size_of::<Direct>(),
        core::mem::size_of::<Window>(),
        "the two descriptor unmap lengths became equal, so swapping them would be unobservable"
    );
    let mut a = Arena::new();
    assert!(a.boot());
    assert_eq!(a.state.total_usage(), 61_440, "the boot footprint in the header");
    a.teardown();
    assert_eq!(a.state.total_usage(), 0, "and it is fully released");
}
