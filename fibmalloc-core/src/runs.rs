//! Runs, windows, direct allocations, cached-slot magazines, and the size-class table.
//!
//! Port of `fib_runs.hpp` (`a7d1b67`), all 322 lines. Phase 3 of the plan.
//!
//! # Why one module rather than runs/window/magazine split three ways
//!
//! The plan named three files. Upstream has one header, and the reason it is one is structural: `__fib_run`
//! holds a `__fib_window *`, `__fib_window` contains a `__fib_run[]` array, and `__fib_magazine` holds a
//! `__fib_run *`. Each names the others' storage, so splitting them across modules buys nothing and costs
//! either `pub(crate)` on fields that should stay private or a cyclic `use`. They go in one file, matching
//! upstream's one file.
//!
//! # Storage: which fields are atomic, and on what evidence
//!
//! Six fields across these structs are declared as plain storage, and the greps below are what decided each
//! one's representation:
//!
//! | field | declared | accessed | atomic here? |
//! |---|---|---|---|
//! | `__fib_run::live` | plain `u8[128]` | `atom::load` acquire [runs-top-1], `atom::store` release [runs-top-1] | **yes** |
//! | `__fib_window::start` | plain `u16[511]` | `atom::load` acquire [runs-top-2], `atom::store` release [runs-top-2], [runs-top-2] | **yes** |
//! | `__fib_direct::live` | plain `bool` | 8 accesses: `atom::store` release [runs-top-3], [runs-top-3]; `atom::load` acquire [runs-top-3], [runs-top-3], [runs-top-3]; plain read/write [runs-top-3], [runs-top-3], [runs-top-3] | **yes**, see below |
//! | `__fib_run::window` | plain pointer | no atomic access | no |
//! | `__fib_lengths::requested` | plain `u16[128]` | `atom::store`/`load` [runs-top-4], [runs-top-4] | member erased, see below |
//! | `__fib_deferred::claimed` | plain `usize[128]` | none | member erased, see below |
//!
//! An earlier draft of this table listed `__fib_deferred::live`. That field does not exist: `live` belongs to
//! `__fib_direct` ([runs-top-5]), and `__fib_deferred` ([runs-top-5]) has no such member. At the access sites the two are
//! indistinguishable (`d.live` at [runs-top-6], `d->live` at [runs-top-6]/[runs-top-6], `direct->live` at [runs-top-6]), so the
//! question was answered by reading the struct definitions rather than the call sites.
//!
//! `live` and `start` become genuinely atomic at declaration. Both have cross-thread readers: `start` is the
//! page-to-run map `run_at` consults while another thread publishes a run, and `live` is the slot liveness byte
//! `extent()` reads to decide whether a pointer is still ours.
//!
//! `requested` and `claimed` are modelled as empty members. `__fib_lengths<Enabled>` is instantiated with
//! `__default_redzone` ([runs-top-7]) and `__fib_claims<Scrub>` with the three on-free flags ([runs-top-7]), all false in
//! this profile ([runs-top-8]), so upstream's own compiler erases both through the empty-base
//! optimisation and the atomic accesses on `requested` live in code that is never emitted. Giving them real
//! arrays would add 256 and 1024 bytes per run to model branches that cannot execute. Revisit if a switch is
//! turned on; each type says so at its definition.
//!
//! `__fib_direct::live` is atomic, and the reason is a Rust constraint rather than a perf judgement. Upstream
//! reaches the same `bool` through both plain and atomic access depending on the call site, which is a data race
//! in C++ terms but harmless in practice for a byte that only ever goes 0/1. Rust cannot spell that: a field is
//! either plain (so `&mut` access could be aliased against an atomic read) or atomic, so the mixed pattern
//! forces the atomic spelling, and the plain sites become `Relaxed` accesses.
//!
//! That costs nothing on this target. Measured on riscv64 with the shipping toolchain, a `Relaxed` load/store of
//! an `AtomicBool` compiles to bare `lb`/`sb`, identical to a plain bool access, while the two cross-thread
//! sites need the acquire/release forms, which are one `fence r,rw` / `fence rw,w` each. So the owner-thread
//! sites keep upstream's generated code and only the genuinely shared ones pay.
//!
//! Which sites are shared is what the call graph decides, and it is not all of them. `dedicated` ([runs-top-9])
//! `__is_cached` ([runs-top-10]) are behind an `owner == this` test, and `release` ([runs-top-10]) reaches the field only from
//! [runs-top-11]/[runs-top-11] after its own guard at [runs-top-11], so those run on the owning thread. Two do not:
//! `__remote_push` ([runs-top-12]), which [runs-top-12] only calls when `owner != me`, making its acquire load a real
//! cross-thread read; and `__containing_block` ([runs-top-13]), which is `static` with no owner check anywhere in it
//! called from [runs-top-14], [runs-top-14] and [runs-top-14] on whatever thread happens to free. `extent` ([runs-top-14]) is
//! itself unguarded but its two callers at [runs-top-15] and [runs-top-15] both test ownership first, so in the shipped
//! configuration it is owner-thread too - worth rechecking if phase 4 adds a caller.
//!
//! # The size-class table is computed, not transcribed
//!
//! `__fib_classes_by_size` ([runs-top-16]) is a `constexpr` lambda, so its contents are a property of the algorithm
//! rather than a list to copy. It is reproduced as a `const fn` and the same two `static_assert`s are enforced
//! at compile time. The values come out at build time, which is also what makes `Window::new` free of a
//! runtime initialiser.

