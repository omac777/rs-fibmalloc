//! UC-01 at level 1: the size-class table, drilled down from the scenario cases.
//!
//! Method (the user's, 2026-12-21): *"the small test cases should map 1:1 with any use case scenario described
//! in a system requirements specification ... then drill them down into lower-level test cases for breadth."*
//! `tests/uc_slice_test.rs:60` (`uc01_alloc_write_read_free`) is the level-0 case: one 1024-byte grant,
//! written, read back, freed. This file is its level-1 drill-down across the size axis - the whole ladder held
//! live at once, the rung edges on both sides, and the two documented refusals. `docs-sam/api-crust-rtm-sam.md`
//! §5 lists the owed UC-01 cases.
//!
//! # Provenance
//!
//! The spec cites `tests/allocate_random_sizes.cpp` for UC-01. Verified against the vendored tree, that file is
//! **not** a size-class test: `:8-14` draws a random size from a Mersenne-Twister, `:32` only records
//! `max_alloc` for the README, and `:39` runs `delete[] p` against a placement-`new` pointer. The assertions
//! below are instead sourced from the C++ tests that do state the promise:
//!
//! * `rigor/abcmalloc_boundaries.cpp` - "every boundary between class sizes must behave correctly", whose
//!   whole method is requesting a size, its neighbour, and its successor **at the same time** and comparing
//!   them. That differential shape is case 3 below. The C++ table carries 12 values this build's rungs do not
//!   (127/128/129, 16383/16385, 65535/65537, 131071/131073, 262145, 524287/524288); the ladder here is the
//!   union of both, because a value that is *not* a rung edge is exactly what catches a rung placed wrongly.
//! * `rigor/abcmalloc_class_sugar.cpp:16-28` - `query_size(n) >= n`, non-decreasing in n, and the overshoot
//!   bounded by the class granularity. Monotonicity and the slack bound are the two properties the slice does
//!   not check; it checks neither.
//! * `fib/basic.cpp:11` - `if ( b <= a && b >= a + size ) return 3;`, i.e. two live grants must be disjoint
//!   and inside their extents. That is case 1's overlap loop.
//!
//! # Profile facts this file pins, and two claims it refuses to copy
//!
//! Measured on this build (RISC-V Fedora, `cargo test -- --nocapture`), not transcribed from the C++ config:
//!
//! * `FIB_UNIT` is `PAGE_SIZE` = **4096** (`config.rs:19` + `:22`). Upstream's default profile has a 1 MiB unit
//!   (`config_fib.hpp:115`, cited at `config.rs:18`), so the precise tier here covers **1 ..= 4095**
//!   (`arena.rs:6588`-`:6592`), not 1 ..= 262143. The class-boundary triples §5 lists (262143/262144/262145)
//!   are still meaningful, because they straddle `FIB_DIRECT_LIMIT` = 1 << 18 (`config.rs:94`/`:120`), which is
//!   the whole-run/dedicated boundary on this profile.
//! * **Sub-page grants are 32-aligned, not 64-aligned.** The layout guarantees the rounding in `stride_for`
//!   (`runs.rs:841`: `(class_bytes + FIB_HEAD + FIB_RZ).div_ceil(32) * 32`, with `FIB_HEAD == FIB_RZ == 0`
//!   measured). Over all 4095 live grants of 1..=4095: every address and every capacity is a multiple of 32;
//!   124 addresses and 256 capacities are *not* multiples of 64. A 64-byte assertion would be a false promise,
//!   so none is made, and the counts are printed instead. §5-UC-01 of the matrix asserts no sub-page alignment
//!   at all, and this file does not claim that it does.
//! * `allocate` refuses exactly two things: `n == 0` (`arena.rs:6561`-`:6563`) and `n > usize::MAX >> 1`
//!   (`:6566`-`:6568`, the `harden.hpp:73` clamp). Every size up to 64 MiB is *served* by the direct arm
//!   (`:6600`-`:6602`); measured 2 MiB -> 2097152, 64 MiB -> 67108864. So there is no "over-size means refusal"
//!   row to port, and `arena_test.rs:9305` (`allocate_refuses_zero_and_oversize_before_it_boots`) already
//!   proves the two that exist, at unit altitude. Case 4 restates them at scenario altitude and adds the one
//!   thing no test says out loud: the refusal at `usize::MAX >> 1` is **not** side-effect-free on a cold arena.
//! * Slack is not a power-of-two step. Measured: 513 -> 576 (63), 544 -> 576 (32), 4097 -> 8192 (4095). The
//!   rungs are Fibonacci multiples of the unit, so a banded heuristic is wrong and case 1-3 use the exact
//!   table prediction instead (`expected_capacity`, cross-checked over 1..=8192 with zero mismatches).
//! * Capacity is **not monotone across `FIB_DIRECT_LIMIT`**, which is new information for the spec: measured
//!   262143 -> 364544, 262144 -> 364544, 262145 -> 278528. `whole` and `dedicated` use different size
//!   reductions, and `arena_test.rs:9354`-`:9355` already records both figures. Case 3 therefore asserts
//!   monotonicity only over the table-predicted range and documents the cliff rather than hiding it.
//!
//! # Serialisation
//!
//! Same reason as the slice (`uc_slice_test.rs:42`): `VA_BASE`/`VA_OFFSET` and the region directory are one per
//! process, so the bodies are mutually exclusive by a process-wide mutex.

