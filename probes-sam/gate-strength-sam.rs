// Gate fence STRENGTH probe (phase 4).
//
// `fibmalloc-core/src/gate.rs` closes its Dekker pair with two unconditional
// `core::sync::atomic::fence(Ordering::SeqCst)` calls (owner: `owner_barrier` at :302, called from
// `Owner::new` at :345; borrower: inline at :440 in `Exclusive::new`). The COST of that choice was
// measured and settled in `docs-sam/fibmalloc-gate-barrier-cost-sam.md`. This probe asks the other
// question: is that fence *strength* necessary, or does a weaker RVVMA form close the pair?
//
// Shape is deliberately the gate's shape, not the textbook one:
//   owner:    active.store(true, Release) -> BAR -> if !requested.load(Acquire) { section }
//             active.store(false, Release)
//   borrower: requested.store(true, Release) -> BAR -> if !active.load(Acquire) { section }
//             requested.store(false, Release)
//
// Instrument: a shared in-section counter. Each role that passes its check increments it, holds for
// a local spin, and decrements. An increment that sees a nonzero value means both roles were inside
// their sections at once, i.e. one arena being mutated by two threads. The hold widens the counted
// window, because without it a genuine simultaneous entry can finish before the other side starts
// its own increment and the event is missed; the hold is a register dependency chain with no memory
// traffic. Everything else (per-role entry and block counts, the re-read pressure metric, the
// overlap tally) is a thread-local register count. An extra shared RMW per round would evict the
// flags under test and change the window being measured, so the instrument was trimmed for that
// reason, not for tidiness.
//
// Sensitivity is calibrated, not assumed: variant `none` is the positive control and must fire, and
// the `sens` mode sweeps the hold length to show the counted rate tracks the window it is watching.
// The earlier `dekker-sam.rs` in this directory is the spin-free ancestor of this instrument; its
// variant A is the evidence that this board breaks the unfenced pair.
//
// Build:
//   SC=$HOME/.jcode/scratch/strength-sam; L="-C linker=clang -C link-arg=-B$HOME/.cargo/bin -C link-arg=-fuse-ld=wild"
//   rustc -O --edition 2021 -C codegen-units=1 $L -o $SC/gs-adj-sam   probes-sam/gate-strength-sam.rs
//   rustc -O --edition 2021 -C codegen-units=1 --cfg flag_split $L -o $SC/gs-split-sam probes-sam/gate-strength-sam.rs
// Run:
//   $SC/gs-adj-sam list
//   $SC/gs-adj-sam <variant> [iters] [hold] [owner_cpu] [borrower_cpu]
//   $SC/gs-adj-sam all   [iters] [hold]
//   $SC/gs-adj-sam sens  [iters]              # hold sweep of the positive control
//   $SC/gs-adj-sam cost  [iters]              # single-hart per-form cost, no cross-core traffic
//
// Layout: by default the two flags are adjacent and cache-line aligned, which is what the committed
// `Gate` does (`active` and `requested` are consecutive bytes of a 4-byte struct). Two harts then
// ping-pong one line, which *shrinks* the stale window relative to two separate lines, so the
// `flag_split` build repeats the experiment with the flags a line apart. Both are reported.
#![allow(clippy::all)]

use std::sync::atomic::Ordering::{Acquire, AcqRel, Release, Relaxed, SeqCst};
use std::sync::atomic::{AtomicBool, AtomicUsize, fence};
use std::thread;

// ---- barrier forms -------------------------------------------------------

/// A raw RVVMA fence. Deliberately WITHOUT `options(nomem)`: `nomem` tells the compiler the asm
/// touches no memory, which would let it move the publish store below the poll load across our fence
/// and silently test a different program. A bare `asm!` block is a memory clobber, and this rustc
/// does not hoist or reorder `asm!` past memory side effects (there is no `volatile` option:
/// `options(volatile, ...)` is a parse error, which is itself the evidence that the property is
/// unconditional). The placement is then confirmed in the disassembly, not assumed.
macro_rules! raw_fence {
    ($s:literal) => {{
        unsafe { core::arch::asm!($s, options(preserves_flags)) }
    }};
}

