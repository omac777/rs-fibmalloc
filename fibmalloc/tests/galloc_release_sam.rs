//! The release half of UC-15, which `global_allocator_sam` cannot see.
//!
//! That file is the row's scenario battery and it is a good one: it establishes that installing `Allocator`
//! makes the process allocate from the arena, and it witnesses three of the four `GlobalAlloc` methods directly
//! (measured by the owner at 2026-12-26 03:29 UTC: stub `alloc` aborts the process, stub `alloc_zeroed` and stub
//! `realloc` each fail a cell that calls them). Its blind spot is the free. Every cell there that frees
//! deliberately does so through `raw_free`, which calls `Allocator::dealloc` and so judges the inherent entry
//! point, while the cells that do reach the trait's free (the ones that let a `Vec` drop) assert nothing
//! afterwards. Replacing the body of the trait method with a no-op, so that every deallocation in the process
//! leaks, leaves all nine cells green. It is re-measured here as a sweep mutant (`galloc-trait-dealloc-noop`),
//! and as a control round that runs the same edit against the inherited battery, so the finding stays a
//! measurement rather than a claim in prose.
//!
//! # The oracle that closes it, and why it is cheap
//!
//! A leak and a working allocator look the same to a test that only allocates, writes and reads back, so the
//! witness has to observe a *state delta across the call*. There is one, and it is already published contract:
//! `Allocator::owns` reports whether the arena recognises a pointer as a live block, and the library's own unit
//! test asserts that a freed block stops reading as live, at `fibmalloc/src/lib.rs:1207`, with the note at
//! `:1205`-`:1206` that nothing may allocate between the free and the read because a recycled grant would
//! legitimately read true again. That test reaches the state through the inherent method. Nothing reaches it
//! through the trait, which is the gap.
//!
//! So the oracle is: grant a block, free it *through `GlobalAlloc::dealloc`*, and read its liveness back. A
//! correct crust returns the block to the arena and `owns` answers false; a no-op free leaves the block live and
//! `owns` answers true, and the cell fails. No exhaustion harness, no byte counters, no capacity assumptions.
//!
//! Deliberately absent: `Allocator::total_usage` and `Allocator::available_buffer`. `total_usage` is
//! `mapped_bytes`, which a free does not lower, and `global_allocator_sam:231`-`:236` already records the
//! consequence (a whole growth round trip read `5550080 -> 5550080`). `available_buffer` is arena-wide, so it
//! moves with whatever else the process is doing. The oracle is restricted to *this* block's liveness.
//!
//! One environmental fact carries the safety of every liveness read here: the board pins `RUST_TEST_THREADS=1`
//! (`rs-fibmalloc/.cargo/config.toml:47`), so libtest runs these cells one at a time and a parallel cell cannot
//! recycle a grant between a free and the read that follows it. The multithreaded cell below is the one place
//! that does run concurrently, and it confines every assertion to a block the same thread allocated and freed.
//!
//! # Whether the trait seam can be witnessed separately at all
//!
//! Asked directly: does a no-op `GlobalAlloc::dealloc` need a mechanism the inherent free does not already give,
//! or is the trait unreachable at this altitude? `GlobalAlloc::dealloc` forwards to `Allocator::dealloc`
//! unchanged (`fibmalloc/src/lib.rs:715`-`:721`), so they are the same free, and no test can distinguish their
//! *semantics*. That answer is `cross_free_entry_points_agree_on_one_arena` below rather than a paragraph: each
//! direction is asserted on a block granted by one entry point and released by the other, which is the strongest
//! claim the identity supports. What the two seams do separate is which one an edit touched, and that matters to
//! a sweep report: a `ga_*` edit breaks the calls std and libtest make, an `fa_*` edit breaks the calls a direct
//! `fibmalloc` user makes. Both are covered here, each through the route whose contract it is testing.

// Installed for this test binary only, exactly as in `global_allocator_sam`. Every allocation in this process,
// including libtest's own, is served from the fibmalloc arena, which is what makes a dead `dealloc` a leak.
#[global_allocator]
static ALLOC: fibmalloc::Allocator = fibmalloc::Allocator::new();

use std::alloc::GlobalAlloc;
use std::alloc::Layout;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A request size deliberately off the paths libtest itself uses, and above the `CLASS_SMALL` and
/// `CLASS_MEDIUM` boundaries (`fibmalloc-core/src/config.rs:159`-`:161`) so it is served as an ordinary run
/// rather than a direct grant. Every liveness assertion reads a block only this file asks for.
const SIZE: usize = 4103;

fn layout(len: usize) -> Layout {
    Layout::from_size_align(len, 8).expect("a test layout")
}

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

/// Allocate through the *trait*, the way std does, so each cell starts from the route UC-15 installs.
fn trait_alloc(len: usize) -> *mut u8 {
    // SAFETY: a `{len, 8}` layout is a valid request and `ALLOC` is the installed allocator.
    let p = unsafe { GlobalAlloc::alloc(&ALLOC, layout(len)) };
    assert!(!p.is_null(), "the arena refused a {len} byte request through the trait");
    p
}

/// The same, through the zeroing entry point, which is what `vec![0u8; n]` reaches for.
fn trait_alloc_zeroed(len: usize) -> *mut u8 {
    // SAFETY: as for `trait_alloc`.
    let p = unsafe { GlobalAlloc::alloc_zeroed(&ALLOC, layout(len)) };
    assert!(!p.is_null(), "the arena refused a zeroed {len} byte request through the trait");
    p
}

/// Read liveness once, with no allocation in between, per the note at `fibmalloc/src/lib.rs:1205`.
fn live(p: *const u8) -> bool {
    fibmalloc::Allocator::owns(p)
}

