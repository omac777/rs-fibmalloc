//! User-facing surface for the Rust port of fibmalloc.
//!
//! `fibmalloc-core` holds the allocator: topology, tree, regions, runs, arenas. It deliberately carries no
//! `GlobalAlloc` and no C symbols, because an artifact that defined `malloc` would hijack a process's C
//! allocator as a side effect of being *depended on*. This crate is the other half of that decision: it is
//! where a Rust consumer meets the port.
//!
//! ```text
//! use fibmalloc::Allocator;
//!
//! #[global_allocator]
//! static GLOBAL: Allocator = Allocator::new();
//! ```
//!
//! That is the intended entry point, and the exact line the design doc names. Nothing here assumes the arena
//! is booted: `Allocator::new` is const and maps nothing, mirroring `__arena() = default` upstream, and the
//! reservation is taken on the first allocation under the facade's own lock.
//!
//! # The three objects
//!
//! [`Allocator`] is a zero-sized handle onto the process-wide arena, which is what `#[global_allocator]`
//! wants. [`Heap`] owns an `Arena` outright, for a caller who wants fibmalloc's packing without replacing the
//! process allocator. [`AllocationError`] is what the fallible methods report, because [`GlobalAlloc`] has no
//! error channel and a caller who can handle exhaustion should not have to go through `handle_alloc_error`.
//!
//! # Block shape, and why every block is tagged
//!
//! A request for `n` bytes asks the arena for `n + TAG_SIZE + align` bytes and returns a pointer into the
//! grant, with the grant's start stored in the word immediately below it. Tagging is *uniform*: an ordinary
//! 8-byte request also gets a header, so [`pointer_to_grant`] works for every block this facade hands out.
//! That is what makes the C ABI possible, because `free(ptr)` arrives with no layout and a pointer-only free
//! needs a header that is always there. The cost is a word plus rounding slack per block, the same trade every
//! header-based allocator makes.
//!
//! The header offset is a function of the grant start and the alignment: `round_up(base + TAG_SIZE, align)`.
//! Two consequences drive the design below, and both are the reason `resize` is not used for growth:
//!
//! - For `align` up to the grant grid (32), the offset depends only on `align`, because every grant start is
//!   a multiple of that grid. Above it, the offset also depends on the start's residue, so it can differ
//!   between two grants made for the same layout.
//! - `Arena::resize` copies from the old start to the new start, which moves the header as if it were payload.
//!   That is correct only when the offset is identical on both sides, so this crate uses `resize` for the
//!   in-place arms and an explicit payload-preserving copy for everything that moves.

// Same shape as the core crate: freestanding for everything that ships, std only for the harness. Proving the
// rlib links no allocator of its own is the point of `cfg_attr` rather than a bare attribute.
#![cfg_attr(not(test), no_std)]
#![warn(missing_docs, missing_debug_implementations, unreachable_pub, unused_qualifications)]

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::mem::MaybeUninit;
use core::num::NonZeroUsize;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicBool, Ordering};

// `Arena`, `ArenaState`, and `Chunk` are bound by the `pub use` below, so they need no private import here.
use fibmalloc_core::sync::{Guard, SpinLock};

// Item-level re-exports for the types a facade caller has to name: the ones that appear in this crate's
// signatures, plus the arena types the core docs use throughout. `Arena`, `ArenaState`, `Chunk`, `Gate`,
// `SpinLock` and friends are reachable here so a consumer never has to depend on the core crate directly.
pub use fibmalloc_core::arena::{
    Arena, ArenaState, Chunk, HintTable, HotSlot, RemoteFree, RunHint,
};
pub use fibmalloc_core::gate::{Exclusive, Gate, Owner};
pub use fibmalloc_core::runs::{Direct, Run, Window};

// Module-level for the sub-areas, because the names inside them are the API and hand-picking some would create
// a second surface to keep in step. `region::Region` is reached through `runs`, and `config` holds the
// constants a caller needs in order to reason about grant sizes, so both belong on the user-facing path.
pub use fibmalloc_core::{arena, config, gate, mpsc, region, runs, sync, topology, tree, va};

/// Alignment every grant start satisfies, taken from the port's own oracle rather than inferred.
///
/// The core's size test names this value `SLOT_ROUNDING` and asserts `c.ptr as usize % SLOT_ROUNDING == 0` on
/// grants, which is the test-side statement of the property this crate depends on: windows are sheet-aligned
/// and slots advance in 32-byte steps, so a grant start is a multiple of 32. It is used here only to size the
/// slack a stricter alignment needs, never to *assume* a grant is on grid; `alloc_in` checks the real pointer
/// in its `debug_assert`, so a change to the class table surfaces as a failed assertion rather than as a block
/// whose header write lands outside the grant.
const GRANT_ALIGN: usize = 32;

// The tag word has to fit the grid, or an aligned grant start would leave an unaligned word store at
// `aligned - TAG_SIZE` for a small `align`. Asserted in `const` because it is a relation between two constants
// of this crate and a violation is a compile-time bug, not a runtime one.
const _: () = assert!(GRANT_ALIGN.is_multiple_of(TAG_SIZE), "tag width must divide the grant grid");

/// Bytes of header stored below every returned pointer.
///
/// One machine word. A tag write is aligned because the grant start is a multiple of `GRANT_ALIGN`, hence of
/// `TAG_SIZE`, and the header offset is a multiple of the request's alignment.
const TAG_SIZE: usize = size_of::<usize>();

/// What the fallible entry points report when the arena refuses.
///
/// Core signals exhaustion with an empty chunk, so there is nothing richer than the layout to carry. The type
/// is kept anyway: a log line naming the refused size is the difference between a diagnosis and a guess.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AllocationError {
    /// The layout that was refused.
    pub layout: Layout,
}

impl AllocationError {
    /// Wrap a refused layout.
    #[must_use]
    pub const fn new(layout: Layout) -> Self {
        Self { layout }
    }

    /// Whether the refusal is worth retrying after freeing something, as opposed to a request that was never
    /// satisfiable. A null grant cannot tell the two apart, so this is a statement about the request, and it is
    /// what a caller should log rather than branch on.
    #[must_use]
    pub fn is_oom(&self) -> bool {
        self.layout.size() != 0
    }
}

impl core::fmt::Display for AllocationError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "fibmalloc: no room for {} bytes aligned to {}",
            self.layout.size(),
            self.layout.align()
        )
    }
}

/// Bytes to request so a tagged block of `size` and `align` always fits, or `None` if the sum overflows.
///
/// The usable pointer is `round_up(base + TAG_SIZE, align)`, at worst `base + TAG_SIZE + align - 1`, so
/// `size + TAG_SIZE + align` covers the header, the worst-case shift, and the payload with a byte to spare.
fn grant_bytes(size: usize, align: usize) -> Option<usize> {
    size.checked_add(TAG_SIZE).and_then(|x| x.checked_add(align))
}

/// The usable pointer inside a grant, with the grant's start written in the word below it.
fn tag(base: *mut u8, layout: Layout) -> *mut u8 {
    let addr = base as usize;
    let aligned = (addr + TAG_SIZE + layout.align() - 1) & !(layout.align() - 1);
    // SAFETY: `aligned >= addr + TAG_SIZE`, and the grant is at least `size + TAG_SIZE + align` bytes, so the
    // word at `[aligned - TAG_SIZE, aligned)` lies inside it and the payload at `[aligned, aligned + size)`
    // does too. The write address `aligned - TAG_SIZE` is a multiple of `align`, because `aligned` is, and a
    // `usize` store there is therefore aligned for `align >= TAG_SIZE`; for `align < TAG_SIZE` the offset
    // `aligned - base` is a multiple of `TAG_SIZE` as well, since `base` is a multiple of `GRANT_ALIGN` which
    // is a multiple of `TAG_SIZE`, so the write lands on an 8-byte boundary either way.
    unsafe { core::ptr::write((aligned - TAG_SIZE) as *mut usize, addr) };
    aligned as *mut u8
}

/// The grant start recorded below `p`, or null when no word below `p` can be read at all.
///
/// The region directory is consulted *before* the read, because the alternative order is a fault on a value this
/// crate hands out itself: a zero-size layout returns a dangling pointer built from an alignment alone, and
/// `dealloc` for such a block would read the word below address 8. `GlobalAlloc::dealloc` permits exactly that
/// call, since it requires only that `ptr` came from `alloc` with the same layout and a zero-size allocation is
/// one, so the check cannot be deferred to the caller's contract. Whether std's own `Vec` makes it is a
/// separate question: `RawVec` skips the free when the capacity is zero, so this is reached by other callers
/// rather than by an empty vector drop.
///
/// `lookup` is total on any bit pattern and only dereferences a region it found, so the address tested here is
/// never dereferenced. Two further conditions have to hold before the read, neither of which `lookup` decides:
/// `p` must be far enough into the region for a whole word to sit below it, and the read address must be
/// aligned, since an unaligned `usize` load is undefined whatever the mapping looks like.
fn tag_word(p: *const u8) -> *mut u8 {
    if p.is_null() || !(p as usize).is_multiple_of(TAG_SIZE) {
        return core::ptr::null_mut();
    }
    let region = region::lookup(p);
    if region.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: non-null means a published region, and the borrow is scoped to copying out one scalar so no
    // `&Region` survives to alias a later mutable reach, the narrowing `Arena::release` documents for its own
    // `lookup` result.
    let region_base = unsafe { (*region).base as usize };
    // `lookup` already proved `p - region_base < region.bytes`, so this cannot underflow and the usable
    // pointer is inside the region's accessible bytes.
    let offset = (p as usize).wrapping_sub(region_base);
    if offset < TAG_SIZE {
        // A block at the very first byte of a region has no room for its own header, so `p` is not a usable
        // pointer this crate produced. Reading below it would reach outside the mapping.
        return core::ptr::null_mut();
    }
    // SAFETY: `p` is `TAG_SIZE`-aligned and `offset >= TAG_SIZE`, so `[p - TAG_SIZE, p)` is a whole aligned
    // word. It is inside the region's accessible bytes because the offset bound above puts `p` below the end
    // and the word ends at `p`. `back` makes those bytes writable before publishing the region.
    (unsafe { core::ptr::read((p as usize - TAG_SIZE) as *const usize) }) as *mut u8
}