/// Barrier id. 0 = none; 1..4 = the forms `std` can spell; 5..12 = RVVMA forms `std` cannot spell.
/// Note 4 (`AcqRel`) is kept because it is the one spelling that turned out to be surprising: see
/// `gate-fence-codegen-sam.rs`, where it lowers to `fence.tso`, a Ztso instruction.
///
/// 20 and 21 are CONTROLS, not candidate barriers. A store->store fence (`w,w`) cannot order a store
/// before a later load, so if it measures as clean while `none` measures dirty, the clean result is
/// an artifact of inserting an instruction, not evidence about fences. `nop` isolates "extra
/// instruction + its latency", and the empty-clobber case isolates "compiler memory barrier". Both
/// must fail for the fence results to mean anything. Without them every zero below is unfalsifiable.
#[inline(always)]
fn bar<const ID: u8>() {
    match ID {
        0 => {}
        1 => fence(SeqCst),
        2 => fence(Acquire),
        3 => fence(Release),
        4 => fence(AcqRel),
        5 => raw_fence!("fence rw,rw"),
        6 => raw_fence!("fence rw,r"),
        7 => raw_fence!("fence w,rw"),
        8 => raw_fence!("fence w,r"),
        9 => raw_fence!("fence r,rw"),
        10 => raw_fence!("fence rw,w"),
        11 => raw_fence!("fence w,w"),
        12 => raw_fence!("fence r,r"),
        // The single most informative control here. `fence 0,0` is a legal RVVMA encoding whose
        // predecessor and successor sets are both empty, so the ISA requires it to order NOTHING. If
        // it nevertheless measures as clean, then on this hart any fence *instruction* drains the
        // store buffer irrespective of its pred/succ fields, and a narrow form "working" is a
        // hardware behaviour rather than an ISA guarantee. That distinction is the whole difference
        // between a portable weakening and one that breaks on the next silicon.
        13 => raw_fence!("fence 0,0"),
        20 => raw_fence!(""),
        21 => raw_fence!("nop"),
        // Latency-matched controls. A fence costs ~6.8 ns on this hart and one `nop` only ~2.6 ns, so
        // a single nop is NOT a fair delay control: if inserting *any* delay long enough to desync the
        // two loops drives the overlap count to zero, then the narrow-fence zeros say nothing about
        // ordering. These pad the window with pure, semantically-empty delay to fence length.
        22 => {
            raw_fence!("nop");
            raw_fence!("nop");
            raw_fence!("nop");
        }
        23 => {
            raw_fence!("nop");
            raw_fence!("nop");
            raw_fence!("nop");
            raw_fence!("nop");
            raw_fence!("nop");
            raw_fence!("nop");
            raw_fence!("nop");
            raw_fence!("nop");
        }
        _ => unreachable!(),
    }
}

/// Local dependency-chain spin: widens the counted overlap window. `black_box(&x)` compiles to a
/// load of a private stack slot, so this is L1-local traffic only; it does not touch the line under
/// test and so does not change the coherence behaviour being measured. Length is a runtime value so
/// sensitivity can be swept.
#[inline(always)]
fn hold(n: u32) {
    let mut x = (n as u64) ^ 0x5f37_59df;
    for _ in 0..n {
        x = x.rotate_left(7).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        std::hint::black_box(&x);
    }
    std::hint::black_box(x);
}

// ---- flag layout ---------------------------------------------------------

/// Adjacent flags, matching the committed `Gate` layout (`active` then `requested`, consecutive
/// bytes). `align(128)` keeps unrelated stack data off the line, so the only sharing is between the
/// two flags under test.
#[repr(C, align(128))]
struct Adjacent {
    active: AtomicBool,
    requested: AtomicBool,
}

/// The same two flags a cache line apart, to test whether the adjacent-line ping-pong of the real
/// layout was hiding a violation rather than preventing one.
#[repr(C, align(128))]
struct Split {
    active: AtomicBool,
    _pad0: [u8; 127],
    requested: AtomicBool,
    _pad1: [u8; 127],
}

trait Flags {
    fn active(&self) -> &AtomicBool;
    fn requested(&self) -> &AtomicBool;
}

impl Flags for Adjacent {
    fn active(&self) -> &AtomicBool {
        &self.active
    }
    fn requested(&self) -> &AtomicBool {
        &self.requested
    }
}