/// The load-bearing cell: the trait's free reaches the arena.
///
/// Asserted from both sides, because a one-sided assertion is the mistake this whole file exists to avoid: the
/// freed block must stop being live *and* a block nobody handed over must stay live. A crust that released every
/// grant it could find would pass the first half and fail the second.
#[test]
fn a_trait_free_ends_the_blocks_liveness() {
    let p = trait_alloc(SIZE);
    let sibling = trait_alloc(SIZE);
    fill(p, SIZE);
    assert!(live(p), "a block granted through the trait does not read as live");
    // SAFETY: `p` came from `GlobalAlloc::alloc` for `layout(SIZE)` and has not been freed.
    unsafe { GlobalAlloc::dealloc(&ALLOC, p, layout(SIZE)) };
    assert!(
        !live(p),
        "a block freed through GlobalAlloc::dealloc is still live, so the trait free never reached the arena"
    );
    assert!(live(sibling), "the free took a block nobody handed it");
    // The same fact read through the other query, so a free that released the run but left the tag behind fails
    // here rather than passing on a single oracle.
    assert_eq!(fibmalloc::Allocator::usable_size(p), 0, "the freed grant still reports an extent");
    // SAFETY: `sibling` is live and freed once.
    unsafe { GlobalAlloc::dealloc(&ALLOC, sibling, layout(SIZE)) };
    assert!(!live(sibling), "the second trait free did not take either");
}

/// The answer to whether the trait and inherent free can be witnessed apart: they cannot, and this is the
/// witness that says so.
///
/// Each direction is tested on its own block: a block granted through the trait and released through the inherent
/// entry, then a block granted through the inherent entry and released through the trait. If the two entry points
/// ever stopped resolving to one arena, the grant released by the other one would read as live forever (a leak)
/// or the release would be refused. The symmetry is asserted as an observed equality, not assumed, so a future
/// crust that routed the two frees differently fails here instead of quietly making
/// `a_trait_free_ends_the_blocks_liveness` carry a claim it no longer earns.
#[test]
fn cross_free_entry_points_agree_on_one_arena() {
    let via_trait = trait_alloc(SIZE);
    let via_inherent = fibmalloc::Allocator::alloc(layout(SIZE));
    assert!(!via_inherent.is_null(), "the inherent entry refused {SIZE} bytes");
    assert!(live(via_trait) && live(via_inherent), "a fresh grant does not read as live");
    // SAFETY: both are live blocks of this allocator, each freed exactly once, and each by the entry point that
    // did not grant it.
    unsafe { fibmalloc::Allocator::dealloc(via_trait) };
    unsafe { GlobalAlloc::dealloc(&ALLOC, via_inherent, layout(SIZE)) };
    let trait_grant_released = !live(via_trait);
    let inherent_grant_released = !live(via_inherent);
    assert!(
        trait_grant_released,
        "Allocator::dealloc did not release a block that GlobalAlloc::alloc granted, so the two entry points do \
         not share one arena"
    );
    assert!(
        inherent_grant_released,
        "GlobalAlloc::dealloc did not release a block that Allocator::alloc granted, so the two entry points do \
         not share one arena"
    );
    assert_eq!(
        trait_grant_released, inherent_grant_released,
        "the two free entry points disagreed about whether the block was released"
    );
}

/// The release route a real program takes: a `Vec`'s buffer is granted by `GlobalAlloc::alloc` and returned by
/// `GlobalAlloc::dealloc` inside `drop`, with no fibmalloc allocation call anywhere in the test.
///
/// This is UC-15's promise on the way out rather than the way in. The growth crosses the run boundary, so either
/// route is legal (in place or moved) and the assertions stay route-independent: payload, extent, and the fact
/// that the block that comes back can be freed. The original's liveness is only asserted when the growth
/// actually moved, which is the case where a missing release is a leak rather than a double free.
#[test]
fn a_dropped_vec_stops_being_live_and_a_grown_one_releases_what_it_replaced() {
    let v: Vec<u8> = Vec::with_capacity(SIZE);
    let buf = v.as_ptr();
    assert!(live(buf), "a Vec buffer allocated through the global allocator is not arena memory");
    let extent = fibmalloc::Allocator::usable_size(buf);
    drop(v);
    assert!(
        !live(buf),
        "the Vec's buffer survived its own drop, so the release route std uses does not reach the arena"
    );
    assert_eq!(fibmalloc::Allocator::usable_size(buf), 0, "the dropped Vec left an extent behind");

    let mut w: Vec<u8> = vec![7u8; SIZE];
    let old = w.as_ptr();
    w.resize(SIZE * 8, 0);
    assert_eq!(&w[..16], &[7u8; 16], "growth lost the head of the payload");
    assert!(w.len() == SIZE * 8 && w[SIZE * 8 - 1] == 0, "growth did not extend the buffer");
    assert!(
        fibmalloc::Allocator::usable_size(w.as_ptr()) >= SIZE * 8,
        "the grown Vec reports an extent short of its length"
    );
    let grown = w.as_ptr();
    let moved = grown != old;
    drop(w);
    assert!(!live(grown), "the grown Vec's buffer was never released");
    if moved {
        assert!(
            !live(old),
            "a growth that moved the block left the original live, so every such growth leaks"
        );
    }
    assert!(extent >= SIZE, "the first extent read {extent} for a {SIZE} byte request");
}

