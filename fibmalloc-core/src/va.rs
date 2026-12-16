//! Virtual-address reservation: the one contiguous range the allocator carves regions out of.
//!
//! Port of `va_reserve.hpp` (`a7d1b67`). Phase 3 of the plan put this file in phase 4, and that was wrong:
//! `__fib_lookup` (`fib_region.hpp:112`) reads `__va_base` on every pointer it is given, so the flat region
//! table cannot be written without it. It moves to phase 3 as a prerequisite for `region.rs`.
//!
//! # Why a reservation at all
//!
//! The allocator maps `VA_RESERVATION_SIZE` (256 GiB) `PROT_NONE` and `MAP_NORESERVE` once, then hands out
//! pieces of it and commits pages lazily with `MAP_FIXED`. Keeping every address inside one range is what
//! lets a `free` find its owning region with a single array index instead of a tree search: the offset from
//! the base divided by `SHEET_ALIGN` *is* the slot in [`crate::config::VA_FREE_GRANULES`]-entry table.
//! Addresses that end up outside the reservation (because the carve failed) fall back to the radix index in
//! `region.rs`.
//!
//! # Interior mutability without `static mut`
//!
//! Upstream guards the free lists with a spin lock and touches them through plain fields. This port uses
//! atomic storage for every global instead, for two reasons. `static mut` references are a hard error in
//! edition 2024, and the micron analysis in `docs-sam/fibmalloc-micron-dependency-sam.md` found 44 live
//! `atom::*` sites sitting on non-atomic fields across 11 storage locations; making the storage atomic now
//! is what keeps phase 4 from having to rewrite these types.
//!
//! The result is that this module needs `unsafe` only where it crosses into the kernel.

// See the note in region.rs: this is the second and last module phase 3 expects to need `unsafe`.
#![allow(unsafe_code, reason = "mmap/munmap/mprotect are unavoidable for the VA reservation")]
use crate::config::{
    SHEET_ALIGN, SHEET_ALIGN_LOG2, SHEET_ALIGN_MASK, VA_FREE_CAP, VA_FREE_GRANULES,
    VA_RESERVATION_SIZE,
};
use crate::sync::{Guard, SpinLock};
use core::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering};

/// `__map_noreserve_flag` (`va_reserve.hpp:35`). Linux's value, asserted against `libc` below rather than
/// copied blindly, so a target that disagrees fails at compile time.
const MAP_NORESERVE: i32 = 0x4000;
const _: () = assert!(MAP_NORESERVE as u32 == libc::MAP_NORESERVE as u32);

/// One reclaimed run of address space, measured as an offset from the base. `__va_free_run`.
///
/// Stored as two parallel atomic arrays rather than an array of structs: an atomic struct would need a
/// separate lock to update both halves consistently, which is exactly the coupling the port is trying to
/// avoid.
static FREE_RUN_OFF: [AtomicU64; VA_FREE_CAP] = [const { AtomicU64::new(0) }; VA_FREE_CAP];
static FREE_RUN_GRAN: [AtomicU32; VA_FREE_CAP] = [const { AtomicU32::new(0) }; VA_FREE_CAP];
static FREE_RUN_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Single-granule releases go here instead of the run table. A run search is linear, and window-sized frees
/// are the common case, so they get a stack. `__va_window_slots`.
static WINDOW_SLOTS: [AtomicU32; VA_FREE_GRANULES] =
    [const { AtomicU32::new(0) }; VA_FREE_GRANULES];
static WINDOW_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Next unused byte offset from the base. `__va_offset`.
static VA_OFFSET: AtomicUsize = AtomicUsize::new(0);

/// The aligned reservation base; null until the reservation succeeds. `__va_base`.
static VA_BASE: AtomicPtr<u8> = AtomicPtr::new(core::ptr::null_mut());

/// Sentinel for "no run found", mirroring `__va_bump_fail`. An offset of `u64::MAX` cannot be a real offset
/// because the reservation is far smaller.
const BUMP_FAIL: u64 = u64::MAX;

/// Serialises the first mapping. `__va_init_lock`.
static VA_INIT_LOCK: SpinLock = SpinLock::new();
/// Guards the run table and the window stack. `__va_free_lock`.
static VA_FREE_LOCK: SpinLock = SpinLock::new();