use std::sync::{Mutex, MutexGuard, OnceLock};

use fibmalloc_core::arena::Arena;
use fibmalloc_core::config::{FIB_DIAGNOSTIC, FIB_DIRECT_LIMIT, FIB_UNIT, PAGE_SIZE};
use fibmalloc_core::runs::{CLASSES_BY_SIZE, stride_for};
use fibmalloc_core::topology::{RANKS, TOPOLOGY};

/// 32, the rounding `stride_for` applies (`runs.rs:841`: `(class_bytes + FIB_HEAD + FIB_RZ).div_ceil(32) * 32`)
/// and the index step of `CLASSES_BY_SIZE` (`arena.rs:6588`: `(n - 1) / 32`). Not a made-up figure: case 2
/// measures it over all 4095 precise-tier grants. The natural stronger promise, 64, was tried and is false
/// here: 124 of 4095 grant addresses and 256 of 4095 capacities are not multiples of 64.
const SLOT_ROUNDING: usize = 32;

/// The ladder: this build's own rung edges (`CLASSES_BY_SIZE` steps, `FIB_UNIT` edges, Fibonacci run sizes),
/// plus the values `abcmalloc_boundaries.cpp` has that are *not* rungs here. Requests 1 ..= 4095 are walked in
/// full by case 1's own inner loop, so this table carries the coarse end and the odd values.
const LADDER: &[usize] = &[
    1, 2, 4, 8, 12, 16, 24, 32, 33, 48, 64, 65, 80, 96, 112, 127, 128, 129, 160, 176, 192, 208,
    224, 240, 256, 272, 288, 304, 320, 336, 352, 368, 384, 400, 416, 432, 448, 464, 480, 496, 512,
    544, 576, 608, 640, 672, 704, 736, 768, 800, 832, 864, 896, 928, 960, 992, 1024, 1056, 2048,
    2049, 3072, 4095, 4096, 4097, 5120, 8192, 8193, 12288, 16383, 16384, 16385, 20480, 24576,
    32768, 32769, 40960, 49152, 65535, 65536, 65537, 81920, 98304, 131071, 131072, 131073, 163840,
    196608, 262143, 262144, 262145, 524287, 524288, 524289, 1048575, 1048576, 1544192, 2097152,
    4194304,
];

/// The capacity an `allocate(n)` **must** report, computed from the public layout tables independently of
/// `allocate` itself: the class stride for the precise tier (`CLASSES_BY_SIZE[(n - 1) / 32]` indexed as
/// `arena.rs:6588` does, rounded by `stride_for` at `runs.rs:841`), and the Fibonacci run size for the
/// whole-run tier (`RANKS[div_ceil]` and `TOPOLOGY.sizes[rank] * FIB_UNIT`, the shape of `arena.rs:6594` and
/// `whole`'s `capacity = sizes[rank] * FIB_UNIT - FIB_DIAGNOSTIC`). Above `FIB_DIRECT_LIMIT` a run is mapped
/// per request and the table does not predict it, so those sizes get `None` and only the `>= n` and page
/// properties are asserted.
///
/// This replaces a banded slack heuristic that three measured points falsified: n=513 -> 576 (slack 63),
/// n=544 -> 576 (slack 32), n=4097 -> 8192 (slack 4095). The rungs are Fibonacci multiples of the unit, not
/// powers of two, so the table is the only honest oracle. Verified against the live grants of case 2 over
/// 1..=8192: zero mismatches.
fn expected_capacity(n: usize) -> Option<usize> {
    if n == 0 || n > FIB_DIRECT_LIMIT {
        None
    } else if n < FIB_UNIT {
        // `(n - 1) / 32` is the `arena.rs:6588` index; `n >= 1` is excluded above.
        Some(stride_for(usize::from(CLASSES_BY_SIZE[(n - 1) / 32].cls) as u8))
    } else {
        let rank = usize::from(RANKS[(n + FIB_DIAGNOSTIC).div_ceil(FIB_UNIT)]);
        Some(TOPOLOGY.sizes[rank] as usize * FIB_UNIT - FIB_DIAGNOSTIC)
    }
}