impl Flags for Split {
    fn active(&self) -> &AtomicBool {
        &self.active
    }
    fn requested(&self) -> &AtomicBool {
        &self.requested
    }
}

#[cfg(not(flag_split))]
type Layout = Adjacent;
#[cfg(flag_split)]
type Layout = Split;

fn new_layout() -> Layout {
    #[cfg(not(flag_split))]
    {
        Layout {
            active: AtomicBool::new(false),
            requested: AtomicBool::new(false),
        }
    }
    #[cfg(flag_split)]
    {
        Layout {
            active: AtomicBool::new(false),
            _pad0: [0; 127],
            requested: AtomicBool::new(false),
            _pad1: [0; 127],
        }
    }
}

// ---- affinity ------------------------------------------------------------

/// Pin the calling thread to one hart via `sched_setaffinity` (`__NR_sched_setaffinity` = 122,
/// `/usr/include/asm-generic/unistd.h:339`). Done in-process rather than with `taskset` because the
/// test is only meaningful if the two roles run on *different* harts with different private caches;
/// letting the scheduler co-locate them would silently test a single-core interleaving instead.
fn pin(cpu: usize) {
    let mask: u64 = 1u64 << cpu;
    let ret: isize;
    unsafe {
        core::arch::asm!(
            "ecall",
            inlateout("a0") 0isize => ret, // pid 0 == calling thread
            in("a1") core::mem::size_of::<u64>(),
            in("a2") std::ptr::from_ref(&mask),
            in("a7") 122usize, // __NR_sched_setaffinity
            options(nostack)
        );
    }
    if ret != 0 {
        eprintln!("pin({cpu}) failed: {ret}");
        std::process::exit(2);
    }
}

// ---- the litmus ----------------------------------------------------------

/// Per-role bookkeeping. Deliberately not atomics: each field is written by exactly one thread, so
/// an atomic here would add coherence traffic to the window under test without adding information.
#[derive(Default, Clone, Copy)]
struct Stats {
    /// Rounds this role passed its check and entered its section.
    entries: u64,
    /// Rounds this role saw the other side's claim and stood aside. Proof the pair was contending:
    /// a variant that never blocks has not been tested, not proven safe.
    blocked: u64,
    /// Rounds where the re-read *inside* the section found the other flag set. Pressure metric only.
    flip_pressure: u64,
    /// Rounds where this role's increment of `INSIDE` found the other role already inside. Each true
    /// simultaneous entry is witnessed once, by whichever side incremented second, so the two
    /// roles' counts sum to the number of overlaps.
    overlaps: u64,
}

/// The only cross-thread instrument quantity, on its own cache line so it cannot false-share with
/// the flags under test.
#[repr(C, align(128))]
struct InsideCell(AtomicUsize);
static INSIDE: InsideCell = InsideCell(AtomicUsize::new(0));

/// `MODE` selects where the ordering comes from; `BAR` is the independent fence inserted between the
/// publish and the poll, so the two can be combined or used alone.
///
/// * 0: publish `store(Release)`, poll `load(Acquire)`  -> gate.rs today, ordering by `BAR`
/// * 1: publish `store(SeqCst)`,  poll `load(SeqCst)`   -> SC ops, `BAR` = 0
/// * 2: publish `swap(AcqRel)`,   poll `load(Acquire)`  -> one RMW, `BAR` = 0
/// * 3: publish `swap(SeqCst)`,   poll `load(Relaxed)`  -> cheapest, and **payload-broken** (a
///   relaxed poll gives the arena writes no acquire edge). Kept as a floor, flagged invalid below.
#[inline(always)]
/// `gap_iters` simulates unrelated work *between* gate attempts (the real allocator does other things
/// before it next touches the gate). Exposure is a product of the violation rate per attempt and how
/// often attempts actually overlap in time, so widening the gap is the knob that answers "what does a
/// sparse borrower cost us", which a back-to-back loop cannot.
fn owner_round<F: Flags, const BAR: u8, const MODE: u8>(
    f: &F,
    st: &mut Stats,
    hold_iters: u32,
    gap_iters: u32,
) {
    let a = f.active();
    let r = f.requested();
    match MODE {
        0 => a.store(true, Release),
        1 => a.store(true, SeqCst),
        2 => {
            a.swap(true, AcqRel);
        }
        _ => {
            a.swap(true, SeqCst);
        }
    }
    bar::<BAR>();
    let clear = match MODE {
        0 => !r.load(Acquire),
        1 => !r.load(SeqCst),
        2 => !r.load(Acquire),
        _ => !r.load(Relaxed),
    };
    if clear {
        st.entries += 1;
        if INSIDE.0.fetch_add(1, Relaxed) != 0 {
            st.overlaps += 1;
        }
        hold(hold_iters);
        // Re-read inside the section. NOT a violation indicator: the other side may legitimately
        // have arrived after our check. It measures interleaving, which is what makes a zero overlap
        // count worth anything.
        let still_set = match MODE {
            0 => r.load(Acquire),
            1 => r.load(SeqCst),
            2 => r.load(Acquire),
            _ => r.load(Relaxed),
        };
        if still_set {
            st.flip_pressure += 1;
        }
        INSIDE.0.fetch_sub(1, Relaxed);
    } else {
        st.blocked += 1;
    }
    a.store(false, Release);
    hold(gap_iters);
}