#![allow(dead_code, reason = "constructors and accessors land with arena.rs in phase 4")]
// Every `unsafe` here dereferences a run or window that this module does not own, which is exactly how upstream
// reaches the same fields through raw pointers. Scoped to this module rather than the crate, so a new unsafe
// site anywhere else still trips the gate.
#![allow(
    unsafe_code,
    reason = "runs and windows are reached through raw pointers, as upstream reaches them"
)]

use crate::config::{
    CLASS_HUGE, CLASS_LARGE, CLASS_MEDIUM, CLASS_SMALL, CLASS_TABLE_ENTRIES, FIB_HEAD, FIB_RZ,
    FIB_UNITS, MAGAZINE_DEPTH, NODE_COUNT, RUN_SLOTS,
};
use crate::region::Region;
use crate::tree::FibTree;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicUsize, Ordering};

/// `__fib_max_run`/`__fib_direct_limit` are already in `config` (`FIB_MAX_RUN`, `FIB_DIRECT_LIMIT`).
pub use crate::config::{FIB_DIRECT_LIMIT, FIB_MAX_RUN};

/// One entry of the size-to-class table: `struct entry { u8 cls, magazine; }` ([runs-top-17]).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ClassEntry {
    /// Slot size in 32-byte units, `capacity / 32`.
    pub cls: u8,
    /// Which distinct capacity this maps to, which is the magazine index (see below).
    pub magazine: u8,
}

/// The distinct-capacity count, `result.count` from the same lambda. Upstream uses it as the array length of
/// the arena's magazine pile ([runs-top-18]), so it is a size, not a max index: 25 distinct capacities.
pub const CLASS_MAGAZINES: usize = class_count();

/// `__fib_classes_by_size` ([runs-top-19]), the whole table.
///
/// Two-phase rounding. A request `n` up to 512 bytes gets capacity exactly `n` rounded up to 32. Above 512 it
/// jumps to the next of nine fixed sizes (`576, 768, 1024, 1280, 1536, 2048, 2560, 3072, 4096`), which is the
/// part that matters for the port: 544 becomes 576, not 544. The gap between the two regimes is why a
/// 512-byte allocation and a 544-byte allocation land in classes 16 and 18 rather than 16 and 17.
pub const fn classes_by_size() -> [ClassEntry; CLASS_TABLE_ENTRIES] {
    // The nine medium capacities, `medium[]` at [runs-classes-by-size-1]. An inline `const` rather than a module `static`, because
    // indexing a `static` from a `const fn` is what the surrounding table needs to stay constant-evaluable.
    const MEDIUM: [usize; 9] = [576, 768, 1024, 1280, 1536, 2048, 2560, 3072, 4096];
    let mut out = [ClassEntry { cls: 0, magazine: 0 }; CLASS_TABLE_ENTRIES];
    let mut count: usize = 0;
    let mut i: usize = 0;
    while i < CLASS_TABLE_ENTRIES {
        let n = (i + 1) * 32;
        let mut capacity = n;
        if n > 512 {
            let mut j = 0;
            while j < MEDIUM.len() {
                if MEDIUM[j] >= n {
                    capacity = MEDIUM[j];
                    break;
                }
                j += 1;
            }
        }
        let cls = (capacity / 32) as u8;
        // A new distinct capacity increments the count *before* being recorded, so the first entry is index 0
        // and `count` ends as the number of distinct values. [runs-classes-by-size-2] is `if (!i || prev.cls != cls)`.
        if i == 0 || out[i - 1].cls != cls {
            count += 1;
        }
        out[i] = ClassEntry { cls, magazine: (count - 1) as u8 };
        i += 1;
    }
    out
}

/// The distinct-capacity count, computed from the table rather than stated.
const fn class_count() -> usize {
    let t = classes_by_size();
    // The magazine index is monotone and hits its maximum on the last entry, because a new distinct capacity
    // is only ever counted once, at its first appearance.
    t[t.len() - 1].magazine as usize + 1
}

/// `__fib_classes_by_size.entries` as a value, so callers index it the way C++ does.
pub static CLASSES_BY_SIZE: [ClassEntry; CLASS_TABLE_ENTRIES] = classes_by_size();

// Upstream's two static_asserts, [runs-class-count-1] and [runs-class-count-1], as compile-time checks.
//
// The first is the interesting one and it is a real constraint on the rounding rule, not a sanity check: for
// every sub-page size, the waste of rounding up to the class must not exceed half the request plus 31 bytes.
// That is what makes "reuse the last slot while it is still charged" safe for the first request in a class.
// It is the reason the 512/544 boundary jumps to 576 rather than 544.
const _: () = {
    let t = classes_by_size();
    let mut n: usize = 1;
    while n < crate::config::FIB_UNIT {
        let cls = t[(n - 1) / 32].cls as usize;
        assert!(
            cls * 32 - n <= n / 2 + 31,
            "the last-slot reuse interval must include the first request in each size class"
        );
        n += 32;
    }
};
// The second compares the table against `__fib_class_demand`, which defaults to an empty list
// ([runs-class-count-2]), so the loop body never runs and the assert holds trivially here. Kept because it
// documents that a FIBMALLOC_CLASS_DEMAND-style profile option exists and would need porting with it.