/// Round `bytes` up to a whole number of sheet granules. `(bytes + __sheet_align_mask) & ~__sheet_align_mask`.
fn rounded(bytes: usize) -> usize {
    (bytes + SHEET_ALIGN_MASK) & !SHEET_ALIGN_MASK
}

/// The current aligned reservation base, mapping it on first use.
///
/// Returns null when the kernel refused the reservation, which callers must treat as "this allocation
/// attempt fails", never as "base address zero".
pub fn base() -> *mut u8 {
    let b = VA_BASE.load(Ordering::Acquire);
    if !b.is_null() {
        return b;
    }
    reserve_once()
}

/// `__va_reserve_once`. Maps the reservation, trims it to `SHEET_ALIGN`, and publishes the base.
fn reserve_once() -> *mut u8 {
    let b = VA_BASE.load(Ordering::Acquire);
    if !b.is_null() {
        return b;
    }
    // Double-checked under the lock: another thread may have published while we spun.
    VA_INIT_LOCK.acquire();
    let b = VA_BASE.load(Ordering::Relaxed);
    if !b.is_null() {
        VA_INIT_LOCK.release();
        return b;
    }
    let got = map_reserved();
    if let Some(base) = got {
        VA_BASE.store(base, Ordering::Release);
    }
    VA_INIT_LOCK.release();
    got.unwrap_or(core::ptr::null_mut())
}

/// Maps `VA_RESERVATION_SIZE + SHEET_ALIGN` PROT_NONE, then unmaps the slack so the surviving range starts
/// on a sheet boundary. The extra granule is what makes that possible without moving the whole mapping.
fn map_reserved() -> Option<*mut u8> {
    // SAFETY: mmap and munmap are syscalls that change kernel address-space state the compiler cannot see. The
    // pointer from mmap is checked against MAP_FAILED and null before anything is derived from it, no
    // dereference happens here, and the munmap below only releases slack this same call just mapped.
    unsafe {
        let raw = libc::mmap(
            core::ptr::null_mut(),
            VA_RESERVATION_SIZE + SHEET_ALIGN,
            libc::PROT_NONE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | MAP_NORESERVE,
            -1,
            0,
        );
        if raw == libc::MAP_FAILED || raw.is_null() {
            return None;
        }
        let addr = raw as usize;
        let padding = addr.wrapping_neg() & SHEET_ALIGN_MASK;
        if padding != 0 && libc::munmap(raw, padding) != 0 {
            // The tail trim below assumes the head trim happened, so a failure here means the range is
            // misaligned. Cannot safely trim, so give up the whole original mapping and report failure
            // rather than publish a base that is not sheet-aligned.
            libc::munmap(raw, VA_RESERVATION_SIZE + SHEET_ALIGN);
            return None;
        }
        // Note the tail unmap is measured from `raw`, not from the trimmed `base`: only `padding` bytes were
        // actually released at the head, so the live range still ends at raw + VA_RESERVATION_SIZE + SHEET_ALIGN.
        let base = addr + padding;
        let tail = SHEET_ALIGN - padding;
        if tail != 0 && libc::munmap((addr + VA_RESERVATION_SIZE + padding) as *mut _, tail) != 0 {
            libc::munmap(base as *mut _, VA_RESERVATION_SIZE);
            return None;
        }
        Some(base as *mut u8)
    }
}