/// The grant start and extent of the live block `p` points into, or `None` for anything else.
///
/// This is the one place the two halves of the test are combined: [`tag_word`] decides whether the header can
/// be read, and [`size_of_alloc`] decides whether what it names is a block of *this* arena. A header that is
/// stale, zeroed, or somebody else's payload answers `None` here rather than naming a foreign grant, and no
/// path through it dereferences an address the arena has not vouched for.
fn grant_extent(state: &ArenaState, p: *const u8) -> Option<(*mut u8, usize)> {
    let base = tag_word(p);
    if base.is_null() {
        return None;
    }
    // SAFETY: `size_of_alloc` looks `base` up in the directory and reports 0 for anything it does not own, so
    // a header holding an arbitrary value is a refusal rather than a dereference.
    let extent = state.size_of_alloc(base as *const u8);
    if extent == 0 {
        return None;
    }
    Some((base, extent))
}

/// The header offset of a usable pointer within its grant, or `None` when the arithmetic does not describe a
/// block this facade produced.
///
/// A decoded start can be anything when the pointer is foreign, so `p < base` is a real possibility and must
/// not underflow; an offset at or past the extent means the payload cannot fit.
fn header_of(p: *const u8, base: *const u8, extent: usize) -> Option<usize> {
    let offset = (p as usize).checked_sub(base as usize)?;
    if offset < TAG_SIZE || offset >= extent {
        return None;
    }
    Some(offset)
}

/// The grant start behind a usable pointer, or null when `p` is not one this facade handed out.
///
/// Public because the C ABI needs it for `free` and for `malloc_usable_size`, and duplicating the arithmetic
/// there would mean duplicating the bug if it is ever wrong. Safe on any pointer value: the region directory
/// decides whether the header word can be read before anything reads it.
#[must_use]
pub fn pointer_to_grant(p: *const u8) -> *mut u8 {
    tag_word(p)
}

/// Whether `state` recognises `p` as a block this facade handed out and has not yet freed.
///
/// The test runs on the decoded start, not on `p`: a grant start is a whole-run slot boundary or a direct
/// region base, and `size_of_alloc` reports 0 for anything else, including an interior pointer. A double free
/// therefore reports false, because the start it decodes to no longer names a live block.
///
/// The check is a heuristic against a wild pointer, not a proof of ownership. The one case it can get wrong is
/// a pointer whose preceding word happens to name a live grant of this arena, which needs the caller to have
/// passed an address inside our own memory in the first place. Reading that word is always safe, and that is
/// the property a bare `free` actually needs.
#[must_use]
pub fn is_ours(state: &ArenaState, p: *const u8) -> bool {
    usable_size(state, p) != 0
}

/// Usable bytes behind a usable pointer, or 0 when the arena does not recognise it.
///
/// This is what `malloc_usable_size` reports, and it is deliberately the usable payload rather than the grant
/// extent: the header and the alignment slack above the start belong to the facade, not to the caller.
///
/// Safe on any pointer value, including a dangling one from a zero-size layout, which reports 0 rather than
/// faulting. No such pointer is ever writable, so 0 is also the true answer for it.
#[must_use]
pub fn usable_size(state: &ArenaState, p: *const u8) -> usize {
    let Some((base, extent)) = grant_extent(state, p) else {
        return 0;
    };
    match header_of(p, base as *const u8, extent) {
        Some(offset) => extent - offset,
        None => 0,
    }
}

/// The pointer Rust expects for a zero-size allocation: aligned, non-null, uncacheable, not writable.
fn dangling(layout: Layout) -> *mut u8 {
    // SAFETY: `Layout` guarantees a non-zero power-of-two alignment, so the `max` only guards a layout built
    // through `from_size_align_unchecked`, and the constructor is sound either way.
    let align = unsafe { NonZeroUsize::new_unchecked(layout.align().max(1)) };
    align.get() as *mut u8
}

/// One grant request against `arena`, shared by every entry point in this crate and by the ABI crate.
///
/// Returns null on exhaustion. A zero-size layout gets a dangling pointer and no arena call at all, which is
/// the `GlobalAlloc` contract and keeps the empty `Vec` path off the process lock.
#[must_use]
pub fn alloc_in(arena: &mut Arena, layout: Layout) -> *mut u8 {
    if layout.size() == 0 {
        return dangling(layout);
    }
    let Some(need) = grant_bytes(layout.size(), layout.align()) else {
        return core::ptr::null_mut();
    };
    let c: Chunk = arena.push(need);
    if c.ptr.is_null() {
        return core::ptr::null_mut();
    }
    // The contract the facade rests on: a grant covers the request. Core states the same predicate before it
    // copies into a fresh grant, so this is not a new assumption, it is the existing one stated where a Rust
    // caller depends on it. A violation then fails at the allocation that hit it instead of showing up later
    // as unrelated corruption.
    debug_assert!(
        c.len >= need,
        "fibmalloc: push granted {} bytes for a {} byte request",
        c.len,
        need
    );
    debug_assert!(
        (c.ptr as usize).is_multiple_of(TAG_SIZE),
        "fibmalloc: grant {:p} cannot hold a tag",
        c.ptr
    );
    tag(c.ptr, layout)
}

/// One zeroed grant request against `arena`, the [`alloc_in`] shape that asks the core to
/// do the clearing.
///
/// The two `alloc_zeroed` entries below used to allocate and then zero `layout.size()`
/// bytes here, which is the wrong altitude: nothing at this level knows how many bytes the
/// arena actually committed, so the pass could not reach them even in principle. Upstream
/// has the zeroing read the chunk it was handed instead ([arena-push-zeroed-2]), grant
/// length rather than request length, and that is the difference this reproduces. Reuse is
/// where it matters: a first-touch page arrives zeroed by the OS and hides a short pass, a
/// recycled block does not.
///
/// The tag is written after the grant comes back clean, so the header word below the
/// payload is the only byte of the grant that is not zero when this returns, and it is not
/// part of what the caller may read.
#[must_use]
pub fn alloc_zeroed_in(arena: &mut Arena, layout: Layout) -> *mut u8 {
    if layout.size() == 0 {
        // The `GlobalAlloc` contract, exactly as [`alloc_in`] takes it: a dangling pointer
        // and no arena call. Upstream's `salloc` answers `nullptr` for a zero size instead
        // ([arena-push-zeroed-4]), which is the C shape, not the Rust one.
        return dangling(layout);
    }
    let Some(need) = grant_bytes(layout.size(), layout.align()) else {
        return core::ptr::null_mut();
    };
    // The whole grant is zeroed inside the core, by `Arena::push_zeroed`. `c.len` is the
    // committed length, which can exceed `need`: `push` reports the run's capacity, see
    // [arena-push-7]. Zeroing `need` instead would be the bug this exists to fix.
    let c: Chunk = arena.push_zeroed(need);
    if c.ptr.is_null() {
        // Upstream tests the grant for null after the sentinel ([arena-push-zeroed-4]), and
        // this port has no sentinel arm, so one test here covers both.
        return core::ptr::null_mut();
    }
    debug_assert!(
        c.len >= need,
        "fibmalloc: push_zeroed granted {} bytes for a {} byte request",
        c.len,
        need
    );
    debug_assert!(
        (c.ptr as usize).is_multiple_of(TAG_SIZE),
        "fibmalloc: grant {:p} cannot hold a tag",
        c.ptr
    );
    tag(c.ptr, layout)
}

/// Return a block to `arena`, given its usable pointer.
///
/// The extent comes from the arena's own metadata rather than the caller's word for it, which is the
/// bare-pointer form upstream's `pop(byte *)` uses and the only form available to a pointer-only `free`.
///
/// # Safety
/// `p` must be null, or a block of `arena` that is live and owned by the caller. No input can make this touch
/// an unmapped address, because the region directory is consulted before the header is read. The ownership half
/// still has to be asserted, because the recognition test is a heuristic: a pointer into our own memory whose
/// preceding word happens to store a live grant start reads as ours, and freeing it would hand back a block
/// somebody else still holds.
#[allow(
    clippy::needless_pass_by_value,
    reason = "mirrors the C free(ptr) shape the ABI calls this with"
)]
pub unsafe fn dealloc_in(arena: &mut Arena, p: *mut u8) {
    // SAFETY: `grant_extent` reads only within a region the directory vouches for, which needs nothing of the
    // caller; the contract above is about the `pop` this may go on to perform.
    let Some((base, _extent)) = grant_extent(&arena.state, p as *const u8) else {
        return;
    };
    let _accepted = arena.pop(base, 0);
}