/// Class count, `__fib_classes` ([runs-class-count-3]). One more than the number of slot sizes, because
/// class 0 is the unused sentinel.
pub const FIB_CLASSES: usize = crate::config::FIB_CLASSES;

/// Size in bytes of a class. `capacity = cls * 32` ([runs-class-count-4] inverted).
pub const fn class_bytes(cls: u8) -> usize {
    cls as usize * 32
}

/// `__fib_tier` ([runs-class-bytes-1]).
///
/// The comparisons are asymmetric and that is not a typo: `n <= small`, `n < medium`, `n <= large`,
/// `n <= huge`. So 4096 is tier 2 (large) and 32768 is tier 2 while 32769 is tier 3. Reading it as four
/// uniform `<=` puts a page-sized allocation one tier off.
///
/// Note how arena calls it. `new_small` uses `__fib_tier(r->capacity - 1)` ([runs-class-bytes-2]), not the capacity
/// itself, so a 4096-byte run is tier *1*, not the 2 this function returns for 4096. The `- 1` is what makes the
/// tiers mean "largest request that fits" rather than "capacity", and it only changes the answer exactly at
/// 4096, which is easy to miss in either direction. Phase 4 has to keep it.
pub const fn tier(n: usize) -> u8 {
    if n <= CLASS_SMALL {
        0
    } else if n < CLASS_MEDIUM {
        1
    } else if n <= CLASS_LARGE {
        2
    } else if n <= CLASS_HUGE {
        3
    } else {
        4
    }
}

/// Per-slot requested lengths, `__fib_lengths<true>` ([runs-tier-1]).
///
/// Instantiated from `__default_redzone`, which is false in this profile, so upstream erases the whole member
/// through the empty-base optimisation and `capacity` is returned instead. Modelled as the zero-sized case
/// that is actually compiled, with the enabled form left as the comment below rather than 256 bytes of dead
/// array per run. If redzones are ever enabled this becomes `[AtomicU16; RUN_SLOTS]`: upstream uses
/// `atom::store(release)`/`atom::load(acquire)` on `requested[]` ([runs-tier-2], [runs-tier-2]) while declaring it plain
/// `u16[128]`, so the atomicity belongs to the storage and not only to the access.
#[derive(Copy, Clone, Debug, Default)]
pub struct Lengths;

impl Lengths {
    /// `get(slot, capacity)` ([runs-tier-3] / [runs-tier-3]). Without redzones the capacity *is* the length.
    pub fn get(&self, _slot: usize, capacity: usize) -> usize {
        capacity
    }

    /// `put(slot, n)` ([runs-get-1] / [runs-get-1]). No-op in the erased form.
    pub fn put(&mut self, _slot: usize, _n: usize) {}
}

/// Retire-tracking side of a run or direct allocation, `__fib_deferred` ([runs-put-1]).
///
/// `ready`/`retire` are counters that advance across epoch boundaries; `stride` here is the deferred-object
/// stride, a different quantity from `Run::stride`, which is why it keeps its own name rather than sharing.
/// There is deliberately no `live` field: upstream has none. The `live` that arena reaches with atomics lives on
/// `__fib_direct` ([runs-put-2]), a separate struct that merely embeds one of these.
#[derive(Debug)]
pub struct Deferred {
    /// Intrusive next, forming the arena's deferred list. `next`.
    pub next: Option<NonNull<Deferred>>,
    /// Base of the deferred region. `base`.
    pub base: *mut u8,
    /// `ready[2]`: epoch pair at which the range became reclaimable.
    pub ready: [u64; 2],
    /// `retire[2]`: epoch pair at which it was retired.
    pub retire: [u64; 2],
    /// `stride`: byte stride of the deferred objects.
    pub stride: u16,
    /// Claimed sizes, `__fib_claims<...>` ([runs-put-3]). Enabled when zero/poison/full-on-free is on; all three
    /// default off ([runs-put-4]), so this is the empty form, like `Lengths`.
    pub claimed: Claims,
}

/// `__fib_claims<Scrub>` ([runs-put-5]). Same erased-instantiation story as [`Lengths`]: all three enabling config
/// flags default off, so upstream's `[[no_unique_address]]` member is empty.
#[derive(Copy, Clone, Debug, Default)]
pub struct Claims;

impl Claims {
    /// Records the requested size for a slot. A no-op while the on-free flags stay off; with scrubbing enabled
    /// this is what a later free compares against. `put`.
    pub fn put(&mut self, _slot: usize, _size: usize) {}
    /// The size recorded for a slot, or 0 when claims are erased. `get`.
    pub fn get(&self, _slot: usize) -> usize {
        0
    }
}

impl Deferred {
    /// Zero-initialised, which is what `__fib_deferred deferred{}` gives in C++.
    pub const fn new() -> Self {
        Self {
            next: None,
            base: core::ptr::null_mut(),
            ready: [0; 2],
            retire: [0; 2],
            stride: 0,
            claimed: Claims,
        }
    }
}

impl Default for Deferred {
    fn default() -> Self {
        Self::new()
    }
}

