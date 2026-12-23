//! C ABI for the fibmalloc Rust port.
//!
//! This crate exists so that `malloc` can be replaced by fibmalloc *on purpose*. `fibmalloc-core` defines no C
//! symbols at all, and `fibmalloc` defines only a `GlobalAlloc`, because a crate carrying strong `malloc`
//! definitions would hijack the process allocator of anything that merely depended on it. Here the symbols are
//! the artifact: `crate-type = ["staticlib", "cdylib"]`, so a consumer either preloads the `.so` (which
//! interposes, because a preloaded object is searched before libc) or links the `.a` (which replaces libc's
//! malloc outright). Both are deliberate. Decision 4 of `docs-sam/fibmalloc-rust-port-design-sam.md`.
//!
//! # Why every block has a header
//!
//! Each pointer returned here carries a word below it naming the arena grant it came from, so [`free`] and
//! [`malloc_usable_size`] work from the pointer alone, which is all the information C gives them. That is the
//! reason the facade tags *every* block, including ones whose alignment would need no slack: a pointer-only
//! `free` cannot afford a block that is also its own grant start.
//!
//! # Zero sizes
//!
//! `malloc(0)` returns a real one-byte block rather than the dangling pointer the Rust path returns, because a
//! dangling pointer has no header and `free` of one would read an arbitrary word. C callers may free whatever
//! `malloc` returned, so the return value has to be freeable. `realloc(p, 0)` instead frees and returns null,
//! which is upstream's behaviour and the C standard's permission; glibc returns a fresh minimum block, so a
//! caller written against glibc and expecting non-null breaks here. That divergence is decision 6 of the design
//! doc, recorded deliberately rather than discovered by a test.
//!
//! # Not supported
//!
//! Foreign pointers are not tracked. Freeing a pointer this allocator did not return is still a bug in the
//! caller, and the block is leaked rather than returned to anyone, but it is no longer a fault: the header word
//! is read only after the region directory confirms the address is inside our own mappings, so a wild `free`
//! is ignored and a wild `realloc` reports null. That is *stricter* than the C contract, which leaves both
//! calls undefined behaviour rather than promising a heap survives them, but it is not a supported mode:
//! mixed ownership still gives wrong answers, because a pointer that happens to sit one word past one of our
//! live grants reads as ours.
//!
//! Nothing here calls a libc function that could allocate. The only libc symbol used is the thread's `errno`
//! slot, which touches no allocator and no lock. The crate links `std` for one lang item, the panic handler, and
//! no std code runs on any allocation path; see the note below the module docs for why that is the cheaper of
//! the two options for an artifact built as both a staticlib and a cdylib.
//!
//! # Why no `#[used]`
//!
//! `#[used]` applies to statics, not functions, and it is not needed: `#[no_mangle] pub extern "C"` in a
//! `staticlib` or `cdylib` is what puts the symbol in the artifact. The archive member survives because a
//! cdylib exports every public symbol and a staticlib's member is selected by the reference this crate's
//! `malloc` satisfies before libc's is ever considered.

// `std` is linked, and the reason is a link-model constraint rather than a preference. This crate builds as both
// a `staticlib` and a `cdylib`. A `#![no_std]` version of it needs a `#[panic_handler]`, and the lang item has to
// be unique per link unit: a handler compiled into the `.a` collides with the one in `std` the moment a Rust
// program links the staticlib, which is one of the two ways this artifact is meant to be used. Linking `std`
// supplies the lang item from a single source and costs artifact size, nothing else: no path in this file
// reaches a std function, no std type is named, and every allocation goes to the arena through `fibmalloc`.
//
// The consequence worth knowing is that an uncaught panic inside these entry points aborts the process instead
// of unwinding into C, which is what unwinding through a frame that has no handler would amount to anyway.
#![warn(unreachable_pub, unused_qualifications)]

use core::alloc::Layout;
use core::ffi::{c_int, c_void};

