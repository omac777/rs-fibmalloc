// Can `account()`'s release ordering be tested for? No, and this probe is the measurement that says so.
//
// The claim under test (arena.rs, `account`): the counter is stored release so a thread that observes the new
// `free_pages`/`mapped_bytes` also observes the structural writes that preceded it. Downstream readers are
// `__available_buffer` (arena.hpp:1181) and the drain paths, all on other threads.
//
// Instrument: a store-buffer shape. Writer publishes a payload with a Relaxed store then the counter with the
// ordering under test; reader spins on the counter with an Acquire load and then reads the payload. A
// violation is seeing the counter moved without the payload.
//
// Result, riscv64 board, `rustc -O`, 200_000 rounds per ordering:
//     release store: violations 0 / 200000 rounds
//     relaxed store: violations 0 / 200000 rounds
//     seqcst store:  violations 0 / 200000 rounds
//
// So all three orderings are indistinguishable to this instrument and no unit test on ordering can fail here:
// a test built on it would be green against a downgraded store, which is the vacuous-green failure this lane
// has been warned about repeatedly. The spin loop is the reason it has no power - once the acquire load
// succeeds the payload store is long visible, and the per-round thread spawn (~0.4 ms) dominates any window
// where reordering could show. Making this bite needs the board hammered from both sides for a long time with
// no spawn in the loop, which belongs in the phase 7 concurrency harness, not a unit test.
//
// Consequence recorded in arena_test.rs: `account` keeps its release store on code-reading grounds (the header
// says so at :107-:110 and the ordering rationale is in the doc), and there is deliberately no test that
// pretends to verify it.
// Store-buffer style probe: does downgrading account()'s release store to relaxed make
// a paired acquire load observable out of order on THIS riscv64 board?
use std::sync::atomic::Ordering::{Acquire, Relaxed, Release, SeqCst};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;

const ROUNDS: usize = 200_000;

fn run(store_ord: Ordering, tag: &str) -> usize {
    let mut violations = 0usize;
    for _ in 0..ROUNDS {
        let payload = Arc::new(AtomicUsize::new(0));
        let counter = Arc::new(AtomicUsize::new(0));
        let (p1, c1) = (payload.clone(), counter.clone());
        let w = thread::spawn(move || {
            p1.store(0xA5A5, Relaxed);           // the "structural change"
            c1.store(1, store_ord);              // account(): release in production
        });
        let (p2, c2) = (payload.clone(), counter.clone());
        let r = thread::spawn(move || {
            while c2.load(Acquire) == 0 { thread::yield_now(); }
            p2.load(Relaxed)                     // must be 0xA5A5
        });
        w.join().unwrap();
        if r.join().unwrap() != 0xA5A5 { violations += 1; }
    }
    println!("{tag}: violations {violations} / {ROUNDS} rounds");
    violations
}

fn main() {
    run(Release, "release store");
    run(Relaxed, "relaxed store");
    run(SeqCst, "seqcst store");
}
