//! UC-12 at level 1: cross-thread free, drilled across the shapes the inbox path arrives in.
//! Row 10's breadth evidence; `uc12_remote_free_scenario_sam.rs` is its level-0 scenario.
//!
//! The cells isolate the properties a single happy-path scenario cannot separate: refusal of null and foreign
//! pointers, queueing and owner reclaim, multiple producers, overflow when the inbox is full, the tombstone
//! size marker, teardown and drop drain, a direct-tier block, and the `Send + Sync` contract on the handle.

use fibmalloc_core::arena::{Arena, RemoteFree, REMOTE_TOMBSTONE_SIZE};
use fibmalloc_core::config::FIB_DIRECT_LIMIT;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, MutexGuard, OnceLock};

fn serialise() -> MutexGuard<'static, ()> {
    static SERIAL: OnceLock<Mutex<()>> = OnceLock::new();
    let m = SERIAL.get_or_init(|| Mutex::new(()));
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn counters_are_clean(a: &Arena) -> bool {
    a.state.pending.load(Ordering::Relaxed) == 0
        // SAFETY: the test holds `&mut Arena`'s owner role and no producer is live here.
        && unsafe { a.state.inbox.consumed() } == a.state.inbox.reserved()
        // SAFETY: same consumer role for the overflow ring.
        && unsafe { a.state.overflow.consumed() } == a.state.overflow.reserved()
}

#[test]
fn uc12_null_and_foreign_pointers_are_refused() {
    let _s = serialise();
    let mut a = Arena::new();
    let mut b = Arena::new();
    let ca = a.push(64);
    let cb = b.push(64);
    assert!(!ca.ptr.is_null() && !cb.ptr.is_null());
    let h = a.remote_free_handle();
    assert!(!h.free(core::ptr::null_mut(), 0), "null is refused");
    assert!(!h.owns(cb.ptr), "another arena's block is not ours");
    assert!(!h.free(cb.ptr, cb.len), "a foreign block is refused");
    assert_eq!(h.pending(), 0, "refusals queue nothing");
    assert!(h.free(ca.ptr, ca.len));
    drop(h);
    assert_eq!(a.reclaim_remote(), 1);
    assert!(counters_are_clean(&a));
    assert!(b.pop(cb.ptr, cb.len), "the other arena still owns its block");
    a.teardown();
    b.teardown();
}

#[test]
fn uc12_handle_queues_and_owner_reclaims() {
    let _s = serialise();
    let mut a = Arena::new();
    let block = a.push(128);
    assert!(!block.ptr.is_null());
    let addr = block.ptr as usize;
    let len = block.len;
    let h = a.remote_free_handle();
    let accepted = std::thread::scope(|s| {
        let h = &h;
        s.spawn(move || h.free(addr as *mut u8, len)).join().expect("producer joins")
    });
    assert!(accepted);
    assert_eq!(h.pending(), 1);
    drop(h);
    assert_eq!(a.reclaim_remote(), 1);
    assert_eq!(
        a.state.size_of_alloc(block.ptr as *const u8),
        0,
        "the owner released the block when it drained the inbox"
    );
    assert!(counters_are_clean(&a));
    let again = a.push(128);
    assert!(!again.ptr.is_null(), "released block returns to circulation");
    assert!(a.pop(again.ptr, again.len));
    a.teardown();
}

#[test]
fn uc12_many_producers_preserve_payloads_and_counters() {
    let _s = serialise();
    const N: usize = 64;
    let mut a = Arena::new();
    let mut blocks = Vec::new();
    for _ in 0..N {
        let c = a.push(32);
        assert!(!c.ptr.is_null());
        blocks.push((c.ptr as usize, c.len));
    }
    let h = a.remote_free_handle();
    let accepted = std::thread::scope(|s| {
        let mut joins = Vec::new();
        for chunk in blocks.chunks(N / 4) {
            let h = &h;
            let chunk = chunk.to_vec();
            joins.push(s.spawn(move || {
                let mut ok = 0usize;
                for &(addr, len) in &chunk {
                    if h.free(addr as *mut u8, len) {
                        ok += 1;
                    }
                }
                ok
            }));
        }
        joins.into_iter().map(|j| j.join().unwrap()).sum::<usize>()
    });
    assert_eq!(accepted, N, "every producer's block is queued");
    assert_eq!(h.pending(), N);
    drop(h);
    assert_eq!(a.reclaim_remote(), N as u32, "the owner drains every block");
    assert!(counters_are_clean(&a));
    a.teardown();
}