use fibmalloc::Allocator;

/// Alignment C requires of any allocated block.
///
/// The standard's rule is that a returned pointer suitably aligns any object with a *fundamental* alignment,
/// which is 16 on the 64-bit targets this port builds for (`max_align_t`). A Rust `Layout` carries the caller's
/// exact alignment so it needs no such floor, but `malloc` is asked only for a size, and the facade's ordinary
/// header offset is 8: without this floor a `struct { long double x; }` written through a `malloc`ed pointer
/// would be misaligned.
const C_ALIGN: usize = 16;

/// `EINVAL`, the code [abi-lib-top-1] reports for a bad alignment.
const EINVAL: c_int = 22;
/// `ENOMEM`, which `posix_memalign` reports on exhaustion where `malloc` returns null.
const ENOMEM: c_int = 12;
/// `0`, `posix_memalign`'s success code.
const OK: c_int = 0;

/// Largest alignment `realloc` will try to preserve.
///
/// A block start is a multiple of 32, so an alignment above a page buys nothing the caller can observe, and the
/// request is priced in grant bytes: asking to keep a lucky 1 MB alignment would cost a 1 MB grant for a
/// 16-byte object.
const ALIGN_PRESERVE_MAX: usize = 4096;

unsafe extern "C" {
    /// The calling thread's `errno`.
    ///
    /// Declared here instead of taken from the `libc` crate on purpose: this ABI is glibc-specific regardless
    /// (it is the target whose weak `malloc_usable_size` and `posix_memalign` these strong definitions
    /// replace), and one raw declaration keeps the allocator's link surface free of a dependency that exists to
    /// provide four hundred other functions.
    ///
    /// `unsafe extern` because edition 2024 requires the block to say that an unimplemented declaration is the
    /// caller's responsibility; nothing here is checked at link time beyond the symbol being present.
    fn __errno_location() -> *mut c_int;
}

/// Record `value` in `errno` before returning a failure a C caller can only detect that way.
fn set_errno(value: c_int) {
    // SAFETY: `__errno_location` returns the calling thread's errno object, which is always writable.
    unsafe { *(__errno_location()) = value };
}

/// The layout for an ordinary C request: at least one byte, always [`C_ALIGN`]-aligned.
fn c_layout(size: usize) -> Option<Layout> {
    Layout::from_size_align(size.max(1), C_ALIGN).ok()
}

/// The best alignment claim derivable from a live pointer, for a `realloc` that has no other record of it.
///
/// The facade places the payload at a multiple of the requested alignment, so the pointer's own low zero bits
/// are a lower bound on what the block was created to satisfy. Treating that as the requirement is what keeps
/// `posix_memalign(64, 8)` followed by `realloc(p, 16)` from quietly handing back an 8-aligned block, which is
/// the specific case POSIX calls out. Clamped to [`ALIGN_PRESERVE_MAX`] for the reason given there.
fn preserved_align(p: *const u8) -> usize {
    // `p & -p` is the lowest set bit, i.e. the largest power of two dividing the address. Written as
    // `0.wrapping_sub(p)` rather than `1 << p.trailing_zeros()` so a null argument cannot shift by the width.
    let lowest = (p as usize) & (0usize.wrapping_sub(p as usize));
    lowest.clamp(C_ALIGN, ALIGN_PRESERVE_MAX)
}

/// Allocate with a caller-supplied alignment, null plus `errno` on any refusal.
///
/// Shared by `aligned_alloc`, `memalign`, `valloc`, and `pvalloc`, which differ only in how they arrive at an
/// alignment and which violations they reject, so the layout arithmetic lives once.
fn allocate_aligned(size: usize, align: usize) -> *mut c_void {
    let Some(layout) = Layout::from_size_align(size.max(1), align.max(C_ALIGN)).ok() else {
        set_errno(EINVAL);
        return core::ptr::null_mut();
    };
    let p = Allocator::alloc(layout).cast::<c_void>();
    if p.is_null() {
        set_errno(ENOMEM);
    }
    p
}

