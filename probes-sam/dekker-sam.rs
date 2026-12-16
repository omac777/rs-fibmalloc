// Does the gate's Dekker pair actually break on this board without a StoreLoad barrier?
//
// H4 in docs-sam/fibmalloc-micron-dependency-sam.md claims RVWMA permits both threads to read the other's
// flag as clear, so both enter their critical section at once. That claim is the entire justification for the
// fence in gate.rs, so it gets tested rather than argued.
//
// Variants:
//   A  release store -> acquire load, NO barrier  (what a naive transliteration gives you)
//   B  release store -> SeqCst fence -> acquire load, both sides  (what gate.rs does)
//   C  owner fences, borrower pays membarrier(PRIVATE_EXPEDITED)  (upstream's expedited arm)
//   D  owner uses a compiler-only barrier (the literal `signal_fence`), borrower pays membarrier
//
// Violation instrument: after its load says "the other is not inside", each side enters a counting region.
// If both are inside simultaneously, `inside` hits 2: that is one arena being mutated by two threads.
use std::sync::atomic::Ordering::{Acquire, Release, Relaxed, SeqCst};
use std::sync::atomic::{AtomicBool, AtomicUsize, fence};
use std::thread;

const N: usize = 5_000_000;
const SYS_MEMBARRIER: usize = 283; // libc riscv64, per the dependency document's constant table

unsafe fn membarrier(cmd: usize) -> isize {
    let ret: isize;
    core::arch::asm!(
        "ecall",
        inlateout("a0") cmd => ret,
        in("a1") 0usize,
        in("a2") 0usize,
        in("a7") SYS_MEMBARRIER,
        options(nostack)
    );
    ret
}

/// A compiler-only barrier: the exact form of micron's `signal_fence`, which gate.rs chose not to port.
#[inline(always)]
fn compiler_fence_only() {
    unsafe { core::arch::asm!("", options(nomem, preserves_flags)) };
}

fn run(variant: &str) {
    let active = AtomicBool::new(false);
    let requested = AtomicBool::new(false);
    let inside = AtomicUsize::new(0);
    let overlap = AtomicUsize::new(0);
    let owner_entered = AtomicUsize::new(0);
    let borrower_entered = AtomicUsize::new(0);

    if variant == "C" || variant == "D" {
        let rc = unsafe { membarrier(16) }; // REGISTER_PRIVATE_EXPEDITED
        assert_eq!(rc, 0, "registration must succeed to test variant {variant}");
    }

    let v = variant.as_bytes()[0];
    let t0 = std::time::Instant::now();
    thread::scope(|s| {
        let (a, r, ins, ov, oe) = (&active, &requested, &inside, &overlap, &owner_entered);
        s.spawn(move || {
            for _ in 0..N {
                a.store(true, Release);
                match v {
                    b'A' => {}
                    b'B' | b'C' => fence(SeqCst),
                    b'D' => compiler_fence_only(),
                    _ => unreachable!(),
                }
                if !r.load(Acquire) {
                    if ins.fetch_add(1, Relaxed) != 0 {
                        ov.fetch_add(1, Relaxed);
                    }
                    oe.fetch_add(1, Relaxed);
                    ins.fetch_sub(1, Relaxed);
                }
                a.store(false, Release);
            }
        });
        let (a, r, ins, ov, be) = (&active, &requested, &inside, &overlap, &borrower_entered);
        s.spawn(move || {
            for _ in 0..N {
                r.store(true, Release);
                match v {
                    b'A' | b'B' => {
                        if v == b'B' {
                            fence(SeqCst);
                        }
                    }
                    b'C' | b'D' => {
                        let _ = unsafe { membarrier(8) }; // PRIVATE_EXPEDITED
                    }
                    _ => unreachable!(),
                }
                if !a.load(Acquire) {
                    if ins.fetch_add(1, Relaxed) != 0 {
                        ov.fetch_add(1, Relaxed);
                    }
                    be.fetch_add(1, Relaxed);
                    ins.fetch_sub(1, Relaxed);
                }
                r.store(false, Release);
            }
        });
    });
    println!(
        "variant {variant}: N={N} overlaps={} owner_entered={} borrower_entered={} elapsed={:?}",
        overlap.load(Relaxed),
        owner_entered.load(Relaxed),
        borrower_entered.load(Relaxed),
        t0.elapsed()
    );
}

fn main() {
    let arg = std::env::args().nth(1).unwrap_or_else(|| "A".into());
    run(&arg);
}