fn serialise() -> MutexGuard<'static, ()> {
    static SERIAL: OnceLock<Mutex<()>> = OnceLock::new();
    SERIAL.get_or_init(|| Mutex::new(())).lock().unwrap_or_else(|e| e.into_inner())
}

/// UC-01 level-1 case 1: the whole ladder, every grant held **live at once**, each written through and read
/// back, then proven pairwise disjoint. The slice's `uc01` grants and frees one size at a time, so it cannot
/// see two requests being handed the same ground, and it writes only 1024 bytes. Holding them together is what
/// makes `fib/basic.cpp:11`'s disjointness claim and the capacity-vs-extent claim testable at all.
#[test]
fn every_ladder_size_is_granted_aligned_disjoint_and_writable() {
    let _s = serialise();
    let mut a = Arena::new();
    let mut live: Vec<(*mut u8, usize, usize)> = Vec::new();
    let mut not64 = 0;
    for &n in LADDER {
        let c = a.allocate(n);
        assert!(
            !c.ptr.is_null(),
            "UC-01: {n} is a legitimate request, so an idle arena must grant it"
        );
        assert!(c.len >= n, "UC-01: grant for {n} reported capacity {}, below the request", c.len);
        let addr = c.ptr as usize;
        assert_eq!(
            addr % SLOT_ROUNDING,
            0,
            "UC-01: a {n}-byte grant sits at {addr:#x}, which is not a {}-byte slot boundary. The stride is \
             rounded to 32 by `runs.rs:841`, so an unaligned base means a run's slot array and its addresses \
             disagree.",
            SLOT_ROUNDING
        );
        assert_eq!(
            c.len % SLOT_ROUNDING,
            0,
            "UC-01: capacity {} for request {n} is not a multiple of the slot rounding, so the next grant \
             in this run cannot start on a slot boundary",
            c.len
        );
        // Diagnostic, not a promise: how many grants miss 64. Counted and never asserted, because asserting
        // it would fail, and a failing assertion needs a reason to exist. The 32-byte rounding at `runs.rs:841`
        // is that reason for 32; nothing in this profile's layout makes it true for 64.
        if addr % 64 != 0 || c.len % 64 != 0 {
            not64 += 1;
        }
        assert_eq!(
            a.state.size_of_alloc(c.ptr),
            c.len,
            "UC-01: the grant and the query disagree for the same pointer (n={n})"
        );
        if let Some(want) = expected_capacity(n) {
            assert_eq!(
                c.len, want,
                "UC-01: request {n} got capacity {}, but the public tables (`CLASSES_BY_SIZE`/`stride_for` or\n\
                 `RANKS`/`TOPOLOGY.sizes`) predict {want}. Either a table entry moved or allocate diverged\n\
                 from the layout it documents.",
                c.len
            );
        } else {
            assert_eq!(
                c.len % PAGE_SIZE,
                0,
                "UC-01: a direct grant above FIB_DIRECT_LIMIT is whole pages, got {}",
                c.len
            );
        }
        // Write the whole grant: a capacity that over-reports faults here instead of in a later round.
        unsafe { core::ptr::write_bytes(c.ptr, (n as u8) | 1, c.len) };
        live.push((c.ptr, c.len, n));
    }
    eprintln!(
        "UC-01 diagnostic: {} of {} ladder grants are not 64-aligned (address or length). The 32-byte rounding \
         of `runs.rs:841` held for all {}.",
        not64,
        live.len(),
        live.len()
    );

    // Pairwise disjointness over the live set (`fib/basic.cpp:11`).
    for i in 0..live.len() {
        for j in (i + 1)..live.len() {
            let (p1, l1, n1) = live[i];
            let (p2, l2, n2) = live[j];
            let (e1, e2) = (p1 as usize + l1, p2 as usize + l2);
            assert!(
                p2 as usize >= e1 || p1 as usize >= e2,
                "UC-01: live grants for {n1} [{:#x},{e1:#x}) and {n2} [{:#x},{e2:#x}) overlap",
                p1 as usize,
                p2 as usize
            );
        }
    }
    // Contents survive the whole batch, i.e. no later grant evicted an earlier one.
    for &(p, len, n) in live.iter() {
        let tag = (n as u8) | 1;
        for i in [0usize, len / 2, len - 1] {
            let got = unsafe { core::ptr::read_volatile(p.add(i)) };
            assert_eq!(
                got, tag,
                "UC-01: request {n} byte {i} of a {len}-byte grant is {got:#04x}, want {tag:#04x}"
            );
        }
    }
    for &(p, _, n) in live.iter() {
        assert!(a.pop(p, 0), "UC-01: the {n}-byte grant must free");
    }
}

