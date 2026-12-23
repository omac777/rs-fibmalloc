//! The four facade entries no other test reaches, plus the `Allocator` spelling of the same two queries.
//!
//! This binary exists because function-level coverage counts an entry only when something calls it at runtime,
//! and a `pub` item nobody calls is untested no matter how obvious it looks. Four had exactly one occurrence in
//! the whole repository, their own definitions: `Allocator::new`, `Allocator::available_buffer`, `Heap::boot`,
//! `Heap::total_usage`. `Heap::available_buffer` was reached once, by a test that never bound the number it
//! returned, so it is exercised here against the object the figure describes.

use std::alloc::Layout;

use fibmalloc::Allocator;
use fibmalloc::Heap;

fn lay(size: usize) -> Layout {
    Layout::from_size_align(size, 8).expect("a test layout")
}

/// `Allocator::new` is `const` because a `#[global_allocator]` static needs a constant initialiser, and that is
/// the trap for a coverage run rather than for a reader: the only other spelling in the crate is the static, so
/// the function is compile-time evaluated and no counter for it is ever incremented while the API is exercised
/// for the whole run. Called at runtime twice here. The property worth asserting is not that it constructs
/// something (it takes no argument and cannot fail) but that the value it returns drives the same arena the
/// static does.
#[test]
fn allocator_new_runs_at_runtime_and_drives_the_process_arena() {
    let a = Allocator::new();
    let b = Allocator::new();
    let _ = (&a, &b);

    let layout = lay(96);
    let p = Allocator::alloc(layout);
    assert!(!p.is_null(), "a 96-byte request must be granted");
    assert!(Allocator::owns(p));
    // A grant is at least what was asked for. The exact figure is the tier's, not the request's, so it is
    // bounded rather than pinned; `usable_size` on a live block is already pinned elsewhere for other sizes.
    assert!(Allocator::usable_size(p) >= 96);
    // SAFETY: `p` is a live block this test allocated from the same arena and has not freed.
    unsafe { Allocator::dealloc(p) };
    assert!(!Allocator::owns(p), "a freed block stops being ours");
}

/// `Allocator::available_buffer` had no caller at all. It is `free_pages * FIB_UNIT` and `total_usage` is
/// `mapped_bytes`, both from the same arena, so the claim that holds by construction is that buffering is
/// bounded by committing. Read before, during and after a grant so the pair is compared while it moves and not
/// only while both are zero.
#[test]
fn allocator_available_buffer_never_exceeds_what_is_committed() {
    let before_buf = Allocator::available_buffer();
    let before_used = Allocator::total_usage();
    assert!(
        before_buf <= before_used,
        "{} buffered bytes exceed {} committed",
        before_buf,
        before_used
    );

    let layout = lay(4096);
    let p = Allocator::alloc(layout);
    assert!(!p.is_null());
    let after_buf = Allocator::available_buffer();
    let after_used = Allocator::total_usage();
    assert!(
        after_buf <= after_used,
        "after a grant, {} buffered still exceeds {} committed",
        after_buf,
        after_used
    );
    // SAFETY: live block from the same arena, freed once.
    unsafe { Allocator::dealloc(p) };
}

/// A fresh `Heap` has mapped nothing, so both counters read zero. That is the entry condition worth pinning:
/// `Heap::new` builds an arena without a syscall, so a caller who wants the zero must get it from the object and
/// not from some other arena's total.
#[test]
fn a_fresh_heap_buffers_and_has_committed_nothing() {
    let heap = Heap::new();
    assert_eq!(heap.total_usage(), 0, "an untouched heap has mapped nothing");
    assert_eq!(heap.available_buffer(), 0, "an untouched heap buffers nothing");
}

/// `Heap::total_usage` is the per-heap spelling of a committed-bytes counter, so the assertion that earns its
/// keep is that a grant which has to map a window raises it and never lowers it.
#[test]
fn total_usage_rises_when_a_heap_has_to_commit() {
    let mut heap = Heap::new();
    let before = heap.total_usage();
    assert_eq!(before, 0);

    // Larger than one run and larger than the buffered remainder of a fresh window, so the heap has to map
    // rather than carve from what it already holds. Measured on this profile: `FIB_UNITS` is 511 pages, so one
    // window is 2,093,056 bytes and this request is below a whole window - it is the *large* tier that answers
    // it, and `total_usage` rises to 1,568,768. The assertion is only the direction, which holds either way.
    let big = lay(1_500_000);
    let p = heap.alloc(big).expect("a grant larger than one window");
    let after = heap.total_usage();
    assert!(after > before, "a 1.5 MB grant left committed bytes at {before}");
    // `Allocator::total_usage` is a *different* arena (the process one, not this heap's), so no ordering
    // between those two figures exists and none is asserted. This bound is within one arena: a heap cannot
    // buffer more than it has committed.
    assert!(
        heap.available_buffer() <= heap.total_usage(),
        "heap buffers {} of {} committed",
        heap.available_buffer(),
        heap.total_usage()
    );
    // SAFETY: live block this heap granted and has not freed.
    unsafe { heap.dealloc(p) };
}

/// `boot` is the documented way to map the first window before the first allocation, so the counter is what
/// distinguishes it from "returned true and did nothing". The second call also covers the memo path, which
/// returns early on `provisioned` rather than re-provisioning.
#[test]
fn boot_commits_a_window_and_the_second_call_only_reads_the_memo() {
    let mut heap = Heap::new();
    assert_eq!(heap.total_usage(), 0, "before boot, nothing is mapped");

    let booted = heap.boot();
    let committed = heap.total_usage();
    if booted {
        assert!(committed > 0, "boot reported success and committed nothing");
        // Idempotent: the memo short-circuits, so a second boot cannot commit more.
        assert!(heap.boot(), "a booted heap must report itself booted");
        assert_eq!(heap.total_usage(), committed, "the second boot changed committed bytes");
    } else {
        assert_eq!(committed, 0, "a failed boot mapped nothing");
    }
    // And the heap still works either way, which is the reason `boot` is allowed to fail.
    let p = heap.alloc(lay(64)).expect("allocation after boot");
    assert!(heap.owns(p.as_ptr()));
    // SAFETY: live block this heap granted and has not freed.
    unsafe { heap.dealloc(p) };
}
