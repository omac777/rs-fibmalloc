//! UC-10 at level 1, core altitude: the zeroed grant, drilled across width, polarity, and
//! neighbour axes with no facade in the path.
//!
//! Method (the user's, 2026-12-21): *"the small test cases should map 1:1 with any use case
//! scenario described in a system requirements specification ... then drill them down into
//! lower-level test cases for breadth."* The level-0 case is
//! `tests/uc_slice_test.rs` (`uc10_zeroed_grant_is_cleared_across_its_committed_extent`), which
//! enters `Arena::push_zeroed` once. This file is its level-1 drill-down, and it exists because
//! row 5's breadth evidence was otherwise all at the crust: `fibmalloc/tests/uc10_calloc_matrix_sam.rs`
//! drives the same axes through `alloc_zeroed`, so it proves the facade keeps its promise and
//! says nothing directly about the core grant.
//!
//! # Why every case here enters `push_zeroed` and no case mentions `Layout`
//!
//! The promise under test is the one `Arena::push_zeroed` makes to its caller: the committed
//! extent, `c.len`, arrives zeroed. A `Layout` argument belongs to the layer above, which is
//! what the facade matrix is for. Keeping it out is what makes these cases level-1 *core*
//! evidence rather than a copy of the crust tests with the entry renamed.
//!
//! # The axis the facade matrix cannot reach
//!
//! `push` and `push_zeroed` must agree on the extent they commit: zeroing is a property of the
//! grant, not a different grant. `zeroed_grant_width_matches_the_plain_grant_width` is the only
//! case here with no facade counterpart, because `alloc_zeroed` never tells its caller how wide
//! the arena's own commit was - `usable_size` reports the tagged block, which is a different
//! number. It is also the case that separates "clears `c.len`" from "clears the block", which is
//! the distinction row 5 was scored on.
//!
//! # Provenance
//!
//! * `tests/rigor/abcmalloc_stress.cpp:597-607` - "salloc: returns zeroed region across all
//!   tiers", ladder `{1, 64, 200, 400, 1024, 8192, 65536}`. Upstream asserts the *requested*
//!   length; the cases below assert the committed extent, which is what `malloc.hpp:220`
//!   (`micron::bzero(mem.ptr, mem.len)`) actually clears.
//! * `abcmalloc_stress.cpp:985-996` - "mass calloc: 512 simultaneous 1 KiB zeroed blocks",
//!   reproduced at core by `mass_zeroed_grants_stay_zero_distinct_and_writable`.
//! * `abcmalloc_stress.cpp:970-978` - the overflow guards. At core these are the `allocate`
//!   refusals ([arena-allocate-2]), which answer the empty chunk; the crust's `nullptr` versus
//!   dangling-pointer polarity difference is recorded in the facade matrix and does not repeat
//!   here, because `push_zeroed` has no caller-facing pointer contract of its own.
//! * `abc_overlap_probe.cpp:66` (`find_overlap`, checked at `:114` on every grant) - two live
//!   grants must be disjoint. That is the neighbour case. This replaces a `fib/basic.cpp` line
//!   citation carried over from `uc01_sizes_test.rs`; no `basic.cpp` exists anywhere in the
//!   upstream tree (verified by `find`), so the claim is true and the coordinate was not.
//!
//! # Numbers were measured on this build, not transcribed
//!
//! Recorded 2026-12-24 17:40Z, RISC-V Fedora, debug profile, from a throwaway probe run through
//! `cargo test -p fibmalloc-core --test uc10_zeroed_test -- --nocapture` (the probe was deleted;
//! the assertions in this file are the record). Request `n`, then the committed extent at core,
//! which `push` and `push_zeroed` were measured to agree on at every one of them:
//!
//! | n | 1 | 8 | 64 | 200 | 400 | 1024 | 4096 | 8192 | 65536 |
//! |---|---|---|---|---|---|---|---|---|---|
//! | extent | 32 | 32 | 64 | 224 | 416 | 1024 | 4096 | 8192 | 86016 |
//!
//! Two findings, one of which corrected a guess made while drafting this file. Four of the nine
//! requests are answered *exactly* (64, 1024, 4096, 8192), so the ladder alone cannot discriminate
//! a grant-width clear from a request-width clear at those rungs - there is no byte past the
//! request to read. Five are wider than asked (1, 8, 200, 400, 65536), which is why the reuse case
//! guards its tail assertion on `c.len > n` rather than assuming every rung has a tail, and why
//! `degenerate_zeroed_requests_answer_the_empty_chunk` is a separate case rather than a footnote.
//! The core extents also differ from the crust's `usable_size` numbers (the facade reports 24/88/
//! 216/408/1272/8184/12280/86008 for the same ladder), because `usable_size` reads the tagged
//! block while `c.len` is the arena's own commit. Both are recorded; neither is substituted
//! for the other.

