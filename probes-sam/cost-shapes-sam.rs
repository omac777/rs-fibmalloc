//! The emitted fence count for each cost-mode shape in `probes-sam/gate-strength-sam.rs`, isolated one
//! function per shape.
//!
//! Why: `docs-sam/fibmalloc-gate-strength-sam.md` §4 reports per-variant ns/round and calls the first row
//! "release+acquire (no barrier)". That label is true of the *source* and false of the *object*. The row
//! already contains three FENCE instructions, because a scalar `store(Release)` and `load(Acquire)` each
//! cost their own one-sided fence on this target (`probes-sam/cas-lowering-sam.rs`, same finding). So the
//! §4 spread is a count of emitted fences, not a comparison of "some fence forms vs none", and any reader
//! who took the baseline as fence-free would overstate the gate's fence overhead by 3x.
//!
//! The shapes below are transcriptions of the probe's `owner_round` arms: `MODE` selects the publish/poll
//! spelling and `BAR` selects the barrier slot, so `baseline_round` is MODE=0/BAR=0 and `gated_round` is
//! MODE=0/BAR=1 which is what `gate.rs` actually runs. Written out separately because in the real probe
//! `cost()` inlines all variants into one body, so per-variant attribution there is not possible from the
//! disassembly alone.
//!
//! Build (no board needed):
//!   rustc -O --edition 2021 --crate-type=lib --emit obj cost-shapes-sam.rs -o cost-shapes-sam.o
//!   for f in baseline gated acqrel_swap scops seqcx_swap_relaxed scops_plus_seqcst; do
//!     printf "%-22s " "$f"; llvm-objdump -d --no-show-raw-insn cost-shapes-sam.o \
//!       | awk -v F="${f}_round" 'index($0,"<"F">:"){g=1;next} g&&/^[[:space:]]*$/{exit} g' | grep -c fence
//!   done
//!
//! Measured this session on rustc 1.102.0-nightly (fb83c26bd 2026-12-12), riscv64gc, --crate-type=lib:
//!
//!   shape                     fences   ns/round in Sec 4 (from g4 cost mode, the log, not this file)
//!   seqcx_swap_relaxed            1     31.36   <- cheapest, and payload-broken
//!   acqrel_swap                   2     38.42   <- swap needs no fence; the Acq load and Rel->clear do
//!   baseline (no barrier)         3     43.93   <- NOT fence-free: rw,w / r,rw / rw,w
//!   gated (gate today)            4     50.76   <- baseline + the fence rw,rw at gate.rs:303/:440
//!   scops                         6     58.58   <- SeqCst store/load each add a fence rw,rw
//!   scops_plus_seqcst             7     66.21   <- one more than scops, the explicit fence
//!
//! Sorted by count the table is strictly monotonic in ns/round, and the consecutive steps are 7.06, 5.51,
//! 6.83, 3.91 (over two counts), 7.63 ns. So §4's spread is measuring *how many FENCE instructions the
//! compiler emitted*, which is a different quantity from *which fence form is cheaper*. It is why the
//! "no fence form is cheaper than another" conclusion in §4 holds: every row in that block emits exactly
//! four fences and they all land in 50.56-50.94 ns.
//!
//! Caveat so this is not over-read: the AMO rows use `amoor.w.aqrl` (an `AtomicBool` RMW is a word AMO, not
//! a doubleword one) and so differ from the scalar rows in two variables at once, access width and fence
//! count. The monotonicity survives that; a causal per-fence price does not, which is why the steps above
//! are listed rather than averaged.

use std::sync::atomic::{AtomicBool, Ordering};

#[repr(C)]
pub struct Flags {
    pub active: AtomicBool,
    pub requested: AtomicBool,
}

/// MODE=0, BAR=0. The §4 row "release+acquire (no barrier)". Emits 3 fences: `fence rw,w` for the first
/// release store, `fence r,rw` for the acquire load, `fence rw,w` for the clearing store.
#[inline(never)]
#[no_mangle]
pub extern "C" fn baseline_round(f: &Flags, out: &mut u64) -> bool {
    f.active.store(true, Ordering::Release);
    let c = !f.requested.load(Ordering::Acquire);
    *out ^= c as u64;
    f.active.store(false, Ordering::Release);
    c
}

/// MODE=0, BAR=1. This is `gate.rs` today: the same release/acquire pair with `fence(Ordering::SeqCst)`
/// between them. 4 fences, one more than the baseline, which is the real marginal cost of the barrier the
/// lane was asked about.
#[inline(never)]
#[no_mangle]
pub extern "C" fn gated_round(f: &Flags, out: &mut u64) -> bool {
    f.active.store(true, Ordering::Release);
    std::sync::atomic::fence(Ordering::SeqCst);
    let c = !f.requested.load(Ordering::Acquire);
    *out ^= c as u64;
    f.active.store(false, Ordering::Release);
    c
}

/// MODE=2, BAR=0: `swap(AcqRel)` publish, `load(Acquire)` poll. The cheapest *correct* RMW form in §4.
/// Two fences, not zero: the swap needs none (`amoor.w.aqrl` carries the ordering) but the scalar acquire
/// load and the trailing release store still each cost one.
#[inline(never)]
#[no_mangle]
pub extern "C" fn acqrel_swap_round(f: &Flags, out: &mut u64) -> bool {
    f.active.swap(true, Ordering::AcqRel);
    let c = !f.requested.load(Ordering::Acquire);
    *out ^= c as u64;
    f.active.store(false, Ordering::Release);
    c
}

/// MODE=1, BAR=0: SeqCst store and SeqCst load. 6 fences. An `AtomicBool` store is still a scalar `sb`, so
/// SeqCst does not buy a stronger single-instruction encoding here: std emits the release-side `fence rw,w`
/// *and* a two-sided `fence rw,rw` for the store, then `fence rw,rw` plus `fence r,rw` for the load, and the
/// trailing release store adds two more.
#[inline(never)]
#[no_mangle]
pub extern "C" fn scops_round(f: &Flags, out: &mut u64) -> bool {
    f.active.store(true, Ordering::SeqCst);
    let c = !f.requested.load(Ordering::SeqCst);
    *out ^= c as u64;
    f.active.store(false, Ordering::SeqCst);
    c
}

/// MODE=1 plus the explicit barrier, the most expensive row in §4. 7 fences: exactly one more than
/// `scops_round`, which is the cleanest possible demonstration that §4's spread is counting fences.
#[inline(never)]
#[no_mangle]
pub extern "C" fn scops_plus_seqcst_round(f: &Flags, out: &mut u64) -> bool {
    f.active.store(true, Ordering::SeqCst);
    std::sync::atomic::fence(Ordering::SeqCst);
    let c = !f.requested.load(Ordering::SeqCst);
    *out ^= c as u64;
    f.active.store(false, Ordering::SeqCst);
    c
}

/// MODE=3: `swap(SeqCst)` publish, `load(Relaxed)` poll. One fence, the trailing release store's, and the
/// shape §4 marks payload-broken: the relaxed poll carries no ordering at all, so the Dekker pair is wide
/// open. Included because it is the low anchor that makes the monotonicity visible.
#[inline(never)]
#[no_mangle]
pub extern "C" fn seqcx_swap_relaxed_round(f: &Flags, out: &mut u64) -> bool {
    f.active.swap(true, Ordering::SeqCst);
    let c = !f.requested.load(Ordering::Relaxed);
    *out ^= c as u64;
    f.active.store(false, Ordering::Release);
    c
}
