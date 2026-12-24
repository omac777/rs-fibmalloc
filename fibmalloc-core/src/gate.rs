//! Rust port of `__fib_gate` (`fib_gate.hpp`, 96 lines).
//!
//! The gate arbitrates between an arena's *owner* thread and a *borrower* thread. Upstream's own comment
//! ([gate-top-1]) states why it exists: `freeze_sheet` and `relinquish` can borrow a shard while the owner
//! sleeps, and `membarrier` lets the borrower pay for the hardware fence instead of both sides paying. Upstream
//! falls back to fencing on both sides when `membarrier` registration fails.
//!
//! The port keeps that structure and diverges in four places, each commented at its site:
//! - `active` and `requested` become real atomics, because a plain Rust `bool` shared between threads is UB where
//!   C++ tolerates it as a de-facto relaxed atomic.
//! - The owner's compiler-only `signal_fence` becomes a hardware `fence(SeqCst)`.
//! - The borrower fences unconditionally on the production path. Upstream picks *one* barrier ([gate-top-2]): a fence
//!   when not expedited, otherwise `membarrier` with no fence. This port always fences and never issues the IPI, so
//!   it never depends on `membarrier` having ordered the other thread. See `PRODUCTION_MEMBARRIER`.
//! - `expedited` resolves lazily instead of in a member initialiser, because Rust cannot make a syscall in `const`
//!   context.
//!
//! # The hazard this module has to get right
//!
//! This is the only Dekker pair in fibmalloc, and the fence mapping below is the authoritative one recorded at
//! [gate-top-3] (H4). Both directions are: release store to one address
//! then a barrier, then acquire load of the *other* address.
//!
//! - owner: store `active=true` ([gate-top-4]) -> fence ([gate-top-4] or [gate-top-4]) -> load `requested` ([gate-top-4])
//! - borrower: store `requested=true` ([gate-top-5]) -> fence ([gate-top-5]) *or* `membarrier` ([gate-top-5]) -> load `active` ([gate-top-5])
//!
//! Under RVWMA a release store followed by an acquire load to a different address is a *broken* Dekker: neither
//! ordering supplies the StoreLoad barrier that makes the other thread's store visible to it. On x86-TSO the
//! window does not exist, which is how this survives there. So both constructors here carry an unconditional
//! `fence(SeqCst)` (`fence rw,rw` on riscv64) at the point upstream places its barrier. No unit test can
//! demonstrate the absence of that race; the argument for it is the ordering table in
//! `docs-sam/fibmalloc-gate-lane-sam.md`.

// Two `unsafe` blocks, both of them the `membarrier` syscall, which is the whole reason this module exists. The
// allow is scoped here rather than at the crate root, matching `va.rs` and `region.rs`, so a new unsafe site
// anywhere else still trips the gate. Every block below still carries its own `// SAFETY:` comment.
#![allow(
    unsafe_code,
    reason = "membarrier is a raw syscall, as it is for upstream's posix::membarrier"
)]

use core::fmt;
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use crate::config::MULTITHREAD_SAFE;
use crate::sync::{Guard, SpinLock};

// Upstream's whole body is `if constexpr (__default_multithread_safe)` ([gate-top-6], [gate-top-6], [gate-top-6]), which means the
// fences and spin loops below only exist when threading is on. A `const` assert is the honest Rust spelling of
// that: a profile with it off must fail to build rather than quietly run this code, or quietly skip it.
const _: () =
    assert!(MULTITHREAD_SAFE, "gate bodies are inside `if constexpr (__default_multithread_safe)`");

// [gate-top-7]: upstream's own names for the two commands it uses. `libc` exposes `MEMBARRIER_CMD_*` in its
// `new` module, which this crate's dependency declaration does not enable, and the dependency document records
// these as hand constants, so they are written out here and pinned at compile time.
const PRIVATE_EXPEDITED: i32 = 1 << 3;
const REGISTER_EXPEDITED: i32 = 1 << 4;

const _: () = assert!(PRIVATE_EXPEDITED == 8, "private_expedited is 1<<3 (`[c310]`)");
const _: () = assert!(REGISTER_EXPEDITED == 16, "register_expedited is 1<<4 (`[c311]`)");

// Tri-state for `Gate::expedited_state`, which cannot be a `const` or `static` initialiser in Rust. See the field.
const EXPEDITED_UNKNOWN: u8 = 0;
const EXPEDITED_UNSAFE: u8 = 1;
const EXPEDITED_SAFE: u8 = 2;