#[inline(always)]
fn borrower_round<F: Flags, const BAR: u8, const MODE: u8>(
    f: &F,
    st: &mut Stats,
    hold_iters: u32,
    gap_iters: u32,
) {
    let a = f.active();
    let r = f.requested();
    match MODE {
        0 => r.store(true, Release),
        1 => r.store(true, SeqCst),
        2 => {
            r.swap(true, AcqRel);
        }
        _ => {
            r.swap(true, SeqCst);
        }
    }
    bar::<BAR>();
    let clear = match MODE {
        0 => !a.load(Acquire),
        1 => !a.load(SeqCst),
        2 => !a.load(Acquire),
        _ => !a.load(Relaxed),
    };
    if clear {
        st.entries += 1;
        if INSIDE.0.fetch_add(1, Relaxed) != 0 {
            st.overlaps += 1;
        }
        hold(hold_iters);
        let still_set = match MODE {
            0 => a.load(Acquire),
            1 => a.load(SeqCst),
            2 => a.load(Acquire),
            _ => a.load(Relaxed),
        };
        if still_set {
            st.flip_pressure += 1;
        }
        INSIDE.0.fetch_sub(1, Relaxed);
    } else {
        st.blocked += 1;
    }
    r.store(false, Release);
    hold(gap_iters);
}

fn litmus<const OWNER: u8, const BORROWER: u8, const MODE: u8>(
    name: &str,
    n: usize,
    hold_iters: u32,
    gap_iters: u32,
    cpu_a: usize,
    cpu_b: usize,
) {
    let f = new_layout();
    INSIDE.0.store(0, Relaxed);

    let mut oa = Stats::default();
    let mut ba = Stats::default();
    let t0 = std::time::Instant::now();
    thread::scope(|s| {
        let (fl, fr) = (&f, &f);
        let o = s.spawn(move || {
            pin(cpu_a);
            let mut st = Stats::default();
            for _ in 0..n {
                owner_round::<_, OWNER, MODE>(fl, &mut st, hold_iters, gap_iters);
            }
            st
        });
        let b = s.spawn(move || {
            pin(cpu_b);
            let mut st = Stats::default();
            for _ in 0..n {
                borrower_round::<_, BORROWER, MODE>(fr, &mut st, hold_iters, gap_iters);
            }
            st
        });
        oa = o.join().expect("owner thread panicked");
        ba = b.join().expect("borrower thread panicked");
    });
    let el = t0.elapsed();
    // `inside_left` must be 0: a nonzero value means the increment/decrement accounting itself broke,
    // and every overlap count derived from it would then be meaningless.
    let inside_left = INSIDE.0.load(Relaxed);
    println!(
        "{name:14} n={n} hold={hold_iters} gap={gap_iters} OVERLAPS={} | owner ent={} blk={} flip={} | borr ent={} blk={} flip={} | inside_left={inside_left} | {:?} ns/round={}",
        oa.overlaps + ba.overlaps,
        oa.entries,
        oa.blocked,
        oa.flip_pressure,
        ba.entries,
        ba.blocked,
        ba.flip_pressure,
        el,
        el.as_nanos() / (n as u128),
    );
    println!(
        "    layout={} cpus={cpu_a},{cpu_b}",
        if cfg!(flag_split) { "split" } else { "adjacent" }
    );
}

