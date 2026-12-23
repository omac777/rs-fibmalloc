//! Exercises the facade as the *process* allocator, which the unit tests inside `lib.rs` cannot do: a
//! `#[global_allocator]` is one per binary, and installing it in the library would hijack every dependent's
//! heap, the exact API decision the ABI crate exists to avoid. An integration binary is a leaf, so the
//! substitution is contained here.
//!
//! What this buys that nothing else does: `GlobalAlloc` is the only trait whose contract covers threads, and
//! the arena is one process-wide spin-locked cell. The unit tests call `Allocator` methods directly from a
//! single thread, so they never put two threads on the lock at once and never let std allocate while ours is
//! installed.

// Installed for this test binary only. Every allocation in the process, including libtest's own and every
// `Vec`/`String` below, is served from the fibmalloc arena.
#[global_allocator]
static ALLOC: fibmalloc::Allocator = fibmalloc::Allocator::new();

use std::alloc::GlobalAlloc;
use std::alloc::Layout;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A layout for a test request: 8-aligned like the C ABI's own floor, and never zero-sized, so the raw
/// pointers below are ordinary blocks rather than the dangling pattern a zero-size layout returns.
fn layout(len: usize) -> Layout {
    Layout::from_size_align(len, 8).expect("a test layout")
}

/// Fills `p[..len]` with a pattern derivable from the index alone, so a later read proves the bytes were
/// neither moved onto another block nor truncated by a realloc.
fn fill(p: *mut u8, len: usize) {
    for (i, dst) in unsafe { core::slice::from_raw_parts_mut(p, len) }.iter_mut().enumerate() {
        *dst = (i as u32 * 7 + (i % 251) as u32) as u8;
    }
}

fn intact(p: *const u8, len: usize) -> bool {
    unsafe { core::slice::from_raw_parts(p, len) }
        .iter()
        .enumerate()
        .all(|(i, &b)| b == (i as u32 * 7 + (i % 251) as u32) as u8)
}

fn raw_alloc(len: usize) -> *mut u8 {
    let p = fibmalloc::Allocator::alloc(layout(len));
    assert!(!p.is_null(), "the arena refused a {len} byte request");
    p
}

fn raw_free(p: *mut u8) {
    // Pointer-only, matching the C `free(ptr)` shape this facade deliberately mirrors: the extent comes from
    // the arena's own tag, not from a layout the caller supplies.
    unsafe { fibmalloc::Allocator::dealloc(p) };
}

/// The allocator must survive being the global one with std's own containers stacked on it. If the arena
/// handed back an overlapping block, or a realloc dropped bytes, the checks below fail at the block that
/// broke instead of corrupting something unrelated and failing later.
#[test]
fn std_containers_work_on_the_arena() {
    let mut v: Vec<Vec<u8>> = Vec::new();
    let mut orig: Vec<usize> = Vec::new();
    for i in 0..400usize {
        let len = 8 + (i * 37) % 5000;
        let mut buf = vec![0u8; len];
        fill(buf.as_mut_ptr(), len);
        assert!(intact(buf.as_ptr(), len), "fresh block {i} came back wrong");
        orig.push(len);
        v.push(buf);
    }
    // Every block is live at once here, which is the part that catches aliasing: a reused buffer would
    // rewrite an entry the vec still holds.
    for (i, buf) in v.iter().enumerate() {
        assert!(intact(buf.as_ptr(), buf.len()), "block {i} was overwritten while held");
    }
    // Grow every block. `Vec::resize` reallocates through the global allocator, so both the in-place and the
    // moving arm run against std's own capacity arithmetic.
    for buf in v.iter_mut() {
        buf.resize(buf.len() * 2 + 3, 0);
    }
    for (i, buf) in v.iter().enumerate() {
        // Only the original prefix carries the pattern; the appended tail is the zeros `resize` asked for.
        let kept = orig[i];
        assert!(buf.len() > kept, "block {i} did not grow");
        assert!(intact(buf.as_ptr(), kept), "growth corrupted block {i}");
        assert!(
            buf[kept..].iter().all(|&b| b == 0),
            "resize filled the tail with something other than 0"
        );
    }
}