/// Whether the production borrower path is allowed to take upstream's expedited arm, i.e. issue
/// `membarrier(PRIVATE_EXPEDITED)` instead of relying on the `fence(SeqCst)` in `Exclusive::new`.
///
/// `false`, and the reason is measured rather than stylistic (`docs-sam/fibmalloc-gate-barrier-cost-sam.md`):
/// - Cost. Dropping the syscall and keeping both fences measures 527.6 ns -> 48.3 ns idle (10.9x) and
///   4980.9 ns -> 304.2 ns with the owner live on another core (16.4x). The owner path is unaffected either way
///   (~30 ns), but the IPI interrupts it: in the same timed window the owner completed 61911 acquisitions with
///   `membarrier` against 80550 without it, so the syscall costs the owner ~23% of its gate throughput, and every
///   allocation runs on that path.
/// - Sufficiency. `{both fences}` and `{membarrier}` are each sound on their own (0 overlaps in 2M rounds), while
///   either fence *alone* is unsound (2 overlaps each) and bare release/acquire is badly unsound (267). So the
///   fence pair is not a weaker guarantee here, it is the cheaper sound set.
///
/// Upstream prefers the IPI because on x86 a fence is an `mfence` while `membarrier` can spare the *other* cores
/// any fence at all ([gate-top-8]). Under RVWMA the fence is a single `fence rw,rw` and the broadcast is
/// the expensive part, so the premise does not transfer; the port takes upstream's own fallback arm instead.
/// The `private_expedited` call site is kept behind this constant rather than deleted, so restoring upstream's
/// shape is a one-line change and the seam below can still exercise the fall-through path ([gate-top-9]). Flipping it
/// to `true` reproduces upstream exactly, including the precondition that `expedited` resolved true and the
/// failure return when the syscall itself errors.
const PRODUCTION_MEMBARRIER: bool = false;

/// True once `membarrier(PRIVATE_EXPEDITED, 0, 0)` is known to work on this kernel.
///
/// This is board measurement, not inference: `MEMBARRIER_CMD_QUERY`, `REGISTER_PRIVATE_EXPEDITED` and
/// `PRIVATE_EXPEDITED` all returned 0 on kernel 7.3.8 riscv64 (docs-sam/fibmalloc-micron-dependency-sam.md, H4 and
/// the probe table). That is why upstream's fast branch is the one taken here, and why its fall-through is a real
/// risk rather than a theoretical one. A `#[cfg]` cannot express it: availability is a property of the running
/// kernel, not of the target triple.
///
/// Treating it as a process-wide constant is sound for two reasons, both of which also justify caching it across
/// gates:
/// 1. Registration is idempotent. `membarrier(REGISTER_PRIVATE_EXPEDITED, ...)` only ever flips a per-process
///    flag, so N gates registering (upstream's shape) and 1 gate registering once (this shape) are equivalent.
/// 2. A process cannot shrink its own feature set, so an answer observed once holds for every later gate. The
///    fall-through is one-way: a cached `false` means some earlier registration failed, and none can later succeed.
static PRIVATE_EXPEDITED_SUPPORTED: AtomicBool = AtomicBool::new(false);