/// Copy `src` into a fresh grant for `new`, then free `src`, all against `arena`.
///
/// This is the payload-preserving resize: it moves `min(old.size(), new.size())` bytes from usable pointer to
/// usable pointer, so the header and rounding on each side are computed independently and no offset is
/// assumed to survive the move. `alloc_in` cannot hand back `src` itself, because `src` is still outstanding.
///
/// # Safety
/// `src` must be a live tagged block of `arena` with at least `old.size()` usable bytes.
#[must_use]
pub unsafe fn copy_into(arena: &mut Arena, src: *mut u8, old: Layout, new: Layout) -> *mut u8 {
    let fresh = alloc_in(arena, new);
    if fresh.is_null() {
        // `realloc`'s contract: on failure the original is untouched and still owned by the caller.
        return core::ptr::null_mut();
    }
    let keep = old.size().min(new.size());
    if keep != 0 {
        // SAFETY: `src` has `old.size() >= keep` readable bytes and `fresh` has `new.size() >= keep` writable
        // bytes, and the two blocks are distinct as argued above.
        unsafe { core::ptr::copy_nonoverlapping(src, fresh, keep) };
    }
    // SAFETY: `src` is a live block of this arena per `copy_into`'s own contract, which is the same one
    // `dealloc_in` asks for.
    unsafe { dealloc_in(arena, src) };
    fresh
}

/// Resize a block against `arena`, given usable pointers and layouts.
///
/// Returns the new usable pointer, or null on failure, in which case `p` is untouched and still owned by the
/// caller. A zero `new.size()` frees and returns a dangling pointer.
///
/// The in-place arm is used only when the existing grant already covers the new tagged block *and* the new
/// alignment leaves the header offset where it is, which is the condition under which no data has to move.
/// Every other case goes through [`copy_into`], for the reason given in the module docs: `Arena::resize`
/// memcpys from grant start to grant start and would carry the old header into the payload.
///
/// A moving copy is bounded by the grant's real usable length, so a caller that over-states `old.size()` reads
/// no further than the block actually extends. It cannot make the copy *larger* than `old` claims.
///
/// # Safety
/// `p` must be null, or a live tagged block of `arena` whose usable extent is at least `old.size()`.
#[must_use]
pub unsafe fn realloc_in(arena: &mut Arena, p: *mut u8, old: Layout, new: Layout) -> *mut u8 {
    if new.size() == 0 {
        // SAFETY: `p` is a live block of `arena` per this function's contract, which is what `dealloc_in`
        // asks; a null `p` is accepted there without being read.
        unsafe { dealloc_in(arena, p) };
        return dangling(new);
    }
    if old.size() == 0 {
        return alloc_in(arena, new);
    }
    if p.is_null() {
        return alloc_in(arena, new);
    }
    let Some(need) = grant_bytes(new.size(), new.align()) else {
        return core::ptr::null_mut();
    };
    // A pointer this arena does not own is refused rather than copied from: `copy_into` reads `old.size()`
    // bytes on the caller's word that the block is live, and that word is not evidence for an address that is
    // not ours. The extent and header offset are read once here and reused for the copy bound below.
    let Some((base, extent)) = grant_extent(&arena.state, p as *const u8) else {
        return core::ptr::null_mut();
    };
    let Some(offset) = header_of(p as *const u8, base as *const u8, extent) else {
        return core::ptr::null_mut();
    };
    if need <= extent && new.align() == old.align() {
        // Same start, same alignment, so `tag` would recompute the very pointer we were given and the payload
        // needs no move. Returning `p` keeps the header word correct as written, too.
        return p;
    }
    // A move. Bind the copy to what the grant actually holds rather than to the caller's `old.size()`, which
    // may over-claim; `copy_into`'s own contract still requires `src` to be live for `old`, and this is the
    // narrower, checked form of that read.
    let Ok(claimed) = Layout::from_size_align(old.size().min(extent - offset), old.align()) else {
        // Reachable only if the grant itself is larger than `isize::MAX`, which `allocate` refuses. Report
        // failure rather than move a payload we cannot name a length for.
        return core::ptr::null_mut();
    };
    // SAFETY: `p` is a live block of this arena - `grant_extent` just proved it - with `extent - offset` usable
    // bytes, and `claimed.size()` is at most that, which is what `copy_into` requires of `src`.
    unsafe { copy_into(arena, p, claimed, new) }
}

/// Resize against `arena` when the caller has a pointer and a *new* layout but no old layout.
///
/// This is the shape C's `realloc` has: it knows the pointer and the requested size, and nothing else, so the
/// old extent is read back from the arena. The old alignment is not recoverable exactly, and it is not needed:
/// the payload pointer's own alignment is a lower bound on what the block was created to satisfy, which is
/// enough to decide whether the existing grant can be kept.
///
/// Returns null on failure, including for a pointer the arena does not recognise, and leaves `p` owned by the
/// caller in every failure case. A wild pointer is refused rather than followed: the directory read that
/// decides recognition cannot fault, and the copy below is bounded by the extent the arena reports rather than
/// by any length the caller asserts.
///
/// # Safety
/// `p` must be null, or a live block of `arena` owned by the caller. As for [`dealloc_in`], the address is
/// always safe to classify, so the remaining obligation is ownership: a growing `realloc` on an interior
/// pointer would move and free a block the caller does not own.
#[must_use]
pub unsafe fn realloc_from_ptr(arena: &mut Arena, p: *mut u8, new: Layout) -> *mut u8 {
    if p.is_null() {
        return alloc_in(arena, new);
    }
    if new.size() == 0 {
        // SAFETY: `p` satisfies this function's contract, which is what `dealloc_in` requires.
        unsafe { dealloc_in(arena, p) };
        return core::ptr::null_mut();
    }
    let Some((base, extent)) = grant_extent(&arena.state, p as *const u8) else {
        // Not ours, or ours but with no room for the payload the header claims. Refuse without touching it.
        return core::ptr::null_mut();
    };
    let Some(offset) = header_of(p as *const u8, base as *const u8, extent) else {
        return core::ptr::null_mut();
    };
    let Some(need) = grant_bytes(new.size(), new.align()) else {
        return core::ptr::null_mut();
    };
    // The payload stays where it is only if the grant still covers the tagged request *and* the existing
    // pointer is already aligned for the new request. Anything else moves the payload, and a move is the only
    // way to change the header offset, which is baked into `p`.
    let aligned = (p as usize).is_multiple_of(new.align());
    if aligned && need <= extent {
        return p;
    }
    // A move, so build the destination by hand rather than through `copy_into`: the old *usable* length is what
    // survives, and it comes from the extent and offset just read, not from a caller-supplied layout.
    let fresh = alloc_in(arena, new);
    if fresh.is_null() {
        return core::ptr::null_mut();
    }
    let keep = (extent - offset).min(new.size());
    // SAFETY: `p` has `extent - offset` readable bytes and `fresh` has `new.size() >= keep` writable bytes, so
    // a copy of `keep` bytes stays inside both. The blocks differ because `p` is still outstanding.
    unsafe { core::ptr::copy_nonoverlapping(p, fresh, keep) };
    // SAFETY: `grant_extent` accepted `p` as a live block of this arena above, and nothing between here and
    // there released it.
    unsafe { dealloc_in(arena, p) };
    fresh
}

/// The process-wide allocator, and the reason this crate exists.
///
/// All threads share one `Arena` behind one [`SpinLock`]. The facade lock is always taken *before* the core
/// gate and never the other way round, so the facade cannot deadlock against [`Gate`], which is re-entrant for
/// its owner and would otherwise be the inner lock. The lock is held across `push`, `pop`, and `resize`; none
/// of them allocates through Rust's allocator, so the non-re-entrant spin lock cannot be re-entered from
/// below.
///
/// ```text
/// use fibmalloc::Allocator;
///
/// #[global_allocator]
/// static GLOBAL: Allocator = Allocator::new();
/// ```
#[derive(Clone, Copy, Debug, Default)]
pub struct Allocator;

/// The shared arena, built on first entry.
///
/// Not a `Lazy` and not a `get_or_init`: `Arena::new` is not `const`, and anything that initialises lazily
/// *outside* the lock either allocates, which is impossible here because this *is* the allocator, or races.
/// `built` is set inside the lock, so the only writer of the cell is a thread that already holds it, and the
/// `Acquire`/`Release` pair is what stops a later thread from seeing the zeroed placeholder instead.
struct GlobalArena {
    lock: SpinLock,
    arena: UnsafeCell<MaybeUninit<Arena>>,
    built: AtomicBool,
}

// SAFETY: `arena` is only reached through `lock`, which serialises all access, and `built` publishes the write.
// `Arena` holds raw pointers into a process-wide virtual-address reservation and no lifetime, which is exactly
// what a `static` may own.
unsafe impl Sync for GlobalArena {}

static GLOBAL_ARENA: GlobalArena = GlobalArena {
    lock: SpinLock::new(),
    arena: UnsafeCell::new(MaybeUninit::zeroed()),
    built: AtomicBool::new(false),
};

impl Allocator {
    /// The allocator. Maps nothing, touches no kernel, never fails.
    ///
    /// `const` because a `#[global_allocator]` static needs a constant initialiser.
    #[must_use]
    pub const fn new() -> Self {
        Allocator
    }

    /// Run `f` with exclusive access to the process arena, constructing it on first entry.
    fn with_arena<R>(f: impl FnOnce(&mut Arena) -> R) -> R {
        let _guard: Guard<'_> = Guard::new(&GLOBAL_ARENA.lock);
        if !GLOBAL_ARENA.built.load(Ordering::Acquire) {
            // SAFETY: the lock is held and `built` is false, so nothing else can read the cell. `Arena::new`
            // allocates nothing and issues no syscall, so no path from here re-enters the allocator while a
            // non-re-entrant lock is held.
            unsafe { GLOBAL_ARENA.arena.get().write(MaybeUninit::new(Arena::new())) };
            GLOBAL_ARENA.built.store(true, Ordering::Release);
        }
        // SAFETY: the lock is held for the whole of `f`, and `built` is true, so the `MaybeUninit` is
        // initialised and this projection is the right one.
        let arena = unsafe { (*GLOBAL_ARENA.arena.get()).assume_init_mut() };
        f(arena)
    }

