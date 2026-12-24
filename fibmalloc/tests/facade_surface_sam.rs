//! Public facade entry points that the in-crate unit tests never call, exercised the way a dependent crate
//! would: through the re-exports, against a `Heap` or a bare `Arena` the caller owns.
//!
//! That is why this is a separate binary rather than more tests inside `lib.rs`. A unit test there can reach
//! private fields and helpers, so green there does not establish that the API is usable from outside. Three
//! public items had exactly one occurrence in the whole repository, their own definitions: the free function
//! `is_ours`, and the fallible pair `Allocator::try_alloc_zeroed` and `Allocator::try_realloc`. For a library
//! that means untested, not unused. `is_ours` takes an `&ArenaState`, so whether a caller can even name that
//! type is part of the claim, and only an external binary can answer it.

use std::alloc::Layout;

use fibmalloc::{Allocator, Arena, ArenaState, Heap};

/// Writes a length-derived pattern so a later read distinguishes "carried over" from "cleared" or "garbage".
fn mark(p: *mut u8, len: usize) {
    for (i, dst) in unsafe { core::slice::from_raw_parts_mut(p, len) }.iter_mut().enumerate() {
        *dst = (i as u32 * 13 + 5) as u8;
    }
}

fn marked(p: *const u8, len: usize) -> bool {
    unsafe { core::slice::from_raw_parts(p, len) }
        .iter()
        .enumerate()
        .all(|(i, &b)| b == (i as u32 * 13 + 5) as u8)
}

fn lay(size: usize) -> Layout {
    Layout::from_size_align(size, 8).expect("a test layout")
}

/// A size that is a legal `Layout` and an illegal grant. `allocate` rejects anything above `usize::MAX >> 1`
/// before it provisions or boots, so reaching a refusal here is a property of the function rather than of how
/// much memory the machine happens to have. Same window the in-crate exhaustion test derives.
fn impossible() -> Layout {
    lay(isize::MAX as usize - 12)
}

/// `is_ours` has to flip when the block is freed, and has to mean the same thing `usable_size` means. Nothing
/// called it before this, so both halves were only asserted in prose.
#[test]
fn is_ours_tracks_whether_the_block_is_still_live() {
    let mut arena = Arena::new();
    let p = fibmalloc::alloc_in(&mut arena, lay(128));
    assert!(!p.is_null(), "the arena refused a 128 byte request");

    // The grant has to cover the request, which is the contract `alloc_in` states in a comment.
    let room = fibmalloc::usable_size(&arena.state, p);
    assert!(room >= 128, "a 128 byte request returned {room} usable bytes");
    assert!(fibmalloc::is_ours(&arena.state, p), "a live grant was reported as foreign");
    assert_eq!(fibmalloc::is_ours(&arena.state, p), room != 0, "is_ours and usable_size disagree");

    // SAFETY: `p` came from `alloc_in` on this same arena and has not been freed.
    unsafe { fibmalloc::dealloc_in(&mut arena, p) };
    // The tag no longer names a live grant, so the same address has to stop being ours. A stale `true` here is
    // the difference between a caller being able to tell a freed block from a live one and not being able to.
    assert!(!fibmalloc::is_ours(&arena.state, p), "a freed block is still reported as ours");
    assert_eq!(
        fibmalloc::usable_size(&arena.state, p),
        0,
        "usable_size still reports a freed block"
    );
}

/// `is_ours` must survive values no allocator produced, because the free path is built on exactly that: a
/// pointer this arena did not hand out is ignored rather than followed.
///
/// The case worth naming is the *aligned* unmapped address. `tag_word` rejects null and any address that is not
/// a multiple of the header size before it reads anything, so an unaligned wild value is refused for a reason
/// unrelated to the region directory. A header-aligned address outside every reservation is the one that has to
/// fall through to the directory lookup, and that lookup walks published pages rather than the caller's address,
/// so it is the case where a fault would actually show up.
#[test]
fn is_ours_refuses_wild_pointers_without_reading_them() {
    let mut arena = Arena::new();

    let mut stack_slot = 0u8;
    let stack = &raw mut stack_slot as *const u8;
    // `usize::MAX - 7` is a multiple of 8, so it passes the alignment check and must be refused by the directory.
    let aligned_high = (usize::MAX - 7) as *const u8;
    let unaligned_high = (usize::MAX - 6) as *const u8;

    // A real grant first, so the same arena is asked about both a block it owns and addresses it does not.
    let p = fibmalloc::alloc_in(&mut arena, lay(128));
    assert!(!p.is_null(), "the arena refused a 128 byte request");
    let below = (p as usize - 1) as *const u8;

    let state: &ArenaState = &arena.state;
    assert!(fibmalloc::is_ours(state, p), "the live block was not reported as ours");
    assert!(!fibmalloc::is_ours(state, core::ptr::null()), "null was claimed as ours");
    assert!(!fibmalloc::is_ours(state, stack), "a stack address was claimed as ours");
    assert!(
        !fibmalloc::is_ours(state, aligned_high),
        "an unmapped aligned address was claimed as ours"
    );
    assert!(!fibmalloc::is_ours(state, unaligned_high), "an unaligned address was claimed as ours");
    // One byte below a real grant is where that grant's header word sits, not a usable pointer.
    assert!(!fibmalloc::is_ours(state, below), "an address below a grant was reported as a block");

    // SAFETY: `p` is live and owned by this arena.
    unsafe { fibmalloc::dealloc_in(&mut arena, p) };
}