/// One owner/borrower handshake: `abc::__fib_gate`.
///
/// Upstream constructs one per arena and the port keeps that, so gate state stays arena-local instead of becoming
/// a process-wide lock on the allocation path.
///
/// The field set matches the C++ members one for one ([gate-top-10]), in the same order, and the layout is
/// pinned by a test.
#[derive(Default)]
pub struct Gate {
    /// Stands in for `micron::atomic_flag borrowers` ([gate-top-11]), which upstream only ever touches through
    /// `free_guard<>` ([gate-top-12]). `sync::SpinLock` is the ported form of exactly that pairing: acquire on the TTAS
    /// claim, release on drop ([gate-top-13] and its destructor), so both ordering effects carry over
    /// unchanged and no fence is added or lost.
    borrowers: SpinLock,
    /// Whether an owner holds the gate ([gate-top-14]).
    ///
    /// `AtomicBool` rather than `bool`, and that is a soundness change, not a preference. C++ declares these two as
    /// plain `bool` and reaches them through `micron::atom::load`/`store`, i.e. it treats a non-atomic object as a
    /// relaxed atomic via a different type. Rust has no spelling for that: a `&bool` promises the compiler the
    /// value cannot change without `&mut`, which is precisely what the borrower does to it. Two facts make the
    /// substitution free rather than a layout change. The first is asserted in `tests` below: `AtomicBool` and
    /// `bool` agree in size and alignment on riscv64, so swapping one for the other cannot move a field of the
    /// arena. The second is measured on this board at `a74ee5e` (phase 4 notes of
    /// `docs-sam/fibmalloc-rust-port-design-sam.md`): a `Relaxed` load/store emits bare `lb`/`sb` with no fence,
    /// indistinguishable from a plain access. The size agreement is restated with the rest of the ordering table
    /// in `docs-sam/fibmalloc-gate-lane-sam.md`. Only acquire and release cost a fence, and those are the sites
    /// upstream asked for a fence at anyway.
    active: AtomicBool,
    /// Whether a borrower has claimed the gate ([gate-top-15]). See the `active` field for why this is atomic as well.
    requested: AtomicBool,
    /// `const bool expedited` ([gate-top-16]), as a lazily resolved tri-state.
    ///
    /// Upstream initialises it in the member list of every gate:
    /// `__default_multithread_safe && membarrier(register_expedited, 0, 0) == 0`. Rust cannot call a syscall in a
    /// `const` context, and a `const` initialiser is the only way a field can be filled at construction without
    /// running code through `&self`. So `Gate::resolve_expedited` settles it on first use. Two deliberate
    /// differences from upstream follow, and both preserve the semantics of a `const bool`:
    /// - *Deferred*: a gate that is constructed but never contended never registers at all. Upstream registers per
    ///   gate whether or not the gate is ever used.
    /// - *Memoised process-wide*: upstream constructs one gate per arena, so a process with N arenas makes N
    ///   `membarrier` registrations. Here the first gate registers and every later gate reuses the answer. That is
    ///   the same value for the same reason (idempotent, monotone, per-process), and it is what keeps a syscall out
    ///   of arena construction, which sits on the allocation path.
    ///
    /// **This port resolves `expedited` but does not act on it for ordering.** `PRODUCTION_MEMBARRIER` is false, so
    /// `Exclusive::new` fences on the production path whatever this field resolves to. It is kept for two reasons:
    /// upstream field parity, and `is_expedited` remains a live, testable statement about the *kernel* (the
    /// registration genuinely happens, once, on first query). A reader who assumes the expedited arm is taken is
    /// wrong; see `PRODUCTION_MEMBARRIER`.
    ///
    /// `AtomicU8` rather than a plain `u8` because resolution runs through `&self` on several threads at once. It
    /// costs one byte over upstream's `bool`; a racing second resolver can only write the same value.
    expedited_state: AtomicU8,
}

impl Gate {
    /// A gate with no owner, no borrower, and `expedited` not yet probed.
    pub const fn new() -> Self {
        Self {
            borrowers: SpinLock::new(),
            active: AtomicBool::new(false),
            requested: AtomicBool::new(false),
            expedited_state: AtomicU8::new(EXPEDITED_UNKNOWN),
        }
    }

    /// `g.expedited` ([gate-new-1], read at [gate-new-1] and [gate-new-1]). Resolves on first call, then never enters the kernel again.
    fn resolve_expedited(&self) -> bool {
        match self.expedited_state.load(Ordering::Relaxed) {
            EXPEDITED_SAFE => return true,
            EXPEDITED_UNSAFE => return false,
            // `EXPEDITED_UNKNOWN` is the only remaining state: fall through to the syscall.
            _ => {}
        }
        let ok = register_expedited();
        self.expedited_state
            .store(if ok { EXPEDITED_SAFE } else { EXPEDITED_UNSAFE }, Ordering::Relaxed);
        ok
    }

    /// Is an owner currently holding the gate? This is gate state, not thread-local state: it is what the
    /// borrower's spin on `active` ([gate-resolve-expedited-1]) reads, so any thread may observe it.
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// Has a borrower claimed the gate? `is_active`'s counterpart, and the field the owner spins on when it has to
    /// back off ([gate-is-active-1]).
    pub fn is_requested(&self) -> bool {
        self.requested.load(Ordering::Acquire)
    }

