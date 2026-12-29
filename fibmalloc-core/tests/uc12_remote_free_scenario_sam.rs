//! UC-12 level-0 scenario: free from a different thread than the allocator.
//!
//! Requirement source: API-SPEC §2 row UC-12, "Free from a different thread than the allocator", promise P7
//! (`__remote_push` / `__remote_drain` / `__poll_remote`, `arena.hpp`, `src/mpsc_free.hpp`). The dashboard row
//! this maps to is row 10 ("free from another thread").
//!
//! Altitude: core, where the mechanism lives. The owner allocates a block and creates a `RemoteFree` handle.
//! A worker thread calls `free` on that handle, which queues the block in the arena's inbox. The owner then
//! drains the inbox and the block returns to the arena's circulation. The handle borrows the arena for its
//! lifetime, so the owner cannot mutate it while a producer exists; that borrow is the D3 contract.

use fibmalloc_core::arena::Arena;
use std::sync::atomic::Ordering;
use std::sync::{Mutex, MutexGuard, OnceLock};

fn serialise() -> MutexGuard<'static, ()> {
    static SERIAL: OnceLock<Mutex<()>> = OnceLock::new();
    let m = SERIAL.get_or_init(|| Mutex::new(()));
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[test]
fn uc12_free_from_another_thread_is_routed_through_the_owner_inbox() {
    let _s = serialise();
    let mut a = Arena::new();
    let block = a.push(128);
    assert!(!block.ptr.is_null(), "UC-12: the arena grants a block");

    let addr = block.ptr as usize;
    let len = block.len;
    let h = a.remote_free_handle();
    assert!(h.owns(block.ptr), "UC-12: the handle recognises its block");

    let accepted = std::thread::scope(|s| {
        let h = &h;
        s.spawn(move || {
            // SAFETY: the owner allocated this block and will not touch it until the scope joins.
            let p = addr as *mut u8;
            h.free(p, len)
        })
        .join()
        .expect("the foreign producer thread joins")
    });
    assert!(accepted, "UC-12: the foreign free is queued");
    assert_eq!(h.pending(), 1, "UC-12: one block is queued for the owner");
    assert_eq!(a.state.inbox.reserved(), 1, "UC-12: the block reached the arena's inbox");
    drop(h);

    let drained = a.reclaim_remote();
    assert_eq!(drained, 1, "UC-12: the owner drains the queued block");
    assert_eq!(a.state.pending.load(Ordering::Relaxed), 0, "UC-12: nothing remains pending");
    // SAFETY: the owner is the sole consumer of the inbox.
    assert_eq!(
        unsafe { a.state.inbox.consumed() },
        a.state.inbox.reserved(),
        "UC-12: the inbox was fully consumed"
    );

    // The block is live in the arena again, so the next grant succeeds and can be freed locally.
    let again = a.push(128);
    assert!(!again.ptr.is_null(), "UC-12: the arena keeps serving after the drain");
    assert!(a.pop(again.ptr, again.len));
    a.teardown();
}
