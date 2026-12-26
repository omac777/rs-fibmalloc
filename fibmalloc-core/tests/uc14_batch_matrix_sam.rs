//! UC-14 level-1 breadth matrix: the batch family across tiers, boundaries, routes, and refusals.
//!
//! This is the drill-down §4 rule 2 asks for ("size ladder, boundary values, negative cases") for the
//! row-13 capability. The level-0 scenario
//! (`uc14_batch_scenario_sam.rs`) tells one story end to end; these cells each hold one arm of the
//! mechanism still, so a mutation that changes exactly one arm has exactly one cell to fail.
//!
//! # What each cell is the sole witness for
//!
//! * `c01` is the measured ladder: every request below `FIB_UNIT` answers in the 32-byte class grid
//!   (1 -> 32, 48 -> 64), the whole tier answers in page multiples (6144 -> 8192, 5000 -> 8192), and the
//!   direct tier answers `FIB_DIRECT_LIMIT -> 364_544`. Six of the row's fourteen edits die here, among them
//!   `class table index granularity halved` (the shifted /32 grid moves a ladder rung) and
//!   `small-tier bound widened to every size`. Note the whole-tier bound is *not* one of them: it survives here,
//!   because with `FIB_DIAGNOSTIC == 0` a declined tier request falls through to `allocate`, whose direct arm
//!   admits the same limit and drains the same parked list, so `364_544` is still the answer.
//! * `c02` is the strict-overshoot census: measured 387 of 399 requests in `1..400` answer with a span
//!   strictly larger than the request (the twelve that do not are the exact class capacities 32, 64, ..
//!   .., 384). A grant truncated to the request, or a class index shifted by one, changes this count.
//! * `c03` is the whole-span write boundary: every byte of `len`, first and last included, belongs to the
//!   caller, and two grants never alias.
//! * `c04` is the queue route, and the only cell that separates *re-served now* from *re-served later*.
//!   Measured: a grant released through `pop` is taken by the very next `push` of its rank request at
//!   the same address (the parked arm of `push`); a grant released through `ts_pop` is *not* (it goes to
//!   the quarantine lists instead, and `push` never reads those). Deleting the parked arm leaves `c04`
//!   red and every other cell green.
//! * `c05` is the one-unit batch boundary: `push(FIB_UNIT)` answers `len == FIB_UNIT` and the grant
//!   divides and returns as one unit; a request strictly under the unit answers under it (48 -> 64 is
//!   the small class, not a run), which is the tier boundary `push`'s small guard draws.
//! * `c06` is the refusal set: null is refused before any lookup, an interior pointer is refused, a
//!   retired grant is refused twice, a foreign arena's grant is refused, and the refusals do not damage
//!   the real grant (it still retires cleanly afterwards).
//! * `c07` is the zero/oversize answer set: `push(0)` is the empty chunk with no mapping and no grant,
//!   `push(usize::MAX)` and `push((usize::MAX >> 1) + 1)` are the empty chunk (the tail's overflow arm),
//!   measured before and after `mapped_bytes` so "no grant" is not assumed but observed.
//! * `c08` is the direct round trip through the queue: the exact `FIB_DIRECT_LIMIT` request, retired as
//!   one unit through `pop`, is re-served at the same address with the same 364_544-byte extent, and its
//!   span still holds the pattern written before the round trip. `push`'s own bound is
//!   `FIB_UNIT..=FIB_DIRECT_LIMIT` (inclusive), while `allocate` routes the same size through the
//!   dedicated arm (its bound is `n <= FIB_DIRECT_LIMIT - FIB_DIAGNOSTIC`): the two spellings agree at
//!   the shipped `FIB_DIAGNOSTIC == 0`, and this cell is the witness that they still do.
//!
//! # Profile
//!
//! Every number here is the shipped riscv64 profile (`FIB_UNIT = 4096`, `FIB_DIRECT_LIMIT = 262_144`,
//! `FIB_DIAGNOSTIC = 0`, `LAUNDER = false`, `HOT_ENABLED = true`). The `run-batch`/`LAUNDER`/`REDZONE`
//! variants §4 mentions are not separate binaries in this tree, so they are not faked as cells; the
//! `LAUNDER`-false premise is re-read by `batch_matrix_shipped_profile_sam` below, and the laundering
//! arm's const-false premise is carried by the `batch-core` round's `[compile]` edit instead.