// ---- single-hart cost ----------------------------------------------------

/// Cost of one full round-trip of the pair on a SINGLE hart: no cross-core coherence traffic, so the
/// delta between two rows is the instruction cost of the barrier form itself. That is the number a
/// change would save on a cold path. It is explicitly NOT the contended gate cost, which
/// `docs-sam/fibmalloc-gate-barrier-cost-sam.md` already settled; do not quote this column as that.
/// Each half publishes one flag and polls the *other*, because StoreLoad-to-the-same-address is not
/// the hazard the pair is exposed to and measuring it would understate the fence.
#[inline(always)]
fn cost_body<const BAR: u8, const MODE: u8>(f: &Layout) -> usize {
    // black_box on the pointers is load-bearing. Without it LLVM forwards the loop-carried store
    // into the next iteration's load, folds the whole body to a constant, and deletes the timed loop
    // (which is exactly what the first version of this mode did: 0.00 ns/round for every
    // std-spelled variant, while the `asm!` variants survived, because a memory clobber blocks that
    // folding). A zero here is therefore a signal to check this line first.
    let a = std::hint::black_box(f.active());
    let r = std::hint::black_box(f.requested());
    let mut acc = 0usize;
    match MODE {
        0 => a.store(true, Release),
        1 => a.store(true, SeqCst),
        2 => {
            a.swap(true, AcqRel);
        }
        _ => {
            a.swap(true, SeqCst);
        }
    }
    bar::<BAR>();
    acc += match MODE {
        0 => r.load(Acquire) as usize,
        1 => r.load(SeqCst) as usize,
        2 => r.load(Acquire) as usize,
        _ => r.load(Relaxed) as usize,
    };
    a.store(false, Release);
    match MODE {
        0 => r.store(true, Release),
        1 => r.store(true, SeqCst),
        2 => {
            r.swap(true, AcqRel);
        }
        _ => {
            r.swap(true, SeqCst);
        }
    }
    bar::<BAR>();
    acc += match MODE {
        0 => a.load(Acquire) as usize,
        1 => a.load(SeqCst) as usize,
        2 => a.load(Acquire) as usize,
        _ => a.load(Relaxed) as usize,
    };
    r.store(false, Release);
    std::hint::black_box(acc)
}

fn cost_one<const BAR: u8, const MODE: u8>(name: &str, n: usize) {
    let f = new_layout();
    let f = std::hint::black_box(&f);
    let mut sink = 0usize;
    for _ in 0..2000 {
        sink += cost_body::<BAR, MODE>(&f);
    }
    let mut best = u128::MAX;
    for _ in 0..3 {
        let t = std::time::Instant::now();
        for _ in 0..n {
            sink += cost_body::<BAR, MODE>(&f);
        }
        let d = t.elapsed().as_nanos();
        if d < best {
            best = d;
        }
    }
    std::hint::black_box(sink);
    println!("cost {name:26} {:6.2} ns/round", best as f64 / n as f64);
}

/// `fence`-shaped controls, plus the forms whose cost matters for the recommendation.
fn cost(n: usize) {
    println!("cost mode: one hart, no cross-core traffic, best of 3 x {n} rounds");
    cost_one::<0, 0>("release+acquire (no bar)", n);
    cost_one::<20, 0>("control: empty asm clobber", n);
    cost_one::<21, 0>("control: nop", n);
    cost_one::<22, 0>("control: nop x3", n);
    cost_one::<23, 0>("control: nop x8", n);
    cost_one::<13, 0>("control: fence 0,0", n);
    cost_one::<2, 0>("release+fence(Acquire)", n);
    cost_one::<3, 0>("release+fence(Release)", n);
    cost_one::<9, 0>("raw fence r,rw", n);
    cost_one::<8, 0>("raw fence w,r", n);
    cost_one::<6, 0>("raw fence rw,r", n);
    cost_one::<7, 0>("raw fence w,rw", n);
    cost_one::<11, 0>("raw fence w,w", n);
    cost_one::<12, 0>("raw fence r,r", n);
    cost_one::<5, 0>("raw fence rw,rw", n);
    cost_one::<1, 0>("gate today (fence SeqCst)", n);
    cost_one::<4, 0>("fence(AcqRel) -> fence.tso", n);
    cost_one::<0, 1>("SC store + SC load", n);
    cost_one::<0, 2>("AcqRel swap + Acq load", n);
    cost_one::<0, 3>("SeqCst swap + Relaxed ld", n);
    cost_one::<1, 1>("SC ops PLUS fence(SeqCst)", n);
}