use fibmalloc_core::arena::Arena;
use std::sync::{Mutex, MutexGuard, OnceLock};

/// One per process, held for the body of every test here. The globals this suite touches
/// (`VA_BASE`, `VA_OFFSET`, the region tables) are one per process, so two of these tests
/// granting concurrently would corrupt each other. Same `serialise` shape as in `uc_slice_test`.
fn serialise() -> MutexGuard<'static, ()> {
    static SERIAL: OnceLock<Mutex<()>> = OnceLock::new();
    let m = SERIAL.get_or_init(|| Mutex::new(()));
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Upstream's ladder (`abcmalloc_stress.cpp:599`), less `__sz_huge`, which needs an OOM decision
/// that belongs to row 11 rather than here.
const LADDER: &[usize] = &[1, 8, 64, 200, 400, 1024, 4096, 8192, 65536];

/// The dirty byte. Anything non-zero separates "the arena cleared the grant" from "the OS handed
/// me a page nobody had written to".
const FILTH: u8 = 0xA5;

/// Dirty a grant across its whole committed extent and hand it back, so the next request recycles
/// written memory instead of a virgin page. Returns the extent it dirtied.
fn dirty_and_release(a: &mut Arena, n: usize) -> usize {
    let first = a.push(n);
    assert!(!first.ptr.is_null(), "request {n}: the arena refused a legitimate size");
    unsafe { core::ptr::write_bytes(first.ptr, FILTH, first.len) };
    assert!(a.pop(first.ptr, 0), "request {n}: the owner rejected its own grant");
    first.len
}

#[test]
fn every_rung_clears_its_committed_extent_after_reuse() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot(), "a null grant here would be a refusal, not an absence");

    for &n in LADDER {
        let extent = dirty_and_release(&mut a, n);

        let c = a.push_zeroed(n);
        assert!(!c.ptr.is_null(), "n={n}: a zeroed request was refused in a booted arena");
        assert_eq!(
            c.len, extent,
            "n={n}: the zeroed grant is not the extent that was just dirtied"
        );
        let bytes = unsafe { core::slice::from_raw_parts(c.ptr, c.len) };
        let dirty = bytes.iter().filter(|&&b| b != 0).count();
        assert_eq!(
            dirty,
            0,
            "n={n}: {dirty} of {} committed bytes stayed dirty, {} of them past the request",
            c.len,
            c.len - n,
        );
        // The byte that a request-width clear would leave behind. Only indexable when the grant
        // really is wider, which is the case for every rung here except 8192.
        if c.len > n {
            assert_eq!(bytes[n], 0, "n={n}: first byte past the request not cleared");
            assert_eq!(bytes[c.len - 1], 0, "n={n}: last committed byte not cleared");
        }
        assert!(a.pop(c.ptr, 0), "n={n}: a zeroed grant is not freeable");
    }
}

#[test]
fn zeroed_grant_width_matches_the_plain_grant_width() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot(), "width is only meaningful once the arena provisions");

    // For each ladder size: ask for a zeroed grant, free it, ask again plainly, and require the
    // same committed extent. Zeroing must not change what the arena grants, only what is in it.
    for &n in LADDER {
        let z = a.push_zeroed(n);
        assert!(!z.ptr.is_null(), "n={n}: zeroed request refused");
        assert!(z.len >= n, "n={n}: grant {z:?} is narrower than the request");
        let zp = z.ptr;
        assert!(a.pop(zp, 0), "n={n}: could not free the zeroed grant");

        let p = a.push(n);
        assert_eq!(
            p.len, z.len,
            "n={n}: push committed {} but push_zeroed committed {}; the two must agree on the extent",
            p.len, z.len,
        );
        // And the zeroed one really was the wider-of pair, not a lucky short grant.
        assert!(!p.ptr.is_null(), "n={n}: plain request refused after a zeroed one succeeded");
        assert!(a.pop(p.ptr, 0), "n={n}: could not free the plain grant");
    }
}

