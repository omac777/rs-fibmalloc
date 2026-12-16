//! Does a Rust atomic CAS emit a `FENCE` instruction on `riscv64gc-unknown-linux-gnu`, or does it carry
//! its ordering inside the LR/SC encoding? And what does an explicit `atomic::fence` emit for each
//! ordering?
//!
//! Why this file exists rather than a scratch file: `docs-sam/fibmalloc-gate-strength-sam.md` cites this
//! measurement as evidence, and the first version of it lived only under `$JCODE_SCRATCH_DIR/`, which is
//! disposable. It was gone within the hour while the citation stayed green, which is precisely the failure
//! `probes-sam/README-sam.md` describes. Anything a document quotes a number from belongs here.
//!
//! The claim under test came from `docs-sam/riscv-fence-encodings-sam.md`: §3.6 asserts that "LR/SC with
//! aq/rl bits and explicit fence.tso have the SAME ordering strength for AcqRel", and offers that as a
//! reason an AcqRel fence would be "safe to substitute". A substitution argument needs to know what a CAS
//! actually emits, because if it emits no fence then the two are not the same kind of object: one is a
//! single instruction-pair with the ordering in its bit fields, the other is an ordering applied to
//! *separate* accesses.
//!
//! This answers three questions, none of which need the board:
//!   1. does a CAS emit a FENCE at all, and does `compare_exchange` differ from `compare_exchange_weak`?
//!   2. which LR/SC bit encoding does each success/failure ordering pair select?
//!   3. do acquire/release *atomics* emit a fence, or is the ordering inside the access encoding?
//!
//! Q3 is the one that surprised me, and it is the reason this probe is worth keeping. The answer differs by
//! the shape of the operation, and it is the opposite of what the sentence "the ordering lives in the
//! encoding" suggests:
//!
//!   - a CAS gets its ordering in the LR/SC bit fields and emits no FENCE,
//!   - a scalar `load(Acquire)` / `store(Release)` on `AtomicUsize` emits a plain `ld` / `sd`
//!     **plus** a one-sided FENCE, because a scalar load/store has no aq/rl bits to carry anything.
//!
//! Build (no board needed; asm and object output only):
//!   rustc -O --edition 2021 --crate-type=lib --emit asm --emit obj \
//!     cas-lowering-sam.rs -o cas-lowering-sam.s
//! Read it with:
//!   awk '/^cas_weak:/,/\.Lfunc_end/' cas-lowering-sam.s
//!   llvm-objdump -d cas-lowering-sam.o | grep -E "lr\.|sc\.|amo|fence"
//!
//! Result on rustc 1.102.0-nightly (fb83c26bd 2026-12-12), riscv64gc, measured this session:
//!   cas_weak     lr.d.aq   a3,(a0)   +  sc.d.rl  a4,r,(a0)     ; no fence, not aqrl
//!   cas_strong   lr.d.aq   a3,(a0)   +  sc.d.rl  a4,r,(a0)     ; byte-identical to weak
//!   cas_seqcx    lr.d.aqrl a3,(a0)   +  sc.d.rl  a4,r,(a0)     ; SeqCst does add aqrl, still no fence
//!   load_release_store  ld + fence r,rw ; fence rw,w + sd ; amoswap.d.aqrl   ; scalar ops DO get fences
//!   fence_acquire   fence r,rw                                     ; 0x0230000f
//!   fence_release   fence rw,w                                     ; 0x0310000f
//!   fence_acqrel    fence.tso                                      ; 0x8330000f
//!   fence_seqcst    fence rw,rw                                    ; 0x0330000f
//! So a CAS carries its ordering in the LR/SC bit fields and emits no FENCE, and the explicit fences are
//! separate instructions with a different mechanism. "Same ordering strength" is not the same as "same
//! instruction", which is why §3.6's substitution argument does not transfer to this gate without the
//! Dekker measurement in `gate-strength-sam.rs`.

use std::sync::atomic::{AtomicUsize, Ordering};

pub static V: AtomicUsize = AtomicUsize::new(0);

/// `compare_exchange_weak` with the ordering pair the gate's neighbours use: AcqRel success, Acquire failure.
/// Emits `lr.d.aq` / `sc.d.rl` and no fence.
#[no_mangle]
pub fn cas_weak() -> bool {
    V.compare_exchange_weak(1, 2, Ordering::AcqRel, Ordering::Acquire).is_ok()
}

/// The same CAS spelled strong. LLVM unrolls the weak form into this loop shape, so the interesting fact is
/// whether the emitted *encoding* differs. It does not: same two instructions, same bit fields.
#[no_mangle]
pub fn cas_strong() -> bool {
    V.compare_exchange(1, 2, Ordering::AcqRel, Ordering::Acquire).is_ok()
}

/// SeqCst CAS, included to show the target does encode a stronger RMW when asked (`lr.d.aqrl`). So the
/// absence of aqrl above is a consequence of the AcqRel spelling, not a limitation of the backend.
#[no_mangle]
pub fn cas_seqcx() -> bool {
    V.compare_exchange(1, 2, Ordering::SeqCst, Ordering::SeqCst).is_ok()
}

/// An acquire load, a release store, and an AcqRel swap, i.e. the atomic shapes `gate.rs` uses around its
/// fences. Measured: the `ld` and the `sd` are *scalar* and each gets a separate one-sided fence
/// (`fence r,rw` before, `fence rw,w` after), while the swap carries its ordering as `amoswap.d.aqrl` and
/// needs none. So "acquire/release" is not one mechanism on this target: for an RMW it is a bit field, for a
/// scalar access it is an extra instruction.
///
/// This is the mechanism behind the rlib census in `docs-sam/fibmalloc-gate-strength-sam.md` §2.5: the 29
/// `fence r,rw` and 28 `fence rw,w` are not hand-written fences at all, they are the compiler-supplied
/// ordering for scalar acquire loads and release stores. Only the 3 `fence rw,rw` are source-level.
#[no_mangle]
pub fn load_release_store() -> usize {
    let a = V.load(Ordering::Acquire);
    V.store(a + 1, Ordering::Release);
    V.swap(7, Ordering::AcqRel)
}

/// The explicit fence the crate actually writes. Contrast with the CAS functions above: the gate's ordering
/// is a separate instruction, not an ordering the RMW already carries.
#[no_mangle]
pub fn fence_seqcst() {
    core::sync::atomic::fence(Ordering::SeqCst);
}

/// The hypothetical weakening, measured for the record. This is the function that emits `fence.tso` on a
/// target whose ELF attributes do not list `ztso`. Nothing in `fibmalloc-core/src/` calls it.
#[no_mangle]
pub fn fence_acqrel() {
    core::sync::atomic::fence(Ordering::AcqRel);
}

/// Weaker still, for the same reason: what an Acquire or Release *fence* (as opposed to an acquire/release
/// atomic) emits on this target, which is what a one-sided weakening would use.
#[no_mangle]
pub fn fence_acquire() {
    core::sync::atomic::fence(Ordering::Acquire);
}

#[no_mangle]
pub fn fence_release() {
    core::sync::atomic::fence(Ordering::Release);
}