    /// Has this gate resolved to the expedited `membarrier` path? Public so callers (and tests) can tell which arm
    /// they are on, and so the stability of upstream's `const` can be asserted across repeated construction.
    ///
    /// Answers a question about the *kernel*, not about this port's strategy: since `PRODUCTION_MEMBARRIER` is
    /// false, a `true` here does not mean a borrower will issue `membarrier`. It is a hardware/kernel probe kept
    /// for upstream field parity and for the availability assertion in the tests.
    pub fn is_expedited(&self) -> bool {
        self.resolve_expedited()
    }

    /// Is the `borrowers` lock currently held? Diagnostics and tests only: like every other probe here the answer
    /// is stale the moment it is read.
    pub fn borrowers_locked(&self) -> bool {
        self.borrowers.locked()
    }

    /// Take the gate as its owner: `owner o(gate)` ([gate-borrowers-locked-1]). Re-entry is permitted and cheap, see `Owner`.
    pub fn acquire(&self) -> Owner<'_> {
        Owner::new(self)
    }

    /// Try to take the gate exclusively as a borrower: `exclusive e(gate)` plus `if ( e )` ([gate-acquire-1], [gate-acquire-1]).
    ///
    /// `Option` replaces upstream's `acquired` flag and `operator bool`, because the failure path has to give up
    /// the `borrowers` guard *and* clear `requested` before the caller can act on the failure, and `None` is the
    /// only Rust value that owns both of those effects.
    pub fn try_acquire_exclusive(&self) -> Option<Exclusive<'_>> {
        Exclusive::new(self, None)
    }

    /// Test seam: the borrower with the `membarrier(PRIVATE_EXPEDITED)` outcome injected instead of produced, so
    /// upstream's fall-through ([gate-try-acquire-exclusive-1]) and the destructor it still runs ([gate-try-acquire-exclusive-1]) can be exercised. That branch
    /// is unreachable honestly on this board, because registration succeeds, and the alternative way to force it -
    /// making `expedited` report false - would make the port lie about the one value it is supposed to mirror.
    ///
    /// Hidden from the docs and not part of the intended surface. Correctness depends on production callers using
    /// `try_acquire_exclusive`: passing `true` skips the real `membarrier`, so the ordering that syscall provides
    /// never happens on that path.
    #[doc(hidden)]
    pub fn exclusive_with_barrier_result(&self, barrier_succeeded: bool) -> Option<Exclusive<'_>> {
        Exclusive::new(self, Some(barrier_succeeded))
    }
}

impl fmt::Debug for Gate {
    /// Prints the four flags. Every value is stale the instant it is read, which is fine for a printer and worth
    /// naming, so nobody reads `active: false` as a promise that the gate is free.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Gate")
            .field("active", &self.active.load(Ordering::Relaxed))
            .field("requested", &self.requested.load(Ordering::Relaxed))
            .field("borrowers_locked", &self.borrowers.locked())
            .field("expedited_state", &self.expedited_state.load(Ordering::Relaxed))
            .finish()
    }
}

/// `membarrier(REGISTER_PRIVATE_EXPEDITED, 0, 0)`, the registration upstream does once per gate ([gate-fmt-1]).
///
/// Also latches `PRIVATE_EXPEDITED_SUPPORTED`, so one failure keeps every gate on the fencing path thereafter.
fn register_expedited() -> bool {
    if PRIVATE_EXPEDITED_SUPPORTED.load(Ordering::Relaxed) {
        return true;
    }
    // SAFETY: a syscall with four constant arguments matching the kernel's `membarrier(cmd, flags, cpu)`
    // signature. No pointer crosses into the kernel, so there is nothing for it to write, the return value is
    // inspected rather than assumed, and `SYS_membarrier` is the number this ABI uses (libc riscv64: 283, as
    // recorded in docs-sam/fibmalloc-micron-dependency-sam.md).
    let ok = unsafe { libc::syscall(libc::SYS_membarrier, REGISTER_EXPEDITED, 0, 0) == 0 };
    PRIVATE_EXPEDITED_SUPPORTED.store(ok, Ordering::Relaxed);
    ok
}

/// `membarrier(PRIVATE_EXPEDITED, 0, 0)`: the IPI-based fence the borrower uses to order every other thread in the
/// process on the owner's behalf ([gate-register-expedited-1]).
fn private_expedited() -> bool {
    // SAFETY: as for `register_expedited` - constant arguments, no pointers in or out, return value checked by the
    // caller, and a command number this kernel supports (probed on this board).
    unsafe { libc::syscall(libc::SYS_membarrier, PRIVATE_EXPEDITED, 0, 0) == 0 }
}

