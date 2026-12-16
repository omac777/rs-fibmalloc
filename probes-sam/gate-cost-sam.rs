//! Borrower-path cost of the committed gate, measured on the Milk-V Titan.
//!
//! Answers the question `docs-sam/fibmalloc-gate-lane-sam.md` section 8 explicitly leaves open: is upstream's
//! premise at `fib_gate.hpp:13-15` (let the borrower pay for the hardware fence with `membarrier`) true on RVWMA,
//! given that this port also fences unconditionally on both sides?
//!
//! Run it against the committed tree:
//!
//! ```sh
//! cp probes-sam/gate-cost-sam.rs fibmalloc-core/tests/
//! taskset -c 4 cargo test --release -p fibmalloc-core --test gate-cost-sam -- --ignored --nocapture
//! rm fibmalloc-core/tests/gate-cost-sam.rs
//! ```
//!
//! `taskset` pins the *harness* thread to one CPU. The contended case cannot be pinned further without defeating
//! its purpose: a gate handshake between two cores is the only shape that has a StoreLoad window at all, so
//! pinning both threads to one core would measure a context-switch round trip instead of the barrier.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use fibmalloc_core::gate::Gate;

/// Acquisitions per measured phase. Small enough that all three phases finish in well under a second, and far
/// larger than the window the unfenced Dekker pair needs to reproduce: `probes-sam/dekker-sam.rs` sees overlaps
/// within its first few thousand iterations, so a phase of this size cannot hide a real ordering hole.
const ITERS: u32 = 20_000;
/// Whole repeats. The spread is printed, because one number from one phase is not a measurement on an 8-core
/// board that is also doing kernel work.
const REPEATS: u32 = 5;

/// Time `f` over a fresh gate, `REPEATS` times, and print the best and worst per-operation cost.
fn bench(name: &str, f: impl Fn(&Arc<Gate>, u32) -> Duration) {
    let mut best = Duration::MAX;
    let mut worst = Duration::ZERO;
    for _ in 0..REPEATS {
        let gate = Arc::new(Gate::new());
        let d = f(&gate, ITERS);
        best = best.min(d);
        worst = worst.max(d);
    }
    let per = |d: Duration| d.as_nanos() as f64 / ITERS as f64;
    println!("{name:<18} {:8.1} ns/op   spread {:.1}..{:.1}", per(best), per(best), per(worst));
}

#[test]
#[ignore = "hardware cost probe, not a correctness gate"]
fn gate_cost() {
    println!(
        "gate cost probe: iters={ITERS} repeats={REPEATS} profile=release arch={}",
        std::env::consts::ARCH
    );

    // Owner path: acquire + drop, uncontended. Every allocation takes this, so it is the number upstream's
    // `signal_fence` arm was designed to protect.
    bench("owner", |gate, n| {
        let t = Instant::now();
        for _ in 0..n {
            drop(gate.acquire());
        }
        t.elapsed()
    });

    // Borrower path, gate otherwise idle: one `membarrier` IPI per acquisition, plus the unconditional fence.
    // Registration is latched on the first call, so the per-gate cost here is the IPI and not the registration.
    bench("exclusive idle", |gate, n| {
        let t = Instant::now();
        for _ in 0..n {
            drop(gate.try_acquire_exclusive().expect("only the syscall can fail"));
        }
        t.elapsed()
    });

    // Borrower contended with a live owner on another core: the shape `freeze_sheet` and `relinquish` actually
    // see, and the only one where an extra barrier shows up as lost throughput rather than a constant.
    bench("exclusive+owner", |gate, n| {
        let stop = Arc::new(AtomicBool::new(false));
        let owner_ops = Arc::new(AtomicUsize::new(0));
        let (g2, s2, o2) = (Arc::clone(gate), Arc::clone(&stop), Arc::clone(&owner_ops));
        let h = std::thread::spawn(move || loop {
            if s2.load(Ordering::Relaxed) {
                break;
            }
            drop(g2.acquire());
            o2.fetch_add(1, Ordering::Relaxed);
        });
        // Let the owner reach steady state before timing the borrower.
        std::thread::sleep(Duration::from_millis(2));
        let t = Instant::now();
        for _ in 0..n {
            drop(gate.try_acquire_exclusive().expect("only the syscall can fail"));
        }
        let d = t.elapsed();
        stop.store(true, Ordering::Relaxed);
        let _ = h.join();
        let ops = owner_ops.load(Ordering::Relaxed);
        // Both directions of the handshake matter: the borrower's per-op cost and how many owner acquisitions
        // the barrier cost the other core, which is the effect that actually reaches allocation throughput.
        println!("{:<18} {:8.1} ns/op   owner got {ops} acquisitions in the same window", "", d.as_nanos() as f64 / n as f64);
        d
    });
}