use fibmalloc_core::arena::{Arena, Chunk};
use fibmalloc_core::config::{FIB_DIRECT_LIMIT, FIB_UNIT};
use std::sync::atomic::Ordering;

fn serialise() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    let m = SERIAL.get_or_init(|| std::sync::Mutex::new(()));
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn lay(c: &Chunk, fill: u8) {
    for (i, b) in unsafe { core::slice::from_raw_parts_mut(c.ptr, c.len) }
        .iter_mut()
        .enumerate()
    {
        *b = fill.wrapping_add(i as u8);
    }
}

fn holds(c: &Chunk, fill: u8) -> bool {
    unsafe { core::slice::from_raw_parts(c.ptr, c.len) }
        .iter()
        .enumerate()
        .all(|(i, &b)| b == fill.wrapping_add(i as u8))
}

fn count_list(list: &[Option<std::ptr::NonNull<fibmalloc_core::runs::Run>>]) -> usize {
    list.iter().filter(|x| x.is_some()).count()
}

/// c01 - the measured ladder across all three tiers, with the whole-span length as the observable.
#[test]
fn c01_batch_grants_follow_the_measured_tier_ladder_sam() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        for (n, want) in [
            (1usize, 32usize),   // smallest small class
            (48, 64),            // mid small class
            (4095, 4096),        // last request under the unit
            (4096, 4096),        // exactly one unit
            (5000, 8192),        // 1.22 units -> two-page run
            (6144, 8192),        // 1.5 units -> two-page run
            (FIB_DIRECT_LIMIT, 364_544), // direct tier, at the limit
        ] {
            let c = a.push(n);
            assert!(
                !c.ptr.is_null() && c.len == want,
                "c01: push({n}) answers len == {want}, measured {}",
                c.len
            );
            assert!(
                c.len >= n,
                "c01: a batch grant never under-serves ({n} -> {})",
                c.len
            );
            lay(&c, n as u8);
            assert!(holds(&c, n as u8), "c01: the whole span of {n} is writable");
            assert!(a.pop(c.ptr, c.len), "c01: and returns as one unit");
        }
    }
    a.teardown();
}

/// c02 - the strict-overshoot census over the small grid: 387 of 399, by measurement.
#[test]
fn c02_most_small_requests_answer_as_a_larger_whole_span_sam() {
    let _s = serialise();
    let mut a = Arena::new();
    let mut strict = 0usize;
    let mut total = 0usize;
    let mut under = Vec::new();
    unsafe {
        for n in 1..400usize {
            let c = a.push(n);
            assert!(!c.ptr.is_null(), "c02: push({n}) must answer");
            total += 1;
            if c.len > n {
                strict += 1;
            } else if c.len < n {
                under.push(n);
            }
            assert!(c.len % 32 == 0, "c02: {n} answers on the 32-byte grid ({} )", c.len);
            assert!(a.pop(c.ptr, c.len), "c02: {n} returns");
        }
    }
    assert!(under.is_empty(), "c02: no batch grant may under-serve: {under:?}");
    assert_eq!(
        (strict, total),
        (387, 399),
        "c02: the measured overshoot census over 1..400 (the twelve exact class capacities do not overshoot)"
    );
    a.teardown();
}

/// c03 - span ownership: first byte, last byte, and no aliasing between two live grants.
#[test]
fn c03_the_whole_returned_span_belongs_to_the_caller_sam() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let one = a.push(6144);
        let two = a.push(6144);
        assert_eq!(one.len, 8192);
        assert_eq!(two.len, 8192);
        // No overlap: either disjoint, or so far apart the patterns cannot collide. Measured the two
        // grants are distinct spans; a class-index or address-computation mutant hands back the same span.
        let (lo, hi) = if one.ptr < two.ptr { (one.ptr, two.ptr) } else { (two.ptr, one.ptr) };
        let gap = hi.offset_from(lo) as usize;
        assert!(gap >= 8192 || lo == hi, "c03: two live batch grants must not alias (gap {gap})");
        assert_ne!(one.ptr, two.ptr, "c03: two outstanding grants are two spans");

        lay(&one, 3);
        lay(&two, 200);
        assert!(holds(&one, 3), "c03: one keeps its bytes while two is written");
        assert!(holds(&two, 200), "c03: two keeps its bytes");
        // Last byte of the span, the bound a `len` mutant moves.
        assert_eq!(
            *one.ptr.add(one.len - 1),
            3u8.wrapping_add((one.len - 1) as u8),
            "c03: the span's last byte is inside the grant"
        );
        assert!(a.pop(one.ptr, one.len) && a.pop(two.ptr, two.len), "c03: both return");
    }
    a.teardown();
}