    /// Allocate `layout` from the process arena, or return null.
    ///
    /// The safe spelling of the trait method, exposed because `GlobalAlloc` is only callable in the allocator
    /// role and a caller who wants fibmalloc's packing without installing it still wants this entry.
    #[must_use]
    pub fn alloc(layout: Layout) -> *mut u8 {
        Self::with_arena(|arena| alloc_in(arena, layout))
    }

    /// Allocate `layout` and zero the payload.
    ///
    /// The clearing is the core's, over the whole committed grant, not a `memset` of the
    /// requested size after the fact. See [`alloc_zeroed_in`].
    #[must_use]
    pub fn alloc_zeroed(layout: Layout) -> *mut u8 {
        Self::with_arena(|arena| alloc_zeroed_in(arena, layout))
    }

    /// Free a block obtained from the process arena.
    ///
    /// A pointer this allocator did not hand out - null, already freed, or the dangling address behind a
    /// zero-size layout - is ignored rather than followed. The last of those is not a caller error:
    /// `GlobalAlloc::dealloc` accepts a pointer `alloc` returned for a zero-size layout, so the entry point has
    /// to survive it.
    ///
    /// # Safety
    /// `ptr` must be null, or a live block of this allocator that the caller owns and has not freed. The
    /// recognition test cannot establish ownership, only that the address is one of ours, so passing a pointer
    /// into our own memory that belongs to another live block frees memory the caller does not own.
    pub unsafe fn dealloc(ptr: *mut u8) {
        // SAFETY: forwarded unchanged, with the same obligation on `ptr`.
        Self::with_arena(|arena| unsafe { dealloc_in(arena, ptr) });
    }

    /// Resize from a pointer and a new layout, with the old extent read back from the arena.
    ///
    /// The entry point for callers that do not track sizes, which is what a C `realloc` is. See
    /// [`realloc_from_ptr`] for what it can and cannot promise about alignment.
    ///
    /// # Safety
    /// `ptr` must be null, or a live block of this allocator that the caller owns.
    #[must_use]
    pub unsafe fn realloc_ptr(ptr: *mut u8, new: Layout) -> *mut u8 {
        // SAFETY: the requirement on `ptr` is the one `realloc_from_ptr` states.
        Self::with_arena(|arena| unsafe { realloc_from_ptr(arena, ptr, new) })
    }

    /// Resize to `new`, preserving `min(old.size(), new.size())` bytes, or return null and leave the original
    /// alone.
    ///
    /// `ptr` must be a live block from [`Allocator::alloc`] made for `old`. A zero `new.size()` frees and
    /// returns a dangling pointer, which is what `GlobalAlloc` asks for and what upstream's `realloc(p, 0)`
    /// does for C.
    ///
    /// # Safety
    /// `ptr` must be null, or a live block of this allocator with at least `old.size()` usable bytes.
    #[must_use]
    pub unsafe fn realloc(ptr: *mut u8, old: Layout, new: Layout) -> *mut u8 {
        // SAFETY: `realloc_in` needs `ptr` to be a live tagged block, which the contract above gives it.
        Self::with_arena(|arena| unsafe { realloc_in(arena, ptr, old, new) })
    }

    /// Fallible [`Allocator::alloc`].
    pub fn try_alloc(layout: Layout) -> Result<NonNull<u8>, AllocationError> {
        NonNull::new(Self::alloc(layout)).ok_or(AllocationError { layout })
    }

    /// Fallible [`Allocator::alloc_zeroed`].
    pub fn try_alloc_zeroed(layout: Layout) -> Result<NonNull<u8>, AllocationError> {
        NonNull::new(Self::alloc_zeroed(layout)).ok_or(AllocationError { layout })
    }

    /// Fallible [`Allocator::realloc`].
    ///
    /// # Safety
    /// As for [`Allocator::realloc`]: `ptr` must be null or a live block with at least `old.size()` usable bytes.
    pub unsafe fn try_realloc(
        ptr: *mut u8,
        old: Layout,
        new: Layout,
    ) -> Result<NonNull<u8>, AllocationError> {
        // SAFETY: the contract is forwarded unchanged to `Self::realloc`.
        NonNull::new(unsafe { Self::realloc(ptr, old, new) }).ok_or(AllocationError { layout: new })
    }

    /// Usable bytes behind a usable pointer, or 0 when the arena does not recognise it.
    #[must_use]
    pub fn usable_size(ptr: *const u8) -> usize {
        Self::with_arena(|arena| usable_size(&arena.state, ptr))
    }

    /// Whether the process arena recognises `ptr` as one of its live blocks.
    #[must_use]
    pub fn owns(ptr: *const u8) -> bool {
        Self::usable_size(ptr) != 0
    }

    /// Bytes committed by the process arena. Zero before the first allocation, because nothing is mapped then.
    #[must_use]
    pub fn total_usage() -> usize {
        Self::with_arena(|arena| arena.state.total_usage())
    }

    /// Unclaimed buffered bytes in the process arena.
    #[must_use]
    pub fn available_buffer() -> usize {
        Self::with_arena(|arena| arena.state.available_buffer())
    }

    /// Hand back spare pages the process arena is holding.
    pub fn release_spare() {
        Self::with_arena(|arena| arena.release_spare());
    }
}

// Exhaustion returns null and lets Rust's `handle_alloc_error` produce the conventional message. That is the
// documented OOM policy for this port: ordinary exhaustion is not an abort, and nothing here panics, because a
// panic while a `Vec` is growing unwinds *through* the allocator that just failed.
unsafe impl GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        Self::alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, _layout: Layout) {
        // SAFETY: `GlobalAlloc`'s contract is that `ptr` came from `alloc` for this layout and is not yet
        // freed, which is exactly the ownership obligation the inherent method states. No input can make the
        // classification read fault, so a caller that breaks that contract corrupts nothing outside its own
        // grant.
        unsafe { Allocator::dealloc(ptr) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, old: Layout, new_size: usize) -> *mut u8 {
        // The trait hands over the old layout but only a new *size*, because that is all a `GlobalAlloc` is
        // allowed to need: the new alignment is the old one by definition. Rebuilding the layout is therefore
        // not a guess, and it is what lets the inherent `Allocator::realloc` take a caller's own `Layout` when
        // that caller does want to change the alignment.
        let Ok(new) = Layout::from_size_align(new_size, old.align()) else {
            // A `new_size` that breaks the layout's validity rules cannot come from a real Rust allocation, and
            // the core `allocate` rejects it anyway. Refuse rather than pass a truncated request downward.
            return core::ptr::null_mut();
        };
        // An inherent path, so it resolves to `Allocator::realloc` rather than to this trait method, which is
        // what the differing signatures require: inherent items shadow trait items here.
        // SAFETY: the runtime upholds `GlobalAlloc`'s contract, that `ptr` is live for `old`.
        unsafe { Allocator::realloc(ptr, old, new) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        Self::alloc_zeroed(layout)
    }
}

/// An owned arena, for a caller who wants fibmalloc without installing it process-wide.
///
/// `!Send` in effect: `Arena` holds raw pointers into its own windows and core marks nothing `Send`, so moving
/// a `Heap` between threads needs caller-supplied synchronisation, and every pointer it handed out has to be
/// freed before it is dropped. For several threads allocating, use [`Allocator`].
///
/// The methods mirror [`Allocator`] with `&mut self` and `Result`, so a heap is also the fallible spelling of
/// the same surface.
#[derive(Debug)]
pub struct Heap {
    arena: Arena,
}

impl Heap {
    /// A heap that maps nothing until its first allocation.
    #[must_use]
    pub fn new() -> Self {
        Self { arena: Arena::new() }
    }

    /// Provision the first window now rather than on the first allocation. False if the reservation failed.
    pub fn boot(&mut self) -> bool {
        self.arena.boot()
    }

    /// Allocate, or report the refused layout.
    pub fn alloc(&mut self, layout: Layout) -> Result<NonNull<u8>, AllocationError> {
        NonNull::new(alloc_in(&mut self.arena, layout)).ok_or(AllocationError { layout })
    }

    /// Allocate and zero, through the core's zeroed grant.
    pub fn alloc_zeroed(&mut self, layout: Layout) -> Result<NonNull<u8>, AllocationError> {
        NonNull::new(alloc_zeroed_in(&mut self.arena, layout)).ok_or(AllocationError { layout })
    }

    /// Free a block this heap granted.
    ///
    /// A pointer this heap does not own is ignored, so passing back the dangling address of a zero-size
    /// allocation is not an error and cannot fault.
    ///
    /// # Safety
    /// `ptr` must be a live block of this heap that the caller owns and has not freed.
    pub unsafe fn dealloc(&mut self, ptr: NonNull<u8>) {
        // SAFETY: the contract above is the one `dealloc_in` states.
        unsafe { dealloc_in(&mut self.arena, ptr.as_ptr()) };
    }

    /// Resize, leaving the block alone and reporting failure.
    ///
    /// # Safety
    /// `ptr` must be a live block of this heap with at least `old.size()` usable bytes.
    pub unsafe fn realloc(
        &mut self,
        ptr: NonNull<u8>,
        old: Layout,
        new: Layout,
    ) -> Result<NonNull<u8>, AllocationError> {
        // SAFETY: forwarded unchanged from the contract above.
        NonNull::new(unsafe { realloc_in(&mut self.arena, ptr.as_ptr(), old, new) })
            .ok_or(AllocationError { layout: new })
    }

