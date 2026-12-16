// Isolate the two shapes the gate-lane doc claims about riscv64 codegen:
//   1. fence(SeqCst) emits `fence rw, rw`
//   2. a Relaxed AtomicBool store emits a bare `sb`, no fence
//   3. a Release store emits `fence rw, w`
use std::sync::atomic::{AtomicBool, Ordering, fence};

#[no_mangle]
pub fn relaxed_store(x: &AtomicBool) { x.store(true, Ordering::Relaxed); }

#[no_mangle]
pub fn release_store(x: &AtomicBool) { x.store(true, Ordering::Release); }

#[no_mangle]
pub fn acquire_load(x: &AtomicBool) -> bool { x.load(Ordering::Acquire) }

#[no_mangle]
pub fn dekker(x: &AtomicBool, y: &AtomicBool) -> bool {
    x.store(true, Ordering::Release);
    fence(Ordering::SeqCst);
    !y.load(Ordering::Acquire)
}