/// A slab of same-sized slots carved from a window, `__fib_run` ([runs-default-1]).
///
/// Field order follows the C++ so the phase-7 offset inspector can compare like with like. The `u8`/`u16`
/// groups stay adjacent for the same reason.
#[derive(Debug)]
pub struct Run {
    /// The window this run was carved from. `window`.
    pub window: Option<NonNull<Window>>,
    /// Next in the run list. `next`.
    pub next: Option<NonNull<Run>>,
    /// Previous in the run list; see [`Run::next`]. `prev`.
    pub prev: Option<NonNull<Run>>,
    /// Per-slot liveness, one byte each. `live[128]`, but atomic: `has()` loads it acquire and `set()` stores
    /// it release, and both run while other threads may be looking at the same slot.
    pub live: [AtomicU8; RUN_SLOTS],
    /// `dead[2]`: retired-slot bitmask, two words for up to 128 slots.
    pub dead: [u64; 2],
    /// `vacant_bits[2]`: still-free slots, same two-word split.
    pub vacant_bits: [u64; 2],
    /// First slot address (already past the header). `address`.
    pub address: *mut u8,
    /// Grant size in bytes, `cls * 32`. `capacity`.
    pub capacity: u32,
    /// Reciprocal of `stride / 32` scaled by 65536, for division-free slot indexing. `reciprocal`.
    pub reciprocal: u32,
    /// Tree node id. `node`.
    pub node: u16,
    /// Bytes between slots. `stride`.
    pub stride: u16,
    /// Usable slots, at most [`RUN_SLOTS`]. `slots`.
    pub slots: u16,
    /// Slots handed out and not yet returned. `used`.
    pub used: u16,
    /// Slots awaiting reclaim. `retired`.
    pub retired: u16,
    /// Size class. `cls`.
    pub cls: u8,
    /// Size tier, from [`tier`]. `tier`.
    pub tier: u8,
    /// Magazine index, from [`CLASSES_BY_SIZE`]. `magazine`.
    pub magazine: u8,
    /// On a run list. `listed`.
    pub listed: bool,
    /// Parked for reuse rather than freed. `parked`.
    pub parked: bool,
    /// Eligible for temporal reuse. `temporal`.
    pub temporal: bool,
    /// Window may be trimmed on empty. `trim`.
    pub trim: bool,
    /// Buddy rank the run occupies. `rank`.
    pub rank: u8,
    /// Retire bookkeeping. `deferred`.
    pub deferred: Deferred,
    /// Per-slot requested lengths. `lengths`.
    pub lengths: Lengths,
}

impl Run {
    /// Value-initialised, matching `__fib_run runs[__fib_units]{}`.
    pub const fn new() -> Self {
        Self {
            window: None,
            next: None,
            prev: None,
            live: [const { AtomicU8::new(0) }; RUN_SLOTS],
            dead: [0; 2],
            vacant_bits: [0; 2],
            address: core::ptr::null_mut(),
            capacity: 0,
            reciprocal: 0,
            node: 0,
            stride: 0,
            slots: 0,
            used: 0,
            retired: 0,
            cls: 0,
            tier: 0,
            magazine: 0,
            listed: false,
            parked: false,
            temporal: false,
            trim: false,
            rank: 0,
            deferred: Deferred::new(),
            lengths: Lengths,
        }
    }

    /// `allowed(word)` ([runs-new-1]): the slots that exist in a given 64-bit word.
    ///
    /// Upstream computes `int(slots) - int(word * 64)` as a *signed* value and branches on `n >= 64`, `n > 0`,
    /// else 0. The signedness is load-bearing: with unsigned arithmetic, a word beyond the end wraps to a huge
    /// value and the `n >= 64` test returns an all-ones mask for a word that has no slots at all. Kept signed
    /// here, as `i64`, rather than "simplifying" it to `usize`.
    pub fn allowed(&self, word: usize) -> u64 {
        let n = self.slots as i64 - (word * 64) as i64;
        if n >= 64 {
            u64::MAX
        } else if n > 0 {
            (1u64 << n) - 1
        } else {
            0
        }
    }

    /// `unused(word)` ([runs-allowed-1]).
    pub fn unused(&self, word: usize) -> u64 {
        self.vacant_bits[word]
    }

    /// `has(slot)` ([runs-unused-1]). An acquire load, paired with the release store in [`Run::set`].
    pub fn has(&self, slot: usize) -> bool {
        self.live[slot].load(Ordering::Acquire) != 0
    }