// ---- dispatch ------------------------------------------------------------

/// `(name, owner_bar, borrower_bar, mode)`
const VARIANTS: &[(&str, u8, u8, u8)] = &[
    ("none", 0, 0, 0),
    ("sc-sc", 1, 1, 0),
    ("acq-acq", 2, 2, 0),
    ("rel-rel", 3, 3, 0),
    ("acqrel-acqrel", 4, 4, 0),
    ("sc-acq", 1, 2, 0),
    ("acq-sc", 2, 1, 0),
    ("rwrw-rwrw", 5, 5, 0),
    ("rwr-rwr", 6, 6, 0),
    ("w-rw_w-rw", 7, 7, 0),
    ("w-r_w-r", 8, 8, 0),
    ("r-rw_r-rw", 9, 9, 0),
    ("w-w_w-w", 11, 11, 0),
    ("r-r_r-r", 12, 12, 0),
    ("w-r_none", 8, 0, 0),
    ("none_w-r", 0, 8, 0),
    ("w-r_sc-sc", 8, 1, 0),
    ("sc-sc_w-r", 1, 8, 0),
    ("scops", 0, 0, 1),
    ("amo-aqrel", 0, 0, 2),
    ("amo-relaxed", 0, 0, 3),
    // controls: none of these can order a store before a load, so all MUST still show violations
    ("nop-nop", 21, 21, 0),
    ("clob-clob", 20, 20, 0),
    ("nop3-nop3", 22, 22, 0),
    ("nop8-nop8", 23, 23, 0),
    ("f00-f00", 13, 13, 0),
    // single-sided narrow forms: ISA says each side needs its own store->read edge, so one-sided
    // fences must fail even though the same fence on both sides does not
    ("w-w_none", 11, 0, 0),
    ("none_w-w", 0, 11, 0),
    ("r-r_none", 12, 0, 0),
    ("none_r-r", 0, 12, 0),
    ("rw-r_none", 6, 0, 0),
    ("none_rw-r", 0, 6, 0),
    ("f00_none", 13, 0, 0),
    ("none_f00", 0, 13, 0),
];

fn dispatch(name: &str, n: usize, hold_iters: u32, gap_iters: u32, cpu_a: usize, cpu_b: usize) -> bool {
    macro_rules! go {
        ($lit:literal, $o:expr, $b:expr, $m:expr) => {
            if name == $lit {
                litmus::<$o, $b, $m>($lit, n, hold_iters, gap_iters, cpu_a, cpu_b);
                return true;
            }
        };
    }
    go!("none", 0, 0, 0);
    go!("sc-sc", 1, 1, 0);
    go!("acq-acq", 2, 2, 0);
    go!("rel-rel", 3, 3, 0);
    go!("acqrel-acqrel", 4, 4, 0);
    go!("sc-acq", 1, 2, 0);
    go!("acq-sc", 2, 1, 0);
    go!("rwrw-rwrw", 5, 5, 0);
    go!("rwr-rwr", 6, 6, 0);
    go!("w-rw_w-rw", 7, 7, 0);
    go!("w-r_w-r", 8, 8, 0);
    go!("r-rw_r-rw", 9, 9, 0);
    go!("w-w_w-w", 11, 11, 0);
    go!("r-r_r-r", 12, 12, 0);
    go!("w-r_none", 8, 0, 0);
    go!("none_w-r", 0, 8, 0);
    go!("w-r_sc-sc", 8, 1, 0);
    go!("sc-sc_w-r", 1, 8, 0);
    go!("scops", 0, 0, 1);
    go!("amo-aqrel", 0, 0, 2);
    go!("amo-relaxed", 0, 0, 3);
    go!("nop-nop", 21, 21, 0);
    go!("clob-clob", 20, 20, 0);
    go!("nop3-nop3", 22, 22, 0);
    go!("nop8-nop8", 23, 23, 0);
    go!("f00-f00", 13, 13, 0);
    go!("w-w_none", 11, 0, 0);
    go!("none_w-w", 0, 11, 0);
    go!("r-r_none", 12, 0, 0);
    go!("none_r-r", 0, 12, 0);
    go!("rw-r_none", 6, 0, 0);
    go!("none_rw-r", 0, 6, 0);
    go!("f00_none", 13, 0, 0);
    go!("none_f00", 0, 13, 0);
    false
}