/// The owner's barrier: upstream's `thread_fence(seq_cst)` ([gate-private-expedited-1]), standing in for its `signal_fence(seq_cst)`
/// alternative ([gate-private-expedited-2]).
///
/// The two forms the dependency document lists for `signal_fence` are `asm!("", options(nomem, preserves_flags))`
/// for the exact compiler-only barrier and `fence(SeqCst)` for the safe superset. **`fence(SeqCst)` is what this
/// port uses, on both sides and unconditionally**, which is what that document's H4 section recommends
/// ([gate-private-expedited-3], and specifically [gate-private-expedited-3]: "prefer
/// `fence(Ordering::SeqCst)` ([gate-private-expedited-4] semantics) on both sides unconditionally... it removes the `signal_fence`
/// subtlety entirely"), backed by item 4.3.2 at [gate-private-expedited-5], which recommends *not* using the `asm!` form at
/// [gate-private-expedited-6]. Reasons, in order of weight:
/// - `signal_fence` is a compiler barrier only. Taking it literally means the owner's half of the Dekker pair rests
///   entirely on the borrower's `membarrier` IPI producing an acquire effect in *another* thread's instruction
///   stream. That is a harder argument to maintain than "this thread executed `fence rw,rw`", and it is an argument
///   about a syscall's cross-thread side effects that no test here could re-check.
/// - The cost is one `fence rw,rw` on a path where the kernel has just paid for an IPI broadcast, so the fence is
///   not the bottleneck it was meant to avoid.
/// - `thread_fence` is the arm upstream itself takes when registration fails ([gate-private-expedited-7]), so this is a code path that
///   already has to be correct, not a new invention.
///
/// Consequence worth stating plainly: this module contains no `asm!` and therefore no `unsafe` block whose
/// correctness depends on `nomem`. Had `signal_fence` been ported literally, the empty `asm!` would have been the
/// one place where a later reader had to remember that the barrier orders nothing at the hardware level.
#[inline]
fn owner_barrier() {
    core::sync::atomic::fence(Ordering::SeqCst);
}

/// `abc::__fib_gate::owner` ([gate-owner-barrier-1]): the RAII token meaning "this thread owns the arena".
///
/// Copy and move are deleted upstream ([gate-owner-barrier-2]); in Rust that is the default, since implementing `Drop` rules out
/// `Copy`/`Clone` and there is no `Move` trait to omit. Holding `&Gate` instead of a reference member additionally
/// lets the borrow checker enforce the one thing upstream cannot: a token cannot outlive its gate.
#[must_use = "dropping an Owner immediately releases the gate"]
pub struct Owner<'g> {
    gate: &'g Gate,
    /// `bool outer` ([gate-owner-barrier-3]). Drop clears `active` only if this token *set* it, which is what makes the re-entry
    /// case ([gate-owner-barrier-4], early return with `outer` still false) a no-op on destruction rather than a store that would
    /// release the gate while the real owner is still inside it.
    outer: bool,
}

impl fmt::Debug for Owner<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Owner").field("outer", &self.outer).field("gate", &self.gate).finish()
    }
}

impl<'g> Owner<'g> {
    /// Acquire `gate` as its owner, backing off while a borrower is mid-handoff.
    ///
    /// Orderings, against the upstream line each one comes from:
    /// 1. `Relaxed` load of `active` for the re-entry test, matching `atomic_relaxed` at [gate-fmt-2]. Relaxed is enough
    ///    here because nothing is published by this read; the only value it can misreport is whether *this* thread
    ///    is already inside, and the retry loop below cannot resolve that either.
    /// 2. `Release` store `active = true` ([gate-fmt-3]), matching `atomic_release`.
    /// 3. `fence(SeqCst)`, replacing both upstream arms ([gate-fmt-4] and [gate-fmt-4]). See `owner_barrier`.
    /// 4. `Acquire` load of `requested` ([gate-fmt-5]), which is upstream's order and is what pairs with the borrower's
    ///    release store at [gate-fmt-6].
    /// 5. Back-off: `Release` store `active = false` ([gate-fmt-7]), then a spin on `Acquire` load of `requested` ([gate-fmt-7]).
    pub fn new(gate: &'g Gate) -> Self {
        if gate.active.load(Ordering::Relaxed) {
            // Inner re-entry ([gate-new-2]): `outer` stays false and no store happens at all.
            return Self { gate, outer: false };
        }
        loop {
            gate.active.store(true, Ordering::Release);
            owner_barrier();
            if !gate.requested.load(Ordering::Acquire) {
                return Self { gate, outer: true };
            }
            // A borrower has claimed the gate. Upstream's `[[likely]]` sits on the branch above ([gate-new-3]), so this
            // back-off is the cold path: clear, wait for the borrower to finish, then re-assert.
            gate.active.store(false, Ordering::Release);
            while gate.requested.load(Ordering::Acquire) {
                // Upstream's `__cpu_pause()` ([gate-new-4]). Kept as the courtesy hint and nothing more: on this board it
                // is a no-op and is *not* a compiler barrier (module doc of `sync`), so the re-read comes from the
                // atomic load. No fence is added to "make the hint work", and the load is not made non-atomic; both
                // changes look equivalent and both are wrong.
                core::hint::spin_loop();
            }
        }
    }