    /// `set(slot, on)` ([runs-has-1]).
    ///
    /// Returns whether the window became empty, which is what triggers a trim.
    ///
    /// Deviation from upstream, deliberate: the C++ reaches the window through `window->live_objects`, a raw
    /// member, so the coupling is invisible at the call site. This takes the window as an argument, which makes
    /// the write explicit and lets the borrow checker confirm the window is live. It also means a caller
    /// holding only a `&Run` cannot call it, which is the correct restriction: a run without its window is not
    /// in a state where emptiness means anything.
    ///
    /// Upstream stores the liveness byte *before* touching `live_objects`, and returns early when `trim` is
    /// clear. That order is kept: the byte is the thing another thread is spinning on, and the counter is
    /// owner-local bookkeeping.
    pub fn set(&self, slot: usize, on: bool, window: &Window) -> bool {
        self.live[slot].store(on as u8, Ordering::Release);
        if !self.trim {
            return false;
        }
        if on {
            window.live_objects.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        window.live_objects.fetch_sub(1, Ordering::Relaxed) - 1 == 0
    }

    /// `index(p)` ([runs-set-1]): which slot does this pointer belong to, or -1.
    ///
    /// Division-free: `(d >> 5) * reciprocal >> 16` approximates `d / stride`. The approximation rounds down,
    /// which is why the exact test `slot * stride == d` follows. Both parts are required; the C++ comment says
    /// as much ("check the exact offset since reciprocal multiplication rounds down").
    ///
    /// A whole-grant run has `stride == 0` and `reciprocal == 0`. That combination happens to be correct here
    /// without a special case: `slot` becomes 0, and `0 * 0 == d` is true only for `d == 0`, so exactly the base
    /// address matches slot 0. It is correct by coincidence rather than by construction, so the coincidence is
    /// stated rather than relied on: see the test that pins it.
    ///
    /// # Deviation
    ///
    /// **Wrapping subtraction, matching the C++ rather than the Rust default.** Upstream computes
    /// `usize d = uintptr_t(p) - uintptr_t(address)` ([runs-set-2]), which is *unsigned* pointer
    /// difference: a `p` below `address` wraps to a huge value and the `slot * stride == d` test then fails,
    /// returning -1. A plain Rust `-` on `usize` panics on that same input in a debug build instead.
    ///
    /// How reachable that input is depends on the profile, and the honest answer is: not yet, in the shipped
    /// one. `run_at` resolves a page and `new_small` sets `address` to that page's start plus `FIB_HEAD`, so a
    /// below-address pointer needs `FIB_HEAD > 0`. Measured in this profile `FIB_HEAD == 0`, because
    /// [`crate::config::DOCTOR`] and [`crate::config::REDZONE`] are both false and `FIB_HEAD` is their sum
    /// ([`crate::config::FIB_HEAD`]), which puts the run's first slot exactly at the page boundary and makes
    /// `p < address` unreachable through `extent`. Turning either switch on moves the address forward and makes
    /// the header band reachable, which is the shape upstream wrote this for.
    ///
    /// So the change is about matching the C++ semantics rather than fixing a live panic: an argument that
    /// means "not one of my slots" keeps meaning that in every build profile. A plain `-` is a debug-only panic
    /// on this input (release builds wrap, as upstream does), and a size query should not depend on the
    /// assertion profile for its answer. A corrupt `start[]` marker or a caller that hands in an arbitrary
    /// pointer is the other route to it, and neither should crash `__size_of_alloc`.
    pub fn index(&self, p: *const u8) -> i32 {
        // [runs-index-1]. Wrapping, per the deviation note: the C++ unsigned difference is the behaviour being kept.
        let d = (p as usize).wrapping_sub(self.address as usize);
        let slot = (((d >> 5) as u32).wrapping_mul(self.reciprocal) >> 16) as usize;
        if slot < self.slots as usize && slot * self.stride as usize == d {
            slot as i32
        } else {
            -1
        }
    }
}

impl Default for Run {
    fn default() -> Self {
        Self::new()
    }
}

/// A sheet's worth of runs plus the buddy tree that allocates them, `__fib_window` ([runs-default-2]).
///
/// Inherits what this port calls [`Region`], which is how upstream writes it too (`: __fib_region`). Kept as a
/// field rather than a superclass: Rust has no inheritance, and composition makes the `region.direct` tag that
/// `lookup` reads explicit at the point of use.
#[derive(Debug)]
pub struct Window {
    /// The address range and its owner. `__fib_region` base class.
    pub region: Region,
    /// Next in the window list. `next`.
    pub next: Option<NonNull<Window>>,
    /// Previous in the window list; see [`Window::next`]. `prev`.
    pub prev: Option<NonNull<Window>>,
    /// Per-rank list links, `next_rank[__fib_rank_count]`, so a window of a given size is reachable without
    /// walking the whole list.
    pub next_rank: [Option<NonNull<Window>>; crate::topology::RANK_COUNT],
    /// Previous side of the per-rank lists; see [`Window::next_rank`]. `prev_rank`.
    pub prev_rank: [Option<NonNull<Window>>; crate::topology::RANK_COUNT],
    /// The buddy tree for this sheet. `tree`.
    pub tree: FibTree,
    /// One run per usable page. `runs[__fib_units]`.
    pub runs: [Run; FIB_UNITS],
    /// Which run owns each page, 1-based, 0 for none. `start[__fib_units]`.
    ///
    /// Atomic at declaration. Upstream declares plain `u16[__fib_units]` and then reads it with
    /// `atom::load(acquire)` in `run_at` ([runs-default-3]) and writes it with `atom::store(release)` at
    /// [runs-default-4] and [runs-default-4], from `publish_run` and `reclaim` respectively. A `free` on one thread consults this
    /// map while another thread is publishing a run into it, so the access is genuinely concurrent and the
    /// field has to be real atomic storage, not plain `u16` reached through an atomic intrinsic.
    pub start: [AtomicU16; FIB_UNITS],
    /// Runs currently handed out. `runs_in_use`.
    pub runs_in_use: u16,
    /// Pages currently committed. `pages_in_use`.
    pub pages_in_use: u16,
    /// High-water mark of touched pages. `touched`.
    pub touched: usize,
    /// Which topology layout this window uses. `layout`.
    pub layout: usize,
    /// Live objects, for trim decisions. Atomic because [`Run::set`] updates it and the value is read by the
    /// reclaim path on another thread.
    pub live_objects: AtomicUsize,
    /// Trim eligible. `trim`.
    pub trim: bool,
    /// Held against the worker budget rather than released. `retained`.
    pub retained: bool,
}

impl Window {
    /// A zero-initialised window: every `__fib_window` member has a `{}` initialiser upstream, including the
    /// inherited region, so `region.base` is null and `bytes` is 0 until `back()` runs.
    pub const fn new() -> Self {
        Self {
            region: Region::new(),
            next: None,
            prev: None,
            next_rank: [None; crate::topology::RANK_COUNT],
            prev_rank: [None; crate::topology::RANK_COUNT],
            tree: FibTree::new(),
            runs: [const { Run::new() }; FIB_UNITS],
            start: [const { AtomicU16::new(0) }; FIB_UNITS],
            runs_in_use: 0,
            pages_in_use: 0,
            touched: 0,
            layout: 0,
            live_objects: AtomicUsize::new(0),
            trim: false,
            retained: false,
        }
    }
}

impl Default for Window {
    fn default() -> Self {
        Self::new()
    }
}

/// A large allocation that gets its own range rather than a window, `__fib_direct` ([runs-default-5]).
#[derive(Debug)]
pub struct Direct {
    /// Inherited region, with `region.direct` set. `__fib_region` base class.
    pub region: Region,
    /// Next in the direct list. `next`.
    pub next: Option<NonNull<Direct>>,
    /// Previous in the direct list; see [`Direct::next`]. `prev`.
    pub prev: Option<NonNull<Direct>>,
    /// Usable bytes. `capacity`.
    pub capacity: usize,
    /// Which cache bin this was served from. `cache_bin`.
    pub cache_bin: usize,
    /// Still live. Atomic, because `__remote_push` and `__containing_block` read it from a thread that is not
    /// the owner while `dedicated` and `release` write it on the owning thread; the call-graph argument and the
    /// measured cost are in the module docs. Upstream's three plain sites become `Relaxed`, which codegen shows
    /// is the same instruction sequence, so fidelity here costs nothing.
    ///
    /// Ordering at each site, so phase 4 does not have to re-derive it: `dedicated` release-store on adoption
    /// ([runs-default-6]) and plain write on fresh allocation ([runs-default-6], Relaxed - no other thread can see the object yet);
    /// `release` release-store ([runs-default-7]); `extent` acquire-load ([runs-default-7]), `__containing_block` acquire-load
    /// ([runs-default-8], cross-thread), `__remote_push` acquire-load ([runs-default-8], cross-thread); `release` plain read
    /// ([runs-default-9]) and `__is_cached` plain read ([runs-default-9]), both owner-thread, so Relaxed.
    pub live: AtomicBool,
    /// Temporal reuse eligible. `temporal`.
    pub temporal: bool,
    /// Retire bookkeeping. `deferred`.
    pub deferred: Deferred,
}

/// A slot parked for reuse: pointer, owning run, slot number. `__fib_cached_slot` ([runs-default-10]).
///
/// `Copy`, because it is three machine words with no ownership, exactly as upstream treats it (it is passed and
/// returned by value, and `slots[count++] = { p, &r, slot }` assigns it directly).
///
/// The aliasing caveat is real and deliberate: copying a `CachedSlot` duplicates the `NonNull<Run>` without any
/// lifetime tie, so nothing stops `slot.run.as_ref()` from producing a borrow that outlives the run. That is
/// precisely upstream's shape, where the same raw `__fib_run *` is freely copyable, and it means every use of
/// the field is an unsafe-block use governed by the magazine invariant (a cached run outlives its cached slots,
/// because eviction runs before reclamation). Phase 4 has to preserve that ordering; the type cannot express it
/// without becoming a different data structure.
#[derive(Copy, Clone, Debug)]
pub struct CachedSlot {
    /// The granted address. `ptr`.
    pub ptr: *mut u8,
    /// The run that owns the slot. `run`.
    pub run: NonNull<Run>,
    /// Slot index within the run, not a byte offset. `slot`.
    pub slot: usize,
}

// No `unsafe impl Send`/`Sync` for these types, on purpose. Upstream does move windows and runs between threads
// through arena's lists, so the markers will be needed, but the correct one depends on who may hold what and
// under which lock - that is arena's design, phase 4. Adding them here would be asserting a sharing rule this
// module has not established, and a wrong `Sync` is exactly the kind of claim that cannot be taken back later.

/// The non-batching cached-slot pile, `__fib_magazine<false>` ([runs-default-11]).
///
/// A 48-deep LIFO stack. This is what the shipped profile compiles to, since `__fib_run_batch` defaults to 0
/// ([runs-default-12]).
#[derive(Debug)]
pub struct StackMagazine {
    /// Cached slots, most recently returned last. `slots`.
    slots: [CachedSlot; MAGAZINE_DEPTH],
    /// How many entries are live; only `..count` is ever read. `count`.
    count: usize,
}

/// The batching cached-slot pile, `__fib_magazine<true>` ([runs-default-13]).
///
/// Not a smaller stack: it holds one 64-slot word of one run, as three machine words instead of an array of
/// 48 triples. Slots are reconstructed from the run's base and stride on `take`, which is what makes the
/// compact representation possible and why the two forms have different `refill` and `evict` behaviour.
#[derive(Debug)]
pub struct BatchMagazine {
    /// The single run whose slots are held, if any. `run`.
    run: Option<NonNull<Run>>,
    /// Which slots of the held word are cached. `bits`.
    bits: u64,
    /// Which 64-slot word of the run `bits` indexes. `word`.
    word: usize,
}

/// The magazine arena actually uses: `__fib_magazine<__fib_run_batch>` ([runs-default-14]).
///
/// Upstream picks between two structurally different specialisations with a compile-time boolean. The Rust
/// equivalent of a preprocessor define is a build flag, so the selection is a cargo feature and this alias names
/// whichever type the build chose; [`crate::config::RUN_BATCH`] is the same fact as a value.
///
/// An enum holding both arms was the first attempt, and it is wrong rather than merely uglier: the discriminant
/// forces every magazine up to `StackMagazine`'s size, about 1160 bytes, so a batch-enabled profile would give
/// arena 25 magazines at 1160 bytes where upstream gives it 25 at 24. That is a 48x memory difference in a
/// structure whose whole purpose is caching cheaply, and it would be invisible in the default profile. Clippy's
/// `large_enum_variant` is what surfaced it. Separate types also make the batch invariant (at most one run, one
/// word) unrepresentable in the stack form instead of relying on a match to hold it.
#[cfg(not(feature = "run-batch"))]
pub type Magazine = StackMagazine;
/// See [`Magazine`]: the batch specialisation, selected by `--features run-batch`.
#[cfg(feature = "run-batch")]
pub type Magazine = BatchMagazine;

/// Which form [`Magazine`] resolved to, so a caller or test can assert the selection instead of assuming it. This
/// reads the same `cfg!` the alias was written against, so on its own it cannot detect a wrong alias; the alias is
/// checked against the *type* by the size assertions in `runs_test.rs`, which is the comparison that can fail.
pub const MAGAZINE_IS_BATCH: bool = crate::config::RUN_BATCH;

impl StackMagazine {
    /// Empty, which is the value-initialised state upstream gets from `slots[depth]{}` and `count{}`.
    pub const fn new() -> Self {
        Self {
            // The array is never read before `count` advances past an entry, so a placeholder is fine and
            // `NonNull::dangling` is the honest way to say "no run yet" in a type that must be non-null.
            slots: [CachedSlot { ptr: core::ptr::null_mut(), run: NonNull::dangling(), slot: 0 };
                MAGAZINE_DEPTH],
            count: 0,
        }
    }