/// Several threads hammer the same locked arena, allocating and freeing with no coordination beyond the
/// allocator's own serialisation. A broken lock shows up as a corrupted payload or a crash inside the arena's
/// free lists; the counters only say whether the bookkeeping came back even.
#[test]
fn concurrent_allocation_is_serialised() {
    const THREADS: usize = 6;
    const ROUNDS: usize = 300;
    let outstanding = AtomicUsize::new(0);
    let corrupt = AtomicUsize::new(0);
    // Shared references, so each worker captures a `&AtomicUsize` (which is `Copy`) rather than moving the
    // counter on its first iteration.
    let (outstanding, corrupt) = (&outstanding, &corrupt);

    std::thread::scope(|s| {
        for t in 0..THREADS {
            s.spawn(move || {
                let mut held: Vec<(*mut u8, usize)> = Vec::new();
                for i in 0..ROUNDS {
                    let len = 16 + ((t * 131 + i * 17) % 900);
                    let p = raw_alloc(len);
                    fill(p, len);
                    if !intact(p, len) {
                        corrupt.fetch_add(1, Ordering::Relaxed);
                    }
                    outstanding.fetch_add(1, Ordering::Relaxed);
                    held.push((p, len));
                    // Release half of what this thread holds, so the arena is recycling while others allocate.
                    // `pop` runs only on the even rounds either way, since `&&` short-circuits exactly as the
                    // nested form did, so the number of blocks a thread keeps is unchanged by the collapse.
                    if i % 2 == 0
                        && let Some((q, n)) = held.pop()
                    {
                        if !intact(q, n) {
                            corrupt.fetch_add(1, Ordering::Relaxed);
                        }
                        raw_free(q);
                        outstanding.fetch_sub(1, Ordering::Relaxed);
                    }
                }
                for (q, _) in held {
                    raw_free(q);
                    outstanding.fetch_sub(1, Ordering::Relaxed);
                }
            });
        }
    });

    assert_eq!(corrupt.load(Ordering::Relaxed), 0, "a block was corrupted while live");
    assert_eq!(outstanding.load(Ordering::Relaxed), 0, "blocks outlived the thread that held them");
}

/// std formatting from inside worker threads: `format!` and `repeat` allocate through the global allocator,
/// so this is the harness's own allocator traffic interleaved with the test's, not only our entry points.
/// The point is that nothing deadlocks or returns short memory when several threads reach the one lock at
/// once through std's code paths rather than ours.
#[test]
fn std_formatting_from_many_threads_survives() {
    let ok = AtomicUsize::new(0);
    let bad = AtomicUsize::new(0);
    let (ok, bad) = (&ok, &bad);
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                for i in 0..200usize {
                    let pad = 1 + i % 40;
                    let text = format!("{i:0>7}-{}", "x".repeat(pad));
                    // 7 digits, one '-', then `pad` copies of 'x', all of it allocated on the arena. The
                    // digits are read back rather than pattern-matched at one offset, so a buffer that came
                    // back short or shifted by a byte cannot pass by agreeing with the wrong index.
                    let right = text.len() == 8 + pad
                        && text.as_bytes()[7] == b'-'
                        && text[8..].bytes().all(|b| b == b'x')
                        && text[..7].parse::<usize>() == Ok(i);
                    if right {
                        ok.fetch_add(1, Ordering::Relaxed);
                    } else {
                        bad.fetch_add(1, Ordering::Relaxed);
                    }
                }
            });
        }
    });
    assert_eq!(bad.load(Ordering::Relaxed), 0, "a std allocation came back wrong");
    assert_eq!(ok.load(Ordering::Relaxed), 4 * 200, "a worker did not finish its rounds");
}