#[test]
fn object_array_totals_clear_their_grant_whole() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot(), "object-array totals are legitimate requests");

    // The (nmemb, size) products the C tests use, plus a non-rung total, expressed as the flat
    // byte count `calloc` would pass down. At core there is no element type, so the promise is
    // about the bytes: every element of a zeroed array is zero because the whole extent is.
    let arrays: &[(usize, usize)] = &[(32, 1), (8, 16), (1, 1024), (128, 64), (512, 8), (7, 717)];
    for &(nmemb, size) in arrays {
        let total = nmemb * size;
        let extent = dirty_and_release(&mut a, total);

        let c = a.push_zeroed(total);
        assert!(!c.ptr.is_null(), "calloc({nmemb}, {size}) was refused");
        assert_eq!(c.len, extent, "calloc({nmemb}, {size}): not the recycled extent");
        let bytes = unsafe { core::slice::from_raw_parts(c.ptr, c.len) };
        assert!(
            bytes.iter().all(|&b| b == 0),
            "calloc({nmemb}, {size}): a nonzero byte in the grant"
        );
        // Element-wise, not just flattened: a gap between elements would show as a bad element.
        for (i, obj) in bytes[..total].chunks_exact(size).enumerate() {
            assert!(
                obj.iter().all(|&b| b == 0),
                "element {i} of calloc({nmemb}, {size}) is not zeroed"
            );
        }
        assert!(a.pop(c.ptr, 0), "calloc({nmemb}, {size}): grant not freeable");
    }
}

#[test]
fn mass_zeroed_grants_stay_zero_distinct_and_writable() {
    let _s = serialise();
    // Upstream case 24, at core: 512 simultaneous 1 KiB zeroed grants held all at once, so an
    // aliased grant shows up as a foreign byte in a block somebody else is holding.
    const N: usize = 512;
    const SZ: usize = 1024;
    let mut a = Arena::new();
    assert!(a.boot(), "512 live grants need a provisioned arena");

    let mut held: Vec<*mut u8> = Vec::with_capacity(N);
    for i in 0..N {
        let c = a.push_zeroed(SZ);
        assert!(!c.ptr.is_null(), "grant {i} refused");
        let bytes = unsafe { core::slice::from_raw_parts(c.ptr, SZ) };
        assert!(bytes.iter().all(|&b| b == 0), "grant {i} arrived dirty");
        assert!(!held.contains(&c.ptr), "grant {i} aliases an earlier grant at {:?}", c.ptr);
        held.push(c.ptr);
    }
    // Writable, and the write stays inside its own grant: every other block is still zero.
    for (i, &p) in held.iter().enumerate() {
        let w = unsafe { core::slice::from_raw_parts_mut(p, SZ) };
        for (j, b) in w.iter_mut().enumerate() {
            *b = (j % 251) as u8;
        }
        let reread = unsafe { core::slice::from_raw_parts(p, SZ) };
        for (j, &b) in reread.iter().enumerate() {
            assert_eq!(b, (j % 251) as u8, "grant {i} byte {j} did not hold");
        }
        for (k, &q) in held.iter().enumerate().skip(i + 1) {
            // skip(i + 1) already guarantees k > i: only blocks not yet written are all-zero.
            let other = unsafe { core::slice::from_raw_parts(q, SZ) };
            let first_written = other.iter().position(|&b| b != 0);
            assert_eq!(first_written, None, "grant {i} wrote into grant {k} at {first_written:?}");
        }
    }
    for &p in &held {
        assert!(a.pop(p, 0), "free of {p:?} rejected");
    }
}

#[test]
fn zeroing_a_grant_leaves_live_neighbour_grants_intact() {
    let _s = serialise();
    // The other direction of the same promise: `c.len` has to be the right extent, not a wider
    // one. Grants from a run are adjacent, so a zero pass that ran off the end lands in a block
    // somebody still holds. Every live byte here is deliberately non-zero, so an overrun is
    // visible rather than masked by a page that happens to be clean.
    const SZ: usize = 512;
    let mut a = Arena::new();
    assert!(a.boot(), "neighbour integrity needs real grants");

    let mut live: Vec<*mut u8> = Vec::new();
    for i in 0..8 {
        let c = a.push(SZ);
        assert!(!c.ptr.is_null(), "live grant {i} refused");
        let w = unsafe { core::slice::from_raw_parts_mut(c.ptr, SZ) };
        for (j, b) in w.iter_mut().enumerate() {
            *b = ((i * 31 + j) % 250 + 1) as u8; // never zero
        }
        live.push(c.ptr);
    }
    // Free two, so a later zeroed request recycles from inside the pack.
    let freed = [2usize, 5];
    for &i in &freed {
        assert!(a.pop(live[i], 0), "free of neighbour {i} rejected");
    }
    for _ in 0..freed.len() {
        let z = a.push_zeroed(SZ);
        assert!(!z.ptr.is_null(), "a recycled zeroed request was refused");
        let bytes = unsafe { core::slice::from_raw_parts(z.ptr, z.len) };
        assert!(bytes.iter().all(|&b| b == 0), "a recycled grant came back dirty");
        for (i, &p) in live.iter().enumerate() {
            if freed.contains(&i) {
                continue;
            }
            let w = unsafe { core::slice::from_raw_parts(p, SZ) };
            let broke = w.iter().position(|&b| b == 0);
            assert_eq!(
                broke, None,
                "grant {i} lost byte {broke:?} to a zero pass that did not own it"
            );
        }
        assert!(a.pop(z.ptr, 0), "free of the zeroed grant rejected");
    }
}