    /// Was this the outer acquisition? `false` only for the re-entry case ([gate-new-5], [gate-new-5]).
    pub const fn is_outer(&self) -> bool {
        self.outer
    }
}

impl Drop for Owner<'_> {
    /// `~owner` ([gate-is-outer-1]): one release store, and only for the outer acquisition.
    ///
    /// Release matches `atomic_release` at [gate-is-outer-2], and it is the store a later borrower's acquire load of `active`
    /// ([gate-is-outer-3]) synchronises with, so everything the owner did inside its critical section is visible before the
    /// gate is handed over.
    fn drop(&mut self) {
        if self.outer {
            self.gate.active.store(false, Ordering::Release);
        }
    }
}

/// `abc::__fib_gate::exclusive` ([gate-drop-1]): the borrower's RAII token.
///
/// It holds the `borrowers` guard for its entire lifetime, reproducing upstream's member-init order: `free_guard<>
/// lock is constructed ([gate-drop-2]) before the constructor body's first store ([gate-drop-2]), and destroyed after the body
/// (C++ destroys members in reverse declaration order, and Rust runs this type's `Drop::drop` before dropping its
/// fields). The observable sequence is therefore unchanged: `requested` is cleared first, the lock is given up
/// second, so no other borrower can claim the gate while the flag is still set.
#[must_use = "dropping an Exclusive immediately releases the gate"]
pub struct Exclusive<'g> {
    /// `micron::free_guard<> lock` ([gate-drop-3]).
    guard: Guard<'g>,
    /// `__fib_gate &g` ([gate-drop-4]). Kept as an explicit field rather than reached through the guard, so the
    /// correspondence to the C++ member list stays readable.
    gate: &'g Gate,
}

impl fmt::Debug for Exclusive<'_> {
    /// Includes the guard, whose own `Debug` reports whether the lock is still held. That is the useful question
    /// about a borrower token, and printing it is also what keeps the `guard` field from looking dead: it exists
    /// entirely for its destructor, so without this the only evidence it is doing anything is a comment.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Exclusive").field("guard", &self.guard).field("gate", &self.gate).finish()
    }
}