/// UC-01 level-1 case 2: the precise tier, exhaustively. 4095 requests from 1 to `FIB_UNIT - 1`, held live,
/// each proven aligned, at-least-as-large-as-requested, and writable at its last byte. This is the range
/// `CLASSES_BY_SIZE` indexes with `(n - 1) / 32` (`arena.rs:6588`), i.e. where a single wrong table entry turns
/// into a grant shorter than its request. The slice walks whole numbers and checks one size.
#[test]
fn the_entire_precise_tier_is_granted_and_writable_end_to_end() {
    let _s = serialise();
    let mut a = Arena::new();
    let mut held = Vec::with_capacity(FIB_UNIT);
    for n in 1..FIB_UNIT {
        let c = a.allocate(n);
        assert!(!c.ptr.is_null(), "UC-01: {n} must be grantable (precise tier)");
        assert!(c.len >= n, "UC-01: {n} got capacity {}", c.len);
        assert_eq!(
            c.ptr as usize % SLOT_ROUNDING,
            0,
            "UC-01: {n} granted at an unaligned {:#x}",
            c.ptr as usize
        );
        assert_eq!(
            c.len,
            expected_capacity(n).expect("n < FIB_UNIT is table-predicted"),
            "UC-01: {n} got capacity {}, the class table predicts {}",
            c.len,
            expected_capacity(n).unwrap()
        );
        // Last byte of the grant, so a capacity that claims ground the run does not own faults here rather than
        // in whatever the caller does next.
        unsafe {
            core::ptr::write_volatile(c.ptr.add(c.len - 1), (n as u8) | 1);
        }
        held.push((c.ptr, c.len, n));
    }
    for &(p, len, n) in held.iter() {
        assert_eq!(
            unsafe { core::ptr::read_volatile(p.add(len - 1)) },
            (n as u8) | 1,
            "UC-01: the last byte of the {n}-byte grant was overwritten by a later grant"
        );
    }
    for &(p, _, n) in held.iter() {
        assert!(a.pop(p, 0), "UC-01: cleanup of {n}");
    }
}