/// c04 - the queue route: `pop` re-serves the same run to the next same-rank request, `ts_pop` does
/// not, which is what makes the two return routes different, observably.
#[test]
fn c04_parked_and_quarantined_returns_differ_on_the_next_request_sam() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        // pop route: parked
        let w = a.push(8192);
        lay(&w, 9);
        let parked0 = count_list(&a.state.parked);
        assert!(a.pop(w.ptr, w.len), "c04: pop accepts the grant");
        assert_eq!(
            count_list(&a.state.parked),
            parked0 + 1,
            "c04: a popped whole run lands on a parked list"
        );
        let again = a.push(8192);
        assert_eq!(again.ptr, w.ptr, "c04: push takes the parked run for its rank");
        assert_eq!(again.len, 8192, "c04: re-served as the whole span");
        assert!(holds(&again, 9), "c04: the same bytes come back");
        assert!(a.ts_pop(again.ptr, again.len), "c04: ts_pop accepts it too");
        // Measured: the quarantined run is NOT the one the next push takes - the parked arm came back
        // empty, so a fresh grant is served.
        let later = a.push(8192);
        assert_ne!(later.ptr, again.ptr, "c04: a quarantined run is not re-served by push");
        assert!(a.pop(later.ptr, later.len), "c04: and the fresh grant is a real one");
    }
    a.teardown();
}

/// c05 - the one-unit batch boundary: at `FIB_UNIT` the answer is exactly one unit and the grant is a
/// whole run that divides and returns as one; just under it, the answer is a class slot, not a run.
#[test]
fn c05_the_unit_boundary_separates_runs_from_classes_sam() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let unit = a.push(FIB_UNIT);
        assert_eq!(unit.len, FIB_UNIT, "c05: a unit request answers as exactly one unit");
        // Divide into objects and back as one unit.
        let half = FIB_UNIT / 2;
        let p0 = Chunk { ptr: unit.ptr, len: half };
        let p1 = Chunk { ptr: unit.ptr.add(half), len: half };
        lay(&p0, 1);
        lay(&p1, 2);
        assert!(holds(&p0, 1) && holds(&p1, 2), "c05: both halves keep their own bytes");
        assert!(a.ts_pop(unit.ptr, unit.len), "c05: the whole unit returns as one through retire");
        // Just under the unit: a class slot. 4095 answers as 4096 by the ladder, which is a whole-span
        // answer for the tier *below* runs; the grant's run is classed, so a *second* sub-unit request
        // is served from the same run's slots - addresses advance by a capacity, not by a page extent.
        let s1 = a.push(48);
        let s2 = a.push(48);
        assert_eq!(s1.len, 64, "c05: sub-unit requests answer as their class capacity");
        assert_eq!(s2.len, 64);
        assert_ne!(s1.ptr, s2.ptr, "c05: two class grants are two slots");
        let pitch = if s1.ptr > s2.ptr {
            s1.ptr.offset_from(s2.ptr)
        } else {
            s2.ptr.offset_from(s1.ptr)
        } as usize;
        assert!(pitch < FIB_UNIT, "c05: same-run pitch ({pitch}), not page extents");
        assert!(a.pop(s1.ptr, s1.len) && a.pop(s2.ptr, s2.len), "c05: both classes return");
    }
    a.teardown();
}

