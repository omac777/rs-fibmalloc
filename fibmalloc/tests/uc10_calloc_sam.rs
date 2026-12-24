//! UC-10 - *`calloc`: zeroed memory for an object array.*
//!
//! Level-0 scenario for row 5 of the capability dashboard, the sibling of
//! `fibmalloc-core/tests/uc_slice_test.rs` (UC-01..UC-09) and written to the same
//! contract: one test, the promise in a reviewer's words, small on purpose.
//!
//! Scenario source: `tests/abi/standalone.c`, which calls `calloc(32, 1)` and reads
//! `p[31] == 0`. Requirement rows: API-C02 (the zeroed entry point), and the row 5
//! promise in `API-REQUIREMENTS-sam.md` that a zeroed allocation really arrives zero.
//!
//! # Substitution, and why this file is not in `fibmalloc-core`
//!
//! The C test calls `abc::calloc`. `calloc` is an ABI symbol, and `fibmalloc-abi` sets
//! `test = false` deliberately: compiling that source into a test binary would define
//! strong `malloc`/`free` inside the process running the suite. So the promise is taken at
//! the facade function the symbol calls, `Allocator::alloc_zeroed`, which is one level
//! below it and the same code path. The real symbol is covered separately, end to end, by
//! section 12 of `tests/abi_interpose_sam.rs`, which resolves `calloc` through `dlsym`
//! against the preloaded artifact.
//!
//! # Serialisation
//!
//! Same reason and same shape as `uc_slice_test.rs`: the region tables are one per process,
//! and this suite's arenas grant concurrently with nothing else. It costs parallelism and
//! buys determinism.

use fibmalloc::{Allocator, Heap};
use std::alloc::Layout;
use std::sync::{Mutex, MutexGuard, OnceLock};

fn serialise() -> MutexGuard<'static, ()> {
    static SERIAL: OnceLock<Mutex<()>> = OnceLock::new();
    let m = SERIAL.get_or_init(|| Mutex::new(()));
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The C++ check generalised: an array of `nmemb` objects of `size` bytes each arrives
/// all-zero, and so does every byte the arena actually committed behind it.
#[test]
fn uc10_calloc_arrives_zeroed_across_the_whole_grant() {
    let _s = serialise();

    // The promise a caller reads: `calloc(32, 1)` gives 32 zeroed bytes. Here at the size
    // the port grants above the small-request grid, an object array the C++ test's shape.
    let array = Layout::from_size_align(32 * 64, 8).unwrap();
    let p = Allocator::alloc_zeroed(array);
    assert!(!p.is_null(), "a zeroed array request was refused");
    let bytes = unsafe { core::slice::from_raw_parts(p, array.size()) };
    assert!(bytes.iter().all(|&b| b == 0), "calloc gave back a dirty array");
    unsafe { Allocator::dealloc(p) };

    // The part the C++ test cannot see, and the reason row 5 was not yet a mechanism: the
    // arena commits more than was asked, and a recycled block arrives dirty. A fresh page
    // is zero because the OS says so, so that half would pass on an implementation that
    // zeroes only the request. Dirty first, then ask for less than the grant.
    let mut heap = Heap::new();
    let held = Layout::from_size_align(4096, 8).unwrap();
    let first = heap.alloc(held).expect("the heap serves a 4096 byte block");
    let grant = heap.usable_size(first.as_ptr());
    assert!(grant > 4096, "expected a grant wider than the request, got {grant}");
    unsafe { core::ptr::write_bytes(first.as_ptr(), 0xA5, grant) };
    unsafe { heap.dealloc(first) };

    let asked = Layout::from_size_align(5500, 8).unwrap();
    let again = heap.alloc_zeroed(asked).expect("the reused extent was refused");
    // Identity is load-bearing, not incidental. If the arena handed back a different,
    // freshly mapped block instead of this one, every byte below would read zero on its
    // own and this test would pass without proving anything about the zeroing.
    assert_eq!(again.as_ptr(), first.as_ptr(), "the dirtied block was not reused");
    let extent = heap.usable_size(again.as_ptr());
    let committed = unsafe { core::slice::from_raw_parts(again.as_ptr(), extent) };
    let dirty = committed.iter().filter(|&&b| b != 0).count();
    assert_eq!(
        dirty,
        0,
        "{dirty} of {extent} committed bytes are still dirty; the request was {} bytes",
        asked.size()
    );
    unsafe { heap.dealloc(again) };
}