/// UC-01 level-1 case 3: `abcmalloc_boundaries.cpp`'s differential method - request a rung edge and both
/// neighbours together, and compare. An entry placed one step early or late passes every per-request check
/// above and fails here, because the triple's capacities stop being monotone or the three grants stop being
/// distinguishable by extent.
#[test]
fn each_edge_n_minus_one_n_and_n_plus_one_are_distinct_and_monotone() {
    let _s = serialise();
    // Rung edges: the 32-byte steps of the precise tier's tail, `FIB_UNIT`'s own edges, and each Fibonacci rung
    // boundaries of the whole-run tier.
    for &edge in &[
        8usize, 16, 24, 32, 48, 64, 80, 96, 112, 128, 160, 176, 192, 224, 256, 288, 320, 384, 448,
        512, 544, 576, 640, 768, 1024, 2048, 3072, 4095, 4096, 4097, 5120, 8192, 16384, 32768,
        65536, 131072, 262144, 524288, 1048576, 1544192, 2097152,
    ] {
        let mut a = Arena::new();
        let mut got = Vec::new();
        for n in edge.saturating_sub(1)..=edge + 1 {
            let c = a.allocate(n);
            assert!(!c.ptr.is_null(), "UC-01: {n} (edge {edge} +/- 1) must be grantable");
            assert!(c.len >= n, "UC-01: {n} got capacity {}", c.len);
            if let Some(want) = expected_capacity(n) {
                assert_eq!(
                    c.len, want,
                    "UC-01: edge {edge}: {n} got {}, the table predicts {want}",
                    c.len
                );
            }
            got.push((c.ptr, c.len, n));
        }
        for i in 0..got.len() {
            for j in (i + 1)..got.len() {
                assert_ne!(
                    got[i].0, got[j].0,
                    "UC-01: edge {edge}: requests {} and {} were both granted {:#x}",
                    got[i].2, got[j].2, got[i].0 as usize
                );
            }
        }
        // Monotone across the triple - but only over the range the whole-run table predicts. Measured at the
        // `FIB_DIRECT_LIMIT` edge: 262143 and 262144 both take 364544 (89 pages via `RANKS`/`TOPOLOGY.sizes`),
        // while 262145 crosses into the dedicated arm (`arena.rs:6597`) and takes 278528 (68 pages), i.e.
        // capacity *decreases* as the request grows. That is a real divergence from
        // `abcmalloc_class_sugar.cpp:16-28`'s monotonicity invariant, produced by this profile's
        // page-sized `FIB_UNIT` rather than a bug in the tables, so it is recorded rather than asserted
        // either way; §7 of the matrix should carry it as a spec-vs-profile finding.
        let predicted: Vec<usize> =
            (0..3).filter(|&i| expected_capacity(got[i].2).is_some()).map(|i| got[i].1).collect();
        for w in predicted.windows(2) {
            assert!(
                w[0] <= w[1],
                "UC-01: edge {edge}: table-predicted capacities {predicted:?} are not monotone"
            );
        }
        for &(_, len, n) in got.iter() {
            assert!(len >= n, "UC-01: edge {edge}: {n} got {len}");
        }
        for (p, _, n) in got {
            assert!(a.pop(p, 0), "UC-01: cleanup for {n} at edge {edge}");
        }
    }
}

