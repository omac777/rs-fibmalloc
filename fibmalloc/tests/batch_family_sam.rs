//! The batch contract, asserted at the altitude a caller actually uses it: the three facade functions
//! `balloc_in`, `fetch_in`, `retire_in`, against an `Arena` the caller owns.
//!
//! This binary exists because the internals were tested and the promise was not. `arena_test.rs` covers
//! `take_slot` and `cache_slot`, which are the machinery a batch grant rides on, but nothing anywhere
//! asserted the thing `balloc` is *for*: that you get a whole span back, may write every byte of it, and
//! hand the whole span back with one call. That distinction is the reason the row's `%` score moved when
//! the facade functions landed rather than when the run code did.
//!
//! # What is deliberately not asserted
//!
//! The upstream family also has `aligned_balloc`, and the C++ reference test named `run_batch` exercises
//! batch-*sized* run behaviour through ordinary `alloc`/`free`, not these three functions. Neither is
//! claimed here. The tombstone effect is asserted as "the arena accepted it and refuses a second
//! retirement of the same grant", which is observable from outside; the quarantine bookkeeping behind that
//! answer lives in core and is tested there.

use std::alloc::Layout;

use fibmalloc::{Arena, Chunk};

/// Enough above the small-request grid that the grant is a real block rather than a 32-byte minimum.
const BATCH: usize = 4096;

/// Writes a length-derived pattern across a whole span, so a later read distinguishes "the bytes I put
/// there" from "whatever the arena had before". This is the assertion the batch family exists to support:
/// the *returned* span, not the requested size, is the caller's to touch.
fn fill(c: &Chunk, byte: u8) {
    for b in unsafe { core::slice::from_raw_parts_mut(c.ptr, c.len) } {
        *b = byte;
    }
}

fn filled(c: &Chunk, byte: u8) -> bool {
    unsafe { core::slice::from_raw_parts(c.ptr, c.len) }.iter().all(|&b| b == byte)
}

#[test]
fn balloc_hands_back_the_whole_grant_not_the_request() {
    let mut arena = Arena::new();
    let c = fibmalloc::balloc_in(&mut arena, BATCH);
    assert!(!c.ptr.is_null(), "the arena refused a {BATCH} byte batch request");
    // The point of the family: the span is what the arena committed, which can be more than the number
    // asked for, and never less.
    assert!(c.len >= BATCH, "grant of {} is shorter than the {BATCH} asked for", c.len);
    unsafe { fibmalloc::retire_in(&mut arena, c.ptr) };
    // The BATCH request above is a whole unit, so it is its own grant and cannot see a truncation. An
    // off-grid request can: 1000 bytes is served by the next capacity up (1024), and the family must
    // report the grant, never the shorter request. This is the committed witness for the facade round's
    // `grant truncated to the request` edit (measured: clean 1024, mutant 1000).
    let off = fibmalloc::balloc_in(&mut arena, 1000);
    assert!(!off.ptr.is_null(), "the arena refused a 1000-byte batch request");
    assert_eq!(off.len, 1024, "the grant is rounded up to the capacity, not truncated to the 1000 asked for");
    unsafe { fibmalloc::retire_in(&mut arena, off.ptr) };
}

#[test]
fn every_byte_of_the_returned_span_is_writable() {
    // Upstream's doctor marks the grant as writable for the caller on this path, which is the promise the
    // whole family is built on. Asserting it by writing is the only way an external caller can check it.
    let mut arena = Arena::new();
    let c = fibmalloc::balloc_in(&mut arena, BATCH);
    assert!(!c.ptr.is_null());
    fill(&c, 0x5a);
    assert!(filled(&c, 0x5a), "a pattern did not survive the full returned span");
    // The byte at the far end specifically: a short grant would show up here and not in the middle.
    assert_eq!(unsafe { *c.ptr.add(c.len - 1) }, 0x5a);
    assert!(unsafe { fibmalloc::retire_in(&mut arena, c.ptr) }, "retire refused a live grant");
}