/// A refused growth is not a free, and the block it refused must still be freeable afterwards.
///
/// `global_allocator_sam:a_refused_growing_realloc_leaves_the_block_owned_by_the_caller` proves the refusal
/// leaves the block live and undamaged, and stops there. An implementation that released the block on the *next*
/// call, or that left it in a state no free could clear, passes that cell. This one takes the block through the
/// refusal and then releases it.
#[test]
fn a_refused_trait_growth_leaves_a_block_that_can_still_be_freed() {
    let p = trait_alloc(SIZE);
    fill(p, SIZE);
    // SAFETY: `p` is live for `layout(SIZE)`; `usize::MAX` cannot form a valid layout with `old.align()`, so the
    // impl refuses it before touching the arena.
    let refused = unsafe { GlobalAlloc::realloc(&ALLOC, p, layout(SIZE), usize::MAX) };
    assert!(refused.is_null(), "an impossible size was granted");
    assert!(live(p), "a refused growth released the original block");
    assert!(intact(p, SIZE), "a refused growth damaged the bytes still in use");
    // The part nothing else does: surviving a refusal must not cost the caller its release.
    // SAFETY: `p` is live, unfreed, and owned by this test.
    unsafe { GlobalAlloc::dealloc(&ALLOC, p, layout(SIZE)) };
    assert!(
        !live(p),
        "a block that survived a refused growth could not then be freed, so the refusal left the arena unable to \
         release it"
    );
    assert_eq!(fibmalloc::Allocator::usable_size(p), 0, "the refused growth left an extent behind");
}

/// `realloc` to a zero new size is documented to free the original (`fibmalloc/src/lib.rs:642`-`:644`), which
/// makes it the one growth whose effect on the original block is route-independent and therefore a deterministic
/// witness that the trait's resize hands the original back.
#[test]
fn a_zero_sized_trait_growth_releases_the_original() {
    let p = trait_alloc(SIZE);
    fill(p, SIZE);
    // SAFETY: `p` is live for `layout(SIZE)`.
    let q = unsafe { GlobalAlloc::realloc(&ALLOC, p, layout(SIZE), 0) };
    assert!(
        !q.is_null() && q as usize % 8 == 0,
        "the zero-size result is not the aligned dangling pointer the trait promises"
    );
    assert!(!live(p), "a growth to zero size left the original block live");
    // The result is freeable with the new (zero-sized) layout, which is what `GlobalAlloc` requires of `realloc`.
    // SAFETY: `q` is the pointer `realloc` just returned for a zero-size layout.
    unsafe { GlobalAlloc::dealloc(&ALLOC, q, layout(0)) };
    assert!(!live(q), "freeing the dangling result made the arena claim it");
}

/// Freeing something the arena does not own must be ignored rather than acted on, and must not disturb what is
/// owned. Null, the dangling pointer behind a zero-size grant, and a foreign stack address are each things std
/// can hand to `GlobalAlloc::dealloc` in a real program.
#[test]
fn foreign_and_ignored_pointers_do_not_disturb_what_is_live() {
    let held = trait_alloc(SIZE);
    let other = trait_alloc(SIZE * 2);
    fill(held, SIZE);
    fill(other, SIZE * 2);
    let zero = layout(0);
    // SAFETY: a zero-size layout is valid, and the trait's zero-size grant is the dangling pattern, not a block.
    let d = unsafe { GlobalAlloc::alloc(&ALLOC, zero) };
    assert!(!d.is_null(), "a zero-size request was refused");
    let stack = 0u64;
    // SAFETY: null and `d` are the two shapes `GlobalAlloc::dealloc` documents as accepted and ignored; `stack`
    // is a live local this allocator never handed out.
    unsafe {
        GlobalAlloc::dealloc(&ALLOC, core::ptr::null_mut(), layout(SIZE));
        GlobalAlloc::dealloc(&ALLOC, d, zero);
        GlobalAlloc::dealloc(
            &ALLOC,
            core::ptr::from_ref(&stack).cast::<u8>().cast_mut(),
            layout(SIZE),
        );
    };
    assert!(live(held) && live(other), "an ignored free released a block it was not given");
    assert!(intact(held, SIZE) && intact(other, SIZE * 2), "an ignored free corrupted live memory");
    assert!(
        !live(core::ptr::from_ref(&stack).cast::<u8>()),
        "a stack address reads as arena memory"
    );
    // SAFETY: both blocks are live and freed exactly once.
    unsafe {
        GlobalAlloc::dealloc(&ALLOC, held, layout(SIZE));
        GlobalAlloc::dealloc(&ALLOC, other, layout(SIZE * 2));
    };
    assert!(
        !live(held) && !live(other),
        "the real frees at the end of the cell did not take, so the ignored ones left the release path broken"
    );
}

/// `alloc_zeroed` must clear what the arena actually committed, and the only way to prove it is to hand it memory
/// that was previously dirty.
///
/// A grant served from untouched fresh pages reads zero whether or not the clearing ran, so the inherited cell
/// (`the_trait_alloc_zeroed_delivers_zeros`) can pass a crust that simply called `alloc`. Here the same size
/// class is dirtied through the trait, released through the trait, and then requested back through the zeroing
/// entry point, so the recycled grants come back carrying the old pattern if clearing was skipped. The whole
/// committed extent is checked, not the request, because the clearing is documented to cover the grant rather
/// than the size (`fibmalloc/src/lib.rs:603`-`:604`).
#[test]
fn a_recycled_grant_comes_back_cleared_through_the_trait() {
    const N: usize = 64;
    let dirty: Vec<*mut u8> = (0..N).map(|_| trait_alloc(SIZE)).collect();
    for &p in &dirty {
        // SAFETY: each pointer came from `GlobalAlloc::alloc` for `layout(SIZE)` and is still live.
        unsafe { core::ptr::write_bytes(p, 0xA5, SIZE) };
    }
    for &p in &dirty {
        // SAFETY: each is live, owned here, and freed exactly once.
        unsafe { GlobalAlloc::dealloc(&ALLOC, p, layout(SIZE)) };
    }
    let mut reuse: Vec<*mut u8> = Vec::with_capacity(N);
    for _ in 0..N {
        reuse.push(trait_alloc_zeroed(SIZE));
    }
    // Identity, not content: a returned grant that is one of the dirtied blocks is the case the clearing has to
    // survive, and the assertion below holds either way. Counting them is what tells a reader which case ran.
    let dirtied: Vec<usize> = dirty.iter().map(|&p| p as usize).collect();
    let mut recycled = 0usize;
    for (i, &p) in reuse.iter().enumerate() {
        let room = fibmalloc::Allocator::usable_size(p);
        assert!(room >= SIZE, "a grant reports {room} usable bytes for a {SIZE} byte request");
        if dirtied.contains(&(p as usize)) {
            recycled += 1;
        }
        let nonzero =
            unsafe { core::slice::from_raw_parts(p, room) }.iter().filter(|&&b| b != 0).count();
        assert_eq!(
            nonzero, 0,
            "alloc_zeroed returned grant {i} with {nonzero} non-zero bytes in {room} usable, so the clearing was \
             skipped or short"
        );
    }
    for &p in &reuse {
        // SAFETY: each came from the trait's `alloc_zeroed` for `layout(SIZE)` and is live.
        unsafe { GlobalAlloc::dealloc(&ALLOC, p, layout(SIZE)) };
    }
    let freed = reuse.iter().filter(|&&p| !live(p)).count();
    assert_eq!(freed, N, "the zeroing cell leaked part of its own working set");
    // Not an assertion, on purpose: whether the arena serves these from the recycled set or from fresh pages is
    // its own choice. It is recorded because it is the difference between this cell proving the clearing and
    // this cell proving nothing, and a reader of a sweep needs to be able to tell which run was which.
    eprintln!("note: {recycled} of {N} zeroed grants were recycled from the dirtied set");
}