#[test]
fn uc12_overflow_catches_pushes_beyond_the_inbox_and_refuses_beyond_128() {
    let _s = serialise();
    const N: usize = 130;
    let mut a = Arena::new();
    let mut blocks = Vec::new();
    for _ in 0..N {
        let c = a.push(32);
        assert!(!c.ptr.is_null());
        blocks.push(c);
    }
    let h = a.remote_free_handle();
    let mut accepted = 0usize;
    for c in &blocks {
        if h.free(c.ptr, c.len) {
            accepted += 1;
        }
    }
    assert_eq!(accepted, 128, "64 inbox slots plus 64 overflow slots accept");
    assert_eq!(a.state.inbox.reserved(), 64, "the inbox is full");
    assert_eq!(a.state.overflow.reserved(), 64, "the overflow ring caught the rest");
    assert_eq!(h.pending(), 128);
    drop(h);
    assert_eq!(a.reclaim_remote(), 128, "both rings drain completely");
    assert!(counters_are_clean(&a));
    // The two refused blocks are still live and can be freed locally.
    let mut freed = 0usize;
    for c in &blocks {
        if a.pop(c.ptr, c.len) {
            freed += 1;
        }
    }
    assert!(freed >= 2, "the refused blocks stayed live for the owner");
    a.teardown();
}

#[test]
fn uc12_tombstone_size_drains_like_a_real_extent() {
    let _s = serialise();
    let mut a = Arena::new();
    let c = a.push(128);
    assert!(!c.ptr.is_null());
    let h = a.remote_free_handle();
    assert!(h.free(c.ptr, REMOTE_TOMBSTONE_SIZE), "unknown size is accepted");
    assert_eq!(h.pending(), 1);
    drop(h);
    assert_eq!(a.reclaim_remote(), 1);
    assert!(counters_are_clean(&a));
    let again = a.push(128);
    assert!(!again.ptr.is_null());
    assert!(a.pop(again.ptr, again.len));
    a.teardown();
}

#[test]
fn uc12_direct_tier_block_round_trips_through_the_inbox() {
    let _s = serialise();
    let mut a = Arena::new();
    let c = a.push(FIB_DIRECT_LIMIT + 4096);
    assert!(!c.ptr.is_null(), "a request above the direct limit is granted");
    let h = a.remote_free_handle();
    assert!(h.free(c.ptr, c.len));
    assert_eq!(h.pending(), 1);
    drop(h);
    assert_eq!(a.reclaim_remote(), 1);
    assert!(counters_are_clean(&a));
    a.teardown();
}

#[test]
fn uc12_teardown_drains_a_queued_block() {
    let _s = serialise();
    let mut a = Arena::new();
    let c = a.push(128);
    assert!(!c.ptr.is_null());
    {
        let h = a.remote_free_handle();
        assert!(h.free(c.ptr, c.len));
        assert_eq!(h.pending(), 1);
    }
    a.teardown();
    assert!(counters_are_clean(&a), "teardown drained the inbox before unmapping");
}

#[test]
fn uc12_drop_drains_a_queued_block() {
    let _s = serialise();
    let mut a = Arena::new();
    let c = a.push(128);
    assert!(!c.ptr.is_null());
    {
        let h = a.remote_free_handle();
        assert!(h.free(c.ptr, c.len));
    }
    drop(a);
}

/// `RemoteFree` is the one type that crosses threads. `Allocator` and the queue are the other two
/// shared surfaces; `Arena` and `Heap` stay single-owner by construction.
#[test]
fn uc12_handle_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    fn assert_sync<T: Sync>() {}
    assert_send_sync::<RemoteFree<'static>>();
    assert_sync::<fibmalloc_core::mpsc::MpscFreeQueue<64>>();
}

#[test]
fn uc12_handle_reports_pending_from_the_producer_thread() {
    let _s = serialise();
    let mut a = Arena::new();
    let c = a.push(64);
    assert!(!c.ptr.is_null());
    let addr = c.ptr as usize;
    let len = c.len;
    let h = a.remote_free_handle();
    let seen = std::thread::scope(|s| {
        let h = &h;
        s.spawn(move || {
            let queued = h.free(addr as *mut u8, len);
            (queued, h.pending())
        })
        .join()
        .expect("producer joins")
    });
    assert_eq!(seen, (true, 1));
    drop(h);
    assert_eq!(a.reclaim_remote(), 1);
    assert!(counters_are_clean(&a));
    a.teardown();
}