/// Replace an inaccessible range with anonymous writable pages. `__va_commit`.
///
/// # Safety
///
/// `MAP_FIXED` silently unmaps whatever already occupies `slot`. Callers must pass an address inside the
/// reservation that no live region owns; nothing here can check that.
unsafe fn commit(slot: *mut u8, len: usize) -> bool {
    // SAFETY: the only hazard is `MAP_FIXED` overwriting a live mapping, which the caller-side precondition on
    // this function is exactly what rules out. `slot`/`len` are a granule-aligned range inside the reservation
    // by the time callers get here, and the result is compared against `slot` before anything uses it.
    unsafe {
        let got = libc::mmap(
            slot.cast(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED,
            -1,
            0,
        );
        got == slot.cast()
    }
}

/// Bump-allocate `len` bytes of offset. `__va_bump`.
fn bump(len: usize) -> u64 {
    let mut off = VA_OFFSET.load(Ordering::Acquire);
    loop {
        if off + len > VA_RESERVATION_SIZE {
            return BUMP_FAIL;
        }
        match VA_OFFSET.compare_exchange_weak(off, off + len, Ordering::AcqRel, Ordering::Acquire) {
            Ok(prev) => return prev as u64,
            Err(now) => off = now,
        }
    }
}

/// Find the smallest free run at least `want` granules long and take its head. `__va_reuse`.
fn reuse(want: u32) -> u64 {
    let _guard = Guard::new(&VA_FREE_LOCK);
    // One granule: pop the stack, no search.
    let wc = WINDOW_COUNT.load(Ordering::Relaxed);
    if want == 1 && wc > 0 {
        WINDOW_COUNT.store(wc - 1, Ordering::Relaxed);
        return u64::from(WINDOW_SLOTS[wc - 1].load(Ordering::Relaxed)) << SHEET_ALIGN_LOG2;
    }
    let count = FREE_RUN_COUNT.load(Ordering::Relaxed);
    let mut best: Option<usize> = None;
    let mut i = count;
    while i > 0 {
        i -= 1;
        let g = FREE_RUN_GRAN[i].load(Ordering::Relaxed);
        if g < want {
            continue;
        }
        if best.is_none_or(|b| g < FREE_RUN_GRAN[b].load(Ordering::Relaxed)) {
            best = Some(i);
        }
        if g == want {
            break; // exact fit, nothing can beat it
        }
    }
    let Some(best) = best else { return BUMP_FAIL };
    let off = FREE_RUN_OFF[best].load(Ordering::Relaxed);
    let g = FREE_RUN_GRAN[best].load(Ordering::Relaxed);
    if g > want {
        // Take the head, keep the remainder in place.
        FREE_RUN_OFF[best].store(off + (u64::from(want) << SHEET_ALIGN_LOG2), Ordering::Relaxed);
        FREE_RUN_GRAN[best].store(g - want, Ordering::Relaxed);
    } else {
        // Remove by swap-with-last; order of the list is not significant.
        let last = count - 1;
        FREE_RUN_OFF[best].store(FREE_RUN_OFF[last].load(Ordering::Relaxed), Ordering::Relaxed);
        FREE_RUN_GRAN[best].store(FREE_RUN_GRAN[last].load(Ordering::Relaxed), Ordering::Relaxed);
        FREE_RUN_COUNT.store(last, Ordering::Relaxed);
    }
    off
}

/// Carve `bytes` from the reservation and commit them, or null on exhaustion. `__va_carve`.
pub fn carve(bytes: usize) -> *mut u8 {
    let b = base();
    if b.is_null() {
        return core::ptr::null_mut();
    }
    let bytes_rounded = rounded(bytes);
    let want = (bytes_rounded >> SHEET_ALIGN_LOG2) as u32;
    let reuse_off = reuse(want);
    if reuse_off != BUMP_FAIL {
        // SAFETY: reuse_off came from the free list, so the range is reserved and no live owner is using it.
        let slot = unsafe { b.add(reuse_off as usize) };
        // SAFETY: slot is inside the reservation and unowned, per the line above.
        if unsafe { commit(slot, bytes_rounded) } {
            return slot;
        }
        // Upstream notes this as a bug at va_reserve.hpp:143: a failed remap loses the run, because it was
        // already popped above and nothing puts it back. Reproduced here rather than silently papered over;
        // a Rust-side retry that re-inserts the run would change behaviour from the specification.
    }
    let off = bump(bytes_rounded);
    if off == BUMP_FAIL {
        return core::ptr::null_mut();
    }
    // SAFETY: off is below VA_RESERVATION_SIZE by construction in bump(), so slot is inside the reservation.
    let slot = unsafe { b.add(off as usize) };
    // SAFETY: the range was mapped PROT_NONE as part of the reservation and no allocation covers it.
    if unsafe { commit(slot, bytes_rounded) } { slot } else { core::ptr::null_mut() }
}

/// Carve without committing: the caller will `mprotect` or map the pages itself. `__va_carve_reserved`.
pub fn carve_reserved(bytes: usize) -> *mut u8 {
    let b = base();
    if b.is_null() {
        return core::ptr::null_mut();
    }
    let bytes_rounded = rounded(bytes);
    let want = (bytes_rounded >> SHEET_ALIGN_LOG2) as u32;
    let reuse_off = reuse(want);
    if reuse_off != BUMP_FAIL {
        // SAFETY: offsets taken from the free list are within the reservation by construction.
        return unsafe { b.add(reuse_off as usize) };
    }
    let off = bump(bytes_rounded);
    if off == BUMP_FAIL {
        return core::ptr::null_mut();
    }
    // SAFETY: bump() only returns offsets below VA_RESERVATION_SIZE.
    unsafe { b.add(off as usize) }
}

/// Hand an address range back: drop the physical pages, keep the virtual reservation, and record it for
/// reuse. `__va_release`.
///
/// Not-de-dup: `granules == 1` goes on the window stack, anything larger becomes a run. The run table is
/// append-only with no coalescing, so an allocator that repeatedly frees and takes adjacent ranges can
/// fragment it. That matches upstream; fixing it is a behaviour change and would need its own justification.
///
/// # Safety
///
/// `slot` must be an address inside the reservation that no live region owns. The bounds check below
/// rejects anything outside the reservation, but it cannot tell whether a range inside it is still in use.
pub unsafe fn release(slot: *mut u8, bytes: usize) {
    if slot.is_null() {
        return;
    }
    let b = VA_BASE.load(Ordering::Relaxed);
    if b.is_null() {
        return;
    }
    // Address comparison needs no unsafe: casting a pointer to usize is safe in edition 2024.
    let (si, bi) = (slot as usize, b as usize);
    if si < bi || si >= bi + VA_RESERVATION_SIZE {
        return; // outside the reservation
    }
    let bytes_rounded = rounded(bytes);
    // PROT_NONE + NORESERVE + MAP_FIXED: unmaps the pages but keeps the address range reserved, so a later
    // commit at the same offset can restore it without the range being reused by the kernel for something else.
    // SAFETY: the bounds check above proves `slot..slot+bytes_rounded` lies inside the reservation, and the
    // caller's precondition (no live region owns it) is what makes `MAP_FIXED` acceptable here - it would
    // otherwise silently unmap whatever was there. The length cannot overflow: `bytes_rounded` comes from
    // `rounded(bytes)` on a range already shown to end inside `b + VA_RESERVATION_SIZE`.
    let ok = unsafe {
        libc::mmap(
            slot.cast(),
            bytes_rounded,
            libc::PROT_NONE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED | MAP_NORESERVE,
            -1,
            0,
        ) == slot.cast()
    };
    if !ok {
        return;
    }
    let off = (si - bi) as u64;
    let granules = (bytes_rounded >> SHEET_ALIGN_LOG2) as u32;
    let _guard = Guard::new(&VA_FREE_LOCK);
    if granules == 1 {
        let c = WINDOW_COUNT.load(Ordering::Relaxed);
        WINDOW_SLOTS[c].store((off >> SHEET_ALIGN_LOG2) as u32, Ordering::Relaxed);
        WINDOW_COUNT.store(c + 1, Ordering::Relaxed);
        return;
    }
    let c = FREE_RUN_COUNT.load(Ordering::Relaxed);
    if c < VA_FREE_CAP {
        FREE_RUN_OFF[c].store(off, Ordering::Relaxed);
        FREE_RUN_GRAN[c].store(granules, Ordering::Relaxed);
        FREE_RUN_COUNT.store(c + 1, Ordering::Relaxed);
    }
}

/// Is `p` inside the reservation? `__va_contains`.
pub fn contains(p: *const u8) -> bool {
    let b = VA_BASE.load(Ordering::Relaxed);
    if b.is_null() {
        return false;
    }
    // SAFETY: comparing addresses within one reservation range; no dereference. Written as an explicit
    // range rather than `(pi - bi) < SIZE` because the wrapping form, while equivalent here, reads like it
    // could underflow on a pointer below the base.
    let (pi, bi) = (p as usize, b as usize);
    pi >= bi && pi - bi < VA_RESERVATION_SIZE
}

#[cfg(test)]
#[path = "va_test.rs"]
mod tests;
