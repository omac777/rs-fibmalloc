//! Regions: the address ranges a window or direct allocation is backed by, and the lookup that turns a
//! pointer back into its owning region.
//!
//! Port of `fib_region.hpp` (`a7d1b67`). Phase 3 of the plan; this is where the port's first `unsafe` lives,
//! because address translation cannot be expressed without syscalls.
//!
//! # The two-level address map
//!
//! A `free` is handed a bare pointer and has to find the region that owns it. Upstream does that two ways:
//!
//! * **Flat table** (`REGIONS`) for anything inside the 256 GiB reservation. The offset from the base,
//!   divided by `SHEET_ALIGN`, is directly the table index. One acquire load, no search. The table itself is
//!   private on purpose: callers go through [`lookup`], and a reachable handle to the raw slots would let code
//!   read a `Region` whose backing range has already been released.
//! * **Radix directory** ([`Radix`]) for regions the reservation could not supply. A one-level index would
//!   need a slot per possible address, so it is a sparse 256-way tree over the sheet-granule address space.
//!
//! Both paths end in the same membership test, `addr - region.base < region.bytes`, and that test is what
//! makes the answer meaningful: a region can be published for a range larger than the bytes actually
//! accessible within it.
//!
//! # Publication and mutation discipline
//!
//! [`Region`] fields are written once by [`back`] before the region reaches [`publish`], and the publish
//! store is a Release, so an Acquire load that finds the pointer also sees every field. The one exception is
//! [`Region::frozen`], which [region-top-1] sets after publication. Upstream keeps that a plain `bool`
//! because the write happens under the owning arena's exclusive gate; this port makes it an `AtomicBool`
//! anyway, following the finding in `docs-sam/fibmalloc-micron-dependency-sam.md` that 44 live `atom::*`
//! sites sit on non-atomic storage and that a porter must fix the storage, not just the access.
//!
//! # The hazard this module cannot remove
//!
//! [region-top-2] carries the warning "readers walk the directory without a lock so keep its pages
//! mapped", and that is not a style note. A reader that has loaded a [`Region`] pointer is not protected from
//! the region's storage being reused afterwards: the bounds test at the end of [`lookup`] reads `base` and
//! `bytes` from memory the owner may already have recycled. Upstream lives with this because regions are
//! embedded in the very allocations they describe, so they outlive the mapping. A Rust port inherits the
//! problem rather than solving it with types, because the borrow checker cannot see through an address the
//! kernel handed out. [`unback`] therefore documents what a caller must guarantee instead.

// Phase 3 is where `unsafe` legitimately appears: address translation is syscalls, and `libc` cannot be
// reached without them. The allow is per-module, not crate-wide, so that config.rs, topology.rs and
// tree.rs keep failing if anyone introduces unsafe there. Every block below still carries a SAFETY
// comment, which is the requirement the gate is really checking.
#![allow(unsafe_code, reason = "mmap/munmap/mprotect are unavoidable for address translation")]
use crate::config::{
    FIB_GUARD, PAGE_SIZE, SHEET_ALIGN, SHEET_ALIGN_LOG2, SHEET_ALIGN_MASK, VA_FREE_GRANULES,
    VA_RESERVATION_SIZE,
};
use crate::sync::{Guard, SpinLock};
use crate::va;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};

/// Opaque handle for the owning arena: `__arena *` upstream ([region-top-3]), a forward declaration, so
/// the pointee's layout is deliberately unknown and `c_void` states that. An earlier draft of this note
/// promised phase 4 would repoint the alias at `Arena`. That repoint compiles, and is still not wanted: all
/// nine upstream reads of `owner` are identity comparisons against `this` ([region-top-4], [region-top-4], [region-top-4])
/// the other fifteen occurrences are `__fib_gate::owner` declarations, comments, or one diagnostic string, and
/// `__fib_unback` never reads it. [`Region::owner`] carries the nullability upstream gets from `owner{}`.
pub type Owner = core::ptr::NonNull<core::ffi::c_void>;