    /// Create the cross-thread free handle for this heap.
    ///
    /// The handle is `Send + Sync` and borrows this heap; drop it before the heap is mutated or
    /// dropped again. See [`RemoteFree`] and `Arena::remote_free_handle`.
    #[must_use]
    pub fn remote_free_handle(&self) -> RemoteFree<'_> {
        self.arena.remote_free_handle()
    }

    /// Drain every block a foreign thread handed to this heap's inbox, returning the number dequeued.
    pub fn reclaim_remote(&mut self) -> u32 {
        self.arena.reclaim_remote()
    }

    /// Always-copy resize, for a caller that would rather not depend on the grant being extendable in place.
    ///
    /// # Safety
    /// `ptr` must be a live block of this heap with at least `old.size()` usable bytes.
    pub unsafe fn realloc_copy(
        &mut self,
        ptr: NonNull<u8>,
        old: Layout,
        new: Layout,
    ) -> Result<NonNull<u8>, AllocationError> {
        // SAFETY: forwarded unchanged from the contract above.
        NonNull::new(unsafe { copy_into(&mut self.arena, ptr.as_ptr(), old, new) })
            .ok_or(AllocationError { layout: new })
    }

    /// Usable bytes behind `ptr`, or 0 when this heap does not recognise it.
    #[must_use]
    pub fn usable_size(&self, ptr: *const u8) -> usize {
        usable_size(&self.arena.state, ptr)
    }

    /// Whether `ptr` is a live block of this heap.
    #[must_use]
    pub fn owns(&self, ptr: *const u8) -> bool {
        self.usable_size(ptr) != 0
    }

    /// The grant extent behind `ptr`, which is the raw capacity the arena committed for the block. Zero means
    /// the pointer is not one of this heap's blocks.
    #[must_use]
    pub fn size_of_alloc(&self, ptr: *const u8) -> usize {
        match grant_extent(&self.arena.state, ptr) {
            Some((_base, extent)) => extent,
            None => 0,
        }
    }

    /// Bytes committed by this heap.
    #[must_use]
    pub fn total_usage(&self) -> usize {
        self.arena.state.total_usage()
    }

    /// Bytes buffered and unclaimed by this heap.
    #[must_use]
    pub fn available_buffer(&self) -> usize {
        self.arena.state.available_buffer()
    }

    /// Hand back spare pages this heap is holding.
    pub fn release_spare(&mut self) {
        self.arena.release_spare();
    }
}

impl Default for Heap {
    fn default() -> Self {
        Self::new()
    }
}

/// Batch-grant a block from an arena: the facade counterpart of upstream `balloc`
/// ([facade-lib-balloc-in-1]).
///
/// This is the batch profile, not the tagged path, and the difference is the whole point of the
/// family. `alloc_in` reserves `size + TAG_SIZE + align`, grants that much, and hands back the
/// aligned usable pointer inside it, so the caller owns one payload and nothing else. This function
/// grants `size` and returns the Chunk itself: ptr is the grant start and len is the whole span the
/// arena committed, which the caller then subdivides on its own. No header word is written and no
/// rounding is applied here, so len can be far larger than size: upstream push answers with a
/// block's full capacity rather than the shortened request ([arena-push-7]).
///
/// Upstream reaches the arena through `__worker_alloc`, which is the current thread's arena and
/// nothing else ([facade-lib-balloc-in-2]); here the arena is a parameter, which is how the rest of
/// this crate arrives at an Arena. Upstream also tests the grant against `__is_sentinel` and answers
/// with an empty chunk ([facade-lib-balloc-in-3]).
#[must_use]
pub fn balloc_in(arena: &mut Arena, size: usize) -> Chunk {
    // A zero request is not an error, it is the empty chunk, and no grant is taken: upstream answers
    // the same way ([facade-lib-balloc-in-1]). Same shape as `alloc_in`'s zero arm, which answers
    // with a dangling pointer instead, because that path must still be freeable.
    if size == 0 {
        return Chunk::EMPTY;
    }
    let c = arena.push(size);
    // Upstream's sentinel test plus its null test collapse into the one null check every `push`
    // caller in this crate already makes: an empty ptr means nothing was committed, and the batch
    // contract is then no span rather than a zero-length one. The all-ones sentinel is not ported
    // because no path in this port produces it; see [facade-lib-balloc-in-3].
    if c.ptr.is_null() {
        return Chunk::EMPTY;
    }
    c
}

/// Take a batch grant from an arena: the facade counterpart of upstream `fetch`.
///
/// Upstream `fetch(usize)` is a one-line forward to `balloc` ([facade-lib-fetch-in-1]) and it carries no
/// behaviour of its own, so neither does this. It is kept as a separate name because that is what
/// the API surface asks for, and because the two read differently at a call site: `balloc` is the
/// allocation, `fetch` is the same allocation when the caller only ever intends to fill the span it
/// hands back.
///
/// The upstream family also has a template form, `fetch<T>()`, which sizes the grant from the type and
/// raises an out-of-memory condition rather than returning empty ([facade-lib-fetch-in-2]). There is no
/// Rust analogue to port: `Chunk` is a byte span, so the caller states the size, and a generic entry
/// point would need a trivial-layout bound that buys nothing over `core::mem::size_of`.
#[must_use]
pub fn fetch_in(arena: &mut Arena, size: usize) -> Chunk {
    balloc_in(arena, size)
}