/// `release_spare` hands untouched buffered pages back to the OS. With a block held, the pad that block
/// lives in is not spare, so the payload and the surrounding std allocations have to survive the call.
#[test]
fn release_spare_keeps_what_is_live() {
    let len = 64;
    let p = raw_alloc(len);
    fill(p, len);
    let mut noise: Vec<Box<[u8; 256]>> = (0..50).map(|_| Box::new([0u8; 256])).collect();
    for b in noise.iter_mut() {
        fill(b.as_mut_ptr(), 256);
    }
    fibmalloc::Allocator::release_spare();
    assert!(intact(p, len), "release_spare took a block still in use");
    for (i, b) in noise.iter().enumerate() {
        assert!(intact(b.as_ptr(), 256), "boxed buffer {i} was corrupted across release_spare");
    }
    drop(noise);
    raw_free(p);
}

/// The pure metadata queries have to stay total even when the pointer came from std rather than from a test
/// that hands in something deliberately wild: a `Vec`'s buffer is ours, and asking about it must not disturb
/// it or report a nonsense extent.
#[test]
fn queries_on_std_owned_memory_are_consistent() {
    let mut buf: Vec<u8> = (0..1000u32).map(|i| i as u8).collect();
    let p = buf.as_mut_ptr();
    let claimed = fibmalloc::Allocator::usable_size(p);
    assert!(
        claimed >= buf.len(),
        "usable size {claimed} is short of the capacity {}",
        buf.capacity()
    );
    assert!(fibmalloc::Allocator::owns(p));
    // The grant start is at or below the payload and on the allocator's own grid. `GRANT_ALIGN` is a private
    // constant of the crate, so the grid is written here as the number the facade documents rather than
    // imported; the sibling check inside `lib.rs` is what ties that number to the implementation.
    let base = fibmalloc::pointer_to_grant(p as *const u8);
    assert!(!base.is_null(), "a std Vec buffer is not one of ours");
    assert!((base as usize) <= (p as usize));
    assert_eq!(base as usize % 32, 0, "grant start is off the 32-byte grid");
    // Growing the Vec reallocates through `GlobalAlloc::realloc`; the old bytes must come along.
    buf.resize(9000, 0);
    for (i, b) in buf.iter().take(1000).enumerate() {
        assert_eq!(*b, i as u8, "realloc dropped byte {i} of a growing Vec");
    }
    assert!(
        fibmalloc::Allocator::usable_size(buf.as_ptr()) >= 9000,
        "growth did not resize the grant"
    );
}

/// The premise every test above rests on: the global allocator really is ours. If the attribute were dropped
/// or overridden, the other four would still pass, silently against glibc.
///
/// The oracle is pointer identity, checked on every block, because a byte counter cannot carry this claim. The
/// earlier version of this test asserted `total_usage` must rise across 800 KiB of `Vec` allocations. That is
/// order-dependent and false when an earlier test in the same binary has already mapped enough: measured
/// 5550080 -> 5550080 with the whole binary running, while the identical test passed when run alone. `total_usage`
/// is `mapped_bytes`, and a grant served from pages the arena already holds cannot change it. Not an artefact of
/// coverage: the same failure was reproduced with `instrument-coverage` removed from `config.toml` and a fresh
/// target directory, so it is a bad oracle rather than a profiling side effect.
/// `owns` needs no such luck: it resolves an address through the arena's own window tables, which glibc memory
/// never does.
#[test]
fn the_global_allocator_is_actually_ours() {
    let held: Vec<Vec<u8>> = (0..200).map(|i| vec![i as u8; 4096]).collect();
    let ours = held.iter().filter(|b| fibmalloc::Allocator::owns(b.as_ptr())).count();
    assert_eq!(
        ours,
        held.len(),
        "only {ours} of {} std buffers are arena memory: the global allocator is not fibmalloc",
        held.len()
    );
    // And the arena reports them as live grants of at least the requested size, which a foreign pointer cannot do.
    let undersized =
        held.iter().filter(|b| fibmalloc::Allocator::usable_size(b.as_ptr()) < 4096).count();
    assert_eq!(undersized, 0, "{undersized} buffers report less than the 4096 asked for");
    // Payload survived the round trip through std, so these are real blocks and not table aliases.
    assert_eq!(held[137][10], 137, "byte content came back wrong through the arena");
    drop(held);
}