fn run_all(n: usize, hold_iters: u32, cpu_a: usize, cpu_b: usize) {
    for (name, o, b, m) in VARIANTS {
        // Each variant is a separate dispatch of the same two pinned loops; the process stays alive
        // so a SIGILL from one form is attributable to that form by its position in the output.
        println!("--- {name} (owner_bar={o} borrower_bar={b} mode={m}) ---");
        dispatch(name, n, hold_iters, 0, cpu_a, cpu_b);
    }
}

/// Sensitivity sweep: the positive control and the committed form at increasing window sizes. If the
/// counted overlap rate does not track the window, the detector is counting something else and no zero
/// result means anything. Pair this with every zero in the battery.
fn sens(n_req: usize, cpu_a: usize, cpu_b: usize) {
    // Cap it: the sweep is 14 runs, and it is calibration for pickiness, not the headline result.
    let n = n_req.min(3_000_000);
    println!("### positive control: no barrier at all (n={n}) ###");
    for h in [0u32, 1, 4, 16, 64, 256, 1024] {
        dispatch("none", n, h, 0, cpu_a, cpu_b);
    }
    println!("### the same sweep on the committed form ###");
    for h in [0u32, 1, 4, 16, 64, 256, 1024] {
        dispatch("sc-sc", n, h, 0, cpu_a, cpu_b);
    }
}

/// Exposure sweep: hold fixed, gap between attempts widened. Answers "how much real risk is there if
/// gate attempts are sparse", i.e. what a borrower that only occasionally touches the gate costs.
fn exposure(n: usize, hold_iters: u32, cpu_a: usize, cpu_b: usize) {
    println!("### exposure: violations vs gap between attempts (hold={hold_iters}, n={n}) ###");
    for g in [0u32, 4, 16, 64, 256, 1024, 4096] {
        dispatch("none", n, hold_iters, g, cpu_a, cpu_b);
    }
    for g in [0u32, 64, 1024] {
        dispatch("sc-sc", n, hold_iters, g, cpu_a, cpu_b);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let what = args.get(1).map(|s| s.as_str()).unwrap_or("list");
    let n: usize = args
        .get(2)
        .and_then(|s| s.replace('_', "").parse().ok())
        .unwrap_or(20_000_000);
    let hold_iters: u32 = args
        .get(3)
        .and_then(|s| s.replace('_', "").parse().ok())
        .unwrap_or(64);
    // Harts 5 and 6: the board is shared with a live web server, and the barrier-cost lane measured
    // on 4-7.
    let cpu_a: usize = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(5);
    let cpu_b: usize = args.get(5).and_then(|s| s.parse().ok()).unwrap_or(6);
    // Gap is args(6) rather than a slot before the harts, so every invocation form used earlier in
    // this investigation (`variant n hold`) keeps its meaning.
    let gap_iters: u32 = args
        .get(6)
        .and_then(|s| s.replace('_', "").parse().ok())
        .unwrap_or(0);

    if what == "list" {
        for (name, o, b, m) in VARIANTS {
            println!("{name:16} owner_bar={o:2} borrower_bar={b:2} mode={m}");
        }
        println!("also: all | sens | exposure | cost");
        return;
    }
    match what {
        "cost" => {
            pin(cpu_a);
            cost(n);
        }
        "all" => run_all(n, hold_iters, cpu_a, cpu_b),
        "sens" => sens(n, cpu_a, cpu_b),
        "exposure" => exposure(n, hold_iters, cpu_a, cpu_b),
        _ => {
            if !dispatch(what, n, hold_iters, gap_iters, cpu_a, cpu_b) {
                eprintln!("unknown variant {what}; use `list`");
                std::process::exit(2);
            }
        }
    }
}