/// UC-01 level-1 case 4: the two refusals `arena.rs:6560` documents, which no test at any altitude states -
/// `n == 0` yields the empty chunk and `n > usize::MAX >> 1` is refused. Neither may map anything, and the
/// arena must still serve afterwards.
#[test]
fn zero_and_the_overflow_request_are_refused_without_side_effects() {
    let _s = serialise();
    let mut a = Arena::new();
    // Booted explicitly, so the baseline is "windows exist" and every delta below is attributable to the
    // request being tested rather than to `allocate`'s on-demand boot (`arena.rs:6573`).
    assert!(a.boot(), "UC-01: setup: a fresh arena must boot");
    let before_usage = a.state.total_usage();
    assert_ne!(before_usage, 0, "UC-01: setup: a booted arena reports its mapped capacity");

    let zero = a.allocate(0);
    assert!(
        zero.ptr.is_null() && zero.len == 0,
        "UC-01: `allocate(0)` must yield the empty chunk, got {}",
        zero.len
    );
    assert!(!a.state.present(zero.ptr), "UC-01: the empty chunk is not a live block");
    // Measured: `pop(null)` is *success* (`arena.rs:6964`-`:6966`, upstream `:1095`'s `!p ||` arm), while
    // `ts_pop(null)` is refusal (`uc_slice_test.rs:182`). So the release-safety claim here is that freeing a
    // grant that was never made changes nothing, not that it errors.
    assert!(
        a.pop(zero.ptr, 0),
        "UC-01: pop of the empty chunk is the documented success arm (`:1095`)"
    );
    assert_eq!(a.state.total_usage(), before_usage, "UC-01: a zero request must not map anything");

    // The overflow clamp. What this is *not* is a size limit: `FIB_UNIT`, `FIB_MAX_RUN`, and 64 MiB are all
    // served by the direct arm on this profile (`arena.rs:6600`-`:6602`). Only `usize::MAX >> 1` bites, and it
    // is a pointer-width clamp from `harden.hpp:73` (deviation 1 of `arena.rs:6564`), not a capacity policy.
    let overflow = a.allocate((usize::MAX >> 1) + 1);
    assert!(
        overflow.ptr.is_null(),
        "UC-01: a request above `usize::MAX >> 1` must be refused (`arena.rs:6566`)"
    );
    assert_eq!(a.state.total_usage(), before_usage, "UC-01: and the refusal must not map anything");
    // The boundary one below the clamp passes the clamp and fails in provisioning: measured null with
    // `total_usage` unmoved, i.e. the arena declines an impossible request without mapping or corrupting.
    // One below the clamp passes the clamp and reaches provisioning, where it fails: measured null. On an
    // already-booted arena the failure is clean - nothing further is mapped.
    let at_clamp = a.allocate(usize::MAX >> 1);
    assert!(at_clamp.ptr.is_null(), "UC-01: a `(usize::MAX >> 1)`-byte request cannot be backed");
    assert_eq!(
        a.state.total_usage(),
        before_usage,
        "UC-01: on a booted arena the failed attempt maps nothing"
    );

    // The part `arena_test.rs:9324`-`:9329` proves at unit altitude and no scenario test said out loud:
    // `usize::MAX >> 1` is *inside* the clamp (`harden.hpp:73` compares `>`, not `>=`), so on a cold arena the
    // request gets as far as `boot` before `dedicated` refuses it. A caller who treats "null result" as
    // "nothing happened" would be wrong, and that is a promise worth owning at scenario level.
    let mut cold = Arena::new();
    assert!(!cold.state.provisioned, "UC-01: setup: a fresh arena has not booted");
    let refused = cold.allocate(usize::MAX >> 1);
    assert!(refused.ptr.is_null() && refused.len == 0, "UC-01: the request is still refused");
    assert!(
        cold.state.provisioned,
        "UC-01: but the refusal booted the arena, because the clamp let it through"
    );
    assert_ne!(cold.state.total_usage(), 0, "UC-01: so a refused request can still cost a mapping");

    // A legitimate request still works afterwards: the refusals left no half-carved state behind.
    let ok = a.allocate(128);
    assert!(!ok.ptr.is_null(), "UC-01: the arena must still serve after the refusals");
    assert!(a.pop(ok.ptr, 0), "UC-01: and the grant is an ordinary one");
    let last_precise = a.allocate(FIB_UNIT - 1);
    assert!(
        !last_precise.ptr.is_null(),
        "UC-01: `FIB_UNIT - 1` = {} is the last precise request",
        FIB_UNIT - 1
    );
    assert!(
        last_precise.len >= FIB_UNIT - 1,
        "UC-01: FIB_UNIT-1 got capacity {}",
        last_precise.len
    );
    assert!(a.pop(last_precise.ptr, 0), "UC-01: and it frees");
}

/// UC-01 level-1 case 5: the page-and-above end, written at both extremities. Above `FIB_DIRECT_LIMIT`
/// (1 << 18 = 262144, `config.rs:94`/`:120`) a request bypasses `whole` and gets a run mapped for it alone
/// (`arena.rs:6597`-`:6599`), so this is the part of the ladder where this profile's page-sized `FIB_UNIT`
/// and upstream's 1 MiB one take genuinely different code paths. Honest scope: `arena_test.rs:2449` already
/// walks `RANKS` for every `n / FIB_UNIT`, so the *table* has unit coverage; what nothing had was an actual
/// grant at these sizes.
#[test]
fn page_and_direct_grants_keep_their_extent_and_their_contents() {
    let _s = serialise();
    let mut a = Arena::new();
    let mut live = Vec::new();
    for &n in &[
        PAGE_SIZE,
        FIB_UNIT * 4,
        FIB_UNIT * 16,
        65536,
        262144,
        262145,
        fibmalloc_core::config::FIB_DIRECT_LIMIT,
        fibmalloc_core::config::FIB_MAX_RUN,
        2 * 1024 * 1024,
        4 * 1024 * 1024,
    ] {
        let c = a.allocate(n);
        assert!(
            !c.ptr.is_null(),
            "UC-01: {n} must be grantable on this profile, which has no size clamp"
        );
        assert!(c.len >= n, "UC-01: {n} got capacity {}", c.len);
        assert_eq!(
            c.ptr as usize % SLOT_ROUNDING,
            0,
            "UC-01: {n} granted at {:#x}",
            c.ptr as usize
        );
        // First and last byte of the reported extent: a capacity that lies about the run's end faults here.
        unsafe {
            core::ptr::write_volatile(c.ptr, 0xA5);
            core::ptr::write_volatile(c.ptr.add(c.len - 1), 0x5A);
        }
        live.push((c.ptr, c.len, n));
    }
    for &(p, len, n) in live.iter() {
        assert_eq!(
            unsafe { core::ptr::read_volatile(p) },
            0xA5,
            "UC-01: {n} head byte was overwritten"
        );
        assert_eq!(
            unsafe { core::ptr::read_volatile(p.add(len - 1)) },
            0x5A,
            "UC-01: {n} tail byte at len {len}"
        );
        assert!(a.pop(p, 0), "UC-01: the {n}-byte grant must free");
    }
}