/// The trait's `realloc` refuses an impossible `new_size` and must leave the caller's block alone.
///
/// `GlobalAlloc::realloc` takes a size, not a layout, and a size near `usize::MAX` cannot form a valid layout
/// because `size + align - 1` overflows. The impl returns null for that case rather than truncating the request.
/// What makes this worth a test is the second half of the promise: a failed growth is not a free. std's `Vec`
/// propagation path treats a null from `realloc` as "the original is still live, caller owns it", so an
/// implementation that released the block on the way out turns a failed `try_reserve` into a use-after-free
/// rather than an error.
#[test]
fn a_refused_growing_realloc_leaves_the_block_owned_by_the_caller() {
    const LEN: usize = 3072;
    let p = raw_alloc(LEN);
    fill(p, LEN);
    let before = fibmalloc::Allocator::usable_size(p);
    let live = fibmalloc::Allocator::owns(p);

    let refused = unsafe { GlobalAlloc::realloc(&ALLOC, p, layout(LEN), usize::MAX) };
    assert!(refused.is_null(), "the arena invented a block for an impossible size");
    assert!(fibmalloc::Allocator::owns(p), "a refused growth released the original block");
    assert!(intact(p, LEN), "a refused growth damaged the bytes still in use");
    assert_eq!(
        fibmalloc::Allocator::usable_size(p),
        before,
        "a refused growth changed the extent behind a live pointer"
    );
    assert!(live);
    raw_free(p);
}

/// `alloc_zeroed` reached through the trait, not only through the inherent method the unit test calls. The
/// wiring is a one-line delegation, and the delegating target is what the whole `vec![0u8; n]` path relies on.
/// Calls are qualified because `Allocator` also has an inherent `alloc_zeroed`; unqualified method syntax here
/// would silently pick whichever one the compiler prefers.
#[test]
fn the_trait_alloc_zeroed_delivers_zeros() {
    const LEN: usize = 9000;
    let p = unsafe { GlobalAlloc::alloc_zeroed(&ALLOC, layout(LEN)) };
    assert!(!p.is_null(), "alloc_zeroed refused {LEN} bytes");
    let nonzero =
        unsafe { core::slice::from_raw_parts(p, LEN) }.iter().filter(|&&b| b != 0).count();
    assert_eq!(nonzero, 0, "{nonzero} of {LEN} bytes from alloc_zeroed are not zero");
    raw_free(p);
}

/// The growth path std actually uses. `Vec::reserve` reaches `GlobalAlloc::realloc` with a new *size*, and the
/// alignment of the old layout carries over, because the impl rebuilds a `Layout` from `old.align()`. Growing
/// 64 bytes to 100 KiB crosses the bin boundary, so it may be served in place or by a move; either is a legal
/// outcome, so the test asserts the payload and the usable extent and stays silent about which route was taken.
#[test]
fn growing_through_the_trait_carries_the_payload_and_the_new_extent() {
    const NEW: usize = 100_000;
    let small = raw_alloc(64);
    for (i, b) in unsafe { core::slice::from_raw_parts_mut(small, 64) }.iter_mut().enumerate() {
        *b = (i as u32 * 11 + 3) as u8;
    }
    let big = unsafe { GlobalAlloc::realloc(&ALLOC, small, layout(64), NEW) };
    assert!(!big.is_null(), "the arena refused to grow 64 bytes to {NEW}");
    let got = unsafe { core::slice::from_raw_parts(big, 64) };
    for (i, &b) in got.iter().enumerate() {
        assert_eq!(b, (i as u32 * 11 + 3) as u8, "byte {i} did not survive a grow to {NEW}");
    }
    let room = fibmalloc::Allocator::usable_size(big);
    assert!(
        room >= NEW,
        "the grown block reports {room} usable bytes for a {NEW} byte request, so writing the tail is out of bounds"
    );
    unsafe { core::ptr::write_bytes(big.add(64), 1, NEW - 64) };
    assert_eq!(unsafe { *big.add(NEW - 1) }, 1, "the tail of the grown block was not writable");
    raw_free(big);
}