    /// `empty()` ([runs-new-2]).
    pub fn empty(&self) -> bool {
        self.count == 0
    }

    /// `put(p, r, slot)` ([runs-empty-1]). False when the pile is full, which is the only refusal this form has.
    pub fn put(&mut self, p: *mut u8, r: &Run, slot: usize) -> bool {
        if self.count == MAGAZINE_DEPTH {
            return false;
        }
        self.slots[self.count] = CachedSlot { ptr: p, run: NonNull::from(r), slot };
        self.count += 1;
        true
    }

    /// `take()` ([runs-put-6]).
    ///
    /// Underflow on an empty pile is a logic error upstream shares (`slots[--count]` on an unsigned `count`), so
    /// it is asserted rather than papered over: returning a dangling placeholder would corrupt the free path far
    /// from here.
    pub fn take(&mut self) -> CachedSlot {
        assert_ne!(self.count, 0, "take() on an empty magazine");
        self.count -= 1;
        self.slots[self.count]
    }

    /// `refill(r, word, rest)` ([runs-take-1]): hand the word's vacancy back to the run and cache nothing.
    pub fn refill(&mut self, r: &mut Run, word: usize, rest: u64) {
        r.vacant_bits[word] = rest;
    }

    /// `evict(inside)` ([runs-refill-1]).
    ///
    /// `inside` picks the runs being reclaimed, upstream as a lambda over `__fib_run *`, here over `NonNull<Run>`
    /// so it can close over a window without a lifetime argument.
    ///
    /// Entries are removed by swapping in the last one, which is why the loop runs downwards: an element moved
    /// into an already-visited index is not re-examined, so the order is what makes each eviction happen exactly
    /// once. Kept as a descending loop rather than rewritten with `retain`, because `retain` would change which
    /// survivors keep their positions and that is observable to a caller holding pointers into `slots`.
    ///
    /// `used` uses `wrapping_sub` to match the C++ `--slot.run->used` on an unsigned field. An underflow would be
    /// a bookkeeping bug elsewhere; a debug panic would hide it behind a different failure and saturating would
    /// keep a wrong count silently. Same arithmetic is the honest port.
    pub fn evict(&mut self, inside: impl Fn(NonNull<Run>) -> bool) {
        let mut i = self.count;
        while i > 0 {
            i -= 1;
            let mut entry = self.slots[i];
            if !inside(entry.run) {
                continue;
            }
            // SAFETY: `inside` only ever sees pointers the caller placed here, and the contract established in
            // phase 4 is that a cached run outlives the eviction pass. `&mut` because two fields are written.
            let r = unsafe { entry.run.as_mut() };
            r.used = r.used.wrapping_sub(1);
            r.vacant_bits[entry.slot / 64] |= 1u64 << (entry.slot % 64);
            self.count -= 1;
            self.slots[i] = self.slots[self.count];
        }
    }
}

impl Default for StackMagazine {
    fn default() -> Self {
        Self::new()
    }
}

impl BatchMagazine {
    /// Empty: `run{}`, `bits{}`, `word{}` upstream.
    pub const fn new() -> Self {
        Self { run: None, bits: 0, word: 0 }
    }