/// An address range backing windows or direct allocations. `struct __fib_region` ([region-top-5]).
///
/// `Debug` is manual rather than derived because a raw `base` address is the single most useful field to see
/// and a derived impl prints it as an opaque pointer with no context.
pub struct Region {
    /// The arena that owns this range. `owner`. Nullable, because upstream value-initialises it
    /// (`__arena *owner{}`, [region-top-6]) and a window that has been declared but not yet backed
    /// genuinely has no owner. A `NonNull` here would need a fake address to express that state, which is
    /// worse than naming it.
    pub owner: Option<Owner>,
    /// First accessible byte. `base`. Sheet-aligned for ranges outside the reservation.
    pub base: *mut u8,
    /// Accessible bytes, i.e. what `mprotect` actually made writable. `bytes`.
    pub bytes: usize,
    /// Reserved bytes, always `bytes` rounded up to a whole number of granules. `reservation`.
    pub reservation: usize,
    /// Backing for individual large allocations rather than a window. `direct`.
    pub direct: bool,
    /// Reclaimed from outside the reservation. Chooses flat-table vs radix publication. `outside`.
    pub outside: bool,
    /// Set after publication by the owning arena; see the module note on why this one is atomic. `frozen`.
    pub frozen: AtomicBool,
}

impl core::fmt::Debug for Region {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Region")
            .field("owner", &self.owner)
            .field("base", &self.base)
            .field("bytes", &self.bytes)
            .field("reservation", &self.reservation)
            .field("direct", &self.direct)
            .field("outside", &self.outside)
            .field("frozen", &self.frozen.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

/// The flat lookup table: one slot per sheet granule in the reservation. `__fib_regions` ([region-fmt-1]).
///
/// 131072 entries of 8 bytes = 1 MiB of `.bss`, zero-initialised, which is what the `null == never published`
/// reading relies on.
static REGIONS: [AtomicPtr<Region>; VA_FREE_GRANULES] =
    [const { AtomicPtr::new(core::ptr::null_mut()) }; VA_FREE_GRANULES];

/// `((64 - 21 - 1) / 8) * 8` = 40 on riscv64: the shift of the root level. `__fib_top_shift` ([region-fmt-2]).
///
/// The `- 1` matters. Without it `(64 - 21) / 8 * 8` gives 40 as well for these constants, but at a
/// `SHEET_ALIGN_LOG2` that already divides by 8 it would push the top level one granule too far and the
/// walker would read past the address space it can name.
//
// `usize::BITS` is a `u32` and `SHEET_ALIGN_LOG2` is spelled `u32`, so the arithmetic is already `u32` and no
// cast belongs here. An `as u32` would be a silent no-op today and a wrong truncation the day the operands
// widen, which is worse than having nothing there at all.
pub const TOP_SHIFT: u32 = ((usize::BITS - SHEET_ALIGN_LOG2 - 1) / 8) * 8;

/// Six levels: 40, 32, 24, 16, 8, 0. Pinned by a test so a config change that moves `TOP_SHIFT` shows up as a
/// failure rather than as a silently shallower tree.
const _: () = assert!(TOP_SHIFT == 40);

/// One 256-way level of the sparse directory for out-of-reservation addresses. `struct __fib_radix` ([region-fmt-3]).
///
/// Two arrays because they hold different things: `entry` is the value a reader acts on (either a nested
/// directory address or a region pointer tagged in the low bit), while `child` is the owner's record of what
/// it allocated. Keeping them separate is what lets `entry` be atomic without a lock.
pub struct Radix {
    /// Per-slot value, 0 for empty. A set low bit means "region pointer minus one", i.e. a leaf.
    entry: [AtomicUsize; 256],
    /// The allocated subdirectory for each slot. `child`.
    child: [AtomicPtr<Radix>; 256],
}

impl Radix {
    /// A fresh, all-empty directory. Const, because the root is a `static`.
    const fn new() -> Self {
        Self {
            entry: [const { AtomicUsize::new(0) }; 256],
            child: [const { AtomicPtr::new(core::ptr::null_mut()) }; 256],
        }
    }
}

/// Reports occupancy rather than contents.
///
/// Not derived: a directory is 512 atomic slots whose values are addresses, so a dump is both unreadable and
/// misleading without knowing the tree level. What an inspector wants is how full this node is.
impl core::fmt::Debug for Radix {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let used = self.entry.iter().filter(|e| e.load(Ordering::Relaxed) != 0).count();
        let children = self.child.iter().filter(|c| !c.load(Ordering::Relaxed).is_null()).count();
        f.debug_struct("Radix")
            .field("used_slots", &used)
            .field("allocated_children", &children)
            .finish_non_exhaustive()
    }
}

// One directory is exactly one page, which is what makes the `mmap(sizeof(Radix))` in `index_range` land on a
// page boundary without rounding. If a field change breaks this, the allocation and the comment are both wrong.
const _: () = assert!(size_of::<Radix>() == PAGE_SIZE);

/// Root of the out-of-reservation directory. `__fib_outside_root` ([region-fmt-4]).
///
/// A `static` rather than a heap allocation, because it must exist before the first `back()` and must never
/// be freed: readers do not lock.
static OUTSIDE_ROOT: Radix = Radix::new();

/// Guards directory mutation. `__fib_radix_lock` ([region-fmt-5]).
///
/// Writers only; readers deliberately do not take it, which is the whole reason `entry` is atomic.
static RADIX_LOCK: SpinLock = SpinLock::new();

/// `__fib_map` ([region-fmt-6]). Returns null on failure rather than `MAP_FAILED`, so callers never compare against
/// a sentinel that happens to be `-1` and could alias a real address on another platform.
///
/// `prot` must be a `libc::PROT_*` combination and `len` nonzero. Neither is a soundness precondition - a bad
/// value just makes the syscall fail, which this reports as null - but both are contract the callers rely on
/// for the mapping to be usable.
///
/// Crate-visible rather than module-private, because upstream declares this `inline` in `fib_region.hpp` and
/// `arena.hpp` calls it directly and not only through [`back`]: [region-fmt-7] maps a standby, and [region-fmt-7], [region-fmt-7]
/// [region-fmt-8] unmap the standby, window and direct objects. Module privacy here was an accident of where the
/// function happened to be written, not a boundary the C++ has. It stays `pub(crate)` and not `pub`: the
/// contract on `prot` and `len` is enforced by callers in this crate, and an outside caller could not be
/// trusted to pair `unmap` with a mapping it owns.
pub(crate) fn map(len: usize, prot: i32) -> *mut u8 {
    // SAFETY: `mmap` is a syscall that changes kernel address-space state the compiler cannot see, so it needs
    // an unsafe block even though it is not memory-unsafe from Rust's side. The return value is checked against
    // MAP_FAILED before anything is derived from it, and it is never dereferenced here.
    unsafe {
        let p = libc::mmap(
            core::ptr::null_mut(),
            len,
            prot,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        );
        if p == libc::MAP_FAILED { core::ptr::null_mut() } else { p.cast() }
    }
}

/// `__fib_unmap` ([region-map-1]).
///
/// `p`/`bytes` must denote a mapping this process owns, exactly. A partial or mismatched range fragments the
/// mapping rather than failing cleanly, which is a correctness contract on the caller, not a soundness one:
/// nothing here dereferences `p`.
///
/// Crate-visible for the same reason as [`map`], and with the same limit: [region-map-2] unmap
/// directly. Callers outside this crate would have no way to prove the range is one they own.
pub(crate) fn unmap(p: *mut u8, bytes: usize) {
    if !p.is_null() && bytes != 0 {
        // SAFETY: syscall with no effect on Rust-owned memory. The null and zero guards above keep the call
        // away from the two argument shapes munmap is documented to reject rather than act on.
        unsafe {
            libc::munmap(p.cast(), bytes);
        }
    }
}

/// Mark a leaf entry: region pointer with the low bit set. `reinterpret_cast<uintptr_t>(&range) | 1u`.
///
/// Not a `const fn`: casting a pointer to an integer is not allowed during const evaluation, so this can only
/// run on a real address. The alignment requirement below is what makes the tag decodable.
fn tag(ptr: *const Region) -> usize {
    (ptr as usize) | 1
}

const _: () = assert!(align_of::<Region>() >= 2);

/// Recursively write or clear a range in the directory. `__fib_index_range` ([region-tag-1]).
///
/// `value` is the tagged leaf pointer, or 0 to clear. Subdirectories are only ever created when `value` is
/// nonzero, so a clear walks an existing tree without growing it.
///
/// # Safety
///
/// Allocates directory pages with `mmap` and stores their addresses as bare `usize` in `entry`, which is what
/// lets a lock-free reader interpret a single word as either a nested directory or a region. Requires
/// `out` to be a live directory and `first`/`count` to name sheet-granule numbers within the addressable
/// space.
unsafe fn index_range(out: &Radix, shift: u32, first: usize, count: usize, value: usize) -> bool {
    let mut first = first;
    let mut count = count;
    while count != 0 {
        // A level-0 leaf spans one granule, so `span` never needs more than the width of a pointer.
        let span = 1usize << shift;
        // Fill only up to the next boundary at this level, so a partial range descends instead of overwriting
        // a sibling that is already owned by something else.
        let part = usize::min(count, span - (first & (span - 1)));
        let index = (first >> shift) & 255;
        let entry = &out.entry[index];
        if part == span {
            // A whole subtree collapses into one word. This is the point of the design: one entry can cover
            // an aligned run of granules without materialising the levels below it.
            //
            // On clear (`value == 0`) a reader must still find the subdirectory this slot points at, so the
            // entry is repointed at `child` rather than zeroed: the tree keeps its shape and only the leaf
            // marking disappears.
            let keep =
                if value != 0 { value } else { out.child[index].load(Ordering::Relaxed) as usize };
            entry.store(keep, Ordering::Release);
        } else {
            let mut next = out.child[index].load(Ordering::Relaxed);
            if next.is_null() && value != 0 {
                next = map(size_of::<Radix>(), libc::PROT_READ | libc::PROT_WRITE).cast();
                if next.is_null() {
                    return false;
                }
                // Published as `entry` below, which is why the child slot is written first: a reader that
                // reaches the new directory through `entry` must also see it recorded here.
                out.child[index].store(next, Ordering::Relaxed);
                entry.store(next as usize, Ordering::Release);
            }
            if !next.is_null() {
                // SAFETY: `next` came from `map` above or from a previous call that mapped it, and Radix has
                // no invariants that a partially-written state could violate beyond its own zeroes.
                let descended = unsafe { &*next };
                // `shift` is u32 rather than the C++ `int`, so the level-0 case must be proven rather than
                // left to a signed loop condition: at shift 0 the span is one granule and `part` is always
                // 1, so `part == span` and this branch is unreachable. Checked anyway, because a wrapped
                // `0 - 8` would shift by a nonsense amount instead of failing.
                let Some(inner) = shift.checked_sub(8) else {
                    return false;
                };
                // SAFETY: recursive descent into a directory this loop just read out of a live slot, so the
                // same no-unmap-while-reachable rule applies. `inner` is `shift - 8` and shift was proven
                // nonzero by the checked_sub above.
                if !unsafe { index_range(descended, inner, first, part, value) } {
                    return false;
                }
            }
        }
        first += part;
        count -= part;
    }
    true
}

/// Make a region findable, or undo it. `__fib_publish` ([region-index-range-1]).
///
/// Returns false when an out-of-reservation region could not get its directory pages.
///
/// # Safety
///
/// Publishes `region` into global state that other threads read without a lock, so `region` must be live for
/// as long as it is published, and its `base`/`reservation` must describe a mapping it actually owns.
pub unsafe fn publish(region: &Region, active: bool) -> bool {
    let addr = region.base as usize;
    let count = region.reservation >> SHEET_ALIGN_LOG2;
    if !region.outside {
        let base = va::base() as usize;
        // Upstream computes this without a null check on the base, which is safe there only because the
        // carve that produced this region already forced the reservation to exist. Keeping that reasoning
        // explicit rather than inheriting the assumption: a null base would wrap to a huge index.
        if base == 0 {
            return false;
        }
        let first = (addr - base) >> SHEET_ALIGN_LOG2;
        // The table is exactly VA_FREE_GRANULES long, so a run that reaches the end of the reservation must
        // not index past it. Upstream would write out of bounds here; checked instead, with checked_add so a
        // huge reservation length cannot wrap the bound check into passing.
        let Some(end) = first.checked_add(count) else {
            return false;
        };
        if end > VA_FREE_GRANULES {
            return false;
        }
        let value =
            if active { region as *const Region as *mut Region } else { core::ptr::null_mut() };
        for slot in &REGIONS[first..first + count] {
            slot.store(value, Ordering::Release);
        }
        return true;
    }
    let _guard = Guard::new(&RADIX_LOCK);
    let value = if active {
        // SAFETY of the tag: `Region` is at least 2-byte aligned, so the low bit is free.
        tag(region as *const Region)
    } else {
        0
    };
    // SAFETY: the caller guarantees `region` outlives its published life, which is what makes the tagged
    // pointer meaningful to a reader; OUTSIDE_ROOT is a live static.
    unsafe { index_range(&OUTSIDE_ROOT, TOP_SHIFT, addr >> SHEET_ALIGN_LOG2, count, value) }
}

/// The cold path: walk the sparse directory. `__fib_lookup_outside` ([region-publish-1]).
///
/// Every read is an Acquire load paired with the Release store in [`index_range`], and that pairing is the
/// only synchronisation a reader gets: no lock, so a directory page must never be unmapped while a walk
/// could still reach it.
fn lookup_outside(addr: usize) -> *const Region {
    let mut dir: *const Radix = &raw const OUTSIDE_ROOT;
    let key = addr >> SHEET_ALIGN_LOG2;
    let mut shift = TOP_SHIFT;
    loop {
        // SAFETY: `dir` is either the static root or a pointer that came out of an `entry` slot published by
        // `index_range`, which only ever stores mmap'd directory pages. Those pages are never unmapped, per
        // the module's no-unmap-while-reachable rule.
        // `shift` is `u32` and `key` is `usize`, so the masked result is already a `usize`.
        let entry = unsafe { &*dir }.entry[(key >> shift) & 255].load(Ordering::Acquire);
        if entry == 0 {
            return core::ptr::null();
        }
        if entry & 1 != 0 {
            // Untag by subtraction rather than clearing the bit: the tag is added as `| 1` only because a
            // Region pointer is even, so `- 1` is its exact inverse.
            return (entry - 1) as *const Region;
        }
        dir = entry as *const Radix;
        if shift == 0 {
            // A directory reached at level 0 holds no further answer; upstream's for-loop ends here too.
            return core::ptr::null();
        }
        shift -= 8;
    }
}

/// Find the region owning `p`, or null. `__fib_lookup` ([region-lookup-outside-1]).
///
/// The final bounds test is not redundant with the table hit. A region is published across its whole
/// `reservation`, but only `bytes` of that is accessible, so a pointer landing in the padding tail must still
/// read as unknown. It is also the only guard against a stale entry.
pub fn lookup(p: *const u8) -> *const Region {
    let addr = p as usize;
    let base = va::base() as usize;
    let off = addr.wrapping_sub(base);
    let r = if base != 0 && off < VA_RESERVATION_SIZE {
        // SAFETY: `off` is below VA_RESERVATION_SIZE, and the table is VA_FREE_GRANULES =
        // VA_RESERVATION_SIZE / SHEET_ALIGN long, so shifting a value below the bound cannot exceed the
        // table. The subtraction is deliberately wrapping: a pointer below the base must produce a huge
        // offset that fails the comparison, not panic or underflow.
        REGIONS[off >> SHEET_ALIGN_LOG2].load(Ordering::Acquire)
    } else {
        lookup_outside(addr).cast_mut()
    };
    if r.is_null() {
        return core::ptr::null();
    }
    // SAFETY: reaching here means an entry was published for a range containing `addr`, and the publication
    // contract says the region is live while published. The bounds test below is what catches the residual
    // case of an entry that outlived its region's active bytes.
    let region = unsafe { &*r };
    if addr.wrapping_sub(region.base as usize) < region.bytes { r } else { core::ptr::null() }
}

/// Back a region with memory: reserve the range, then make `bytes` of it writable. `__fib_back` ([region-lookup-1]).
///
/// `len` is `bytes + FIB_GUARD` rounded up to a granule, so a guarded region gets an inaccessible page after
/// its last accessible one and the guard never shares a sheet with usable memory.
///
/// Writes `out` only on success, matching upstream's aggregate assignment at [region-lookup-2]. A failed call leaves
/// `out` untouched, which is why the tests pass a zeroed region in.
#[allow(
    clippy::result_unit_err,
    reason = "upstream returns bool and the only failure cause is the OS"
)]
pub fn back(out: &mut Region, owner: Option<Owner>, bytes: usize, direct: bool) -> bool {
    // Checked arithmetic first: a bytes value near usize::MAX must fail here rather than wrap into a small
    // length that then gets mapped and written.
    let Some(padded) = bytes.checked_add(FIB_GUARD + SHEET_ALIGN_MASK) else {
        return false;
    };
    let len = padded & !SHEET_ALIGN_MASK;
    let mut base = core::ptr::null_mut();
    if len <= VA_RESERVATION_SIZE {
        base = va::carve_reserved(len);
    }
    let outside = base.is_null();
    if outside {
        if len > usize::MAX - SHEET_ALIGN {
            return false;
        }
        // Map one extra granule PROT_NONE, then trim from inside it to land exactly on a sheet boundary.
        // `len + SHEET_ALIGN` therefore needs at most `len` bytes to survive, so a granule is always
        // available to cut.
        let raw = map(len + SHEET_ALIGN, libc::PROT_NONE);
        if raw.is_null() {
            return false;
        }
        let skip = (raw as usize).wrapping_neg() & SHEET_ALIGN_MASK;
        // SAFETY: `skip` is `(-raw) mod SHEET_ALIGN`, so it is at most SHEET_ALIGN-1 and `raw + skip` rounds
        // *up* to the next granule boundary. The mapping is `len + SHEET_ALIGN` long, so rounding an offset
        // inside it forward by less than one granule cannot pass its end, and the result is the alignment the
        // caller needs.
        base = unsafe { raw.add(skip) };
        if skip != 0 {
            unmap(raw, skip);
        }
        // SAFETY: `base` is granule-aligned and the original mapping ran to `raw + len + SHEET_ALIGN`. The
        // tail being released, `base + len` to that end, is `SHEET_ALIGN - skip` bytes: exactly what is left
        // after `skip` was cut from the front and `len` from the aligned start, so it is in bounds and can
        // never wrap. Unmapping it leaves `base..base+len` mapped, which is what `bytes` rounds up to fit.
        unmap(unsafe { base.add(len) }, SHEET_ALIGN - skip);
    }
    // Note the protection covers `bytes`, not `len`: whatever sits in the tail, including the guard page,
    // stays inaccessible, which is the point of the guard.
    // SAFETY: `base` is either a carving from the reservation or the granule-aligned interior of the mapping
    // above, and in both cases `base..base+len` is a live private anonymous mapping owned by this process
    // with len >= bytes. mprotect on a subrange of a mapping we hold is well-defined; the call only changes
    // permissions, and `bytes` is bounded by the region size the caller asked for.
    let ok = unsafe { libc::mprotect(base.cast(), bytes, libc::PROT_READ | libc::PROT_WRITE) == 0 };
    if !ok {
        if outside {
            unmap(base, len);
        } else {
            // SAFETY: base/len came from va::carve_reserved for this reservation and were never handed out.
            unsafe { va::release(base, len) };
        }
        return false;
    }
    *out = Region {
        owner,
        base,
        bytes,
        reservation: len,
        direct,
        outside,
        frozen: AtomicBool::new(false),
    };
    true
}

