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
pub use fibmalloc_core::arena::{Arena, ArenaState, Chunk, HintTable, HotSlot, RunHint};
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

/// The grant start for a pointer this facade handed out.
///
/// Does not validate, so use [`is_ours`] to ask whether the answer means anything. Reading the word below a
/// pointer is what every header-based allocator does in `free`, so a caller that passes a pointer it did not
/// obtain from here is already out of contract.
fn grant_of(p: *mut u8) -> *mut u8 {
    // SAFETY: `p` is at least `TAG_SIZE` past a live grant when it came from `tag`, which is the contract on
    // every caller in this crate and in the ABI crate.
    unsafe { core::ptr::read((p as usize - TAG_SIZE) as *const usize) as *mut u8 }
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

/// The grant start behind a usable pointer.
///
/// Public because the C ABI needs it for `free` and for `malloc_usable_size`, and duplicating the arithmetic
/// there would mean duplicating the bug if it is ever wrong.
///
/// # Safety
/// `p` must be at least `TAG_SIZE` bytes into a mapped region. This reads the word immediately below `p`, so a
/// pointer near the bottom of a mapping, or one that is not a pointer at all, is a fault rather than a refusal.
#[must_use]
pub unsafe fn pointer_to_grant(p: *mut u8) -> *mut u8 {
    grant_of(p)
}

/// Whether `state` recognises `p` as a block this facade handed out.
///
/// The test runs on the decoded start, not on `p`: a grant start is a whole-run slot boundary or a direct
/// region base, and `size_of_alloc` reports 0 for anything else, including an interior pointer. So a pointer
/// from another allocator decodes to a word that is very unlikely to name a live block of this arena, and a
/// double free decodes to a start whose extent is now 0 because the block was handed back. The check is a
/// heuristic against a wild pointer, not a proof: reading the word below an arbitrary address is undefined for
/// an address that is not mapped, exactly as it is in glibc's `free`.
///
/// # Safety
/// `p` must be at least `TAG_SIZE` bytes into a mapped region, as for [`pointer_to_grant`].
#[must_use]
pub unsafe fn is_ours(state: &ArenaState, p: *const u8) -> bool {
    // SAFETY: same requirement on `p`, which the caller already gave this function.
    unsafe { usable_size(state, p) != 0 }
}

/// Usable bytes behind a usable pointer, or 0 when the arena does not recognise it.
///
/// This is what `malloc_usable_size` reports, and it is deliberately the usable payload rather than the grant
/// extent: the header and the alignment slack above the start belong to the facade, not to the caller.
///
/// # Safety
/// `p` must be at least `TAG_SIZE` bytes into a mapped region, as for [`pointer_to_grant`]. A pointer this
/// facade never handed out is allowed and returns 0 provided the read itself is safe.
#[must_use]
pub unsafe fn usable_size(state: &ArenaState, p: *const u8) -> usize {
    if p.is_null() {
        return 0;
    }
    // The decoded start is only meaningful when `p` came from `tag`, which is the contract stated on the public
    // entry points; `grant_of` is the internal read and carries no `unsafe` of its own.
    let base = grant_of(p as *mut u8) as *const u8;
    let extent = state.size_of_alloc(base);
    if extent == 0 {
        return 0;
    }
    match header_of(p, base, extent) {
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

/// Return a block to `arena`, given its usable pointer.
///
/// The extent comes from the arena's own metadata rather than the caller's word for it, which is the
/// bare-pointer form upstream's `pop(byte *)` uses and the only form available to a pointer-only `free`.
///
/// A pointer the arena does not recognise is dropped without touching the bookkeeping. That is a refusal of a
/// wild or already-freed pointer, which is undefined behaviour in C and in Rust both; the check exists so the
/// undefined behaviour stays confined to reading one word instead of extending to corrupting a live run.
///
/// # Safety
/// `p` must be null or at least `TAG_SIZE` bytes into a mapped region, because the grant start is read from the
/// word below it.
pub unsafe fn dealloc_in(arena: &mut Arena, p: *mut u8) {
    if p.is_null() {
        return;
    }
    // SAFETY: upheld by the contract above.
    let base = grant_of(p);
    if arena.state.size_of_alloc(base) == 0 {
        return;
    }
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
    if old.size() != 0 {
        // SAFETY: `src` is a tagged block of this facade, so the word below it is readable, and this is the
        // same contract the caller gave `copy_into`.
        unsafe { dealloc_in(arena, src) };
    }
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
/// # Safety
/// `p` must be null, or a live tagged block of `arena` whose usable extent is at least `old.size()`.
#[must_use]
pub unsafe fn realloc_in(arena: &mut Arena, p: *mut u8, old: Layout, new: Layout) -> *mut u8 {
    if new.size() == 0 {
        // SAFETY: `p` satisfies this function's contract, which is what `dealloc_in` asks for.
        unsafe { dealloc_in(arena, p) };
        return dangling(new);
    }
    if old.size() == 0 {
        return alloc_in(arena, new);
    }
    if p.is_null() {
        return alloc_in(arena, new);
    }
    // SAFETY: `p` is a live tagged block, per the contract above.
    let base = grant_of(p);
    let extent = arena.state.size_of_alloc(base);
    let Some(need) = grant_bytes(new.size(), new.align()) else {
        return core::ptr::null_mut();
    };
    let in_place = extent != 0
        && need <= extent
        && new.align() == old.align()
        && header_of(p, base, extent).is_some();
    if in_place {
        // Same start, same alignment, so `tag` would recompute the very pointer we were given and the payload
        // needs no move. Returning `p` keeps the header word correct as written, too.
        return p;
    }
    // SAFETY: `p` is a live tagged block with at least `old.size()` usable bytes, which is `copy_into`'s
    // contract and the one this function was given.
    unsafe { copy_into(arena, p, old, new) }
}

/// Resize against `arena` when the caller has a pointer and a *new* layout but no old layout.
///
/// This is the shape C's `realloc` has: it knows the pointer and the requested size, and nothing else, so the
/// old extent is read back from the arena. The old alignment is not recoverable exactly, and it is not needed:
/// the payload pointer's own alignment is a lower bound on what the block was created to satisfy, which is
/// enough to decide whether the existing grant can be kept.
///
/// Returns null on failure, including for a pointer the arena does not recognise, and leaves `p` owned by the
/// caller in every failure case.
///
/// # Safety
/// `p` must be null or at least `TAG_SIZE` bytes into a mapped region. A pointer the arena does not know is
/// handled, but the read that decides so has to be safe.
#[must_use]
pub unsafe fn realloc_from_ptr(arena: &mut Arena, p: *mut u8, new: Layout) -> *mut u8 {
    if p.is_null() {
        return alloc_in(arena, new);
    }
    if new.size() == 0 {
        // SAFETY: `p` meets the read requirement above, which is what `dealloc_in` needs.
        unsafe { dealloc_in(arena, p) };
        return core::ptr::null_mut();
    }
    // SAFETY: `p` is at least `TAG_SIZE` into a mapped region, per the contract above.
    let base = grant_of(p);
    let extent = arena.state.size_of_alloc(base);
    let Some(offset) = header_of(p as *const u8, base as *const u8, extent) else {
        // Not ours, or ours but with no room for the payload the header claims. Refuse without touching it.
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
    // SAFETY: `p` is a block this facade handed out, so the word below it is readable.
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
    #[must_use]
    pub fn alloc_zeroed(layout: Layout) -> *mut u8 {
        let p = Self::alloc(layout);
        if !p.is_null() && layout.size() != 0 {
            // SAFETY: `alloc_in` returned a live block with `layout.size()` writable bytes at `p`, and the
            // header sits below `p`, so zeroing exactly `size` bytes cannot clobber it.
            unsafe { core::ptr::write_bytes(p, 0, layout.size()) };
        }
        p
    }

    /// Free a block obtained from the process arena.
    ///
    /// # Safety
    /// `ptr` must be null or a live block handed out by this allocator, and not previously freed.
    pub unsafe fn dealloc(ptr: *mut u8) {
        // SAFETY: `dealloc_in` reads the tag word below `ptr`, which is mapped because `ptr` is a live block.
        Self::with_arena(|arena| unsafe { dealloc_in(arena, ptr) });
    }

    /// Resize from a pointer and a new layout, with the old extent read back from the arena.
    ///
    /// The entry point for callers that do not track sizes, which is what a C `realloc` is. See
    /// [`realloc_from_ptr`] for what it can and cannot promise about alignment.
    ///
    /// # Safety
    /// `ptr` must be null or at least `TAG_SIZE` bytes into a mapped region. A pointer this allocator never
    /// handed out is refused with a null return, but the read that decides so must be safe.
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
    ///
    /// # Safety
    /// `ptr` must be null or at least `TAG_SIZE` bytes into a mapped region.
    #[must_use]
    pub unsafe fn usable_size(ptr: *const u8) -> usize {
        // SAFETY: same requirement as this function states, forwarded to the crate-level helper.
        Self::with_arena(|arena| unsafe { usable_size(&arena.state, ptr) })
    }

    /// Whether the process arena recognises `ptr` as one of its blocks.
    ///
    /// # Safety
    /// `ptr` must be null or at least `TAG_SIZE` bytes into a mapped region.
    #[must_use]
    pub unsafe fn owns(ptr: *const u8) -> bool {
        // SAFETY: `usable_size` needs what this function was already given.
        unsafe { Self::usable_size(ptr) != 0 }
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
        // SAFETY: `GlobalAlloc`'s contract is that `ptr` came from `alloc` and is not yet freed, which is what
        // the inherent method asks for.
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

    /// Allocate and zero.
    pub fn alloc_zeroed(&mut self, layout: Layout) -> Result<NonNull<u8>, AllocationError> {
        let p = alloc_in(&mut self.arena, layout);
        match NonNull::new(p) {
            Some(np) => {
                if layout.size() != 0 {
                    // SAFETY: a live block of `layout.size()` writable bytes, with the header below `p`.
                    unsafe { core::ptr::write_bytes(np.as_ptr(), 0, layout.size()) };
                }
                Ok(np)
            }
            None => Err(AllocationError { layout }),
        }
    }

    /// Free a block this heap granted.
    ///
    /// # Safety
    /// `ptr` must be a live block of this heap, not previously freed.
    pub unsafe fn dealloc(&mut self, ptr: NonNull<u8>) {
        // SAFETY: the contract above is exactly what `dealloc_in` requires.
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
    ///
    /// # Safety
    /// `ptr` must be null or at least `TAG_SIZE` bytes into a mapped region.
    #[must_use]
    pub unsafe fn usable_size(&self, ptr: *const u8) -> usize {
        // SAFETY: same requirement, forwarded to the crate-level helper.
        unsafe { usable_size(&self.arena.state, ptr) }
    }

    /// Whether `ptr` is a live block of this heap.
    ///
    /// # Safety
    /// `ptr` must be null or at least `TAG_SIZE` bytes into a mapped region.
    #[must_use]
    pub unsafe fn owns(&self, ptr: *const u8) -> bool {
        // SAFETY: `usable_size` needs what this function was already given.
        unsafe { self.usable_size(ptr) != 0 }
    }

    /// The grant extent behind `ptr`, which is the raw capacity the arena committed for the block. Zero means
    /// the pointer is not one of this heap's blocks.
    ///
    /// # Safety
    /// `ptr` must be at least `TAG_SIZE` bytes into a mapped region, because the grant start is read from the
    /// word below it.
    #[must_use]
    pub unsafe fn size_of_alloc(&self, ptr: *const u8) -> usize {
        // The read itself is internal; the contract that makes it sound is stated above.
        let base = grant_of(ptr as *mut u8);
        self.arena.state.size_of_alloc(base as *const u8)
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