// ------------------------------------------------------------------------------------------- C entry points

/// `malloc(size)`.
///
/// Null on exhaustion, with `errno` set to `ENOMEM`. The Rust path returns null without touching `errno`
/// because the runtime handles it; a C caller has nothing else to look at.
///
/// # Safety
/// None as an entry point: a C caller has no Rust-side contract to uphold, and every argument is a plain value.
/// The return value is a live block or null, and is subject to the ordinary C rules about not freeing it twice.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn malloc(size: usize) -> *mut c_void {
    let p = match c_layout(size) {
        Some(layout) => Allocator::alloc(layout).cast::<c_void>(),
        None => core::ptr::null_mut(),
    };
    if p.is_null() {
        set_errno(ENOMEM);
    }
    p
}

/// `calloc(n, nmemb)`.
///
/// The product is checked, which is the whole reason `calloc` is not `malloc` plus a `memset`: a wrapping
/// multiply would return a small block and then hand the caller a large zeroed region to write into.
///
/// # Safety
/// None as an entry point; see [`malloc`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn calloc(n: usize, nmemb: usize) -> *mut c_void {
    let Some(total) = n.checked_mul(nmemb) else {
        set_errno(ENOMEM);
        return core::ptr::null_mut();
    };
    let p = match c_layout(total) {
        Some(layout) => Allocator::alloc_zeroed(layout).cast::<c_void>(),
        None => core::ptr::null_mut(),
    };
    if p.is_null() {
        set_errno(ENOMEM);
    }
    p
}

/// `realloc(p, size)`.
///
/// `realloc(null, n)` allocates, as C requires. `realloc(p, 0)` frees and returns null; see the module docs for
/// why that differs from glibc.
///
/// # Safety
/// `p` must be null or a live block this ABI returned. A pointer from elsewhere is refused with a null return
/// and left owned by the caller, so the failure mode is a leak rather than a fault; `realloc` cannot copy a
/// payload it cannot bound, which is why the old extent has to come from our own metadata.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn realloc(p: *mut c_void, size: usize) -> *mut c_void {
    if p.is_null() {
        // SAFETY: a null first argument carries no additional obligation for `malloc`.
        return unsafe { malloc(size) };
    }
    if size == 0 {
        // The free succeeds and there is nothing to report, so `errno` is left alone: a caller that checks it
        // after a null `realloc` cannot tell this path from an exhaustion without a stale value in the way.
        // SAFETY: `p` is non-null here, which is all `free` requires of a pointer it returned.
        unsafe { free(p) };
        return core::ptr::null_mut();
    }
    let Some(layout) = Layout::from_size_align(size, preserved_align(p.cast::<u8>())).ok() else {
        set_errno(ENOMEM);
        return core::ptr::null_mut();
    };
    // The old extent comes from the arena, because a C caller has no old layout to supply. One lock covers the
    // read and the move, so no other thread can grow the block between them.
    // SAFETY: `p` is non-null and, per this function's contract, a live block this ABI returned and the caller
    // still owns, which is what `realloc_ptr` asks for.
    let out = unsafe { Allocator::realloc_ptr(p.cast::<u8>(), layout) }.cast::<c_void>();
    if out.is_null() {
        set_errno(ENOMEM);
    }
    out
}