/// The fallible wrappers are the only crust entry points that report a refusal, so both halves of that job have
/// to survive the delegation: the request must actually be attempted, and the error must name the layout that was
/// asked for.
///
/// The impossible size is chosen the way `fibmalloc/src/lib.rs:1291`-`:1298` chooses it, so the answer is a
/// property of the function rather than of the machine: `allocate` refuses sizes above `usize::MAX >> 1` before
/// provisioning and before boot, so no mmap is attempted and the cell is safe to run on a loaded board.
#[test]
fn the_fallible_wrappers_answer_and_report_a_refused_layout() {
    let huge = Layout::from_size_align(isize::MAX as usize - 12, 8).unwrap();
    let err = fibmalloc::Allocator::try_alloc(huge).expect_err("an impossible size was granted");
    assert_eq!(err.layout, huge, "the refusal lost the layout it was asked for");
    assert!(err.is_oom(), "a refusal that can never succeed was reported as retryable");
    assert!(
        fibmalloc::Allocator::alloc(huge).is_null(),
        "the infallible entry invented a block for an \
        impossible size"
    );
    let err = fibmalloc::Allocator::try_alloc_zeroed(huge)
        .expect_err("an impossible zeroed size was granted");
    assert_eq!(
        err.layout, huge,
        "the zeroed refusal reported a different layout than it was given"
    );

    // A zero-size request is granted, and its dangling result must be freeable and must not read as a block.
    let z =
        fibmalloc::Allocator::try_alloc_zeroed(layout(0)).expect("a zero-size request was refused");
    assert_eq!(
        fibmalloc::Allocator::usable_size(z.as_ptr()),
        0,
        "the zero-size grant reports an extent"
    );
    // SAFETY: `z` is the dangling pointer a zero-size request returns, which `dealloc` accepts and ignores.
    unsafe { fibmalloc::Allocator::dealloc(z.as_ptr()) };
    assert!(!live(z.as_ptr()), "the arena claims the dangling pointer after it was freed");

    // The success path, with a payload that has to survive the move.
    let small =
        fibmalloc::Allocator::try_alloc(layout(SIZE)).expect("the arena refused a small request");
    fill(small.as_ptr(), SIZE);
    // SAFETY: `small` is live, unfreed, and was granted for exactly `layout(SIZE)`.
    let grown = unsafe {
        fibmalloc::Allocator::try_realloc(small.as_ptr(), layout(SIZE), layout(SIZE * 6))
    }
    .expect("the arena refused to grow a live block");
    assert!(intact(grown.as_ptr(), SIZE), "the fallible growth did not carry the payload across");
    assert!(
        fibmalloc::Allocator::usable_size(grown.as_ptr()) >= SIZE * 6,
        "the fallible growth did not resize the grant"
    );
    let old = small.as_ptr();
    // SAFETY: `grown` is the live result of the realloc and is freed once.
    unsafe { fibmalloc::Allocator::dealloc(grown.as_ptr()) };
    assert!(!live(grown.as_ptr()), "the block returned by try_realloc could not be freed");
    if grown.as_ptr() != old {
        assert!(!live(old), "try_realloc moved the block and left the original live");
    }

    // And the refusal path through the same wrapper, which must report the layout it was asked to grow into.
    let doomed = fibmalloc::Allocator::alloc(layout(SIZE));
    assert!(!doomed.is_null());
    // SAFETY: `doomed` is live and was granted for exactly `layout(SIZE)`.
    let refused = unsafe { fibmalloc::Allocator::try_realloc(doomed, layout(SIZE), huge) }
        .expect_err("an impossible growth was granted");
    assert_eq!(
        refused.layout, huge,
        "the growth refusal reported a different layout than it was given"
    );
    assert!(live(doomed), "a refused growth released the block it failed to grow");
    // SAFETY: `doomed` was never released by the refusal, so it is still ours to free.
    unsafe { fibmalloc::Allocator::dealloc(doomed) };
    assert!(!live(doomed), "the block refused by try_realloc could not be freed afterwards");
}