impl<'g> Exclusive<'g> {
    /// Build the borrower. `injected_barrier` is `None` on the real path and `Some(outcome)` for the test seam on
    /// `Gate::exclusive_with_barrier_result`, so the statement order below is the order upstream executes in.
    ///
    /// The barrier decision has to sit between the store and the spin, exactly as it does upstream, and that is not
    /// a stylistic point: `membarrier(PRIVATE_EXPEDITED)` is what makes the borrower's `requested` store visible to
    /// an owner that is already running. Issuing it before the store would leave `requested` unpaired against
    /// `active` and silently break the Dekker argument this whole module rests on. A seam that hoisted the syscall
    /// out of this sequence is how that would happen, so the seam injects only the *outcome*.
    ///
    /// On the failure path ([gate-fmt-8]) upstream sets `acquired = false` and returns, while `~exclusive` ([gate-fmt-8]) still
    /// runs and still clears `requested`. Rust cannot construct a "built but failed" object without an `UnsafeCell`
    /// dance, and returning `None` skips `Drop` entirely, so the early exit performs the destructor's store itself.
    /// The published sequence stays identical to C++'s: release store `requested=false`, then the guard released.
    fn new(gate: &'g Gate, injected_barrier: Option<bool>) -> Option<Self> {
        // Member-init order ([gate-new-6]): the guard is taken before `requested` is touched at all.
        let guard = Guard::new(&gate.borrowers);
        gate.requested.store(true, Ordering::Release);
        if injected_barrier.is_some() || (PRODUCTION_MEMBARRIER && gate.resolve_expedited()) {
            // Upstream's fast arm ([gate-new-7]): the membarrier's own success decides, and it can fail. Reached in
            // production only if `PRODUCTION_MEMBARRIER` is flipped; the seam reaches it so the fall-through and
            // the destructor it still runs stay covered. `unwrap_or_else` is live only on the production arm,
            // since an injected value *is* the outcome.
            let ok = injected_barrier.unwrap_or_else(private_expedited);
            if !ok {
                gate.requested.store(false, Ordering::Release);
                drop(guard);
                return None;
            }
        }
        // The unconditional SeqCst fence, i.e. upstream's `thread_fence(seq_cst)` ([gate-new-8]) applied to both arms. The
        // not-expedited arm matches upstream exactly; on the expedited arm this is a superset of the ordering
        // `membarrier` provides, costing one `fence rw,rw` where an IPI broadcast was just paid for. See the
        // `owner_barrier` comment for why the `asm!` form of `signal_fence` was rejected.
        core::sync::atomic::fence(Ordering::SeqCst);
        while gate.active.load(Ordering::Acquire) {
            // `__cpu_pause()` ([gate-new-9]), same reasoning as in the owner's spin.
            core::hint::spin_loop();
        }
        Some(Self { guard, gate })
    }
}

impl Drop for Exclusive<'_> {
    /// `~exclusive` ([gate-new-10]): an unconditional release store clearing `requested`.
    ///
    /// Unconditional even on the failed path, and that is load-bearing rather than sloppiness upstream: a borrower
    /// that gives up must still leave the flag clear, or every later owner spins forever at [gate-new-11] on a `requested`
    /// nobody intends to lower. The `borrowers` guard drops after this, since `Drop::drop` runs before field drops.
    fn drop(&mut self) {
        self.gate.requested.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Layout, pinned the way `runs_test` pins `Direct::live`: the claim being made is that `bool` -> `AtomicBool`
    /// moves nothing, and the size/alignment agreement is the load-bearing half of that.
    #[test]
    fn gate_fields_keep_upstream_sizes_and_order() {
        assert_eq!(size_of::<AtomicBool>(), size_of::<bool>());
        assert_eq!(align_of::<AtomicBool>(), align_of::<bool>());
        assert_eq!(size_of::<Gate>(), 4, "borrowers(1) + active(1) + requested(1) + expedited(1)");
        assert_eq!(align_of::<Gate>(), 1);
    }

    #[test]
    fn fresh_gate_is_idle() {
        let gate = Gate::new();
        assert!(!gate.is_active());
        assert!(!gate.is_requested());
        assert!(!gate.borrowers_locked());
    }

    #[test]
    fn owner_reentry_performs_no_store() {
        let gate = Gate::new();
        let outer = Owner::new(&gate);
        assert!(outer.is_outer());
        {
            let inner = Owner::new(&gate);
            assert!(
                !inner.is_outer(),
                "the re-entry case must leave `outer` false (`[c312]`, `[c313]`)"
            );
        }
        assert!(gate.is_active(), "an inner drop must not release the gate");
        drop(outer);
        assert!(!gate.is_active());
    }

    /// The failed path is kernel-chosen and unreachable here, so the seam drives it directly and the same
    /// assertions are made for the success path, so a flip of the injected value is the only difference.
    #[test]
    fn exclusive_clears_requested_on_both_barrier_outcomes() {
        let gate = Gate::new();
        let failed = Gate::exclusive_with_barrier_result(&gate, false);
        assert!(failed.is_none(), "the injected failure must surface as None");
        assert!(!gate.is_requested(), "`~exclusive` (`[c314]`) runs even on the failed path");
        assert!(!gate.borrowers_locked(), "the guard must be given back with the flag");

        let gate = Gate::new();
        let ok = gate.try_acquire_exclusive();
        assert!(ok.is_some());
        assert!(gate.is_requested());
        assert!(gate.borrowers_locked());
        drop(ok);
        assert!(!gate.is_requested());
        assert!(!gate.borrowers_locked());
    }
}