/// `free(p)`.
///
/// Null is a no-op. A pointer this allocator never handed out is also a no-op: the facade reads the header
/// only after the region directory vouches for the address, so a foreign or double `free` is refused instead
/// of corrupting a live run. Refusing is not the same as accepting: the block is not returned to anyone and
/// the caller leaks. What the caller does get is that the call cannot fault on an unmapped address, which is
/// more than the C contract requires of `free` for a pointer it did not return.
///
/// # Safety
/// `p` must be null or a pointer this ABI returned, and not previously freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn free(p: *mut c_void) {
    if !p.is_null() {
        // SAFETY: `p` is non-null and, per this function's contract, a block this ABI returned that the caller
        // still owns. Ownership is the part the facade cannot check for itself; what the guard buys is that a
        // violation cannot fault or corrupt a run the pointer is not part of.
        unsafe { Allocator::dealloc(p.cast::<u8>()) };
    }
}

/// `cfree(p)`, the legacy spelling, present because glibc exports it and a linked program can call it.
///
/// # Safety
/// As for [`free`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cfree(p: *mut c_void) {
    // SAFETY: `free` has the same contract as this function, which the caller has already satisfied.
    unsafe { free(p) };
}

/// `aligned_alloc(alignment, size)`.
///
/// C11 requires a power-of-two `alignment` and a `size` that is a multiple of it, and either violation returns
/// null. The second is not pedantry: the grant is rounded up to a slot class rather than to the request, so an
/// odd size with a large alignment is a shape this allocator cannot describe.
///
/// # Safety
/// None as an entry point; see [`malloc`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aligned_alloc(alignment: usize, size: usize) -> *mut c_void {
    if alignment == 0 || !alignment.is_power_of_two() || !size.is_multiple_of(alignment) {
        set_errno(EINVAL);
        return core::ptr::null_mut();
    }
    allocate_aligned(size, alignment)
}

/// `memalign(alignment, size)`, the older spelling, which imposes no multiple-of-alignment rule on the size.
///
/// # Safety
/// None as an entry point; see [`malloc`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memalign(alignment: usize, size: usize) -> *mut c_void {
    if alignment == 0 || !alignment.is_power_of_two() {
        set_errno(EINVAL);
        return core::ptr::null_mut();
    }
    allocate_aligned(size, alignment)
}

/// `valloc(size)`: page-aligned memory. Obsolete, and still linked, because existing code calls it.
///
/// # Safety
/// None as an entry point; see [`malloc`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn valloc(size: usize) -> *mut c_void {
    allocate_aligned(size, fibmalloc::config::PAGE_SIZE)
}

/// `pvalloc(size)`: page-aligned, with `size` itself rounded up to whole pages.
///
/// The rounding is the only difference from [`valloc`]. A `size` at the top of the address space overflows it,
/// which is reported as a refusal rather than silently becoming a small allocation.
///
/// # Safety
/// None as an entry point; see [`malloc`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pvalloc(size: usize) -> *mut c_void {
    let page = fibmalloc::config::PAGE_SIZE;
    match size.checked_add(page - 1).map(|x| x & !(page - 1)) {
        Some(n) => allocate_aligned(n, page),
        None => {
            set_errno(EINVAL);
            core::ptr::null_mut()
        }
    }
}

/// `posix_memalign(memptr, alignment, size)`.
///
/// Reports a code rather than a pointer, which is the only reason it is not `memalign` with the arguments
/// rearranged: it must distinguish a bad argument (`EINVAL`) from exhaustion (`ENOMEM`) where the others can
/// only say null. A non-power-of-two alignment, or one that is not a multiple of `sizeof(void *)`, is `EINVAL`,
/// matching [abi-lib-pvalloc-1].
///
/// `*memptr` is nulled on *both* failures. POSIX leaves it unspecified for `EINVAL` and glibc has differed on
/// the point, so always nulling is the choice that cannot leave a caller holding an uninitialised value it
/// believes is a live pointer.
///
/// # Safety
/// `memptr` is null or writable, and `alignment` is a plain value with no obligation attached to it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_memalign(
    memptr: *mut *mut c_void,
    alignment: usize,
    size: usize,
) -> c_int {
    if memptr.is_null() {
        return EINVAL;
    }
    let word = size_of::<*const c_void>();
    if alignment == 0 || !alignment.is_power_of_two() || !alignment.is_multiple_of(word) {
        // SAFETY: upheld by the contract above, and the null arm already returned.
        unsafe { *memptr = core::ptr::null_mut() };
        return EINVAL;
    }
    let p = allocate_aligned(size, alignment);
    // SAFETY: as above.
    unsafe { *memptr = p };
    if p.is_null() { ENOMEM } else { OK }
}