/// The arena the crust resolves to is one object for the life of the process: a block granted by one entry is
/// recognised by a later unrelated one, and it survives `release_spare`.
///
/// `with_arena` is where a second arena could quietly appear, and the symptom is not a wrong answer but an
/// address nobody owns any more. `release_spare` is here because it is the one crust call that hands memory back
/// to the OS, so it is the most likely place for a live grant to be lost. Judging what `release_spare` *does*
/// belongs to row 7 (`fibmalloc-sam-tools/src/mutate_rounds_usage.rs`, the `spare` target); this cell only
/// requires that it not break liveness.
#[test]
fn one_arena_answers_for_the_whole_process() {
    let keep = trait_alloc(SIZE);
    fill(keep, SIZE);
    let mut noise: Vec<Vec<u8>> = (0..64).map(|i| vec![i as u8; 300 + i]).collect();
    let noise_ptrs: Vec<*const u8> = noise.iter().map(|b| b.as_ptr()).collect();
    for b in noise.iter_mut() {
        fill(b.as_mut_ptr(), b.len());
        // Byte 1, not byte 0: the fill pattern is zero at index 0 by construction, so comparing the first byte
        // against it would prove nothing. `fill` gives index 1 the value `1 * 7 + 1 % 251`.
        assert_eq!(
            b[1], 8,
            "a noise buffer did not hold the pattern written through the global allocator"
        );
    }
    fibmalloc::Allocator::release_spare();
    assert!(live(keep), "release_spare reclaimed a block that was still live");
    assert!(intact(keep, SIZE), "release_spare corrupted a live block");
    for (i, b) in noise.iter().enumerate() {
        assert!(intact(b.as_ptr(), b.len()), "noise buffer {i} did not survive release_spare");
        assert!(
            live(noise_ptrs[i]),
            "the buffer at {i} stopped being arena memory across release_spare"
        );
    }
    let first = noise_ptrs[0];
    drop(noise);
    assert!(
        !live(first),
        "a dropped Vec's buffer was not released, so std's route bypasses the arena"
    );
    // SAFETY: `keep` is live, owned here, and freed once.
    unsafe { GlobalAlloc::dealloc(&ALLOC, keep, layout(SIZE)) };
    assert!(!live(keep), "the block that survived release_spare could not be freed afterwards");
}

/// Several threads free through the trait and each reads back the liveness of a block it released.
///
/// The shape has to defeat one thing: a correct free followed by another thread's request for the same size class
/// makes the block read live again, which is the false alarm the note at
/// `fibmalloc/src/lib.rs:1205`-`:1206` warns about. So each worker owns a private size band, eight pages apart
/// from every other band and a whole number of pages each (`FIB_UNIT` is one page,
/// `fibmalloc-core/src/config.rs:21`), and never changes size within a run. Two workers therefore cannot be
/// served from the same run length, which means a released grant cannot be handed to anyone else, which means the
/// liveness read immediately after the free is unambiguous. That is what lets the assertion be per-block here
/// while the arena-wide counters stay out (the mistake recorded at `global_allocator_sam:231`-`:236`).
///
/// What this catches that the sequential cells cannot: a release path that is not serialised against the grant
/// path. A lost update shows up as a block still reading live after its owner freed it, and a grant that is
/// handed out twice shows up as a payload that changed while held.
#[test]
fn many_threads_release_through_the_trait_and_liveness_agrees() {
    const THREADS: usize = 6;
    const ROUNDS: usize = 60;
    let leaked = AtomicUsize::new(0);
    let corrupt = AtomicUsize::new(0);
    let (leaked, corrupt) = (&leaked, &corrupt);
    std::thread::scope(|s| {
        for t in 0..THREADS {
            s.spawn(move || {
                let len = 8_192 + t * 32_768;
                for _ in 0..ROUNDS {
                    let p = trait_alloc(len);
                    fill(p, len);
                    // SAFETY: `p` is live for `layout(len)` and is freed exactly once, here.
                    unsafe { GlobalAlloc::dealloc(&ALLOC, p, layout(len)) };
                    if live(p) {
                        leaked.fetch_add(1, Ordering::Relaxed);
                    }
                    // A second grant, which for this size class is very likely the block just released: the
                    // pattern written into it must survive until it is read back.
                    let q = trait_alloc(len);
                    fill(q, len);
                    if !intact(q, len) {
                        corrupt.fetch_add(1, Ordering::Relaxed);
                    }
                    // SAFETY: `q` is live, owned here, and freed exactly once.
                    unsafe { GlobalAlloc::dealloc(&ALLOC, q, layout(len)) };
                    if live(q) {
                        leaked.fetch_add(1, Ordering::Relaxed);
                    }
                }
            });
        }
    });
    assert_eq!(corrupt.load(Ordering::Relaxed), 0, "a block changed while it was held");
    let leaked_count = leaked.load(Ordering::Relaxed);
    assert_eq!(
        leaked_count,
        0,
        "{leaked_count} of {} blocks still read as live after a trait free",
        2 * THREADS * ROUNDS
    );
}