/// A foreign pointer handed to the free path must be dropped, not followed and not charged. This is the property
/// the ABI's `free` depends on, asserted against a bare arena rather than the process one.
#[test]
fn freeing_a_foreign_pointer_changes_nothing() {
    let mut arena = Arena::new();
    let keep = fibmalloc::alloc_in(&mut arena, lay(256));
    assert!(!keep.is_null(), "256 bytes was refused");
    mark(keep, 256);
    let usage = arena.state.total_usage();
    let buffered = arena.state.available_buffer();

    let mut stack_slot = 0u8;
    let foreign = &raw mut stack_slot;
    // SAFETY: a stack address is not a block of this arena, which is the tolerated case, not a caller error.
    unsafe { fibmalloc::dealloc_in(&mut arena, foreign) };
    unsafe { fibmalloc::dealloc_in(&mut arena, core::ptr::null_mut()) };

    assert_eq!(arena.state.total_usage(), usage, "a refused free changed the committed bytes");
    assert_eq!(arena.state.available_buffer(), buffered, "a refused free moved the buffered bytes");
    assert!(fibmalloc::is_ours(&arena.state, keep), "a refused free lost a live block");
    assert!(marked(keep, 256), "a refused free damaged a live payload");
    // SAFETY: `keep` is live and owned.
    unsafe { fibmalloc::dealloc_in(&mut arena, keep) };
}

/// `try_alloc_zeroed` is the fallible spelling of what `vec![0u8; n]` asks for. It has to deliver zeros *and*
/// name the layout it refused; the in-crate test only covers the infallible twin.
#[test]
fn try_alloc_zeroed_delivers_zeros_or_the_layout_it_refused() {
    const LEN: usize = 4096;

    // Plant a nonzero pattern, release the extent, then ask for a zeroed block of the same size. The arena
    // reuses the extent (measured: the same address comes back), so if the zeroing were skipped the sentinel
    // would still be there and the assertion below fires. Without this pre-dirty step the test passes vacuously,
    // because a freshly mapped page is already zero - which is exactly how the first draft of this test was
    // written and why it survived a mutation that removed the zeroing entirely.
    let probe = Allocator::alloc(lay(LEN));
    assert!(!probe.is_null(), "a {LEN} byte probe request was refused");
    mark(probe, LEN);
    // SAFETY: `probe` is live, owned, and never freed here.
    unsafe { Allocator::dealloc(probe) };

    let np =
        Allocator::try_alloc_zeroed(lay(LEN)).expect("a routine 4 KiB zeroed request was refused");
    let bytes = unsafe { core::slice::from_raw_parts(np.as_ptr(), LEN) };
    let nonzero = bytes.iter().filter(|&&b| b != 0).count();
    assert_eq!(nonzero, 0, "{nonzero} of {LEN} bytes from try_alloc_zeroed are not zero");
    // SAFETY: `np` is live and was never freed.
    unsafe { Allocator::dealloc(np.as_ptr()) };

    let err = Allocator::try_alloc_zeroed(impossible())
        .expect_err("an impossible zeroed request was granted");
    assert_eq!(
        err.layout,
        impossible(),
        "the refusal named a different layout than it turned down"
    );

    // The heap spelling zeroes too, on an arena the caller owns outright.
    let mut heap = Heap::new();
    let np = heap.alloc_zeroed(lay(LEN)).expect("a routine 4 KiB heap request was refused");
    let bytes = unsafe { core::slice::from_raw_parts(np.as_ptr(), LEN) };
    let nonzero = bytes.iter().filter(|&&b| b != 0).count();
    assert_eq!(nonzero, 0, "{nonzero} of {LEN} bytes from Heap::alloc_zeroed are not zero");
    // A heap and the process arena must not agree on ownership of one block, or two heaps in one program could
    // each be talked into freeing the other's memory.
    assert!(!Allocator::owns(np.as_ptr()), "the process arena claimed a heap block");
    // SAFETY: `np` is live and owned by `heap`.
    unsafe { heap.dealloc(np) };
}