/// `malloc_usable_size(p)`: bytes available through `p`, header excluded.
///
/// Null and unrecognised pointers both report 0, and neither case reads memory through `p`, so the entry
/// point is total. glibc exports this weakly, which is how a strong definition here wins at link time without
/// a duplicate-symbol error.
///
/// # Safety
/// `p` must be null or a pointer this ABI returned. A wild value is refused rather than measured, but a
/// pointer into our own memory whose preceding word happens to name a live grant can still read as ours.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn malloc_usable_size(p: *const c_void) -> usize {
    if p.is_null() {
        return 0;
    }
    // A pointer this allocator never handed out is rejected by the facade's region-directory check, which
    // reads no memory through `p`, so the answer is 0 rather than a fault.
    Allocator::usable_size(p.cast::<u8>())
}

/// `malloc_trim(pad)`: hand reclaimable pages back to the operating system.
///
/// Always reports 1, the glibc convention for "work was attempted". `pad` is ignored, and that is not an
/// oversight: the arena's spare list has no watermark to respect, so there is nothing for the argument to
/// select. A caller that inspects RSS afterwards is measuring, not being promised.
///
/// # Safety
/// None; this entry point reads no caller memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn malloc_trim(_pad: usize) -> c_int {
    Allocator::release_spare();
    1
}

/// `mallopt(name, value)`: rejects everything.
///
/// The port has no runtime tunables. `M_MMAP_THRESHOLD` and its relatives would have to change constants the
/// arena's topology is computed from at compile time, so accepting them would claim a capability that does not
/// exist. glibc returns 0 for an unsupported option, which is the honest answer and the one a caller can
/// branch on.
///
/// # Safety
/// None; this entry point reads no caller memory.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mallopt(_name: c_int, _value: c_int) -> c_int {
    0
}

/// The option names [`mallopt`] rejects, published so a caller that reads them from `malloc.h` links against
/// something with a defined value instead of failing to resolve.
pub const M_MXFAST: c_int = 1;
/// Rejected by [`mallopt`].
pub const M_TRIM_THRESHOLD: c_int = 2;
/// Rejected by [`mallopt`].
pub const M_TOP_PAD: c_int = 3;
/// Rejected by [`mallopt`].
pub const M_MMAP_THRESHOLD: c_int = 4;
/// Rejected by [`mallopt`].
pub const M_MMAP_MAX: c_int = 5;
/// Rejected by [`mallopt`].
pub const M_ARENA_MAX: c_int = -8;

/// Every C entry point this crate publishes, including the two that report failure rather than interposing.
///
/// Written down in the artifact's own source, so `nm -D --defined-only` on the built `.so` has something to be
/// compared against and the list has an owner. This crate has no test target, which is exactly why the surface
/// needs to appear here as data as well as in the function definitions above.
///
/// The comparison is a test, not an intention: `fibmalloc/tests/abi_interpose_sam.rs`
/// `published_c_surface_is_the_same_three_ways` reads this list, greps the definitions below, runs `nm` on the
/// artifact, and fails if the three disagree. An entry added here without a `fn` behind it, or a `fn` renamed
/// without editing this list, breaks that test.
pub const EXPORTED: [&str; 13] = [
    "malloc",
    "calloc",
    "realloc",
    "free",
    "cfree",
    "aligned_alloc",
    "memalign",
    "valloc",
    "pvalloc",
    "posix_memalign",
    "malloc_usable_size",
    "malloc_trim",
    "mallopt",
];
