//! Row 10 entry-point proof at the facade altitude: free from another thread.
//!
//! Two entries: the process allocator's `Allocator::dealloc` / `free`, which any thread can call under the
//! global lock (D2), and `Heap::remote_free_handle`, which rides the core inbox described by D3. The core
//! level-0 scenario lives in `fibmalloc-core/tests/uc12_remote_free_scenario_sam.rs`.

use std::alloc::Layout;

use fibmalloc::{Allocator, Heap, RemoteFree};

fn lay(size: usize) -> Layout {
    Layout::from_size_align(size, 8).expect("a test layout")
}

fn assert_send_sync<T: Send + Sync>() {}
fn assert_sync<T: Sync>() {}

#[test]
fn uc12_process_allocator_frees_a_block_from_another_thread() {
    let layout = lay(128);
    let p = Allocator::alloc(layout);
    assert!(!p.is_null(), "the process allocator grants a block");
    let usable = Allocator::usable_size(p);
    assert!(usable >= 128, "usable extent {usable} covers the request");
    let addr = p as usize;
    std::thread::scope(|s| {
        s.spawn(move || {
            // SAFETY: the main thread allocated this live block and hands ownership to this thread.
            unsafe { Allocator::dealloc(addr as *mut u8) }
        })
        .join()
        .expect("freeing thread joins");
    });
    assert_eq!(Allocator::usable_size(p), 0, "the block is no longer live after the foreign free");
}

#[test]
fn uc12_heap_remote_free_round_trips_through_the_inbox() {
    let mut heap = Heap::new();
    let p = heap.alloc(lay(128)).expect("heap grants a block");
    let base = fibmalloc::pointer_to_grant(p.as_ptr());
    assert!(!base.is_null());
    let addr = base as usize;
    let h: RemoteFree<'_> = heap.remote_free_handle();
    assert!(h.owns(base), "the handle recognises the heap's grant");
    let accepted = std::thread::scope(|s| {
        let h = &h;
        s.spawn(move || {
            // SAFETY: the grant is live and the owner waits for the join before touching it.
            h.free(addr as *mut u8, 0)
        })
        .join()
        .expect("producer joins")
    });
    assert!(accepted, "the foreign free is queued");
    assert_eq!(h.pending(), 1);
    drop(h);
    assert_eq!(heap.reclaim_remote(), 1, "the owner drains the inbox");
    assert_eq!(heap.usable_size(p.as_ptr()), 0, "the block was released");
    let again = heap.alloc(lay(128)).expect("the heap keeps serving");
    // SAFETY: `again` is a live block of this heap.
    unsafe { heap.dealloc(again) };
    heap.release_spare();
}

#[test]
fn uc12_heap_handle_refuses_a_foreign_block() {
    let mut a = Heap::new();
    let mut b = Heap::new();
    let pb = b.alloc(lay(64)).expect("second heap grants a block");
    let base = fibmalloc::pointer_to_grant(pb.as_ptr());
    let h = a.remote_free_handle();
    assert!(!h.free(base, 0), "another heap's grant is refused");
    assert_eq!(h.pending(), 0);
    drop(h);
    // SAFETY: `pb` is a live block of `b`.
    unsafe { b.dealloc(pb) };
    a.release_spare();
    b.release_spare();
}

#[test]
fn uc12_shared_surface_is_send_and_sync() {
    assert_send_sync::<Allocator>();
    assert_send_sync::<RemoteFree<'static>>();
    assert_sync::<fibmalloc::mpsc::MpscFreeQueue<64>>();
}