/// Leave a tombstone for a batch grant: the facade counterpart of upstream `retire`.
///
/// This is the deallocation half of the batch family, and the tombstone is the point of it. `dealloc_in`
/// calls `pop`, which passes the retire flag false and parks a whole idle grant for reuse; this calls
/// `ts_pop`, which passes it true, so the extent stays marked as recently freed rather than being handed
/// straight back out. Upstream's own comment for the function is the three-word phrase "leave a
/// tombstone" ([facade-lib-retire-in-1]), and the flag difference is the whole difference
/// ([facade-lib-retire-in-2]).
///
/// The return value says whether the arena accepted the pointer, where upstream reports a refusal by
/// raising instead ([facade-lib-retire-in-1]). This crate is a library over an allocator, not an
/// exception-throwing one, and its `dealloc_in` has no way to report a refusal at all, so a `bool` is
/// the honest Rust form: a bad pointer is an ordinary failure a caller can branch on.
///
/// A null pointer answers false, which is what upstream's own `ts_pop` answers for null, since it is
/// written `p && release(...)` ([facade-lib-retire-in-2]). Upstream's `retire` never reaches that
/// answer, because it tests `!ptr` first and returns quietly ([facade-lib-retire-in-1]). This function
/// keeps the observable form: a caller asking about null is told no, rather than being left to infer it.
///
/// # Deviations
///
/// 1. Upstream routes by owner: it looks the pointer up in the region directory, retires locally when the
///    arena owns it, and otherwise pushes the pointer into the owner's inbox for a foreign thread to
///    retire ([facade-lib-retire-in-3]). The local half is what this function does; the cross-thread
///    hand-off is reached through [`Arena::remote_free_handle`] / [`RemoteFree::free`], which pushes a
///    pointer into this arena's inbox and is drained by the owner. An owner mismatch on `retire_in` is a
///    `false` answer: core `release` refuses a region whose owner field names a different arena.
/// 2. There is no overload taking a Chunk. Upstream's chunk forms of `retire` all carry an alignment and
///    reduce to the pointer form by taking `.ptr` and dropping `.len` ([facade-lib-retire-in-4]); a batch
///    span a caller holds from `balloc_in` retires the same way, through its `ptr`, because the extent is
///    what `release` re-derives from region metadata rather than what the caller supplies. The aligned
///    variants belong to `aligned_balloc`, which this slice of the family does not port.
///
/// # Safety
/// `p` must be null or the start of a live batch grant of `arena` that the caller owns.
#[allow(
    clippy::needless_pass_by_value,
    reason = "mirrors the C retire(ptr) shape the ABI would call this with"
)]
pub unsafe fn retire_in(arena: &mut Arena, p: *mut u8) -> bool {
    if p.is_null() {
        return false;
    }
    // The claimed length is 0, which is what upstream's bare-pointer form passes: `ts_pop(byte *)` is
    // `release(p, 0, true)` ([facade-lib-retire-in-2]), so the extent comes from the region rather than
    // from a caller who may no longer remember it.
    //
    // SAFETY: `p` is a live grant of `arena` per the contract above, and `ts_pop` takes the owner scope
    // itself, which is the same reason `pop` is safe to call from `dealloc_in`.
    arena.ts_pop(p, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The layout used by most of the round-trip tests: a small, ordinary request.
    fn small() -> Layout {
        Layout::from_size_align(24, 8).unwrap()
    }

    /// Write a recognisable pattern across `len` bytes at `p`.
    ///
    /// # Safety
    /// As for a raw write: `p` must have `len` writable bytes.
    unsafe fn fill(p: *mut u8, len: usize) {
        for (i, byte) in unsafe { core::slice::from_raw_parts_mut(p, len) }.iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(7).wrapping_add(1);
        }
    }

    /// Whether `p` holds the pattern `fill` writes, for `len` bytes.
    ///
    /// # Safety
    /// `p` must have `len` readable bytes.
    unsafe fn matches(p: *const u8, len: usize) -> bool {
        unsafe { core::slice::from_raw_parts(p, len) }
            .iter()
            .enumerate()
            .all(|(i, &byte)| byte == (i as u8).wrapping_mul(7).wrapping_add(1))
    }

    /// The process arena is constructed through `Arena::new`, not left as the zeroed placeholder in
    /// `GLOBAL_ARENA`.
    ///
    /// The `with_arena` guard edit that drops the `!` (`galloc-wa-never-boots`) never enters the build branch,
    /// so `built` stays false and every entry reads `MaybeUninit::zeroed()` as an `Arena`. That value works for
    /// the single-worker allocation path by accident, but it violates the state's own initialisers: `remote_polls`
    /// is 0 instead of 1 and the cached-slot sentinels are null `NonNull`s rather than dangling ones. This cell
    /// states the invariant directly so the mutant is killed by what it breaks rather than passing on accident.
    #[test]
    fn process_arena_is_booted_with_new_state() {
        let layout = small();
        let p = Allocator::alloc(layout);
        assert!(!p.is_null(), "the process arena refused the first allocation");
        assert!(
            GLOBAL_ARENA.built.load(Ordering::Acquire),
            "the process arena answered without taking the build branch, so Arena::new never ran and the \
             zeroed placeholder was used"
        );
        // SAFETY: `built` is true and no other allocator work is running (the test harness is single-threaded).
        let arena = unsafe { (*GLOBAL_ARENA.arena.get()).assume_init_ref() };
        assert_eq!(
            arena.state.remote_polls, 1,
            "Arena::new's remote_polls initialiser was lost, so the process arena is not constructed state"
        );
        // SAFETY: `p` came from `Allocator::alloc(layout)` and is freed once here.
        unsafe { Allocator::dealloc(p) };
    }

    #[test]
    fn alloc_writes_reads_and_frees() {
        let layout = small();
        let p = Allocator::alloc(layout);
        assert!(!p.is_null());
        assert_eq!(unsafe { *p }, unsafe { *p }, "the block is readable");
        unsafe { fill(p, layout.size()) };
        assert!(unsafe { matches(p, layout.size()) });
        // A second block must not overlap the first, which is the property a run's slot table is for.
        let q = Allocator::alloc(layout);
        assert!(!q.is_null() && q != p);
        assert!(unsafe { matches(p, layout.size()) }, "the second grant clobbered the first");
        unsafe {
            Allocator::dealloc(p);
            Allocator::dealloc(q);
        };
    }

    /// Row 5: the clearing is the core's, and it covers the committed grant.
    ///
    /// Measured on this target: a 4096-byte request takes an 8184-byte usable
    /// grant, and after that block is freed a 5500-byte request is handed the
    /// same block again (`usable_size` 8184). So 2684 bytes of committed memory
    /// sit past the request. A facade that allocates and then zeroes
    /// `layout.size()` leaves those bytes dirty; `Arena::push_zeroed` does not,
    /// because it is the only place that can see the grant length. The fill is
    /// what makes this a test rather than a tautology - a first-touch page would
    /// read back zero either way.
    #[test]
    fn alloc_zeroed_clears_the_whole_grant_not_just_the_request() {
        let held = Layout::from_size_align(4096, 8).unwrap();
        let asked = Layout::from_size_align(5500, 8).unwrap();
        let mut h = Heap::new();

        let first = h.alloc(held).unwrap();
        let first_len = h.usable_size(first.as_ptr());
        assert_eq!(first_len, 8184, "measured: a 4096 request grants 8184");
        // SAFETY: `first_len` is this block's usable extent.
        unsafe { core::ptr::write_bytes(first.as_ptr(), 0xA5, first_len) };
        // SAFETY: `first` is live, owned, and not yet freed.
        unsafe { h.dealloc(first) };

        let again = h.alloc_zeroed(asked).unwrap();
        let again_len = h.usable_size(again.as_ptr());
        assert_eq!(again.as_ptr(), first.as_ptr(), "the freed block came back");
        assert_eq!(again_len, 8184, "with the same grant, not 5500");

        // SAFETY: `again_len` is this block's usable extent.
        let tail = unsafe {
            core::slice::from_raw_parts(again.as_ptr().add(asked.size()), again_len - asked.size())
        };
        assert!(
            tail.iter().all(|&b| b == 0),
            "{} committed bytes past the request stayed dirty",
            tail.iter().filter(|&&b| b != 0).count()
        );
        // SAFETY: `again` is live and owned.
        unsafe { h.dealloc(again) };
    }

    #[test]
    fn alloc_zeroed_arrives_zeroed() {
        let layout = Layout::from_size_align(200, 8).unwrap();
        let p = Allocator::alloc_zeroed(layout);
        assert!(!p.is_null());
        let bytes = unsafe { core::slice::from_raw_parts(p, layout.size()) };
        assert!(bytes.iter().all(|&b| b == 0));
        unsafe { Allocator::dealloc(p) };
    }

    /// The regression test for the header read: a zero-size block returns a pointer that is not a real address,
    /// and `GlobalAlloc` permits, arguably even expects, handing that pointer back to `dealloc`. Before the
    /// region directory guarded the read this dereferenced the word below an alignment constant.
    #[test]
    fn zero_size_block_round_trips_without_touching_memory() {
        for align in [1usize, 8, 32, 4096] {
            let layout = Layout::from_size_align(0, align).unwrap();
            let p = Allocator::alloc(layout);
            assert!(!p.is_null(), "a zero-size alloc must not report failure");
            assert_eq!(p as usize % align, 0, "dangling pointer must honour the alignment");
            // The reads first: both decode the header, so both are the fault site if unguarded.
            assert_eq!(Allocator::usable_size(p), 0, "nothing is usable behind a dangling pointer");
            assert!(!Allocator::owns(p));
            assert!(pointer_to_grant(p).is_null());
            unsafe { Allocator::dealloc(p) };
        }
    }

    #[test]
    fn realloc_grows_and_keeps_the_payload() {
        let old = Layout::from_size_align(32, 8).unwrap();
        let new = Layout::from_size_align(4096, 8).unwrap();
        let p = Allocator::alloc(old);
        unsafe { fill(p, old.size()) };
        let q = unsafe { Allocator::realloc(p, old, new) };
        assert!(!q.is_null());
        assert!(unsafe { matches(q, old.size()) }, "growth lost the payload");
        // The tail is writable, which is the point of growing. Written across the whole block rather than
        // byte-for-byte continued from the prefix, because `fill` restarts its counter where it is told to.
        unsafe { fill(q, new.size()) };
        assert!(unsafe { matches(q, new.size()) });
        unsafe { Allocator::dealloc(q) };
    }

    #[test]
    fn realloc_shrinks_and_keeps_the_prefix() {
        let big = Layout::from_size_align(4096, 8).unwrap();
        let tiny = Layout::from_size_align(16, 8).unwrap();
        let p = Allocator::alloc(big);
        unsafe { fill(p, big.size()) };
        let q = unsafe { Allocator::realloc(p, big, tiny) };
        assert!(!q.is_null());
        assert!(unsafe { matches(q, tiny.size()) }, "shrink lost the bytes that should survive");
        unsafe { Allocator::dealloc(q) };
    }

    #[test]
    fn realloc_shrinks_within_the_grant_without_moving() {
        // Row 4's promise is "shrink a block *in place*", so the byte-preservation test above is not enough on
        // its own: a copy-and-free implementation passes it. This asserts the address, which is what the
        // in-place arm at `realloc_in` actually promises. The bound is the same one the grow case uses
        // (`new_size + TAG_SIZE + align <= extent`), and a shrink only ever loosens it, so any smaller request
        // with unchanged alignment must land on the same pointer.
        let big = Layout::from_size_align(4096, 8).unwrap();
        let tiny = Layout::from_size_align(16, 8).unwrap();
        let p = Allocator::alloc(big);
        unsafe { fill(p, big.size()) };
        let q = unsafe { Allocator::realloc(p, big, tiny) };
        assert_eq!(p, q, "a shrink to the same alignment moved the block");
        assert!(unsafe { matches(q, tiny.size()) }, "shrink lost the bytes that should survive");
        unsafe { Allocator::dealloc(q) };
    }

    #[test]
    fn realloc_to_zero_frees_and_the_result_is_releasable() {
        let old = Layout::from_size_align(64, 8).unwrap();
        let zero = Layout::from_size_align(0, 8).unwrap();
        let p = Allocator::alloc(old);
        let q = unsafe { Allocator::realloc(p, old, zero) };
        assert!(!q.is_null() && q as usize % 8 == 0);
        assert!(!Allocator::owns(p), "the old block was not released");
        // `GlobalAlloc::realloc` promises the result is freeable with the new layout, and that layout has size
        // zero, so this hands a dangling pointer straight back to `dealloc`.
        unsafe { Allocator::dealloc(q) };
    }

    #[test]
    fn realloc_ptr_needs_no_old_layout() {
        let layout = Layout::from_size_align(64, 8).unwrap();
        let grow = Layout::from_size_align(5000, 8).unwrap();
        let p = Allocator::alloc(layout);
        unsafe { fill(p, layout.size()) };
        let q = unsafe { Allocator::realloc_ptr(p, grow) };
        assert!(!q.is_null());
        assert!(unsafe { matches(q, layout.size()) }, "pointer-only realloc lost the payload");
        // Growing through the header offset must keep the payload aligned for the request it now satisfies.
        assert_eq!(q as usize % 8, 0);
        unsafe { Allocator::dealloc(q) };
    }

    #[test]
    fn realloc_ptr_grows_within_the_grant_without_moving() {
        // The grant is larger than the request, so a modest grow fits inside it and returns the same address.
        // The bound is `new_size + TAG_SIZE + align <= extent`, and `usable_size` reports `extent - offset`, so
        // the largest in-place request is `usable_size - align` for a block whose header offset is `align`.
        // Asserting on that derived slack rather than on a guessed bin boundary is what keeps this a check on
        // the in-place arm and not on the class table; correctness never depends on the address staying put.
        let layout = Layout::from_size_align(64, 8).unwrap();
        let p = Allocator::alloc(layout);
        let room = Allocator::usable_size(p);
        assert!(room >= layout.size() + 8, "the grant gave no slack to grow into: {room}");
        let q = unsafe { Allocator::realloc_ptr(p, Layout::from_size_align(room - 8, 8).unwrap()) };
        assert_eq!(p, q, "a request inside the existing grant should not move");
        unsafe { Allocator::dealloc(q) };
    }

    #[test]
    fn grant_alignment_matches_the_layout() {
        for align in [1usize, 2, 4, 8, 16, 32, 64, 256, 4096, 65536] {
            let layout = Layout::from_size_align(40, align).unwrap();
            let p = Allocator::alloc(layout);
            assert!(!p.is_null(), "align {align} was refused");
            assert_eq!(p as usize % align, 0, "align {align} not satisfied");
            assert!(
                Allocator::usable_size(p) >= layout.size(),
                "usable {} is short of the {} requested",
                Allocator::usable_size(p),
                layout.size()
            );
            unsafe { fill(p, layout.size()) };
            assert!(
                unsafe { matches(p, layout.size()) },
                "align {align} payload overlaps its header"
            );
            unsafe { Allocator::dealloc(p) };
        }
    }

    #[test]
    fn owns_tracks_the_lifetime_of_a_block() {
        let layout = small();
        let p = Allocator::alloc(layout);
        assert!(Allocator::owns(p));
        assert!(Allocator::usable_size(p) >= layout.size());
        unsafe { Allocator::dealloc(p) };
        // After the free the same address must stop resolving to a live grant. If the block is recycled by a
        // later allocation this could read true again, so nothing allocates between the two assertions.
        assert!(!Allocator::owns(p), "a freed block still reads as live");
        assert_eq!(Allocator::usable_size(p), 0);
    }

    #[test]
    fn null_and_foreign_pointers_are_refused() {
        assert_eq!(Allocator::usable_size(core::ptr::null()), 0);
        assert!(!Allocator::owns(core::ptr::null()));
        assert!(pointer_to_grant(core::ptr::null()).is_null());
        // A live stack address is foreign, and the address below it is foreign too, so the directory answers
        // "not ours" without dereferencing anything.
        let local = 0u64;
        let p = core::ptr::from_ref(&local).cast::<u8>();
        assert_eq!(Allocator::usable_size(p), 0, "a stack address read as ours");
        assert!(!Allocator::owns(p));
        assert!(pointer_to_grant(p).is_null());
        // `realloc_ptr` on such a pointer must refuse rather than move it.
        assert!(unsafe { Allocator::realloc_ptr(p.cast_mut(), small()) }.is_null());
        // And a free must be ignored instead of corrupting anything.
        unsafe { Allocator::dealloc(p.cast_mut()) };
    }

    #[test]
    fn interior_pointers_are_not_blocks() {
        let layout = Layout::from_size_align(128, 8).unwrap();
        let p = Allocator::alloc(layout);
        // Zero the payload so a decoded start cannot accidentally name a real grant: what is under test is the
        // slot-boundary rule, not whether a stale pointer value happens to look valid.
        unsafe { core::ptr::write_bytes(p.add(TAG_SIZE), 0, layout.size() - TAG_SIZE) };
        for shift in [1usize, 8, 16, 33] {
            let interior = unsafe { p.add(shift) };
            assert!(!Allocator::owns(interior), "offset {shift} inside a grant read as a block");
            assert_eq!(Allocator::usable_size(interior), 0);
        }
        unsafe { Allocator::dealloc(p) };
    }

    #[test]
    fn grant_round_trips_through_pointer_to_grant() {
        let mut heap = Heap::new();
        let layout = Layout::from_size_align(96, 32).unwrap();
        let p = heap.alloc(layout).unwrap().as_ptr();
        let base = pointer_to_grant(p);
        assert!(!base.is_null());
        assert!((base as usize) < (p as usize), "the header sits below the payload");
        // `align == 32 == GRANT_ALIGN`, so the usable pointer is one grid step past a start that is already on
        // the grid: `round_up(base + 8, 32)` is `base + 32`.
        assert_eq!((p as usize) - (base as usize), 32, "grant start must be on the 32-byte grid");
        assert_eq!(base as usize % GRANT_ALIGN, 0);
        // The grant has to cover the header and the whole payload, and the reported extent is the arena's own
        // number for it rather than something the facade computed.
        assert!(
            heap.size_of_alloc(p) >= layout.size() + 32,
            "the arena's extent {} cannot hold a {} byte block with a 32 byte header",
            heap.size_of_alloc(p),
            layout.size()
        );
        // A second block decodes to a *different* start, so the tags name real distinct grants.
        let q = heap.alloc(layout).unwrap().as_ptr();
        assert_ne!(pointer_to_grant(q), base);
        unsafe { heap.dealloc(NonNull::new(q).unwrap()) };
        unsafe { heap.dealloc(NonNull::new(p).unwrap()) };
        assert_eq!(heap.size_of_alloc(p), 0, "extent survived the free");
    }

    #[test]
    fn large_request_takes_the_direct_path() {
        // Well past any run size, so this exercises the direct-grant arm of `release` rather than a slot.
        let layout = Layout::from_size_align(1 << 20, 4096).unwrap();
        let before = Allocator::total_usage();
        let p = Allocator::alloc(layout);
        assert!(!p.is_null());
        assert!(Allocator::usable_size(p) >= layout.size());
        assert!(
            Allocator::total_usage() >= before,
            "a megabyte grant did not show up in total_usage"
        );
        unsafe { fill(p, 4096) };
        assert!(unsafe { matches(p, 4096) });
        unsafe { Allocator::dealloc(p) };
        assert!(!Allocator::owns(p), "the direct grant was not released");
    }

    #[test]
    fn exhaustion_reports_the_layout_and_is_retryable() {
        // `allocate` refuses `n > usize::MAX >> 1` ([facade-lib-exhaustion-reports-the-l-1]) on its second line, before provisioning
        // and before boot, and the facade asks for `size + TAG_SIZE + align` = `size + 16` here. A `Layout` with
        // align 8 is valid up to `isize::MAX - 7`, so the sizes that are a legal *layout* and an illegal
        // *grant* run from `isize::MAX - 15` through `isize::MAX - 7`. `isize::MAX - 12` is in the middle of
        // that window. Picking the refusal this way makes it a property of the function rather than of how much
        // memory the machine has: the ceiling is checked before the arena is touched, so no mmap is attempted.
        let layout = Layout::from_size_align(isize::MAX as usize - 12, 8).unwrap();
        let err = Allocator::try_alloc(layout).expect_err("an impossible size was granted");
        assert_eq!(err.layout, layout, "the error lost the refused layout");
        assert!(err.is_oom());
        assert_eq!(
            alloc_err_to_string(&err),
            format!("fibmalloc: no room for {} bytes aligned to 8", layout.size())
        );
        assert!(Allocator::alloc(layout).is_null());
        // A zero-size refusal would not be worth retrying, which is the distinction `is_oom` documents.
        assert!(!AllocationError::new(Layout::from_size_align(0, 8).unwrap()).is_oom());
    }

    /// `AllocationError` is `Display`, which the no_std crate cannot exercise without a formatter helper.
    fn alloc_err_to_string(err: &AllocationError) -> String {
        use core::fmt::Write as _;
        let mut s = String::new();
        write!(&mut s, "{err}").unwrap();
        s
    }

    #[test]
    fn zero_size_try_alloc_succeeds() {
        // `is_oom` is documented as the difference between "retry after freeing" and "never satisfiable", and a
        // zero-size request is granted, so it must not be reported as an OOM if it ever is refused.
        let layout = Layout::from_size_align(0, 8).unwrap();
        let np = Allocator::try_alloc(layout).expect("a zero-size request was refused");
        assert_eq!(Allocator::usable_size(np.as_ptr()), 0);
        unsafe { Allocator::dealloc(np.as_ptr()) };
    }

    #[test]
    fn heap_is_independent_of_the_process_arena() {
        let mut heap = Heap::new();
        let layout = Layout::from_size_align(64, 8).unwrap();
        let p = heap.alloc(layout).expect("heap alloc refused");
        unsafe { fill(p.as_ptr(), layout.size()) };
        assert!(unsafe { matches(p.as_ptr(), layout.size()) });
        assert!(heap.owns(p.as_ptr()));
        assert!(heap.usable_size(p.as_ptr()) >= layout.size());
        // The process arena must not recognise another arena's block: this is the ownership test that makes
        // several heaps in one program safe.
        assert!(!Allocator::owns(p.as_ptr()), "two arenas agreed on one block");
        let grown = unsafe { heap.realloc(p, layout, Layout::from_size_align(300, 8).unwrap()) }
            .expect("heap realloc refused");
        assert!(unsafe { matches(grown.as_ptr(), layout.size()) }, "heap realloc lost the payload");
        unsafe { heap.dealloc(grown) };
        assert!(!heap.owns(grown.as_ptr()));
        assert!(heap.available_buffer() > 0 || heap.total_usage() > 0, "the heap mapped nothing");
    }

    #[test]
    fn heap_realloc_copy_always_moves_the_payload() {
        let mut heap = Heap::new();
        let old = Layout::from_size_align(48, 8).unwrap();
        let new = Layout::from_size_align(48, 8).unwrap();
        let p = heap.alloc(old).unwrap();
        unsafe { fill(p.as_ptr(), old.size()) };
        let q = unsafe { heap.realloc_copy(p, old, new) }.expect("copy realloc refused");
        assert!(unsafe { matches(q.as_ptr(), new.size()) });
        assert!(!heap.owns(p.as_ptr()), "the copy left the original live");
        unsafe { heap.dealloc(q) };
    }

    #[test]
    fn heap_release_spare_leaves_live_blocks_alone() {
        let mut heap = Heap::new();
        let layout = Layout::from_size_align(64, 8).unwrap();
        let keep = heap.alloc(layout).unwrap();
        unsafe { fill(keep.as_ptr(), layout.size()) };
        let transient = heap.alloc(layout).unwrap();
        unsafe { heap.dealloc(transient) };
        heap.release_spare();
        assert!(heap.owns(keep.as_ptr()), "release_spare reclaimed a live block");
        assert!(unsafe { matches(keep.as_ptr(), layout.size()) }, "payload lost across a trim");
        unsafe { heap.dealloc(keep) };
    }

    /// Row 9: the facade `Heap::release_spare` is the route to `Arena::release_spare`, and the witness that makes
    /// the route non-inert. The block-liveness cell above trims a heap whose spare is empty (a `Heap::new` with a
    /// 64-byte grant never parks one), so a mutant that replaces the forward with nothing still passes it: the
    /// field was already null. This cell parks a real spare at facade altitude (through `heap.arena.state`, the
    /// same seam the rest of the module reaches), then asserts (a) `spare.base` is null after the call, which is
    /// what a skipped forward leaves non-null, and (b) `window_count` is still 1 after a boot + park + release, which
    /// is what distinguishes the correct release from the wrong-target mutant (`self.arena.teardown();` drains every
    /// window and would take `window_count` to zero). Deliberately *not* asserting the released address through
    /// `va::carve`: the facade module runs multi-threaded and `va` is a process-global LIFO, so a concurrent heap's
    /// release could reorder the top of that stack; the field and the count are per-arena and race-free.
    #[test]
    fn heap_release_spare_routes_to_the_arena_release() {
        let mut heap = Heap::new();
        // Boot provisions one window so `window_count` is a witness of the *drain*: a `teardown()` mutant empties
        // `windows` and takes the count to 0, while the correct `release_spare` only clears `spare` and leaves the
        // boot window live. Without boot, the single prepared window is the one parked (its discard decrements the
        // count to zero in the correct run as well) and the count cannot separate the two mutants.
        assert!(heap.boot(), "one live window so the count is a witness");
        // Park a spare the way the core does: a full trimmed window discarded with recycle: true. FIB_UNITS * the
        // unit size is the window the `spare` arm accepts (`bytes == FIB_UNITS * FIB_UNIT` is one of its
        // preconditions), and MAX_RANK avoids the trim rule recomputing the flag off.
        let spare_base = unsafe {
            assert!(
                heap.arena.state.prepare_window(config::FIB_UNITS, topology::MAX_RANK),
                "a full window to park",
            );
            let mut head =
                heap.arena.state.windows.expect("prepare_window links what it published");
            let w = head.as_mut();
            assert_eq!(
                w.region.bytes,
                config::FIB_UNITS * config::FIB_UNIT,
                "the shape the spare arm needs"
            );
            let base = w.region.base;
            w.trim = true;
            // SAFETY: the just-published head window of this heap, live, owner thread; recycle: true routes the
            // backing to `spare`.
            heap.arena.state.discard_window(w, true);
            base
        };
        assert!(
            !heap.arena.state.spare.base.is_null() && heap.arena.state.spare.base == spare_base,
            "the park must succeed for the route to have anything to release",
        );
        assert_eq!(heap.arena.state.window_count, 1, "boot's window survives the park");
        heap.release_spare();
        assert!(
            heap.arena.state.spare.base.is_null(),
            "the facade route did not reach Arena::release_spare: the spare is still parked",
        );
        assert_eq!(
            heap.arena.state.window_count, 1,
            "the facade route tore the arena down rather than releasing the spare: the boot window is gone",
        );
    }

    #[test]
    fn many_blocks_survive_a_churn_cycle() {
        // Fifo reuse: allocate a batch, free every other one, then reallocate. Nothing handed out in the second
        // pass may alias a block still held from the first.
        let layout = Layout::from_size_align(40, 8).unwrap();
        let mut held = [core::ptr::null_mut::<u8>(); 64];
        for slot in &mut held {
            let p = Allocator::alloc(layout);
            assert!(!p.is_null());
            unsafe { fill(p, layout.size()) };
            *slot = p;
        }
        for (i, slot) in held.iter_mut().enumerate() {
            if i % 2 == 0 {
                unsafe { Allocator::dealloc(*slot) };
                *slot = core::ptr::null_mut();
            }
        }
        for slot in held.iter_mut() {
            if slot.is_null() {
                *slot = Allocator::alloc(layout);
                unsafe { fill(*slot, layout.size()) };
            }
        }
        for (i, &p) in held.iter().enumerate() {
            assert!(!p.is_null(), "slot {i} lost its block");
            assert!(
                unsafe { matches(p, layout.size()) },
                "slot {i} was handed out twice or overwritten"
            );
        }
        for &p in &held {
            unsafe { Allocator::dealloc(p) };
        }
    }
}