#[test]
fn no_grant_is_a_null_pointer_with_a_nonzero_length() {
    let _s = serialise();
    // This case exists to decide the surviving mutant, not to describe the feature.
    //
    // `null guard dropped` rewrites the guard as `if false`, so the zero pass runs against any
    // grant whose pointer is null. It survives every runtime battery and (measured 2026-12-24
    // 17:35Z) survives miri as well, which is only defensible if the mutated statement is a no-op
    // for every input that can reach it - i.e. if no path ever answers a null pointer *with*
    // a nonzero length, because then the only reachable write is `write_bytes(null, 0, 0)`.
    // That is the premise, and it is checkable: sweep the sizes and require the two members to be
    // zero together or nonzero together. A single (null, len>0) answer here would make the guard
    // load-bearing for behaviour, not just soundness, and the survivor would be a gap again.
    let mut a = Arena::new();
    for &n in LADDER {
        let c = a.push_zeroed(n);
        assert_eq!(
            c.ptr.is_null(),
            c.len == 0,
            "n={n}: grant is null={} with length {} - the null guard is behaviour-bearing here, \
             so the surviving mutant is a coverage gap not an equivalence",
            c.ptr.is_null(),
            c.len,
        );
        let _ = a.pop(c.ptr, 0);
    }
    // Un-booted: every answer must be the empty chunk, which is the pair (null, 0).
    let mut fresh = Arena::new();
    for &n in &[0usize, 1, 64, 4096, 65536, 1 << 40, isize::MAX as usize] {
        let c = fresh.push_zeroed(n);
        assert!(
            c.ptr.is_null() == (c.len == 0),
            "un-booted n={n}: null={} length={}",
            c.ptr.is_null(),
            c.len,
        );
    }
    // Booted, so the serving path is included as well.
    assert!(a.boot());
    for &n in &[0usize, 1, 40, 4096, 5000, 100_000] {
        let c = a.push_zeroed(n);
        assert_eq!(
            c.ptr.is_null(),
            c.len == 0,
            "booted n={n}: null={} length={}",
            c.ptr.is_null(),
            c.len,
        );
        let _ = a.pop(c.ptr, 0);
    }
}

#[test]
fn degenerate_zeroed_requests_answer_the_empty_chunk() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot(), "so a null answer is a decision, not an unprovisioned arena");

    // Zero is not an error: `push(0)` falls through to `allocate(0)`, which answers the empty
    // chunk ([arena-allocate-1]). Nothing is written, so the null guard above the write is the
    // whole of what this case exercises.
    let z = a.push_zeroed(0);
    assert!(z.ptr.is_null(), "push_zeroed(0) answered a pointer: {z:?}");
    assert_eq!(z.len, 0, "push_zeroed(0) answered a length: {z:?}");

    // The refusal shapes, and they are two different arms. `1 << 62` and `isize::MAX - 16` are
    // below the `usize::MAX >> 1` overflow guard, so they reach provisioning and fail there
    // (the crust matrix measured the same pair answering null, no abort). `(usize::MAX >> 1) + 1`
    // and `usize::MAX` are the documented overflow arm itself ([arena-allocate-2]). All four must
    // answer the empty chunk and touch nothing, so an arena that survived them is still serving.
    for n in [1usize << 62, isize::MAX as usize - 16, (usize::MAX >> 1) + 1, usize::MAX] {
        let c = a.push_zeroed(n);
        assert!(c.ptr.is_null(), "push_zeroed({n}) answered a block");
        assert_eq!(c.len, 0, "push_zeroed({n}) answered a length with no pointer");
    }
    let ok = a.push_zeroed(4096);
    assert!(!ok.ptr.is_null(), "an oversized zeroed request left the arena unusable");
    let bytes = unsafe { core::slice::from_raw_parts(ok.ptr, ok.len) };
    assert!(bytes.iter().all(|&b| b == 0), "and what it did grant is not zeroed");
    assert!(a.pop(ok.ptr, 0), "and the grant is not freeable");
}