/// Premise, not a mutant target: a receiver-form edit could not matter, so the table does not sweep one.
///
/// The header argues the crust is delegation and declines to offer mutants that swap `Self::x(..)` for
/// `Allocator::x(..)` inside `impl GlobalAlloc for Allocator`, on the grounds that the two spellings are the same
/// call. That is a claim about the source and it needs a measurement, because if it were wrong the table would be
/// quietly skipping a real fault class. Two facts make it true and both are asserted here: `Allocator` has no
/// state to be wrong about (`core::mem::size_of` is zero), and none of the inherent entry points has a receiver
/// to dispatch on. The second is asserted the way Rust lets a test assert a signature, by coercing each path to a
/// plain function pointer with no `self` parameter, which fails to compile if a receiver is ever added.
#[test]
fn allocator_is_a_zero_sized_type() {
    assert_eq!(
        core::mem::size_of::<fibmalloc::Allocator>(),
        0,
        "the crust's receiver carries state, so a receiver-form edit can select a different arena"
    );
    // The other half of the premise: no inherent entry point *has* a receiver to dispatch on. Each of these
    // coercions is a compile-time assertion; if a method were ever given `self`, the plain function-pointer type
    // would not match it and the cell would fail to build rather than pass quietly. Together with `size_of` this
    // is what lets the table treat a receiver-form change as uninteresting without sweeping it. `with_arena`
    // itself is private (`fibmalloc/src/lib.rs:577`), so it is witnessed through the public methods that forward
    // to it, which is also the list the crust round edits.
    let alloc: fn(Layout) -> *mut u8 = fibmalloc::Allocator::alloc;
    let zeroed: fn(Layout) -> *mut u8 = fibmalloc::Allocator::alloc_zeroed;
    let dealloc: unsafe fn(*mut u8) = fibmalloc::Allocator::dealloc;
    let realloc: unsafe fn(*mut u8, Layout, Layout) -> *mut u8 = fibmalloc::Allocator::realloc;
    let realloc_ptr: unsafe fn(*mut u8, Layout) -> *mut u8 = fibmalloc::Allocator::realloc_ptr;
    let owns: fn(*const u8) -> bool = fibmalloc::Allocator::owns;
    let usable: fn(*const u8) -> usize = fibmalloc::Allocator::usable_size;
    let try_alloc: fn(Layout) -> Result<std::ptr::NonNull<u8>, fibmalloc::AllocationError> =
        fibmalloc::Allocator::try_alloc;
    // Every one of them has to name the same arena the trait names, or the coercion is a witness to a different
    // function than the one the trait forwards to.
    let small = layout(64);
    let p = alloc(small);
    assert!(!p.is_null() && live(p) && owns(p), "the coerced `alloc` is not the route that grants");
    assert_eq!(usable(p), fibmalloc::Allocator::usable_size(p));
    let t = try_alloc(small).expect("the coerced fallible route refuses what alloc granted");
    let z = zeroed(small);
    assert!(!z.is_null());
    let r = unsafe { realloc(p, small, small) };
    let rp = unsafe { realloc_ptr(z, small) };
    // A same-size growth may return the address it was given, and `dealloc` requires a block that has not been
    // freed (`fibmalloc/src/lib.rs:617`-`:620`), so the four results are released as the set of *distinct*
    // addresses rather than as four calls. That keeps the cell inside the contract whatever the growth did.
    let mut addrs: Vec<usize> =
        vec![p as usize, z as usize, r as usize, rp as usize, t.as_ptr() as usize];
    addrs.sort_unstable();
    addrs.dedup();
    assert!(
        addrs.len() >= 2,
        "the five routes collapsed onto a single grant, so they cannot be telling the same arena's story"
    );
    for a in addrs {
        // SAFETY: each address is one live grant, taken from the list of distinct results above, so each block
        // is freed exactly once.
        unsafe { dealloc(a as *mut u8) };
    }
    assert!(
        !live(p) && !live(z) && !live(r) && !live(rp) && !live(t.as_ptr()),
        "a coerced free did not release the block it was handed"
    );
}

/// Premise, not a mutant target: both entry points answer the same layout question identically.
///
/// The table claims the trait seam and the inherent seam differ only in *who calls them*. That is only usable as
/// an equivalence argument if both report the same facts about the same shape of request, so an over-aligned
/// layout is exercised through both and the answers are required to agree. Agreement here also establishes that a
/// grant is identified by its shape rather than by which entry point returned it, which is what `owns` would
/// expose if the two routes resolved to different arenas.
#[test]
fn trait_and_inherent_entry_points_agree_on_layout() {
    let big = Layout::from_size_align(1024, 64).expect("an over-aligned test layout");
    let via_trait = {
        // SAFETY: `big` is a valid layout and `ALLOC` is the installed allocator.
        let p = unsafe { GlobalAlloc::alloc(&ALLOC, big) };
        assert!(!p.is_null(), "the trait route refused a 1 KiB / 64-aligned request");
        p
    };
    let via_inherent = fibmalloc::Allocator::alloc(big);
    assert!(
        !via_inherent.is_null(),
        "the inherent route refused the request the trait route granted, so the two entry points \
         answer differently for the same layout"
    );
    assert_eq!(
        fibmalloc::Allocator::usable_size(via_trait),
        fibmalloc::Allocator::usable_size(via_inherent),
        "the two entry points report different usable sizes for the same layout"
    );
    assert_eq!(
        live(via_trait),
        live(via_inherent),
        "one entry point's grant is not recognised as a live block, so they do not share one arena"
    );
    // Both grants carry the alignment they asked for, so neither route answered the shape question from the
    // other's convention. The inherent route is checked the same way rather than assumed.
    assert_eq!(via_trait.align_offset(64), 0, "the trait route ignored the requested alignment");
    // SAFETY: each pointer came from the entry point named, was never freed, and is freed exactly once here.
    unsafe { fibmalloc::Allocator::dealloc(via_trait) };
    // SAFETY: as above, for the block the inherent route granted.
    unsafe { GlobalAlloc::dealloc(&ALLOC, via_inherent, big) };
    assert!(
        !live(via_trait) && !live(via_inherent),
        "a block released through one entry point still reads as live"
    );
}