/// Row 7: the introspection answers are the payload, not the grant, and the difference is measured.
///
/// A 100-byte request with a 16-byte alignment takes an extent the facade chose, not 100 bytes, and the
/// payload starts above the grant start by the header plus whatever the alignment shifted. So the usable
/// size sits strictly between the request and the extent, and `usable < extent` alone cannot tell
/// "extent less the offset" from "extent less anything else". The exact equality against the two numbers
/// the port can see is what pins the subtraction, and it is the assertion that fails if the facade ever
/// answers with the whole grant.
#[test]
fn heap_introspection_reports_the_payload_not_the_grant() {
    let mut heap = Heap::new();
    assert!(heap.boot(), "boot failed");
    let layout = Layout::from_size_align(100, 16).unwrap();
    let p = heap.alloc(layout).expect("the arena refused a 100 byte request");
    let base = pointer_to_grant(p.as_ptr());
    assert!(!base.is_null(), "a live block must name its grant start");
    // The extent is the raw capacity the arena committed, read at the grant start. `Heap::size_of_alloc`
    // takes a *usable* pointer and walks back through the tag word, so the boundary itself has to be asked
    // of the core query, which is what the facade calls for the start it decoded.
    let extent = heap.arena.state.size_of_alloc(base.cast_const());
    assert_ne!(extent, 0, "the grant start must be recognised");
    let offset = (p.as_ptr() as usize) - (base as usize);
    assert!(offset >= TAG_SIZE, "the payload sits above the header");
    assert_eq!(
        heap.usable_size(p.as_ptr()),
        extent - offset,
        "usable bytes are the grant less the offset to the payload"
    );
    assert!(
        heap.usable_size(p.as_ptr()) < extent,
        "the report must be the payload, not the whole extent"
    );
    assert!(
        heap.usable_size(p.as_ptr()) >= layout.size(),
        "the payload must cover what was asked for"
    );
    assert!(heap.owns(p.as_ptr()));
    unsafe { heap.dealloc(p) };
    assert_eq!(heap.usable_size(p.as_ptr()), 0, "a freed block has no usable size");
    assert!(!heap.owns(p.as_ptr()), "a freed block is not owned");
}