impl Region {
    /// A region in the state upstream's value-initialiser produces: no owner, no base, no bytes, all three
    /// flags clear. `__fib_window` and `__fib_direct` both inherit `__fib_region` and both are
    /// `{}`-initialised, so this is the starting state of every window and direct allocation before
    /// [`back`] runs.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            owner: None,
            base: core::ptr::null_mut(),
            bytes: 0,
            reservation: 0,
            direct: false,
            outside: false,
            frozen: AtomicBool::new(false),
        }
    }
}

impl Default for Region {
    fn default() -> Self {
        Self::new()
    }
}

/// Release a region's backing. `__fib_unback` ([region-default-1]).
///
/// Returns the *reservation*, not the accessible bytes, because that is the size the backing was obtained
/// with; unmapping only `bytes` would leak the guard tail.
///
/// # Safety
///
/// The region must no longer be published, and no thread may still hold a pointer into it. This does not
/// unpublish: callers pair it with `publish(region, false)` themselves, because upstream discards regions
/// from an arena-specific order and the choice belongs with the caller.
pub unsafe fn unback(region: &Region) {
    if region.outside {
        unmap(region.base, region.reservation);
    } else {
        // SAFETY: the caller guarantees the region is unpublished and unreferenced, which is what makes it
        // sound to hand the range back to the reservation's free list.
        unsafe { va::release(region.base, region.reservation) };
    }
}

#[cfg(test)]
#[path = "region_test.rs"]
mod tests;