#[test]
fn one_grant_divides_into_many_slices_and_returns_as_one() {
    // Subdivision is the caller's job, which is the reason batch exists: take a span once, carve it up,
    // hand the span back once. The slice arithmetic here is intentionally not the allocator's.
    let mut arena = Arena::new();
    let g = fibmalloc::balloc_in(&mut arena, BATCH);
    assert!(!g.ptr.is_null());
    let slice = 100usize;
    let count = g.len / slice;
    assert!(count >= 2, "a batch grant should hold several slices, got {count}");
    for i in 0..count {
        let p = unsafe { g.ptr.add(i * slice) };
        for (k, b) in unsafe { core::slice::from_raw_parts_mut(p, slice) }.iter_mut().enumerate() {
            *b = (i * 7 + k) as u8;
        }
    }
    for i in 0..count {
        let p = unsafe { g.ptr.add(i * slice) };
        for (k, &b) in unsafe { core::slice::from_raw_parts(p, slice) }.iter().enumerate() {
            assert_eq!(b, (i * 7 + k) as u8, "slice {i} byte {k} was overwritten");
        }
    }
    assert!(
        unsafe { fibmalloc::retire_in(&mut arena, g.ptr) },
        "one retire must close the whole span"
    );
}

#[test]
fn fetch_is_the_same_grant_as_balloc() {
    // Upstream's `fetch(usize)` forwards to `balloc` without adding behaviour, and the facade mirrors
    // that. Checking the shapes agree is the whole test: a divergence would mean the port gave two names
    // different meanings.
    let mut arena = Arena::new();
    let b = fibmalloc::balloc_in(&mut arena, BATCH);
    let f = fibmalloc::fetch_in(&mut arena, BATCH);
    assert!(!b.ptr.is_null() && !f.ptr.is_null());
    assert_eq!(b.len, f.len, "the two spellings answered different span sizes");
    unsafe { fibmalloc::retire_in(&mut arena, b.ptr) };
    unsafe { fibmalloc::retire_in(&mut arena, f.ptr) };
}

#[test]
fn a_zero_request_takes_no_grant() {
    // Upstream answers a zero with an empty chunk and never reaches the arena. The empty answer has to be
    // distinguishable from a grant of zero length, and has to be safe to hand back.
    let mut arena = Arena::new();
    let c = fibmalloc::balloc_in(&mut arena, 0);
    assert!(c.ptr.is_null(), "a zero request took a grant: {c:?}");
    assert_eq!(c.len, 0);
    let f = fibmalloc::fetch_in(&mut arena, 0);
    assert!(f.ptr.is_null() && f.len == 0, "fetch differs from balloc on the zero arm");
    // Retiring nothing is a refusal, not a fault and not a success pretending to have freed something.
    assert!(!unsafe { fibmalloc::retire_in(&mut arena, core::ptr::null_mut()) });
}

#[test]
fn retire_answers_false_once_the_grant_is_already_gone() {
    // The acceptance answer is what makes `retire_in` usable from Rust at all: upstream reports a bad
    // pointer by throwing, which a caller here cannot catch. A double retire has to say no the second
    // time rather than hand the same memory back twice.
    let mut arena = Arena::new();
    let c = fibmalloc::balloc_in(&mut arena, BATCH);
    assert!(
        unsafe { fibmalloc::retire_in(&mut arena, c.ptr) },
        "first retire refused a live grant"
    );
    assert!(
        !unsafe { fibmalloc::retire_in(&mut arena, c.ptr) },
        "a retired grant was accepted again"
    );
}

#[test]
fn retire_refuses_pointers_it_does_not_own() {
    let mut arena = Arena::new();
    // A pointer from somewhere else entirely. This must be a clean refusal: the whole safety argument of
    // the batch path is that recognition happens against arena metadata before anything is written.
    let mut stack = [0u8; 64];
    assert!(
        !unsafe { fibmalloc::retire_in(&mut arena, stack.as_mut_ptr()) },
        "a stack pointer was retired"
    );
    // A null pointer, which upstream's `ts_pop` also treats as a failure rather than a no-op.
    assert!(!unsafe { fibmalloc::retire_in(&mut arena, core::ptr::null_mut()) });
    // And a wild non-null address, which must not be dereferenced on the way to that answer.
    let wild = 0x10 as *mut u8;
    assert!(!unsafe { fibmalloc::retire_in(&mut arena, wild) }, "a wild address was retired");
}