/// Row 7: the two numbers a block's size query can answer are different numbers, and the facade reports
/// the smaller one.
///
/// The payload witness above pins the arithmetic (`extent - offset`) for one block. This one pins the
/// *relation* for a grant where the two cannot coincide: a 32-byte request on a 32-byte alignment takes a
/// 96-byte grant and starts 32 bytes into it, so the answers are 64 and 96, and no rounding of one into the
/// other produces the other. An accessor that answers the raw capacity - which is what the sibling method on the
/// same type does - fails the inequality; one that answers the request fails the exact value.
#[test]
fn payload_and_extent_are_different_numbers() {
    let mut heap = Heap::new();
    assert!(heap.boot(), "boot failed");
    let layout = Layout::from_size_align(32, 32).unwrap();
    let p = heap.alloc(layout).expect("the arena refused a 32 byte request");
    let payload = heap.usable_size(p.as_ptr());
    let extent = heap.size_of_alloc(p.as_ptr());
    // Measured on this profile: the 32/32 request takes a 96 byte grant (`32 + TAG_SIZE + 32` rounded up to the
    // bin grid) and the payload sits 32 bytes above the start, so the payload is 64.
    assert_eq!(extent, 96, "the grant carries the header and the alignment slack");
    assert_eq!(payload, extent - 32, "the payload is the grant less the offset");
    assert_ne!(payload, extent, "the two size queries must not collapse to one answer");
    unsafe { heap.dealloc(p) };
    assert_eq!(
        (heap.usable_size(p.as_ptr()), heap.size_of_alloc(p.as_ptr())),
        (0, 0),
        "both read as gone after the free"
    );
}

/// Row 7: the queries are reads. A class slot that the report *consumed* would answer correctly once and
/// zero thereafter, which no single-value assertion can see, so the same question is asked twice here and
/// the whole snapshot is taken twice more after that.
#[test]
fn usage_queries_do_not_consume_the_ledger() {
    let mut heap = Heap::new();
    assert!(heap.boot(), "boot failed");
    let layout = Layout::from_size_align(1024, 8).unwrap();
    let p = heap.alloc(layout).expect("the arena refused a 1 KiB request");
    let snap = |h: &Heap| {
        (h.total_usage(), h.available_buffer(), h.usable_size(p.as_ptr()), unsafe {
            h.arena.state.total_usage_of_class(4096)
        })
    };
    let first = snap(&heap);
    assert_ne!(first.2, 0, "setup: the block is live");
    for _ in 0..4 {
        assert_eq!(snap(&heap), first, "a repeated query changed the answer");
    }
    unsafe { heap.dealloc(p) };
}