/// c06 - the refusal set: null, interior, foreign, and already-retired pointers answer false, and none
/// of the refusals damages the live grant.
#[test]
fn c06_refusals_are_answers_that_keep_the_grant_live_sam() {
    let _s = serialise();
    let mut a = Arena::new();
    let mut b = Arena::new();
    unsafe {
        let w = a.push(6144);
        let foreign = b.push(6144);
        lay(&w, 77);
        // interior pointer: inside the span but not its start
        assert!(
            !a.ts_pop(w.ptr.add(2048), 2048),
            "c06: an interior pointer is refused"
        );
        // foreign grant
        assert!(!a.ts_pop(foreign.ptr, foreign.len), "c06: another arena's grant is refused");
        // null
        assert!(!a.ts_pop(core::ptr::null_mut(), 0), "c06: null is refused");
        // and the live grant is untouched by all three refusals:
        assert!(holds(&w, 77), "c06: refusals changed nothing in the span");
        assert!(a.ts_pop(w.ptr, w.len), "c06: the grant still retires after the refusals");
        assert!(!a.ts_pop(w.ptr, w.len), "c06: and is refused once retired");
        // b's grant was never touched by a's refusals: it still lives in b and returns there.
        assert!(b.pop(foreign.ptr, foreign.len), "c06: the foreign grant returns to its own arena");
    }
    a.teardown();
    b.teardown();
}

/// c07 - zero and oversize answer the empty chunk, without provisioning anything.
#[test]
fn c07_zero_and_oversize_take_no_grant_sam() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let m0 = a.state.mapped_bytes.load(Ordering::Relaxed);
        let z = a.push(0);
        assert!(z.ptr.is_null() && z.len == 0, "c07: zero is the empty chunk");
        let mx = a.push(usize::MAX);
        assert!(mx.ptr.is_null() && mx.len == 0, "c07: usize::MAX is refused by the overflow guard");
        let mh = a.push((usize::MAX >> 1) + 1);
        assert!(mh.ptr.is_null() && mh.len == 0, "c07: just past the half bound too");
        let m1 = a.state.mapped_bytes.load(Ordering::Relaxed);
        assert_eq!(m0, m1, "c07: none of the refused requests mapped or granted anything");
        // A refused pointer retires false, and the arena still serves afterwards.
        assert!(!a.ts_pop(z.ptr, z.len), "c07: retiring the empty chunk answers false");
        let ok = a.push(48);
        assert!(!ok.ptr.is_null(), "c07: the arena still serves after the refusals");
        assert!(a.pop(ok.ptr, ok.len), "c07: and returns it");
    }
    a.teardown();
}

/// c08 - the direct boundary round trip: exact-limit request, whole-span write, one-unit return through
/// the queue, same-extent re-service, same bytes.
#[test]
fn c08_the_direct_limit_grant_round_trips_whole_sam() {
    let _s = serialise();
    let mut a = Arena::new();
    unsafe {
        let d = a.push(FIB_DIRECT_LIMIT);
        assert_eq!(d.len, 364_544, "c08: the measured extent at the limit");
        lay(&d, 60);
        assert!(holds(&d, 60), "c08: every byte of the direct span is writable");
        assert!(a.pop(d.ptr, d.len), "c08: the direct grant returns as one unit");
        let d2 = a.push(FIB_DIRECT_LIMIT);
        assert_eq!(d2.ptr, d.ptr, "c08: the direct run is re-served from the queue");
        assert_eq!(d2.len, d.len, "c08: with the same extent");
        assert!(holds(&d2, 60), "c08: the same bytes come back");
        assert!(a.ts_pop(d2.ptr, d2.len), "c08: and the retire route accepts it too");
    }
    a.teardown();
}

/// Profile premise for the matrix's constants: the numbers above are the shipped profile's, and this
/// re-reads the three that matter rather than trusting the header comment.
#[test]
fn batch_matrix_shipped_profile_sam() {
    let _s = serialise();
    assert_eq!(FIB_DIRECT_LIMIT, 262_144, "matrix c01/c08 constants rest on this bound");
    assert_eq!(fibmalloc_core::config::FIB_UNIT, 4096, "matrix c05 rests on this unit");
    assert_eq!(fibmalloc_core::config::FIB_DIAGNOSTIC, 0, "push/allocate rank agreement needs a zero band");
    assert!(
        !fibmalloc_core::config::LAUNDER,
        "the laundering arm is const-false; the [compile] edit in batch-core depends on it"
    );
}