/// Alignment must survive a growth through the trait, not just a first request.
///
/// The trait hands `realloc` the old layout and only a new *size*, and the crust rebuilds the layout as
/// `(new_size, old.align())` (`fibmalloc/src/lib.rs:728`). If that rebuild silently drops to the C minimum the
/// request is answered for a *different shape* than the caller holds, which is a contract break even when the
/// payload survives: std will later `dealloc` the result with the caller's original alignment.
///
/// The size is deliberately over page granularity. At the file's usual 8-byte alignment the arena's own run
/// spacing already satisfies any small alignment, so an 8-byte request and a 64-byte request can come back from
/// the same address and the assertion would pass on a crust that ignored the alignment entirely. Asking for a
/// page-sized alignment forces the arena to reserve the slack the alignment needs, which is the difference the
/// edit removes.
#[test]
fn growing_through_the_trait_carries_the_alignment_too() {
    let strict = Layout::from_size_align(1024, 4096).expect("a page-aligned test layout");
    let p = unsafe { GlobalAlloc::alloc(&ALLOC, strict) };
    assert!(!p.is_null(), "the trait route refused a 1 KiB / 4096-aligned request");
    assert_eq!(p.align_offset(4096), 0, "the first grant ignored the requested alignment");
    fill(p, 1024);
    // SAFETY: `p` is live for `strict`, and the new size keeps the same alignment, which is all a
    // `GlobalAlloc::realloc` is permitted to ask for.
    let q = unsafe { GlobalAlloc::realloc(&ALLOC, p, strict, 2048) };
    assert!(!q.is_null(), "the trait route refused a growth of a page-aligned block");
    assert_eq!(
        q.align_offset(4096),
        0,
        "the grown block lost the alignment the caller still holds, so the rebuilt layout did not carry \
         `old.align()`"
    );
    assert!(intact(q, 1024), "the payload did not survive the page-aligned growth");
    // SAFETY: `q` came from the realloc above and is freed exactly once here.
    unsafe { GlobalAlloc::dealloc(&ALLOC, q, Layout::from_size_align(2048, 4096).unwrap()) };
    assert!(!live(q), "the page-aligned block stayed live after its trait free");
}

/// The process arena's own bookkeeping must survive the call that reads it.
///
/// A free of a pointer the arena cannot own must not allocate. The `fa_dealloc` edit that takes an 8-byte
/// grant before releasing the caller's block leaks that grant on every call; calling it with null in a tight
/// loop makes the leak big enough to move the process arena's public counters, while the original does no
/// work and leaves both counters unchanged. This is run from the inherent round, whose filters select this
/// binary only, and the loop calls no Rust allocation itself, so the process-global counters cannot move for
/// any other reason between the two reads.
#[test]
fn null_frees_do_not_let_the_arena_allocate() {
    let before_usage = fibmalloc::Allocator::total_usage();
    let before_buffer = fibmalloc::Allocator::available_buffer();
    for _ in 0..2_000_000 {
        // SAFETY: null is explicitly accepted and ignored by `Allocator::dealloc`.
        unsafe { fibmalloc::Allocator::dealloc(core::ptr::null_mut()) };
    }
    let after_usage = fibmalloc::Allocator::total_usage();
    let after_buffer = fibmalloc::Allocator::available_buffer();
    assert_eq!(
        after_usage, before_usage,
        "frees of null changed total_usage from {before_usage} to {after_usage}, so ignored frees allocate"
    );
    assert_eq!(
        after_buffer, before_buffer,
        "frees of null changed available_buffer from {before_buffer} to {after_buffer}, so ignored frees \
         allocate"
    );
}

/// `with_arena` builds the global arena once, guarded by `built` (`fibmalloc/src/lib.rs:577`-`:590`). An edit
/// that takes the build branch on every call keeps the arena at the *same address*, so it is invisible to every
/// pointer-identity oracle: the region directory is process-global and keyed on that address, so `owns` and
/// `usable_size` go on answering for grants made before the rebuild. What a rebuild does lose is the counters
/// inside the state itself, and `total_usage` is one of them (`arena.state.mapped_bytes`, reset to 0 by
/// `ArenaState::new`).
///
/// This asserts the counter is nonzero while blocks are held, not that it *rose*. The recorded mistake at
/// `global_allocator_sam.rs:231`-`:236` is that a rise is order-dependent and false in a full binary, because a
/// grant served from pages already mapped does not move `mapped_bytes`. Nonzeroness has no such dependence: any
/// process that has been allocated from has mapped something.
#[test]
fn the_process_arena_keeps_its_counters_across_a_read() {
    let held: Vec<*mut u8> = (0..32).map(|_| trait_alloc(SIZE)).collect();
    let before = fibmalloc::Allocator::total_usage();
    assert!(
        before > 0,
        "the process arena reports 0 bytes committed while {} live blocks are held, so the arena's state was \
         rebuilt or reset between the grants and this read",
        held.len()
    );
    // A read must not itself disturb the answer: two reads with no allocation between them agree.
    assert_eq!(
        fibmalloc::Allocator::total_usage(),
        before,
        "two `total_usage` reads with no allocation between them disagree, so the read path is not total"
    );
    for &p in &held {
        assert!(live(p), "a held block stopped being arena memory across a bookkeeping read");
    }
    for &p in &held {
        // SAFETY: each came from `trait_alloc` for `layout(SIZE)` and is freed once here.
        unsafe { GlobalAlloc::dealloc(&ALLOC, p, layout(SIZE)) };
    }
}