#[test]
fn a_batch_grant_is_not_a_tagged_block() {
    // This is the pairing rule, and it is the one place where a caller can silently get it wrong.
    // `alloc_in` writes a header word below the usable pointer, so `dealloc_in` can recover a block from
    // the payload address. `balloc_in` writes no header: it hands back the grant itself. So the tagged
    // and batch worlds do not cross, and the way to see that from outside is that `dealloc_in` on a batch
    // grant is a no-op that `retire_in` then has to finish, while `retire_in` on a tagged block's *usable*
    // pointer refuses and only its grant base is accepted.
    let mut arena = Arena::new();
    let g = fibmalloc::balloc_in(&mut arena, BATCH);
    assert!(
        !fibmalloc::is_ours(&arena.state, g.ptr),
        "a batch grant looks tagged, which means `balloc_in` wrote a header it promises not to write"
    );
    // `dealloc_in` resolves by tag, finds none, and returns without touching the arena.
    unsafe { fibmalloc::dealloc_in(&mut arena, g.ptr) };
    assert!(
        !fibmalloc::is_ours(&arena.state, g.ptr),
        "dealloc_in accepted a batch grant it cannot resolve"
    );
    // The batch path is the one that closes it.
    assert!(
        unsafe { fibmalloc::retire_in(&mut arena, g.ptr) },
        "retire_in refused after a dealloc_in no-op"
    );

    // The other direction: a tagged block's usable pointer is not a batch grant, but its grant base is,
    // because `retire_in` passes the base to `ts_pop`, which is what `release` wants.
    let p = fibmalloc::alloc_in(&mut arena, lay(512));
    assert!(fibmalloc::is_ours(&arena.state, p));
    let base = fibmalloc::pointer_to_grant(p);
    assert!(
        !unsafe { fibmalloc::retire_in(&mut arena, p) },
        "retire_in accepted a tagged usable pointer"
    );
    assert!(
        unsafe { fibmalloc::retire_in(&mut arena, base) },
        "retire_in refused a real grant base"
    );
}

#[test]
fn retired_memory_serves_again() {
    // A tombstone is not a leak. The grant has to come back around, though not necessarily as the same
    // address, which is why this asserts servability rather than identity.
    let mut arena = Arena::new();
    let first = fibmalloc::balloc_in(&mut arena, BATCH);
    assert!(!first.ptr.is_null());
    assert!(unsafe { fibmalloc::retire_in(&mut arena, first.ptr) });
    let again = fibmalloc::balloc_in(&mut arena, BATCH);
    assert!(!again.ptr.is_null(), "no grant after a retire");
    assert!(again.len >= BATCH);
    fill(&again, 0xa5);
    assert!(filled(&again, 0xa5), "the re-granted span is not writable end to end");
    unsafe { fibmalloc::retire_in(&mut arena, again.ptr) };
}

#[test]
fn many_grants_hold_their_own_bytes() {
    // A size grid would be breadth; this is the one depth case that the batch contract cannot pass by
    // accident, because overlapping grants would corrupt each other here and nowhere else.
    let mut arena = Arena::new();
    let sizes = [1usize, 8, 32, 100, 512, 1000, BATCH, 1 << 16];
    let mut got = Vec::new();
    for (i, &s) in sizes.iter().enumerate() {
        let c = fibmalloc::balloc_in(&mut arena, s);
        if s == 0 {
            continue;
        }
        assert!(!c.ptr.is_null(), "refused a {s} byte request");
        assert!(c.len >= s, "{s} requested, {} granted", c.len);
        for b in unsafe { core::slice::from_raw_parts_mut(c.ptr, s) } {
            *b = i as u8;
        }
        got.push((i, s, c));
    }
    for (i, s, c) in &got {
        for (k, &b) in unsafe { core::slice::from_raw_parts(c.ptr, *s) }.iter().enumerate() {
            assert_eq!(b, *i as u8, "grant {i} byte {k} was overwritten by a neighbour");
        }
    }
    for (_, _, c) in &got {
        assert!(
            unsafe { fibmalloc::retire_in(&mut arena, c.ptr) },
            "retire refused one of {} live grants",
            got.len()
        );
    }
}

/// A layout for the tagged side of the pairing test. 8-byte alignment keeps it off the wide-alignment
/// path, which is a different capability row and already covered.
fn lay(size: usize) -> Layout {
    Layout::from_size_align(size, 8).expect("a test layout")
}