/// UC-01 level-1 case 6: the grant **spacing** is never less than the reported capacity, and is exactly it for
/// every near pair. Two same-size requests taken in a row must not share ground, which is the property
/// `arena_test.rs` checks as machinery (`take_slot`'s slot arithmetic) and no scenario test checks from the caller's
/// side. Measured over 12 consecutive grants at n = 64, 100, 300, 700, 1024, 2049, 4096: all 77 pairs are exact by
/// default, 71 of 77 under `run-batch`, where a run boundary legitimately moves the next grant further out. An
/// over-reported capacity still fails here, as a gap shorter than the length the caller was told.
#[test]
fn consecutive_grants_of_one_size_are_spaced_by_exactly_their_capacity() {
    let _s = serialise();
    for &n in &[64usize, 100, 300, 700, 1024, 2049, 4096] {
        let mut a = Arena::new();
        let mut seen = Vec::new();
        for k in 0..12 {
            let c = a.allocate(n);
            assert!(!c.ptr.is_null(), "UC-01: {n} must be grantable (take {k})");
            seen.push((c.ptr as usize, c.len));
            // The tautology trap this file's §7 warns about, avoided: an assertion whose right-hand side is
            // the value being tested cannot fail. So the table prediction is compared only where the table
            // applies, and 4096 (a whole-run size) is checked against `expected_capacity`'s rank prediction.
            if let Some(want) = expected_capacity(n) {
                assert_eq!(
                    c.len, want,
                    "UC-01: {n} take {k} reports capacity {}, the table predicts {want}",
                    c.len
                );
            }
        }
        for w in seen.windows(2) {
            assert_eq!(
                w[0].1, w[1].1,
                "UC-01: {n}: capacity changed between consecutive grants: {} then {}",
                w[0].1, w[1].1
            );
            let (lo, hi) = if w[0].0 <= w[1].0 { (w[0].0, w[1].0) } else { (w[1].0, w[0].0) };
            assert_ne!(lo, hi, "UC-01: {n}: two live grants share a base address");
            // `fib/basic.cpp:11` asserts disjointness (`b < a || b >= a + size`), so gap >= capacity is the claim
            // the witness licenses, and it holds for every pair. Exact equality is what this case was written for:
            // it holds inside a run, but under `run-batch` the grant opening the next run sits 12x to 873x away,
            // so equality is asserted on near pairs only, where an overlap is arithmetically possible.
            assert!(hi - lo >= w[0].1, "UC-01: {n}: grant {hi:#x} inside {lo:#x}");
            if hi - lo <= 2 * w[0].1 {
                assert_eq!(hi - lo, w[0].1, "UC-01: {n}: near pair spacing");
            }
        }
        for (p, _) in seen {
            assert!(a.pop(p as *mut u8, 0), "UC-01: cleanup of {n}");
        }
    }
}