    /// `empty()` ([runs-new-3]): no cached bits, regardless of whether a run is named.
    pub fn empty(&self) -> bool {
        self.bits == 0
    }

    /// `put(p, r, slot)` ([runs-empty-2]).
    ///
    /// The pointer argument is unused: batch slots are recomputed in [`BatchMagazine::take`]. That is what lets
    /// 64 slots cost one word rather than 64 pointers.
    ///
    /// Refuses when already holding a different run or a different word. That refusal is the design: the cache
    /// tracks one contiguous run of frees, so a stray free forces a refill instead of fragmenting the word.
    pub fn put(&mut self, _p: *mut u8, r: &Run, slot: usize) -> bool {
        let same = self.run.is_some_and(|n| n.as_ptr() == core::ptr::from_ref(r).cast_mut());
        if self.bits != 0 && (!same || self.word != slot / 64) {
            return false;
        }
        self.run = Some(NonNull::from(r));
        self.word = slot / 64;
        self.bits |= 1u64 << (slot % 64);
        true
    }

    /// `take()` ([runs-put-7]).
    pub fn take(&mut self) -> CachedSlot {
        // Upstream calls `micron::countr_zero` unguarded after checking `empty()`. Asserted, because a zero
        // would put `slot` a whole word past the run's slots.
        assert_ne!(self.bits, 0, "take() on an empty batch magazine");
        // Likewise the run: `bits != 0` implies one was adopted, so a None here is a broken invariant.
        let run = self.run.expect("batch magazine with bits but no run");
        let slot = self.bits.trailing_zeros() as usize + 64 * self.word;
        self.bits &= self.bits - 1;
        // SAFETY: reads `address` and `stride` from the held run, exactly as `run->address + usize(slot) *
        // run->stride does at [runs-take-2]. Soundness is __fib_magazine's own invariant, established in phase 4:
        // a run enters a magazine only through arena's put/refill, and evict clears the entry before the run can
        // be reclaimed. It is also why this returns a raw pointer instead of a borrow tied to the run. Both
        // fields are only read, so `as_ref` is sufficient and does not claim unique access.
        let r = unsafe { run.as_ref() };
        CachedSlot { ptr: ((r.address as usize) + slot * r.stride as usize) as *mut u8, run, slot }
    }

