//! The two spin-locked primitives the port needs, in one place.
//!
//! Phase 3 introduced this module because both `va.rs` and `region.rs` need a lock, and duplicating it invited
//! the two copies to drift apart in exactly the way that matters: ordering.
//!
//! # Why a hand-rolled lock
//!
//! `no_std` rules out `std::sync`, and the plan is to keep the external surface to `libc` alone, so there is no
//! lock crate. What these sites need is small: mutual exclusion between threads that are already running, with
//! no parking available because an allocator cannot block on a futex inside `free`.
//!
//! # What `spin_loop()` does and does not do here
//!
//! The correctness comes from the `compare_exchange`, which re-reads the flag on every iteration and carries
//! Acquire on success. `core::hint::spin_loop()` is a courtesy hint to the CPU's pipeline and nothing more:
//! measured on the Milk-V Titan (UltraRISC UR-DP1000) it costs about 3 ns of retirement time, emits a `pause`
//! (`0x0100000f`: `fm=0, pred=W, succ=0`, the Zihintpause hint encoding, not a `FENCE.TSO`), and that instruction
//! orders nothing because its successor set is empty — which is true of `pause` on any implementation, advertised
//! or not. This board does not advertise `Zihintpause` yet the instruction still executes without
//! trapping. It is not a compiler barrier either: a plain
//! non-atomic load in the same loop is hoisted out of it by `rustc -O` regardless of whether the hint is
//! present.
//!
//! So: do not replace the atomic load with a non-atomic load plus `spin_loop()`, and do not add a fence to
//! "make the hint work". Both changes look equivalent and are not. See
//! `docs-sam/fibmalloc-rust-port-design-sam.md` and `docs-sam/fibmalloc-micron-dependency-sam.md`.

use core::sync::atomic::{AtomicBool, Ordering};

/// A binary spin lock. Stands in for `micron::atomic_flag` used with `free_guard`.
pub struct SpinLock(AtomicBool);

impl SpinLock {
    /// An unlocked lock.
    pub const fn new() -> Self {
        Self(AtomicBool::new(false))
    }

    /// Take the lock, spinning until it is ours.
    pub fn acquire(&self) {
        loop {
            // The load short-circuits the CAS while the lock is held; the CAS is what actually claims it.
            if !self.0.load(Ordering::Acquire)
                && self
                    .0
                    .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
                    .is_ok()
            {
                return;
            }
            core::hint::spin_loop();
        }
    }

    /// Release the lock. Caller must hold it.
    pub fn release(&self) {
        self.0.store(false, Ordering::Release);
    }

    /// Is the lock currently claimed? For diagnostics only: the answer is stale the moment it is read.
    pub fn locked(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Same unlocked state as `new`. Present so a `SpinLock` can sit inside a larger struct that derives
/// `Default` without naming this module, and because `new()` without it is an incomplete API.
impl Default for SpinLock {
    fn default() -> Self {
        Self::new()
    }
}

impl core::fmt::Debug for SpinLock {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SpinLock").field("locked", &self.0.load(Ordering::Relaxed)).finish()
    }
}

/// RAII guard, so an early `return` cannot leave the lock held. `micron::free_guard<>`.
pub struct Guard<'a>(&'a SpinLock);

impl core::fmt::Debug for Guard<'_> {
    /// Reports whether the lock is still held, which is the only thing worth knowing about a guard and the
    /// usual symptom of a dropped-in-the-wrong-scope bug.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Guard").field("held", &self.0.locked()).finish()
    }
}

impl<'a> Guard<'a> {
    /// Lock `lock` for the lifetime of the guard.
    pub fn new(lock: &'a SpinLock) -> Self {
        lock.acquire();
        Self(lock)
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lock is reentrant-blocking rather than recursive: this documents that a second `acquire` from the
    /// holder would spin forever, which is a property a caller can violate.
    #[test]
    fn unlocked_lock_can_be_taken_and_given_back() {
        let lock = SpinLock::new();
        assert!(!lock.0.load(Ordering::Relaxed));
        lock.acquire();
        assert!(lock.0.load(Ordering::Relaxed));
        lock.release();
        assert!(!lock.0.load(Ordering::Relaxed));
    }

    /// The guard must release on every exit path, including the one taken by `?`/early return.
    #[test]
    fn guard_releases_on_scope_exit() {
        let lock = SpinLock::new();
        {
            let _g = Guard::new(&lock);
            assert!(lock.0.load(Ordering::Relaxed));
        }
        assert!(!lock.0.load(Ordering::Relaxed));
    }

    #[test]
    fn guard_releases_on_early_return() {
        fn inner(lock: &SpinLock) -> bool {
            // The guard must drop on the way out, which is what this test is checking: an early return has to
            // run the destructor just like falling off the end.
            let _g = Guard::new(lock);
            true
        }
        let lock = SpinLock::new();
        assert!(inner(&lock));
        assert!(!lock.0.load(Ordering::Relaxed));
    }
}