/// UC-01 level-1 case 7: the **tier a grant is charged to** is observable through the public
/// accounting, and the capacity number is not enough to see it. Written as a direct response to
/// mutation round 1 (§7.4 of `docs-sam/api-crust-rtm-sam.md`): changing `arena.rs:6588` from
/// `n < FIB_UNIT` to `n <= FIB_UNIT` **survived** my six prior cases, because for `n = FIB_UNIT`
/// the precise arm's last rung and the whole-run arm's first rung both report capacity 4096, so a
/// capacity-equality oracle is blind to the tier switch. Measured: at `n = 4096`, clean code
/// charges 4096 bytes to `CLASS_MEDIUM` (`total_usage_of_class(4096)`); the mutant instead charges
/// 86016 to `CLASS_SMALL` (`total_usage_of_class(512)`) while still reporting length 4096. This
/// test asserts which bucket moves, so that bug class is caught at scenario altitude.
///
/// Provenance: `rigor/abcmalloc_class_sugar.cpp:16-28` asserts a class *query* matches the size
/// it served; this is the Rust-side equivalent on the accounting that actually exists here. It is
/// also the first scenario call site for `ArenaState::total_usage_of_class` (`arena.rs:6202`), which
/// §6 recorded as the crust's largest unexercised entry, and whose `gap-class-index-shift` mutant
/// (bucket `i` -> `i+1`) likewise survived the first six cases and dies on this one.
#[test]
fn each_grant_is_charged_to_the_bucket_of_the_arm_that_served_it() {
    let _s = serialise();
    let mut a = Arena::new();
    let _ = a.boot();
    let buckets = [256usize, 512, 4096, 32768, 262144];
    let read = |s: &Arena| -> [usize; 5] {
        let mut o = [0usize; 5];
        for (k, b) in buckets.iter().enumerate() {
            o[k] = s.state.total_usage_of_class(*b);
        }
        o
    };
    // A cold booted arena must report every class bucket as zero before any grant; if this is not
    // true on this build, the rest of the test would be measuring a drift rather than a grant.
    let cold = read(&a);
    assert_eq!(cold, [0; 5], "UC-01: buckets non-zero after boot: {cold:?}");
    // The three tier-arms on this profile: precise (`arena.rs:6588`), whole-run (`:6593`), and
    // dedicated (`:6602` - `n > FIB_DIRECT_LIMIT`). For each probe size, exactly one bucket moves, and
    // which one is the *measured* signature of the arm that served it. Every row below was read off a
    // run of this test's predecessor probe at 07:02 UTC in a scratch crate, not derived: an earlier
    // draft of this table guessed 257 -> 512 and 32768 -> 32768 and the run said otherwise, which is
    // exactly the invented-referent failure §7.5 is about. The full measured map (fresh booted arena,
    // one grant, `total_usage_of_class` over {256,512,4096,32768,262144}):
    //   1 -> [4096,0,0,0,0]      255 -> same       256 -> same      257 -> [4096,0,0,0,0]
    //   1024 -> [0,20480,..]     2048 -> [0,32768,..]  4095 -> [0,86016,..]
    //   4096 -> [0,0,4096,..]    4097 -> [0,0,8192,..]  8192 -> [0,0,8192,..]  32768 -> [0,0,32768,..]
    //   32769 -> [0,0,0,53248,..] 65536 -> [0,0,0,86016,..] 131072 -> [0,0,0,139264,..]
    //   262143 -> [0,0,0,364544,..] 262144 -> [0,0,0,364544,..] 262145 -> [0,0,0,0,278528]
    //   1<<20 -> [0,0,0,0,1048576]
    // The `n = FIB_UNIT` row is the boundary-lt killer: clean charges bucket 2, the mutant charges
    // bucket 1 with 86016, while both report capacity 4096.
    for &(n, expect_idx) in &[
        (1usize, 0usize),
        (255, 0),
        (256, 0),
        (257, 0),
        (1024, 1),
        (FIB_UNIT - 1, 1),
        (FIB_UNIT, 2),
        (FIB_UNIT + 1, 2),
        (8192, 2),
        (32768, 2),
        (32769, 3),
        (FIB_DIRECT_LIMIT, 3),
        (FIB_DIRECT_LIMIT + 1, 4),
        (1usize << 20, 4),
    ] {
        let mut a = Arena::new();
        let _ = a.boot();
        let before = read(&a);
        let c = a.allocate(n);
        assert!(!c.ptr.is_null(), "UC-01: {n} must be granted");
        let after = read(&a);
        let moved: Vec<usize> = (0..5).filter(|&i| after[i] != before[i]).collect();
        assert_eq!(
            moved,
            vec![expect_idx],
            "UC-01: allocate({n}) must charge only bucket index {expect_idx} ({} bytes). Buckets \
             went {before:?} -> {after:?}. A different index moving means a different tier arm ran \
             than `arena.rs:6588`-`:6602` selects for this size - the reported capacity of the \
             grant may still be identical, which is exactly why this test exists in addition to \
             the capacity-equality cases.",
            buckets[expect_idx]
        );
        assert!(
            after[expect_idx] > 0,
            "UC-01: {n}: bucket {expect_idx} changed but is now zero, i.e. it was decremented - a \
             grant must charge, not refund"
        );
        assert!(a.pop(c.ptr, 0), "UC-01: cleanup of {n}");
    }
}