    /// `refill(r, word, rest)` ([runs-take-3]).
    ///
    /// From empty, the magazine adopts the whole word: it charges `used` by the popcount and clears the run's
    /// bits, because ownership moves here. While it already holds bits, this is the same plain write-back the
    /// stack form does.
    pub fn refill(&mut self, r: &mut Run, word: usize, rest: u64) {
        if self.bits == 0 {
            self.run = Some(NonNull::from(&*r));
            self.bits = rest;
            self.word = word;
            r.used = r.used.wrapping_add(rest.count_ones() as u16);
            r.vacant_bits[word] = 0;
        } else {
            r.vacant_bits[word] = rest;
        }
    }

    /// `evict(inside)` ([runs-refill-2]).
    pub fn evict(&mut self, inside: impl Fn(NonNull<Run>) -> bool) {
        if self.bits == 0 {
            return;
        }
        // `expect` is unreachable while the invariant holds, and the check above is what makes `bits == 0` the
        // only way to have no run.
        let mut rp = self.run.expect("batch magazine with bits but no run");
        if inside(rp) {
            // SAFETY: as in `take`; the run outlives the pass. Written through `&mut` because three fields move.
            let r = unsafe { rp.as_mut() };
            r.vacant_bits[self.word] |= self.bits;
            r.used = r.used.wrapping_sub(self.bits.count_ones() as u16);
            // Upstream assigns `*this = {}`, i.e. all three members back to zero.
            *self = Self::new();
        }
    }
}

impl Default for BatchMagazine {
    fn default() -> Self {
        Self::new()
    }
}

/// Bytes of header before the first user slot, `__fib_head` ([runs-default-15]). Re-exported so `runs.rs` consumers
/// need not reach into `config` for it.
pub const HEAD: usize = FIB_HEAD;
/// Redzone bytes, `__fib_rz` ([runs-default-16]). Zero in this profile.
pub const RZ: usize = FIB_RZ;

/// Slot stride for a class, from `new_small` ([runs-default-17]).
///
/// `((cls*32 + head + rz + 31) / 32) * 32`, i.e. capacity plus header rounded up to a 32-byte multiple. The
/// outer multiply is the rounding; no further alignment step is applied because there is none upstream. Lives
/// here rather than in phase 4 because it is a property of this file's layout rules and the same rounding is
/// what the class table's `static_assert` is about.
pub const fn stride_for(cls: u8) -> usize {
    (class_bytes(cls) + FIB_HEAD + FIB_RZ).div_ceil(32) * 32
}

/// Reciprocal multiplier for division-free slot indexing, from [runs-stride-for-1].
///
/// `(65536 + stride/32 - 1) / (stride/32)`, the ceiling of 65536 over the 32-byte stride units. A stride of 0
/// would divide by zero, and upstream never reaches it: only `new_small` computes this, and that path always
/// has a class. Returns 0 for a zero stride so a whole-grant run keeps the coincidence `Run::index` relies on.
pub const fn reciprocal_for(stride: usize) -> u32 {
    let units = stride / 32;
    if units == 0 {
        return 0;
    }
    65536u32.div_ceil(units as u32)
}

/// The node-count invariant a window depends on, kept as a compile-time check rather than a test so a config
/// change that breaks it fails the build.
const _: () = assert!(NODE_COUNT == 2 * FIB_UNITS + 1);

#[cfg(test)]
#[path = "runs_test.rs"]
mod tests;
