//! A single serialising mutex for the tests that touch the port's global OS-facing state.
//!
//! This exists because the port is deliberately global: the VA reservation base, the free-run table, the flat
//! region directory, and the radix root are all process-wide `static`s, exactly as they are upstream. Cargo
//! runs tests in a process on many threads, so two tests that each `carve` or `publish` can interleave and
//! see each other's state, and a test that frees a range can hand that same offset to a test still running.
//!
//! Those would be flaky failures that look like allocator bugs. Rather than make each test tolerate
//! concurrency it was never meant to have, every test that reaches this state takes the global lock below.
//!
//! Not used by pure tests (`config`, `topology`, `tree`, `sync`), which touch no globals and still run in
//! parallel.

/// Held by any test that mutates the reservation or the region directory.
///
/// `std` is available under `cfg(test)` because the crate's `no_std` is a `cfg_attr(not(test), ...)`, so this
/// can use a real mutex instead of the port's own spin lock, which is what keeps a poisoning bug in
/// [`crate::sync`] from being able to hang the suite.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Take the suite-wide serialising lock, tolerating a poisoned predecessor.
///
/// Poisoning here means some earlier test panicked while holding it. There is no invariant in the
/// reservation or the directory that a panic could leave half-written in a way that matters to a later test,
/// because each test establishes its own state, so failing every remaining test would report one real failure
/// as dozens of confusing ones.
pub(crate) fn serialise() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}