/// The refusal contract, which is the half that turns a bug into a memory error: a growth the arena turns down
/// must leave the caller's block live, intact, and the same extent.
///
/// `copy_into` states this in a comment and nothing enforced it. A `try_realloc` that released the original when
/// it could not grow converts a recoverable error into a use-after-free on the next read, which is worse than
/// the infallible API it was meant to improve on.
#[test]
fn try_realloc_refusal_leaves_the_original_live_and_intact() {
    let p = Allocator::alloc(lay(256));
    assert!(!p.is_null(), "256 bytes was refused");
    mark(p, 256);
    let before = Allocator::usable_size(p);

    let refused = unsafe { Allocator::try_realloc(p, lay(256), impossible()) };
    match refused {
        Ok(gotten) => panic!(
            "the arena granted a {} byte block, so the size ceiling is not checked before provisioning",
            Allocator::usable_size(gotten.as_ptr())
        ),
        Err(err) => assert_eq!(err.layout, impossible(), "the refusal named a different layout"),
    }
    assert!(Allocator::owns(p), "a refused growth released the caller's block");
    assert!(marked(p, 256), "a refused growth damaged the payload the caller still holds");
    assert_eq!(Allocator::usable_size(p), before, "a refused growth resized a live grant");
    // SAFETY: `p` is still live, which the assertion above just established.
    unsafe { Allocator::dealloc(p) };
}

/// A successful `try_realloc` has to hand back a block the caller can still find, with the payload carried and
/// the new extent actually usable. Whether the arena moved it or extended it in place is its own choice, so the
/// test asserts the outcome and not the route.
#[test]
fn try_realloc_growth_carries_the_payload_and_stays_findable() {
    let first = Allocator::alloc(lay(64));
    assert!(!first.is_null(), "64 bytes was refused");
    mark(first, 64);

    let grown = unsafe { Allocator::try_realloc(first, lay(64), lay(8192)) }
        .expect("growing 64 to 8192 was refused");
    assert!(Allocator::owns(grown.as_ptr()), "the grown block is not one the arena recognises");
    assert!(
        Allocator::usable_size(grown.as_ptr()) >= 8192,
        "the grown grant is only {} bytes",
        Allocator::usable_size(grown.as_ptr())
    );
    assert!(marked(grown.as_ptr(), 64), "the payload did not survive the grow");

    // A second grow through the same entry point, so a header that was only half updated still shows up here
    // rather than at the next free.
    let again = unsafe { Allocator::try_realloc(grown.as_ptr(), lay(8192), lay(70_000)) }
        .expect("the second growth was refused");
    assert!(marked(again.as_ptr(), 64), "the payload was lost on the second grow");
    assert!(Allocator::owns(again.as_ptr()), "the twice-grown block is not recognised");
    let tail = again.as_ptr();
    // SAFETY: the grant covers 70_000 bytes, so the last byte is in the caller's own block.
    unsafe { core::ptr::write_bytes(tail, 0x5C, 70_000) };
    assert_eq!(unsafe { *tail.add(69_999) }, 0x5C, "the end of the grown grant is not writable");
    // SAFETY: `tail` is live and owned.
    unsafe { Allocator::dealloc(tail) };
    assert!(!Allocator::owns(tail), "a freed block is still recognised after two grows");
}

/// `try_realloc` from null allocates rather than freeing or faulting, which is the `realloc(p, 0, n)` shape the
/// infallible `realloc_in` documents and the fallible wrapper inherits without restating.
#[test]
fn try_realloc_from_null_allocates() {
    let np = unsafe { Allocator::try_realloc(core::ptr::null_mut(), lay(0), lay(96)) }
        .expect("a realloc from null was refused");
    assert!(Allocator::owns(np.as_ptr()), "the block from a null realloc is not the arena's");
    assert!(Allocator::usable_size(np.as_ptr()) >= 96, "the grant is smaller than the request");
    mark(np.as_ptr(), 96);
    assert!(marked(np.as_ptr(), 96), "the fresh block is not writable for the requested length");
    // SAFETY: `np` is live and owned.
    unsafe { Allocator::dealloc(np.as_ptr()) };
}

/// Every ownership query has to give the same answer for the same pointer, or a caller that reaches for the
/// other one gets a contradiction instead of a refusal.
#[test]
fn ownership_queries_agree_across_a_free() {
    let mut arena = Arena::new();
    let p = fibmalloc::alloc_in(&mut arena, lay(512));
    assert!(!p.is_null(), "512 bytes was refused");
    mark(p, 512);

    let live = (fibmalloc::is_ours(&arena.state, p), fibmalloc::usable_size(&arena.state, p) != 0);
    assert_eq!(
        live.0, live.1,
        "is_ours and usable_size disagree while the block is live: {live:?}"
    );

    // SAFETY: `p` is live and owned by this arena.
    unsafe { fibmalloc::dealloc_in(&mut arena, p) };
    let freed = (fibmalloc::is_ours(&arena.state, p), fibmalloc::usable_size(&arena.state, p) != 0);
    assert_eq!(
        freed,
        (false, false),
        "the ownership queries disagree about a freed block: {freed:?}"
    );
}