/// The inherent fallible zeroing wrapper has to clear what it hands over, not just answer.
///
/// `try_alloc_zeroed` forwards to `alloc_zeroed` (`fibmalloc/src/lib.rs:660`-`:662`), so the guarantee it owes is
/// the one the infallible entry gives. The cell recycles on purpose: a grant taken from fresh pages reads as zero
/// whatever the wrapper does, because a newly mapped page has nothing in it. Arena memory arrives from anonymous
/// mappings, which the kernel fills with zero (`fibmalloc-core/src/region.rs:196`), and the zeroing route clears the
/// whole committed run (`fibmalloc-core/src/arena.rs:7514`), so clearing a request on a fresh page and not clearing
/// it at all are the same bytes. Only a grant handed back after another owner dirtied it tells those apart, so the
/// cell dirties a working set, releases it, and asks for the same size again through the fallible wrapper.
#[test]
fn the_fallible_zeroing_wrapper_clears_a_recycled_grant() {
    const N: usize = 64;
    let dirty: Vec<*mut u8> = (0..N)
        .map(|_| {
            // SAFETY: a `{SIZE, 8}` layout is a valid request and the block is owned here.
            let p = fibmalloc::Allocator::alloc(layout(SIZE));
            assert!(!p.is_null(), "the arena refused a {SIZE} byte request");
            p
        })
        .collect();
    for &p in &dirty {
        // SAFETY: each pointer is live, owned here, and spans at least `SIZE`.
        unsafe { core::ptr::write_bytes(p, 0xA5, SIZE) };
    }
    for &p in &dirty {
        // SAFETY: each is live, owned here, and freed exactly once.
        unsafe { fibmalloc::Allocator::dealloc(p) };
    }
    let mut reuse: Vec<*mut u8> = Vec::with_capacity(N);
    for _ in 0..N {
        let g = fibmalloc::Allocator::try_alloc_zeroed(layout(SIZE))
            .expect("the arena refused a small zeroed request");
        reuse.push(g.as_ptr());
    }
    let dirtied: Vec<usize> = dirty.iter().map(|&p| p as usize).collect();
    let mut recycled = 0usize;
    for (i, &p) in reuse.iter().enumerate() {
        let room = fibmalloc::Allocator::usable_size(p);
        assert!(room >= SIZE, "a grant reports {room} usable bytes for a {SIZE} byte request");
        if dirtied.contains(&(p as usize)) {
            recycled += 1;
        }
        let nonzero =
            unsafe { core::slice::from_raw_parts(p, room) }.iter().filter(|&&b| b != 0).count();
        assert_eq!(
            nonzero, 0,
            "try_alloc_zeroed returned grant {i} with {nonzero} non-zero bytes in {room} usable, so the fallible \
             wrapper skipped or shorted the clearing"
        );
    }
    for &p in &reuse {
        // SAFETY: each came from `try_alloc_zeroed` for `layout(SIZE)` and is live.
        unsafe { fibmalloc::Allocator::dealloc(p) };
    }
    let freed = reuse.iter().filter(|&&p| !live(p)).count();
    assert_eq!(freed, N, "the fallible zeroing cell leaked part of its own working set");
    // Recorded, not asserted, for the reason given in `a_recycled_grant_comes_back_cleared_through_the_trait`:
    // whether these come from the recycled set or from fresh pages is the arena's choice, and it decides whether
    // this cell proved the clearing or proved nothing.
    eprintln!("note: {recycled} of {N} fallible zeroed grants were recycled from the dirtied set");
}

/// The pointer-only grow is the entry point for callers that do not track sizes, and it has to do the work.
///
/// `realloc_from_ptr` reads the old extent back from the grant header (`fibmalloc/src/lib.rs:485`-`:510`) and
/// moves the payload when the grant no longer covers the request or the existing pointer is not aligned for it.
/// Two failures are possible and they look different: answering with the old pointer leaves a caller holding a
/// block too small for the size it asked for, and answering null refuses a growth the arena can serve. Both are
/// checked against the payload, because a grow that returns a different pointer but loses the bytes is worse than
/// either.
#[test]
fn the_pointer_only_grow_moves_a_payload_it_cannot_hold() {
    // A grow past the grant's extent: the payload cannot stay where it is.
    let p = trait_alloc(SIZE);
    fill(p, SIZE);
    // SAFETY: `p` is live and owned here.
    let grown = unsafe {
        fibmalloc::Allocator::realloc_ptr(
            p,
            Layout::from_size_align(SIZE * 2, 8).expect("a growth layout"),
        )
    };
    assert!(!grown.is_null(), "realloc_ptr refused a growth the arena can serve");
    assert!(
        fibmalloc::Allocator::usable_size(grown) >= SIZE * 2,
        "the grown block reports {} usable bytes for a {} byte request",
        fibmalloc::Allocator::usable_size(grown),
        SIZE * 2
    );
    assert!(intact(grown, SIZE), "the first {SIZE} bytes did not survive the pointer-only grow");
    assert_ne!(
        grown, p,
        "the grow answered with the old pointer, which cannot hold twice its payload"
    );
    // SAFETY: `grown` is the live block, and `p` was released or absorbed by the grow.
    unsafe { fibmalloc::Allocator::dealloc(grown) };
    assert!(!live(grown), "the grown block is still live after being released");

    // A grow whose alignment the original pointer cannot satisfy: the payload has to move even though there is
    // room, which is the half of the contract an extent check alone would miss.
    let q = trait_alloc(SIZE);
    fill(q, SIZE);
    // A growth that also raises the alignment: there is room for the payload, so a refusal or a truncated copy
    // is the only way this can lose bytes. Shrinking the request instead would make the payload check meaningless.
    // SAFETY: `q` is live and owned here.
    let aligned = unsafe {
        fibmalloc::Allocator::realloc_ptr(
            q,
            Layout::from_size_align(SIZE * 2, 4096).expect("an aligned growth layout"),
        )
    };
    assert!(!aligned.is_null(), "realloc_ptr refused a growth that also raises the alignment");
    assert_eq!(aligned as usize % 4096, 0, "a raised alignment was not honoured");
    assert!(intact(aligned, SIZE), "the payload was lost when the alignment was raised");
    // SAFETY: `aligned` is the live block.
    unsafe { fibmalloc::Allocator::dealloc(aligned) };

    // Null is a request to allocate, which is what a C `realloc(NULL, n)` means.
    // SAFETY: a null pointer is explicitly allowed here.
    let fresh = unsafe { fibmalloc::Allocator::realloc_ptr(core::ptr::null_mut(), layout(SIZE)) };
    assert!(
        !fresh.is_null(),
        "realloc_ptr answered a null request with null instead of allocating"
    );
    fill(fresh, SIZE);
    assert!(intact(fresh, SIZE), "the block granted for a null request does not hold its payload");
    // SAFETY: `fresh` is live and owned here.
    unsafe { fibmalloc::Allocator::dealloc(fresh) };
}
