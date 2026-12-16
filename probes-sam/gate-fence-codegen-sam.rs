// Fence-lowering oracle for the gate strength question (phase 4).
//
// Companion to `gate-strength-sam.rs`. That probe measures whether a form closes the Dekker pair;
// this one answers the prior question, *what instruction does each spelling actually become on this
// target*, and it answers it from `--emit asm` rather than from reading the backend.
//
// Two things here are load-bearing for the strength document:
//
// 1. `fence(Ordering::SeqCst)` must be a real `fence rw,rw`, otherwise "the port fences with rw,rw on
//    both sides" is a claim about source text and not about the binary.
// 2. `fence(Ordering::AcqRel)` was observed to lower to `fence.tso`, which belongs to the Ztso
//    extension. `/proc/cpuinfo` on this board (UltraRISC C100) advertises
//    rv64imafdch...zkt with no `ztso`. A reserved encoding is either an illegal instruction or
//    something the hart ignores, and both outcomes disqualify that spelling, so it gets checked
//    rather than assumed: `gate-strength-sam.rs acqrel-acqrel` is the execution test.
//
// Build (crate-type=lib: there is no main, this file exists only to be compiled and read):
//   SC=$HOME/.jcode/scratch/strength-sam
//   rustc --edition 2021 -O -C codegen-units=1 --crate-type=lib --emit asm \
//         --out-dir $SC probes-sam/gate-fence-codegen-sam.rs
// then grep the .s for fence/amo, with line numbers so each claim is checkable:
//   grep -nE "fence|amo|^[a-zA-Z_].*:" $SC/gate_fence_codegen_sam.s

use std::sync::atomic::Ordering::{Acquire, AcqRel, Release, Relaxed, SeqCst};
use std::sync::atomic::{AtomicBool, fence};

// ---- the two gate sites, spelled exactly as gate.rs spells them ----

/// `gate.rs:344-346`, owner: release store, `owner_barrier()` (:302), acquire load.
#[no_mangle]
pub fn owner_site(active: &AtomicBool, requested: &AtomicBool) -> bool {
    active.store(true, Release);
    fence(SeqCst);
    !requested.load(Acquire)
}

/// `gate.rs:423,440-441`, borrower: release store, inline SeqCst fence, acquire load in the spin.
#[no_mangle]
pub fn borrower_site(requested: &AtomicBool, active: &AtomicBool) -> usize {
    requested.store(true, Release);
    fence(SeqCst);
    let mut spins = 0;
    while active.load(Acquire) {
        core::hint::spin_loop();
        spins += 1;
    }
    spins
}

// ---- every ordering `std` can spell, isolated ----

// `fence(Relaxed)` is not in this list because it does not compile: `invalid_atomic_ordering` is
// deny-by-default on this toolchain, with the diagnostic "ordering modes `Acquire`, `Release`,
// `AcqRel` or `SeqCst`". So the weakest fence `std` can spell is `Acquire` or `Release`, and there is
// no way to ask for a compiler-only fence through `fence` at all (the port's rejected `signal_fence`
// spelling needs `asm!`). That error is quoted verbatim in the strength document.
#[no_mangle]
pub fn f_release() {
    fence(Release);
}
#[no_mangle]
pub fn f_acquire() {
    fence(Acquire);
}
#[no_mangle]
pub fn f_acqrel() {
    fence(AcqRel);
}
#[no_mangle]
pub fn f_seqcst() {
    fence(SeqCst);
}

#[no_mangle]
pub fn st_relaxed(x: &AtomicBool) {
    x.store(true, Relaxed);
}
#[no_mangle]
pub fn st_release(x: &AtomicBool) {
    x.store(true, Release);
}
#[no_mangle]
pub fn st_seqcst(x: &AtomicBool) {
    x.store(true, SeqCst);
}
#[no_mangle]
pub fn ld_relaxed(x: &AtomicBool) -> bool {
    x.load(Relaxed)
}
#[no_mangle]
pub fn ld_acquire(x: &AtomicBool) -> bool {
    x.load(Acquire)
}
#[no_mangle]
pub fn ld_seqcst(x: &AtomicBool) -> bool {
    x.load(SeqCst)
}
#[no_mangle]
pub fn rmw_seqcst(x: &AtomicBool) -> bool {
    x.swap(true, SeqCst)
}
/// The upstream-shaped publish: one acquire-release RMW, which carries both edges in a single
/// instruction, so no separate fence is needed. This is the spelling to compare against
/// `dekker_amo` below.
#[no_mangle]
pub fn rmw_acqrel(x: &AtomicBool) -> bool {
    x.swap(true, AcqRel)
}
#[no_mangle]
pub fn cas_seqcst(x: &AtomicBool) -> bool {
    x.compare_exchange(false, true, SeqCst, Relaxed).is_ok()
}

// ---- the RVVMA forms std cannot spell, for the minimal-barrier question ----

/// No `nomem`: an asm block without `nomem` is a memory clobber, so the compiler may not move the
/// stores and loads across it. With `nomem` it would test a different program than the source reads.
macro_rules! rf {
    ($s:literal) => {
        unsafe { core::arch::asm!($s, options(preserves_flags)) }
    };
}

#[no_mangle]
pub fn raw_rw_rw() {
    rf!("fence rw,rw");
}
#[no_mangle]
pub fn raw_rw_r() {
    rf!("fence rw,r");
}
#[no_mangle]
pub fn raw_w_rw() {
    rf!("fence w,rw");
}
#[no_mangle]
pub fn raw_w_r() {
    rf!("fence w,r");
}
#[no_mangle]
pub fn raw_r_rw() {
    rf!("fence r,rw");
}
#[no_mangle]
pub fn raw_rw_w() {
    rf!("fence rw,w");
}
#[no_mangle]
pub fn raw_r_r() {
    rf!("fence r,r");
}
#[no_mangle]
pub fn raw_w_w() {
    rf!("fence w,w");
}

/// The candidate minimal pair, spelled once per side, with the gate's own store/load around it.
#[no_mangle]
pub fn dekker_w_r(active: &AtomicBool, requested: &AtomicBool) -> bool {
    active.store(true, Release);
    rf!("fence w,r");
    !requested.load(Acquire)
}

#[no_mangle]
pub fn dekker_r_rw(active: &AtomicBool, requested: &AtomicBool) -> bool {
    active.store(true, Release);
    rf!("fence r,rw");
    !requested.load(Acquire)
}

/// What sequentially consistent atomic ops do to the same pair with no separate fence at all.
#[no_mangle]
pub fn dekker_sc_ops(active: &AtomicBool, requested: &AtomicBool) -> bool {
    active.store(true, SeqCst);
    !requested.load(SeqCst)
}

/// The upstream-shaped alternative: one acquire-release RMW as the publish, no fence.
#[no_mangle]
pub fn dekker_amo(active: &AtomicBool, requested: &AtomicBool) -> bool {
    active.swap(true, SeqCst);
    !requested.load(Relaxed)
}
