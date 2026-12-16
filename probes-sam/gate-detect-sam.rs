//! Detection harness for the gate's three ordering mechanisms.
//!
//! The committed `outer_owner_and_exclusive_are_mutually_exclusive` couples its overlap check to a bounded
//! `wait_for` (`PROGRESS_LIMIT = 200_000` yields). Raising its round count therefore reports a spurious failure
//! from the wait, not from the ordering under test. This probe drops that coupling: both threads run to a fixed
//! round count, are joined directly, and the only assertion is on the shared in-section counter, so a PASS/FAIL
//! here always means "an overlap was/was not observed in N rounds".
//!
//! It answers the mutation question honestly: does removing *one* of {owner fence, borrower fence, membarrier}
//! let the owner and borrower be inside simultaneously?

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use fibmalloc_core::gate::Gate;

fn main() {
    let rounds: usize = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(500_000);
    let gate = Arc::new(Gate::new());
    let inside = Arc::new(AtomicUsize::new(0));
    let overlap = Arc::new(AtomicUsize::new(0));
    let go = Arc::new(AtomicBool::new(false));

    let mut handles = Vec::new();
    for role in 0..2 {
        let (gate, inside, overlap, go) =
            (Arc::clone(&gate), Arc::clone(&inside), Arc::clone(&overlap), Arc::clone(&go));
        handles.push(std::thread::spawn(move || {
            while !go.load(Ordering::Acquire) {
                std::hint::spin_loop();
            }
            for _ in 0..rounds {
                if role == 0 {
                    let tok = gate.acquire();
                    if inside.fetch_add(1, Ordering::AcqRel) != 0 {
                        overlap.fetch_add(1, Ordering::Relaxed);
                    }
                    inside.store(0, Ordering::Release);
                    drop(tok);
                } else {
                    let tok = gate.try_acquire_exclusive().expect("barrier can fail");
                    if inside.fetch_add(1, Ordering::AcqRel) != 0 {
                        overlap.fetch_add(1, Ordering::Relaxed);
                    }
                    inside.store(0, Ordering::Release);
                    drop(tok);
                }
            }
        }));
    }
    // Release both at once so their first iterations genuinely race.
    go.store(true, Ordering::Release);
    for h in handles {
        h.join().unwrap();
    }
    let n = overlap.load(Ordering::Relaxed);
    println!("rounds={rounds} overlaps={n}");
    assert_eq!(n, 0, "owner and borrower were inside their sections simultaneously");
}
