//! The per-thread arena: port of `abc::__arena`, [arena-top-1].
//!
//! One arena per worker thread. It owns the window list, the per-rank and per-class run lists, the direct
//! (large) allocation lists, the cross-thread inbox, and the page-to-run hint table. It is the only structure
//! in the crate that can hand out window-backed memory, and the only one that decides when backing is
//! reclaimed.
//!
//! # Scope: sub-unit U1 only
//!
//! U1 ports [arena-top-2] (class head, nested types, member declarations, the two hint functions, the
//! `metadata<T>` helper) plus the derived constants and the layout assertions. It ports no operation from
//! [arena-top-3] onward: `drop_spare`/`account`/`sync_ranks`/`prepare_window` are U2, the run lists are U3
//! `allocate`/`~__arena` are U7.
//!
//! Nothing here maps or allocates. U1's whole purpose is to settle the layout and the two shape decisions
//! below while they are still cheap to change, and an allocating U1 would blur "the layout is wrong" into "the
//! mapping is wrong".
//!
//! ## Ordering, which U1 does not have to decide
//!
//! The open item "U3 ordering: `reclaim_subtree` calls `evict`/`release_run`, which are later" is not a U1
//! decision and is deliberately not made here. U1
//! ports declarations only, so it contains no body that could call anything; the first function with a body is
//! `hint_index` ([arena-top-4]), which upstream also defines before every one of its callers and which calls nothing.
//! When U3 lands, forward-declaration is not available in Rust in the C++ sense anyway - the equivalent is
//! method order within one `impl` block, which is free - so the real choice at that point is file order for
//! readability, not compilation. Recorded so it is not mistaken for a blocker this unit left behind.
//!
//! ## Citation rule for this lane
//!
//! Every `arena.hpp:N` below was re-read from the header at authoring time - not taken from the plan's tables,
//! not from a previous draft, and not from the coordinator's review notes. That rule earned its keep: the first
//! draft cited `__arena_meta`, a `run_list_type` array, `store_hint`, `forget_run`, and `fib_runs.hpp:335` (citation-check:ignore)
//! None of those exist; the last is past the file's end, which is 322 lines. This pass then caught four errors
//! of my own that had survived review, each of which
//! reads like a verified fact:
//!
//! - `remote_polls` is not a divisor. It is a countdown: `if ( --remote_polls ) return;` ([arena-top-5]), reset to 1
//!   on work ([arena-top-6]) or to `idle_poll_interval` on an empty poll ([arena-top-6]). Sites are [arena-top-6], [arena-top-6]
//!   [arena-top-7], [arena-top-7], and nothing divides by it. The arithmetic near [arena-top-7] is `limit = 1` and a
//!   `ready_at(idle_poll_interval)` call, with no field involved.
//! - `pending` is not read at [arena-top-8] loads `free_pages`. Its real sites are [arena-top-8], [arena-top-8]
//!   (`fetch_add` in `__remote_push`), [arena-top-9], [arena-top-9], [arena-top-9], [arena-top-9], [arena-top-9].
//! - `hot.available` is never tested as `!hot.available` returning false; the gate is `if ( hot.available )`
//!   at [arena-top-10], [arena-top-10], [arena-top-10], [arena-top-10], [arena-top-10], and the one negative test is combined with a pointer compare
//!   at [arena-top-11]. [arena-top-11] is a blank line.
//! - [arena-top-12] is the `last_temporal` loop inside `__adopt_worker`, not inside any `__release_worker_cache`.
//! - Three tier/class facts were off by one or wrong outright, all caught by reading rather than trusting the
//!   first pass: `tier_bytes[run.tier]` is [arena-top-13] (not [arena-top-13]), `new_small`'s `__fib_tier(r->capacity - 1)` is
//!   [arena-top-14] (not [arena-top-14]), and `__fib_direct` spans [arena-top-14] with `cache_bin` at [arena-top-14]
//!   `live` at [arena-top-15] - the earlier [arena-top-15] citation was one line past the field.
//!
//! Where a fact could not be checked from this tree, this file says so instead of asserting a number.
//!
//! ## Shape decision 1: `Arena` contains a `Gate`; it does not inherit one
//!
//! [arena-top-16] declares `__fib_gate __gate;` under `public:` ([arena-top-16]), and scoped access is built from it directly:
//! `__fib_gate::owner access{ __gate };` ([arena-top-17], [arena-top-17], [arena-top-17], [arena-top-17], [arena-top-17], [arena-top-17], [arena-top-17], [arena-top-17]
//! [arena-top-18], [arena-top-18], plus [arena-top-18], [arena-top-18]). `class __arena` ([arena-top-18]) has no base class. So containment is the
//! faithful port:
//!
//! ```text
//! pub struct Arena { state: ArenaState, gate: Gate }
//! ```
//!
//! with methods taking `(&mut ArenaState, &Owner<'_>)`. `Owner<'g>` ([arena-top-19]) borrows the gate, and that
//! shared borrow is disjoint from `&mut arena.state`, so an owner scope can span the field surgery the C++
//! does. The disjointness comes from Rust treating the two fields as separate places under a single `&mut
//! Arena`, not from any lifetime trick; `ArenaState` needs no lifetime parameter because every link in it is
//! already an `Option<NonNull<_>>`.
//!
//! ## Shape decision 2: four counters are atomics, by foreign-read evidence
//!
//! `free_pages`, `mapped_bytes`, `tier_bytes[5]` and `pending` are reached from outside the owner thread -
//! `total_usage` loads `mapped_bytes` ([arena-top-20]), `total_usage_of_class` loads `tier_bytes + i` ([arena-top-20])
//! `__available_buffer` loads `free_pages` ([arena-top-21]), and `pending` is `fetch_add`-ed by `__remote_push`
//! ([arena-top-22]) before being loaded on drain paths ([arena-top-22], [arena-top-22], [arena-top-22]). Each `free_pages`/`mapped_bytes`
//! `tier_bytes` write is paired with `account()`, which is a release store ([arena-top-23]). They are
//! `AtomicUsize` here, where the C++ has plain `usize` reached through `micron::atom::store`. `window_count`
//! and `retained_bytes` stay plain because every one of their sites is owner-gated; making them atomic to
//! "match the neighbours" would be a change with no evidence behind it. Every `account()` site is a
//! `Relaxed`-load/`Release`-store, which is what U2 implements.

// `remember_hint` is declared `unsafe` because it carries a precondition the type system cannot express -
// `p` must be a live allocation inside `r` - not because its body performs an unsafe operation: it writes
// through a `&mut` that a safe accessor hands out. So this module has no `unsafe` block at all, and the allow
// covers only the function's `unsafe` marker. It is a module-level allow with a reason, the convention at
// [arena-top-24], [arena-top-24] and [arena-top-24], so the other modules still fail the gate if unsafe creeps into them.
// Mechanism note: [arena-top-25] is `warn(unsafe_code)`, not `deny`; it is the gate's `-D warnings` that makes it
// fatal. A bare `cargo build` therefore passes on an unannotated unsafe site, which is worth knowing before
// someone concludes the lint is enforced by the crate itself.
#![allow(
    unsafe_code,
    reason = "`unsafe fn` markers record caller obligations; no unsafe operation is performed"
)]
// U1 is the layout pass, so nearly everything here is declared before it has a caller. That does *not* need a
// module-wide `dead_code` allow, and deliberately does not have one: measured in a scratch harness with the
// module-level allow removed, `cargo clippy --lib` (no `cfg(test)`, so the tests do not count as users) reports
// exactly **one** `is never used` warning, for `metadata` below. Every other item is `pub`, so
// public-reachability already suppresses the lint and a later crate can still trip on genuinely dead code.
// `metadata` is the single non-`pub` item, and it is non-`pub` on purpose (see its doc: a public function that
// always reports failure lies about capability), so it gets a targeted allow at its own definition instead of
// a blanket over the module.

use core::mem::{align_of, offset_of, size_of};
use core::ptr::NonNull;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::config::{
    CLASS_HUGE, CLASS_LARGE, CLASS_MEDIUM, CLASS_PRECISE, CLASS_SMALL, FIB_CLASSES, FIB_UNIT,
    FIB_UNITS, HINT_COUNT, HOT_ENABLED, INITIAL_WINDOWS, PAGE_SIZE, PERSISTENT_MODE, PROVISIONED,
    RETAIN_BUDGET, SHEET_ALIGN, SUBTREE_RECLAIM, WINDOW_LIMIT,
};
use crate::gate::Gate;
use crate::mpsc::{MpscFreeQueue, Payload};
use crate::region::Region;
use crate::runs::{Deferred, Direct, Magazine, Run, Window};
use crate::sync::SpinLock;
use crate::topology::{LAYOUTS, MAX_RANK, RANK_COUNT};
use crate::tree::Inventory;

/// `micron::madv_populate_write`, the advice `prepare_window` asks for at [arena-top-26].
///
/// `arena.hpp` never uses the libc name, it goes through micron, so the authority for the number is
/// [arena-top-27] (`madv_populate_write = 23`). Read independently from the kernel header on this
/// board, [arena-top-28] defines `MADV_POPULATE_WRITE` as 23 as well, so the two agree and nothing here has
/// to depend on the micron checkout staying on disk for the constant to be correct.
pub(crate) const MADV_POPULATE_WRITE: i32 = 23;

/// `micron::error::out_of_memory`, the one madvise failure [arena-top-29] treats as fatal rather than unsupported.
///
/// [arena-top-30] gives it as 12, which is `ENOMEM` at [arena-top-30] on this board. Kept as a
/// positive number and negated at the comparison, because the raw syscall reports failures as `-errno`.
pub(crate) const ENOMEM: i32 = 12;

// - [arena-top-31], 31, 45: consts

/// `__remote_tombstone_size` ([arena-top-32]): `~usize{}`, the "size unknown" marker a cross-thread free stores.
pub const REMOTE_TOMBSTONE_SIZE: usize = usize::MAX;

/// `parked_limit` ([arena-top-33]): `unsigned` cap on runs held in a rank's parked list.
pub const PARKED_LIMIT: usize = 256;

/// `idle_poll_interval` ([arena-top-34]): `unsigned`, the inbox polling period.
pub const IDLE_POLL_INTERVAL: usize = 8;

/// `direct_cache`'s length ([arena-top-35]): `sizeof(usize) * 8` bins, i.e. one per power-of-two byte size.
///
/// 64 entries on riscv64, not 8: the `* 8` is "8 bins per byte of pointer width", so a target with 4-byte
/// pointers would get 32. Written as `usize::BITS` because that is the same value with the unit explicit (and
/// what clippy insists on); the C++ spelling `sizeof(usize) * 8` is the identical quantity in bytes-times-8.
/// Naming the constant and then asserting the *field* against it (see the guards at the foot of this file) is
/// what actually checks the port: that the declaration and the initialiser agree.
pub const DIRECT_CACHE_BINS: usize = usize::BITS as usize;

/// `next_layout`'s initial value ([arena-top-36]): `__fib_provisioned ? 3u : 0u`.
///
/// Indexes `__fib_layouts` ([arena-top-37]): four entries, 65536, 262144, 1048576, `__fib_window_bytes`.
/// Provisioned arenas start at 3 (the whole sheet) because the first window is expected to be full-size;
/// non-provisioned arenas start at 0 and climb. `prepare_window` searches up for the first layout whose
/// `max_rank` fits ([arena-top-38]) and advances one step per success ([arena-top-38]: `if ( next_layout < 3 ) ++next_layout;`).
///
/// **At this profile the value is 0, not 3.** `PROVISIONED` is false: `BYTES_PER_WORKER` is 0
/// ([arena-top-39]) and `CLASS_DEMAND` is all-zero ([arena-top-39]), and the upstream lambda this mirrors
/// ([arena-top-40]) returns true only if one of those is non-zero. So this build starts at the
/// *bottom* of the ladder and climbs 64 KiB, 256 KiB, 1 MiB, whole-sheet. Reversing it would make the first
/// window 32 times the size upstream gives it, which is why the value is asserted at the foot of this file
/// rather than left to the constant's definition.
///
/// `usize` because it indexes an array here where the C++ uses `unsigned`.
pub const NEXT_LAYOUT_INITIAL: usize = if PROVISIONED { 3 } else { 0 };

/// `window_limit` ([arena-top-41]): `initial_windows + 8 + (hot_enabled ? retain_budget / (fib_units * fib_unit) : 0)`.
///
/// At this profile `INITIAL_WINDOWS` is 1 ([arena-top-42], from `BYTES_PER_WORKER` = 0 at [arena-top-42])
/// `RETAIN_BUDGET` is 0 ([arena-top-43], aliasing `RETAIN_BYTES` = 0 at [arena-top-43], the non-amd64 arm), so
/// the limit is `1 + 8 = 9`. The eight are
/// headroom for the spare, the next window, and the growth ladder, and they are *not* conditioned on
/// `hot_enabled` - only the retention term is. The divisor is the *usable* span `FIB_UNITS * FIB_UNIT`
/// (2093056), not `SHEET_ALIGN` (2097152), because `__fib_units` excludes the guard page
/// ([arena-top-44]); see [arena-top-44] for why a wrong denominator would have passed anyway here.
///
/// The same expression as a value, for the tests and for prepare_window's comparison at [arena-top-45] (window_count
/// >= initial_windows + 8`), which is the form actually written in the body rather than in terms of
/// [`WINDOW_LIMIT`].
pub const TRIM_THRESHOLD: usize =
    INITIAL_WINDOWS + 8 + if HOT_ENABLED { RETAIN_BUDGET / (FIB_UNITS * FIB_UNIT) } else { 0 };

// - [arena-top-46]: hints[]

/// One hint-table entry, `run_hint` ([arena-top-47]):
///
/// ```cpp
/// struct run_hint {
///   uintptr_t tag{};      // zero marks an empty hint
///   __fib_run *run{};
/// };
/// ```
///
/// # What `tag` actually is
///
/// The only writer in the header is `remember_hint` ([arena-top-48]):
///
/// ```cpp
/// const auto page = reinterpret_cast<uintptr_t>(p) / __fib_unit;
/// hints[hint_index(page)] = { page + 1, r };
/// ```
///
/// so the tag is the **page index of the allocation request, plus one** - not a pointer, not an identity stamp,
/// and not derived from the run. The `+ 1` is what frees 0 to mean "empty" ([arena-top-49]'s comment). The reader at
/// [arena-top-50] confirms it exactly: `if ( hint.tag == page + 1 )`, i.e. it recomputes the page from the pointer it
/// is holding and compares. That is why a stale hint is merely useless rather than dangerous: after an address
/// is reused, the tag only matches if the reused address lands on the same page index, and `__hint_pop`
/// ([arena-top-51]) then still validates the run properly (`r.temporal` at [arena-top-51], `r.address == p`
/// `r.used` at [arena-top-52], `r.index(p)` / `r.has(slot)` at [arena-top-52]).
///
/// `#[derive(Clone, Copy)]`: the C++ assigns whole entries (`hint = {}` at [arena-top-53]), and the table is only
/// reached inside an owner scope ([arena-top-54], [arena-top-54], [arena-top-54]), so `&mut` is the concurrency proof and no atomic is
/// needed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct RunHint {
    /// [arena-top-55]. `page + 1` for a live hint; 0 means empty.
    pub tag: usize,
    /// [arena-top-56]. `None` is the C++ null. `__hint_pop` dereferences it at [arena-top-56] only after `tag` matched.
    pub run: Option<NonNull<Run>>,
}

impl RunHint {
    /// Both members `{}` ([arena-top-57]): the empty entry.
    pub const EMPTY: RunHint = RunHint { tag: 0, run: None };
}

/// The table: `alignas(64) run_hint hints[hint_count]{}` ([arena-top-58]), where `hint_count` ([arena-top-58]) is
/// `__fib_hint_count` = [`HINT_COUNT`].
///
/// # Why the alignment is on the wrapper and not on the element
///
/// `alignas` on an array declarator raises the alignment of the *array* and leaves `sizeof(run_hint)` alone, so
/// the stride is 16 and the table is 256 * 16 = 4096 bytes. Writing `#[repr(C, align(64))] RunHint` instead
/// would pad every element to 64 bytes and turn the table into 16384 bytes - a 4x layout error that also
/// breaks the "index by page, hit one cache line" premise. The two assertions at the foot of this file pin
/// both halves of that distinction.
///
/// # Only three sites touch it
///
/// Verified with `grep -n "hints\[" arena.hpp`: [arena-top-59] (write, `remember_hint`), [arena-top-59] (read + conditional
/// clear, `release_run`), [arena-top-60] (read, `__hint_pop`). There is no `store_hint` and no `forget_run` in this
/// header.
#[repr(C, align(64))]
#[derive(Debug)]
pub struct HintTable {
    /// Indexed only through [`hint_index`], never by pointer arithmetic.
    hints: [RunHint; HINT_COUNT],
}

impl HintTable {
    /// `hints[hint_count]{}` ([arena-top-61]): every slot empty.
    pub const fn new() -> Self {
        HintTable { hints: [RunHint::EMPTY; HINT_COUNT] }
    }

    /// Borrow one slot. [arena-new-1] (`auto &hint = hints[...]`) and [arena-new-1] (`const auto &hint = ...`) both bind a
    /// reference rather than copying, which is what lets `release_run` write `hint = {}` at [arena-new-2] in place.
    ///
    /// Panics on `index >= HINT_COUNT`. Safe by design: every legitimate index comes from [`hint_index`], which
    /// masks, so a bounds check is the honest cost of not carrying an `UncheckedIndex` wrapper whose only
    /// purpose would be to skip it.
    pub fn slot(&mut self, index: usize) -> &mut RunHint {
        &mut self.hints[index]
    }

    /// Copy out one slot. `__hint_pop` reads `tag` then `run` with no write, so a read-only path needs no
    /// `&mut`.
    pub fn peek(&self, index: usize) -> RunHint {
        self.hints[index]
    }

    /// Empty every slot, `for ( auto &hint : hints ) hint = {};` ([arena-peek-1]).
    ///
    /// Upstream reaches for this only under `if constexpr ( hot_enabled && Whole )`, i.e. when a whole
    /// window is being evicted, and it is a whole-table purge rather than a per-window one: hints that
    /// name runs in *other* windows are dropped too. That is not a bug to preserve accidentally - it is
    /// the cheap conservative choice, because a stale hint that survives a window eviction is a pointer
    /// into unmapped memory and the table cannot say which window each hint belonged to. Losing a hint
    /// costs one re-lookup; keeping a wrong one costs a fault.
    ///
    /// The array is private to this type, so the bulk clear has to live here rather than at the caller.
    pub fn clear_all(&mut self) {
        for h in self.hints.iter_mut() {
            *h = RunHint::EMPTY;
        }
    }
}

impl Default for HintTable {
    fn default() -> Self {
        Self::new()
    }
}

/// `hint_index` ([arena-default-1]): which slot a page hashes to.
///
/// ```cpp
/// // [c1] - mix in the window address since provisioned runs often start at the same offset
/// const auto window = page / (__sheet_align / __fib_unit);   // [c2]
/// return (page ^ (window * 0x9e3779b9u)) & (hint_count - 1); // [c3]
/// ```
///
/// Three details, each of which a plausible "simplification" breaks:
///
/// - The argument is a **page index** (`p / __fib_unit`, see [arena-default-2]), not a byte address. Feeding an address
///   would shift everything by twelve bits.
/// - Width of the multiply. An earlier draft of this comment claimed `0x9e3779b9u` forces a 32-bit product.
///   That is wrong: `uintptr_t * unsigned` follows the usual arithmetic conversions and the product is 64 bits
///   (`sizeof(uintptr_t{} * 0x9e3779b9u) == 8`, pinned in `probes-sam/chunk-layout-sam.cpp`). The narrow
///   `(window as u32).wrapping_mul(..) as usize` form below therefore computes only the low 32 bits and
///   discards the rest. That is still exact *for this function*, because the low bits of a product depend on
///   only the low bits of the operands, and the value is consumed solely through `& (HINT_COUNT - 1)`, the low
///   8 bits. Checked empirically: both forms agree on 2,002,000 pages taken upward from 0 and downward from
///   near `usize::MAX`, and the low 8/16/20/32 bits of the product agree over four million window values.
///   The bound is the part worth remembering: the equivalence holds while the mask stays at or below 32 bits,
///   so growing `HINT_COUNT` past that is the change that must revisit this line.
/// - The mix exists because provisioned windows are sheet-aligned, so their pages repeat the same low bits and
///   would otherwise land in one slot. [arena-default-3] says exactly that ("provisioned runs often start at the same
///   offset"), and `arena_test.rs` pins both halves - the 185-per-window stride and the counterfactual that
///   without the xor every sheet-aligned window collapses onto slot 0.
/// - `& (HINT_COUNT - 1)` needs a power of two. Written as a mask rather than `% HINT_COUNT` so the dependency
///   stays visible; `config.rs` asserts `HINT_COUNT` is one.
///
/// Returns `u32` because that is what [arena-default-4] declares (`static unsigned`). The *parameter* is `uintptr_t page`
/// ([arena-default-5]) and the argument at [arena-default-5] is already divided, so the caller supplies a page index, not an address.
pub const fn hint_index(page: usize) -> u32 {
    let window = page / (SHEET_ALIGN / FIB_UNIT);
    let mixed = page ^ ((window as u32).wrapping_mul(0x9e37_79b9) as usize);
    (mixed & (HINT_COUNT - 1)) as u32
}

/// `remember_hint` ([arena-hint-index-1]): record that allocation `p` came from run `r`.
///
/// A free function taking the table rather than a method on `Arena`, because the only call site in the header
/// is inside a body that already holds the state; making it a method would need the whole `&mut state` +
/// `&Owner` plumbing before U2 has any. `&mut HintTable` is the narrowest thing that can do the job.
///
/// # Safety
///
/// `p` must be a live, dereferenceable pointer into `r`. The C++ divides it straight into a page index with no
/// check ([arena-hint-index-2]); a null `p` would compute page 0 and write a hint claiming a real allocation at address 0
/// which `__hint_pop` would then dereference at [arena-hint-index-3] after a tag match. `r` must stay live at least as long
/// as the table entry, which is the invariant `release_run` maintains at [arena-hint-index-4].
///
/// The body itself performs no unsafe operation - `HintTable::slot` is a safe accessor over a `&mut` - so this
/// marker exists purely to carry the precondition above. That is why it is kept rather than traded for a
/// runtime check: `p`'s liveness is unprovable here, and a debug assert would not catch the aliasing case.
pub unsafe fn remember_hint(hints: &mut HintTable, p: *const u8, r: NonNull<Run>) {
    let page = (p as usize) / FIB_UNIT;
    // arena.rs's own body: `p` is only divided, never read, which is what lets the tests pass computed
    // addresses. That property is the reason the function can be tested without a real run backing `p`.
    *hints.slot(hint_index(page) as usize) = RunHint { tag: page + 1, run: Some(r) };
}

// - [arena-remember-hint-1], 37: chunk/last_temporal

/// `chunk` ([arena-remember-hint-2]): `micron::__chunk<byte>`, the pointer/length pair `allocate` returns ([arena-remember-hint-2]).
///
/// # What is proven from this header, and what is not
///
/// Proven, because the arena touches both members by name:
///
/// - a member named `ptr`, first in the pair: [arena-remember-hint-3] (`__fib_lookup(last.ptr)`), [arena-remember-hint-3], [arena-remember-hint-3], [arena-remember-hint-3]
///   [arena-remember-hint-4], [arena-remember-hint-4], [arena-remember-hint-4], [arena-remember-hint-4], [arena-remember-hint-4], [arena-remember-hint-4], [arena-remember-hint-4], [arena-remember-hint-4], [arena-remember-hint-4].
/// - a member named `len`, second: [arena-remember-hint-5], [arena-remember-hint-5], [arena-remember-hint-5], [arena-remember-hint-5], [arena-remember-hint-5], [arena-remember-hint-5], [arena-remember-hint-5].
/// - the order, from the return expressions rather than the field names. `take_slot` returns
///   `{ p, r->lengths.get(slot, r->capacity) }` ([arena-remember-hint-6]) and `whole` returns `{ r->address, r->capacity }`
///   ([arena-remember-hint-7]) / `{ d->base, d->capacity }` ([arena-remember-hint-7]); the large path reads it back as `if ( !c.ptr )` ([arena-remember-hint-7])
///   then `c.len` ([arena-remember-hint-8]). A brace-init binds positionally, so `ptr` is the first member and `len` the second.
/// - value-initialisability to an empty chunk: `chunk{}` at [arena-remember-hint-9], `last_temporal[...] = {}` at
///   [arena-remember-hint-10]/[arena-remember-hint-10], bare `return {}` at [arena-remember-hint-10], [arena-remember-hint-10], [arena-remember-hint-10], [arena-remember-hint-10], [arena-remember-hint-10], [arena-remember-hint-10], [arena-remember-hint-10].
///
/// The definition is in micron, [arena-remember-hint-11], which is *not* vendored in this tree: it
/// is read from a scratch checkout (`~/.jcode/scratch/fib-src-sam/micron-sam`, commit `e9d603da`, whose
/// [arena-remember-hint-12] sets MICRON_ABI == 9 and so satisfies fibmalloc's static_assert(MICRON_ABI == 9) at
/// [arena-remember-hint-13]). [arena-remember-hint-13] records the same signature
/// independently, and §5 of that document carries the matching measured row. Citing a non-vendored file is the
/// one place this module steps outside `arena.hpp`, and it is flagged rather than hidden because a permanent
/// "provisional" caveat would be less true than a source-backed number.
///
/// ```cpp
/// template<typename T = byte> struct alignas(16) __chunk {      // total memory allocated
///   T *ptr;
///   usize len;
///   ...
/// };
/// ```
///
/// Two members, both the natural width, and `alignas(16)` is explicit on the struct, so the representation is
/// `#[repr(C, align(16))]` rather than a bare `#[repr(C)]`. What that changes, and what it does not, was
/// measured rather than assumed: the two forms give the *same* 16-byte element, the *same* 2288-byte
/// `last_temporal`, and the same field offsets, because two 8-byte members pack identically at alignment 8
/// and 16. Alignment only becomes load-bearing when a chunk is embedded after a smaller field: a probe here
/// (`{char tag; chunk c;}`) gives 24 bytes / offset 8 without `alignas`, 32 bytes / offset 16 with it, and
/// rustc reproduces both figures exactly. So this is declared for the C++ type's own property and for any
/// future container, not because U1's arrays depend on it - and the assertion that would catch a regression is
/// `align_of::<Chunk>() == 16`, not the size assertion next to it.
///
/// # The one caveat: 16/16 is an LP64 measurement
///
/// Measured, not inferred: `static_assert`s for `sizeof == 16`, `alignof == 16`,
/// `__builtin_offsetof(ptr) == 0`, `__builtin_offsetof(len) == 8` and `sizeof(C[143]) == 2288` all pass under
/// clang 22.1.8 `-std=c++23 -fsyntax-only` for both `--target=x86_64-linux-gnu` and
/// `--target=aarch64-linux-gnu`, re-run this session rather than taken from the dependency doc. The repro is
/// committed at `probes-sam/chunk-layout-sam.cpp` (inert, built by no target; the command line is in its
/// header). The same asserts cannot be compiled for `riscv64-unknown-linux-gnu`: micron's
/// [arena-remember-hint-14] `#error`s out with "Unsupported architecture", because its arch ladder at
/// [arena-remember-hint-15] has no RISC-V arm - verified, that target fails the probe with exactly that error. So 16/16 is
/// proven for the two LP64 targets micron does support and assumed to carry over, which is safe on the merits -
/// both members are pointer-width and RISC-V is LP64 - but it is an assumption, and it is written here so a
/// later reader can see that the figure is not board-measured. Upstream fibmalloc itself can never be measured
/// on this board for the same reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C, align(16))]
pub struct Chunk {
    /// [arena-remember-hint-16]-derived, and the first member at [arena-remember-hint-16]. Null means empty, which is what `if ( !c.ptr )`
    /// ([arena-remember-hint-17]) and `if ( last.ptr )` ([arena-remember-hint-17], [arena-remember-hint-17], [arena-remember-hint-17]) test.
    pub ptr: *mut u8,
    /// Second member ([arena-remember-hint-18]); the grant length in bytes, read back at [arena-remember-hint-18].
    pub len: usize,
}

impl Chunk {
    /// `chunk{}` and `last_temporal[...] = {}` ([arena-remember-hint-19], [arena-remember-hint-19], [arena-remember-hint-19]): the empty chunk, both members zero.
    pub const EMPTY: Chunk = Chunk { ptr: core::ptr::null_mut(), len: 0 };
}

/// The count of `last_temporal[]` entries ([arena-remember-hint-20]): `__fib_classes + __fib_rank_count + 1`.
///
/// The `+ 1` is not slack. `temporal_key` ([arena-remember-hint-21]) returns `__fib_classes + __fib_rank_count` for its
/// top arm (the request exceeds `__fib_direct_limit - __fib_diagnostic`, so the rank does not apply), and
/// [arena-remember-hint-22] indexes exactly that slot: `last_temporal[__fib_classes + __fib_rank_count]`. 143 entries, indexable
/// 0..=142, with 142 reachable only through that one site. The rank arm tops below its 141 ceiling, because
/// the unit index is capped at 64 where `RANKS[64]` = 9: the largest reachable key is 138, and no rank hits 142.
///
/// `pub`, like every other derived count in this module, because [`ArenaState::last_temporal`] is a public field
/// whose length it names: a caller that can hold the array should be able to name its width.
pub const LAST_TEMPORAL_LEN: usize = FIB_CLASSES + RANK_COUNT + 1;

// - [arena-remember-hint-23]

/// `last_slot` ([arena-remember-hint-24]), held in the member `hot` ([arena-remember-hint-24]).
///
/// ```cpp
/// struct last_slot {
///   byte *ptr{};
///   __fib_run *run{};
///   unsigned slot{};
///   bool available{};
/// } hot{};
/// ```
///
/// The one-slot fast path: the last slot handed out, so a repeat allocation can return it without touching a
/// magazine or a list. [arena-remember-hint-25] (`return { hot.ptr, r.capacity };`) is its read side, [arena-remember-hint-25]
/// (`hot = { p, r, slot, false };`) its write side.
///
/// # Why "empty" is a bool and not a null pointer
///
/// The C++ gates the struct on `available` rather than testing `ptr`: `if ( hot.available )` at [arena-remember-hint-26], [arena-remember-hint-26]
/// [arena-remember-hint-27], [arena-remember-hint-27], [arena-remember-hint-27]. A null `ptr` would be an incomplete encoding, because `slot` and `run` have to be
/// ignored along with it. Note the subtlety at [arena-remember-hint-28] (`if ( p == hot.ptr && !hot.available )`): a pointer can
/// be present while `available` is false, so the flag is genuinely independent state and not a derived
/// "is `ptr` set" bit. `hot = {}` ([arena-remember-hint-29]) resets all four at once.
///
/// The port keeps that exactly: `ptr` stays a plain nullable pointer (the C++ is a bare `byte *`, and
/// `Default` gives null) and `run` becomes `Option<NonNull>` since the C++ `__fib_run *` is likewise nullable
/// and only read when `available` holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct HotSlot {
    /// [arena-remember-hint-30]. Null when nothing is held.
    pub ptr: *mut u8,
    /// [arena-remember-hint-31].
    pub run: Option<NonNull<Run>>,
    /// [arena-remember-hint-32]. `unsigned`, so `u32` rather than `usize` - [arena-remember-hint-32] passes a `unsigned slot` straight in
    /// widening it here would need a cast at every store.
    pub slot: u32,
    /// [arena-remember-hint-33]. Independent of `ptr`, per the note above.
    pub available: bool,
}

// - [arena-remember-hint-34]: T{}

/// The bound `metadata` needs: "constructible to the C++ `T{}` state".
///
/// Named without a link on purpose. `metadata` is `pub(crate)` (see its own doc for why it is not `pub`
/// while it still returns `None`), and rustdoc rejects an intra-doc link from a public item to a private
/// one. That is the right call: a rendered page must not advertise a function that no outside caller can
/// actually use.
///
/// Not a `Default` bound, and the reason is narrower than it looks. `T{}` for these two types means *every
/// member takes its brace-or-equal initialiser*, and for the ported types `Window::new()` ([arena-remember-hint-35])
/// its components that state happens to be **all bits zero** - `FIB_NIL` is 0 ([arena-remember-hint-36]), so
/// `FibTree::new()`'s `heads: [FIB_NIL; 16]` ([arena-remember-hint-37]) is zero, `state::INACTIVE` is 0 ([arena-remember-hint-37])
/// every `Run::new()` member ([arena-remember-hint-38]) is zero or null. So this is not a "value-init differs from
/// zeroing" guard; a `mem::zeroed()` would in fact produce the right bytes today.
///
/// The bound exists because the equivalence is a coincidence of this profile and could break silently: flip
/// `FIB_NIL`, give `Region` a non-zero default, or add a member with a `{ true }` initialiser upstream, and a
/// `mem::zeroed()` path keeps compiling while quietly producing a wrong object. Naming the operation per type
/// keeps that visible, and matches what [arena-remember-hint-39] says about the tree's own `{}` ("a zeroed tree").
///
/// Exactly two impls serve production code, one per instantiation of `metadata<T>` in the header ([arena-remember-hint-40]
/// [arena-remember-hint-41]). A third exists in `arena_test` purely so the value-init write is observable: `Window::new()`
/// measured as all-zeroes, which a fresh anonymous mapping is indistinguishable from.
pub trait ValueInitialised: Sized {
    /// The `T{}` state.
    fn value_initialised() -> Self;
}

impl ValueInitialised for Window {
    /// `Window::new()` ([arena-value-initialised-1]) is already the field-for-field `__fib_window{}`
    /// ([arena-value-initialised-2]), including `region: Region::new()` for the base class
    /// `tree: FibTree::new()`. Nothing to add.
    fn value_initialised() -> Self {
        Window::new()
    }
}

// `Direct` is the second instantiation ([arena-value-initialised-3]). An earlier version of this note declined to give it an impl
// because [arena-value-initialised-4] has no constructor and no `Default`, but that reason does not hold: the field
// set is complete (`region`, `next`, `prev`, `capacity`, `cache_bin`, `live`, `temporal`, `deferred` -
// [arena-value-initialised-5] member for member), and [arena-value-initialised-5] already chose `AtomicBool` for
// `live` so the cross-thread acquire loads compile. Only the `{}` state of each member was left, and that is
// readable off the header rather than guessable. `__fib_direct` declares `bool live{}, temporal{}`
// ([arena-value-initialised-6]), so value-initialisation makes `live` false, and `dedicated` then publishes the
// descriptor at [arena-value-initialised-7] (`d->live = true;`) once `capacity` and `cache_bin` are filled. A `{}` direct is
// therefore not-live-by-construction and its caller owns the transition: an impl stores false, and
// `dedicated` performs the [arena-value-initialised-8] write with the Relaxed ordering [arena-value-initialised-8] records for that
// site. `runs.rs` still needs no `Direct::new`, because the type has no reason to encode a step that belongs
// to arena - which is why any such impl belongs here rather than there.
//
// Still open, and not settled by an impl: `cache_bin` is `usize` ([arena-value-initialised-9]) where the C++ is unsigned
// ([arena-value-initialised-10], 4 bytes), a width divergence inside a struct the arena obtains from
// `metadata<__fib_direct>()` ([arena-value-initialised-11]) and unmaps by `sizeof(*d)` ([arena-value-initialised-11]), so it feeds a `munmap` length.
// Every Rust site uses the Rust size, which keeps it self-consistent: a fidelity gap, not a defect.

impl ValueInitialised for Direct {
    /// The `__fib_direct{}` state ([arena-value-initialised-12]): base-class region cleared by
    /// [`Region::new`], both links null, `capacity` 0, `cache_bin` 0, `live` and `temporal` false (the `{}`
    /// initialisers the note above quotes from [arena-value-initialised-13]), and `deferred` zeroed by
    /// [`Deferred::new`], which is what `__fib_deferred deferred{}` denotes: that struct declares no
    /// initialisers of its own, so `{}` means every member zeroed.
    ///
    /// `live` starts false deliberately. Value-initialisation and publication are two different moments in
    /// the header - `{}` at [arena-value-initialised-14] or [arena-value-initialised-14], then `d->live = true` at [arena-value-initialised-14] - and collapsing them here
    /// would make a recycled descriptor look live before its region exists, which is exactly the state
    /// `__containing_block` reads from another thread.
    fn value_initialised() -> Self {
        Direct {
            region: Region::new(),
            next: None,
            prev: None,
            capacity: 0,
            cache_bin: 0,
            live: core::sync::atomic::AtomicBool::new(false),
            temporal: false,
            deferred: Deferred::new(),
        }
    }
}

/// `metadata<T>` ([arena-value-initialised-15]): allocate and value-initialise one `T`, outside the window machinery.
///
/// ```cpp
/// template<class T>
/// static T *
/// metadata() noexcept
/// {
///   auto *p = __fib_map(sizeof(T), micron::prot_read | micron::prot_write);
///   return p ? new (p) T{} : nullptr;
/// }
/// ```
///
/// # This is one function, not a class
///
/// There is no `__fib_metadata` template, no slot list, no `usable_windows()`, no `granularity()` in
/// `arena.hpp` - a prior draft of this file invented all four, along with a 104-byte `__fib_window`.
/// `__fib_window` is [arena-value-initialised-16] and contains `__fib_run runs[__fib_units]{}` ([arena-value-initialised-16]), i.e. 511
/// runs by value, so it is roughly 2 MiB. The two instantiations are `metadata<__fib_window>()` at [arena-value-initialised-17]
/// `metadata<__fib_direct>()` at [arena-value-initialised-18].
///
/// # `__fib_map`, not `va::carve`
///
/// `__fib_map` ([arena-value-initialised-19]) is a bare anonymous `mmap`; `__fib_unmap` ([arena-value-initialised-19]) is its
/// munmap. The plan is wrong on this line - [arena-value-initialised-20] and [arena-value-initialised-20] both say
/// "over `va::carve`" - and carving would be wrong in the direction that matters: a `Window` is itself about
/// 2 MiB, so carving one takes a whole reservation granule *plus* the commit pass, and puts the metadata inside
/// the region `va::release` treats as reclaimable window capacity. Upstream keeps these objects deliberately
/// outside the window allocator, and frees them with `__fib_unmap(standby, sizeof(*standby))`
/// ([arena-value-initialised-21]), never with `va::release`. Flagged to the coordinator for a plan correction.
///
/// # Current status: implemented
///
/// `pub(crate)`, not `pub`, and that boundary is deliberate rather than leftover. The return is a raw mapping
/// the caller must hand back to `region::unmap` with the same size; nothing in the signature proves the
/// caller owns it, so an outside crate could free a mapping it did not allocate. Within this crate every
/// caller is one of the two sites in the header.
///
/// Two things stood between U1 and this body; both are now settled, and the second was settled by proving my
/// own stated reason for it wrong:
///
/// 1. `__fib_map`/`__fib_unmap` existed as **private** `region::map` and `region::unmap`. RESOLVED in
///    `4ee4345`: both are `pub(crate)` now, at [arena-value-initialised-22] and [arena-value-initialised-22]. Those are the *post-edit*
///    coordinates, since adding lines shifted every citation below the first of them. Upstream calls the two
///    directly: [arena-value-initialised-23] maps a standby with `__fib_map`, and unmaps follow at [arena-value-initialised-23], [arena-value-initialised-23], [arena-value-initialised-23].
/// 2. [arena-value-initialised-24]'s `Owner` alias is `NonNull<c_void>`, and its old doc promised phase 4 repoints it. That
///    repoint was NOT needed, and the reason is not a module cycle - Rust modules are not compilation units, so
///    `region.rs` naming `crate::arena::Arena` compiles. Measured, not recalled: that import pair builds in a
///    scratch crate, and applying it here left the lib building with one test needing a `NonNull` type fix. The
///    repoint is unwanted because `__fib_region::owner` is `__arena *` ([arena-value-initialised-25]) and all nine
///    upstream reads are identity comparisons against `this` ([arena-value-initialised-26], [arena-value-initialised-26], [arena-value-initialised-26], [arena-value-initialised-26]
///    [arena-value-initialised-27], [arena-value-initialised-27], [arena-value-initialised-27], [arena-value-initialised-27], [arena-value-initialised-27]); the rest are `__fib_gate::owner` RAII declarations.
///
/// # Alignment guarantee, and why it is asserted rather than assumed
///
/// `region::map` is anonymous `mmap` with no address hint, so the kernel returns page-aligned memory and
/// nothing more. `T{}` is written through a `*mut T`, which is only sound if the mapping satisfies
/// `align_of::<T>()`. Every type the header instantiates this on - `__fib_window` ([arena-value-initialised-28]) and `__fib_direct`
/// ([arena-value-initialised-29]) - has alignment 8 or less and no `alignas`, so the guarantee holds, but it holds by inspection of
/// two call sites and can silently break when a third appears. Hence a compile-time assertion. It is a
/// `const { ... }` block rather than a module-level `const _: ()` because the assertion is about the
/// generic parameter: verified by experiment that this form fires per instantiation, since a deliberately
/// over-aligned type produces `error[E0080]: evaluation panicked` at codegen. That distinction matters -
/// `cargo check` alone does not monomorphise a never-called generic, so a weaker form would sit unnoticed
/// until a release build. The bound is the smallest true one for what `region::map` guarantees: one system
/// page, and `PAGE_SIZE` is 4096 here ([arena-value-initialised-30]). It is a bound on the *type's* alignment, not on the
/// 2 MiB `SHEET_ALIGN` that windows are carved along - that is a property of the VA reservation, and metadata
/// mappings deliberately sit outside it.
///
/// The protection argument, measured on both sides. The header asks for `micron::prot_read | micron::prot_write`
/// at [arena-value-initialised-31]. micron defines those as `0x1` and `0x2` ([arena-value-initialised-31] of the micron
/// checkout cited in the module docs above, commit `e9d603da`), which is the same value the kernel gives
/// `PROT_READ`/`PROT_WRITE` - confirmed independently by compiling and running a program that prints them
/// (`PROT_READ=1 PROT_WRITE=2 OR=3`). `region::map` passes its `prot` argument through to `mmap` unchanged
/// ([arena-value-initialised-32]), so `libc::PROT_READ | libc::PROT_WRITE` is the same bit pattern reaching the
/// syscall. Note this is a value match, not a shared definition: libc and micron each declare their own
/// constant, and both agree with the uapi.
///
/// # Safety contract
///
/// The returned pointer, when non-null, addresses a live mapping of exactly `size_of::<T>()` bytes, RW,
/// *outside* the VA reservation, owned exclusively by the caller, and releasable only via `region::unmap`
/// with that same size. It must never be passed to `va::release`.
///
/// Called from `prepare_window`, in the branch that allocates a fresh window object (upstream's
/// `w = metadata<__fib_window>()` is [arena-value-initialised-33]), which landed in this lane, so this needs no `dead_code` allowance.
/// Verified rather than assumed: with the attribute removed, `cargo clippy -p fibmalloc-core --lib` reports no
/// `never used` diagnostic for it. An earlier draft of this paragraph claimed the function was still `dead_code`
/// pending `prepare_window` and carried a `cfg_attr(not(test), allow(dead_code, ...))` to match; that stopped being
/// true the moment `prepare_window` landed, and a suppression whose stated reason is false is worse than none,
/// because it advertises a freedom to delete the item that the compiler would now flag. The same correction applies
/// to [`ArenaState::account`] and [`ArenaState::sync_ranks`].
///
/// These three notes deliberately name their callers rather than citing Rust line numbers: every one of them is a
/// self-citation inside the file it annotates, so a doc edit elsewhere shifts the number and turns a true
/// statement into a drift finding.
pub(crate) fn metadata<T: ValueInitialised>() -> Option<NonNull<T>> {
    // Not a module-level assert: it has to see `T`. See the alignment note above for why this form is a real
    // check and when it fires.
    const {
        assert!(
            align_of::<T>() <= 4096,
            "metadata<T> relies on mmap page alignment; T is over-aligned"
        );
    }
    let p = crate::region::map(size_of::<T>(), libc::PROT_READ | libc::PROT_WRITE);
    if p.is_null() {
        return None;
    }
    // SAFETY: `p` is a fresh, writable, page-aligned mapping of `size_of::<T>()` bytes from the `is_null`
    // check above, and the const assert proves `align_of::<T>()` fits that alignment, so the cast is to a
    // suitably aligned region of sufficient size. `T::value_initialised()` produces the `T{}` state the
    // header writes with placement-new, so no other `T` invariant is required. No other owner exists: the
    // mapping is not reachable from anywhere else until the `Some` below hands it out.
    //
    // `ptr::write` rather than a reference cast, because the mapping is not yet initialised when this runs:
    // binding a `&mut T` to it would be UB on its own, independent of what is written. It is also the right
    // semantics for the header's placement-new `T{}`, and `mem::zeroed()` would be both unsound for padded
    // types and wrong for a type whose value-initialised state is not all-zeroes.
    //
    // No leak path is introduced here: `NonNull::new_unchecked` on a verified-non-null pointer is the only
    // way this function can return, and every caller in the header stores the result in a field it unmaps.
    unsafe {
        core::ptr::write(p.cast::<T>(), T::value_initialised());
        Some(NonNull::new_unchecked(p.cast::<T>()))
    }
}

// - [arena-metadata-1]

/// The arena's state: every member of `__arena` except the gate.
///
/// [arena-metadata-2], field for field, in declaration order, so a later offset comparison lines up with the C++
/// (the convention [arena-metadata-3] states for Run). Upstream keeps all of this private - class at [arena-metadata-3]
/// `public:` only at [arena-metadata-4] and [arena-metadata-4] - and uses the `__fib_gate::owner` scope as the access mechanism. The
/// Rust equivalent is `pub` within a `pub(crate)` module plus the token: accessors over raw links would add
/// noise without adding safety, which is the same call `runs.rs` made for `Window`'s list links.
///
/// # Two deviations from the C++, both deliberate
///
/// - `free_pages`, `mapped_bytes`, `tier_bytes`, `pending` are atomics; see shape decision 2 above.
/// - the field order matches [arena-metadata-5], but the *sizes* of the embedded types are ours, not the
///   C++ ones: `Region`, `Run`, `Window`, `Magazine` and `SpinLock` carry no `repr` attribute (see
///   Representation below), so `size_of::<Arena>()` measures this Rust model, not the C++ object, and must not
///   be quoted as a transcription of it. [`Chunk`] is the exception: `repr(C, align(16))` against a measured
///   micron definition, so the 143-entry `last_temporal` is byte-true.
///
/// # Representation
///
/// `Arena` is `#[repr(C)]` but the *embedded* types are not: `Region` ([arena-metadata-6]), Run/Window
/// Deferred/Direct (`runs.rs`), `SpinLock` ([arena-metadata-7]) and Inventory carry no repr attribute, so
/// their fields are in the C++ order but in a compiler-chosen layout. That makes `Arena`'s field order and its
/// total size meaningful and its interior offsets *not* comparable byte-for-byte with the C++ struct, even
/// though `arena.hpp`'s own `static_assert`s are on `__fib_window`/`__fib_direct`. Recorded here because
/// [arena-metadata-8] describes the ordering convention as being for a "phase-7 offset inspector", and only the
/// `#[repr(C)]` types in this tree (`FibTree` at [arena-metadata-9], `MpscFreeQueue` at [arena-metadata-9]) can actually
/// serve that. Not this lane's call to change, and it does not affect U1's correctness, since nothing here
/// depends on an interior offset.
#[derive(Debug)]
pub struct ArenaState {
    /// [arena-metadata-10] `__fib_window *windows{}, *standby{}`: the live window list head, and the half-prepared window.
    ///
    /// `standby` is transient: assigned at [arena-metadata-11], cleared at [arena-metadata-11] and [arena-metadata-11], so a *successful*
    /// fully-unwound `prepare_window` ([arena-metadata-12]) never leaves it set. It stays non-null on the two early
    /// returns inside the `if ( !standby )` block ([arena-metadata-13], [arena-metadata-13]) and on [arena-metadata-13]. The destructor has to handle it
    /// anyway ([arena-metadata-14]: `__fib_unback` then `__fib_unmap`), and [arena-metadata-14]/[arena-metadata-14]/[arena-metadata-14] read it as ordinary
    /// state, so it is not a scope-local in disguise.
    pub windows: Option<NonNull<Window>>,
    /// [arena-metadata-15]. See [`ArenaState::windows`].
    pub standby: Option<NonNull<Window>>,

    /// [arena-metadata-16] `__fib_window *ranks[__fib_rank_count]{}`: per-rank window list heads.
    ///
    /// Indexed by rank bit position. `sync_ranks` ([arena-metadata-17]) is the only writer, and it keeps
    /// [`ArenaState::rank_mask`] in step: sets the bit on insert ([arena-metadata-18]), clears it when a head goes null
    /// ([arena-metadata-19]). The links themselves are `next_rank`/`prev_rank` arrays in `__fib_window` ([arena-metadata-19])
    /// one pair per rank, which is why the heads are window pointers rather than embedded nodes.
    pub ranks: [Option<NonNull<Window>>; RANK_COUNT],

    /// [arena-metadata-20] `usize inventory[__fib_rank_count]{}`: free-node count per rank.
    ///
    /// `tree::Inventory` *is* `[usize; RANK_COUNT]` ([arena-metadata-21]), so this is an alias rather than a second
    /// array. Note the lifetime consequence: `w.tree.track(inventory)` ([arena-metadata-22]) hands the tree a **pointer into
    /// this field**, so an arena must never be moved or copied once a window tracks against it - which is why
    /// arenas are handed out behind `NonNull` and why this is not a `Vec`.
    pub inventory: Inventory,

    /// [arena-metadata-23]. `u32`, matching unsigned. This is *not* `FibTree::mask()` ([arena-metadata-23], a `u16`): that one is
    /// a single window's own free-list mask, this one is the arena's aggregate over all windows. `sync_ranks`
    /// ([arena-metadata-24]) takes both ([arena-metadata-24]: `previous`, `current` are the window's masks) and derives the arena's
    /// from the diff, so conflating the two would corrupt one through the other. `reserve_run` reads it as a rank
    /// set ([arena-metadata-25]: `unsigned possible = rank_mask & (~0u << rank);`, and again at [arena-metadata-25], [arena-metadata-25], [arena-metadata-25], [arena-metadata-25]).
    pub rank_mask: u32,

    /// [arena-metadata-26] `unsigned next_layout{ __fib_provisioned ? 3u : 0u }`: the growth-ladder cursor.
    ///
    /// `usize` where the C++ is `unsigned`. See [`NEXT_LAYOUT_INITIAL`] for both arms, the advance rule at
    /// [arena-metadata-27], and the fact that this profile takes the **0** arm.
    pub next_layout: usize,

    /// [arena-metadata-28] `unsigned parked_count[__fib_rank_count]{}`: entries per parked list, against [`PARKED_LIMIT`].
    ///
    /// `u32` matching `unsigned`. `reserve_run` tests `parked_count[i] < 2` ([arena-metadata-29]) and then decrements
    /// ([arena-metadata-30]), so the count and [`ArenaState::parked`] must be updated together or that comparison walks a
    /// short list. The `< 2` rather than `< 1` is upstream's own "keep one grant per rank" rule ([arena-metadata-31]).
    pub parked_count: [u32; RANK_COUNT],

    /// [arena-metadata-32] `__fib_run *active[__fib_classes]{}`: per-class runs with free slots.
    ///
    /// `small` ([arena-metadata-33]) falls through to `new_small` when this is null, so it is the primary lookup, not a
    /// cache of something else.
    pub active: [Option<NonNull<Run>>; FIB_CLASSES],
    /// [arena-metadata-34] `*vacant[__fib_classes]{}`: per-class fully-free runs, the reclaim candidates.
    ///
    /// release_run unlinks by identity, not by list walk ([arena-metadata-35]: if (r.cls && vacant[r.cls] == &r)
    /// vacant[r.cls] = nullptr;`), and only for classed runs - a whole grant has `cls == 0` and is excluded by
    /// that same test, so index 0 of this array is never a real list head.
    pub vacant: [Option<NonNull<Run>>; FIB_CLASSES],
    /// [arena-metadata-36] `*parked[__fib_rank_count]{}`: per-rank runs held back from reclaim.
    ///
    /// The index space changes on this line: `active`/`vacant` are per *class* (129 entries), `parked` and
    /// `quarantined` per *rank* (13). All four arrays share one C++ declaration, which is what makes them easy
    /// to size wrong as a group; a draft of this file did exactly that.
    pub parked: [Option<NonNull<Run>>; RANK_COUNT],
    /// [arena-metadata-37] `*quarantined[__fib_rank_count]{}`: per-rank runs awaiting epoch expiry.
    pub quarantined: [Option<NonNull<Run>>; RANK_COUNT],

    /// [arena-metadata-38] `__fib_direct *large{}, *idle_direct{}, *retired_direct{}, *direct_cache[...]{} `.
    ///
    /// Four lists on one line, and the destructor ([arena-metadata-39]) drains only two of them: while (large)
    /// drop_direct(*large) ([arena-metadata-40]) and the idle_direct walk ([arena-metadata-40], unmap at [arena-metadata-40]).
    /// `retired_direct` and `direct_cache` entries stay mapped. Whether that is a leak or deliberate
    /// teardown-shortcut is U7's question, not U1's, but the fields have to exist for it to be askable.
    pub large: Option<NonNull<Direct>>,
    /// [arena-metadata-41]. The reuse-after-unmap set; [arena-metadata-41] pops it before `metadata<__fib_direct>()` is called.
    pub idle_direct: Option<NonNull<Direct>>,
    /// [arena-metadata-42]. See [`ArenaState::large`].
    pub retired_direct: Option<NonNull<Direct>>,
    /// [arena-metadata-43] `direct_cache[sizeof(usize) * 8]`: one bin per power-of-two size. See [`DIRECT_CACHE_BINS`].
    pub direct_cache: [Option<NonNull<Direct>>; DIRECT_CACHE_BINS],

    /// [arena-metadata-44] `__fib_window *idle_window{}`: windows whose backing failed, retried later.
    ///
    /// Pushed on the two failure paths ([arena-metadata-45], [arena-metadata-45]) and popped before any new mapping
    /// ([arena-metadata-46]), which reuses the mapping and runs `new (w) __fib_window{}` over it ([arena-metadata-46]). That last
    /// detail is why [`ValueInitialised`] has to exist as a named operation: the memory stays mapped while the
    /// object inside it is replaced. Also drained by the destructor ([arena-metadata-47]).
    pub idle_window: Option<NonNull<Window>>,

    /// [arena-metadata-48] `__fib_region spare{}`: one held-back range for the next window.
    ///
    /// A **value**, not a pointer - the C++ assigns it whole ([arena-metadata-49]: `static_cast<__fib_region &>(*w) = spare;`
    /// which is the base-class slice assignment that has no direct Rust equivalent and becomes a field copy in
    /// U2), clears it whole ([arena-metadata-50] in `drop_spare`, and [arena-metadata-50]), and tests `spare.base` for emptiness
    /// ([arena-metadata-51], [arena-metadata-51]). `Region::new()` ([arena-metadata-51]) is the `{}` state.
    pub spare: Region,

    /// [arena-metadata-52] `chunk last_temporal[__fib_classes + __fib_rank_count + 1]{}`: 143 recent-free slots.
    ///
    /// Indexed by `temporal_key` ([arena-metadata-53], U6); see [`LAST_TEMPORAL_LEN`] for what the `+ 1` is. Element
    /// order and size both verified against micron, see [`Chunk`]. The clear loop is [arena-metadata-54]
    /// (`for ( auto &last : last_temporal ) if ( last.ptr ) forget_temporal(last);`), inside `__adopt_worker`
    /// ([arena-metadata-55]) and gated on [`ArenaState::temporal_used`] ([arena-metadata-55]); that body is U7, but the emptiness
    /// test it depends on (`last.ptr`) is a property of the element type and so is recorded here.
    pub last_temporal: [Chunk; LAST_TEMPORAL_LEN],

    /// [arena-metadata-56] `usize window_count{}, free_pages{}, mapped_bytes{}, tier_bytes[5]{}`.
    ///
    /// One C++ declaration line for four counters that then diverge in atomicity - see shape decision 2. The
    /// [arena-metadata-57] citation on each field below is therefore the same line four times, which is deliberate.
    ///
    /// `window_count` is plain: its sites ([arena-metadata-58], [arena-metadata-58], [arena-metadata-58]) are all owner-gated.
    pub window_count: usize,
    /// [arena-metadata-59]. Foreign-read by `__available_buffer` ([arena-metadata-59]), which multiplies it by `__fib_unit`.
    pub free_pages: AtomicUsize,
    /// [arena-metadata-60]. Foreign-read by `total_usage` ([arena-metadata-60]).
    pub mapped_bytes: AtomicUsize,
    /// [arena-metadata-61]. Five slots, one per `__fib_tier` return value ([arena-metadata-61]).
    ///
    /// Length 5 is derived, not a magic number - `runs::tier` ([arena-metadata-62]) returns `u8` in `0..=4` from the
    /// same five arms, and `purge` ([arena-metadata-63]) indexes with `run.tier`, so the invariant is `tier() <= 4`.
    /// `total_usage_of_class` ([arena-metadata-64]) is the other reader, and it loops `i` over five *class* values.
    ///
    /// # The slots are not the five tiers people assume
    ///
    /// __fib_tier ([arena-metadata-65]) is n <= __class_small ? 0: n < __class_medium ? 1: n <=
    /// __class_large ? 2 : n <= __class_huge ? 3 : 4` - the comparisons alternate, and the arms name *sizes*,
    /// not classes. So slot 0 is "at most small", slot 4 is "above huge", and there is no "precise" slot even
    /// though [arena-metadata-66] lists `__class_precise` first. [arena-metadata-66] documents the same trap for `tier()`
    /// and notes the `- 1` at [arena-metadata-67] makes a 4096-byte run tier 1. Asserting the class ordering alone would not
    /// catch a relabelled tier, so the tier count is asserted structurally instead.
    pub tier_bytes: [AtomicUsize; 5],

    /// [arena-metadata-68] `usize retained_bytes{}`: backing held against the worker budget.
    ///
    /// Plain, deliberately: written at [arena-metadata-69] and [arena-metadata-69] and read at [arena-metadata-69], and all three sit inside
    /// `if constexpr ( hot_enabled && retain_budget )` ([arena-metadata-70]). At this profile `RETAIN_BUDGET` is 0, so every
    /// one of those sites is compiled out. It affects the size of this struct, not correctness, so it is safe
    /// to revisit with evidence rather than to hedge now.
    pub retained_bytes: usize,

    /// [arena-metadata-71] `bool provisioned{}, populate_write{ true }, temporal_used{}`.
    ///
    /// The three initialisers differ and one is `true`, so a reader who "tidies" them into uniformity changes
    /// behaviour on the first window.
    ///
    /// - `provisioned`: set once `boot()` ([arena-metadata-72]) finishes the `initial_windows` loop ([arena-metadata-72]) and the
    ///   hint-class loop ([arena-metadata-73]), at [arena-metadata-73], and read as an early-return at [arena-metadata-73].
    /// - `populate_write`: latches off permanently at [arena-metadata-74] when the `micron::madvise` call at [arena-metadata-74] returns
    ///   anything except out-of-memory ([arena-metadata-75]), i.e. the kernel has no such operation, and it never
    ///   comes back. The advisory is `micron::madv_populate_write` ([arena-metadata-76] of the micron
    ///   checkout, value 23, the same number the Linux uapi gives `MADV_POPULATE_WRITE` - verified twice, once
    ///   by reading that header and once by compiling and running a program that prints the libc macro). Named
    ///   as micron names it, because this header reaches madvise only through micron and never uses the libc
    ///   macro. Gated by [arena-metadata-77] on length >= 4 system
    ///   pages and a page-aligned offset. Inverting it costs either the bulk-populate fast path (wrongly
    ///   false) or a failing syscall per window forever (wrongly true on a kernel that lacks it).
    /// - `temporal_used`: the gate for the `last_temporal` clear loop at [arena-metadata-78].
    pub provisioned: bool,
    /// [arena-metadata-79]. Starts **true**, unlike its two neighbours on the same line.
    pub populate_write: bool,
    /// [arena-metadata-80].
    pub temporal_used: bool,

    /// [arena-metadata-81] `unsigned hint_class{ 1 }`: boot-time hint round-robin cursor. Starts at **1**, not 0.
    ///
    /// `boot()` loops `for ( ; hint_class < __fib_classes; ++hint_class )` ([arena-metadata-82]), so the 1 means class 0 is
    /// never pre-filled with hints at boot. Not a detail to "normalise".
    pub hint_class: u32,
    /// [arena-metadata-83] `usize hint_filled{}`: boot-time count of hint slots written, incremented at [arena-metadata-83]
    /// reset per class at [arena-metadata-84] (U7).
    pub hint_filled: usize,

    /// [arena-metadata-85] `unsigned cadence{}, remote_polls{ 1 }`: polling bookkeeping (U12).
    ///
    /// `remote_polls` starts at **1** and is a countdown, not a divisor: `if ( --remote_polls ) return;`
    /// ([arena-metadata-86]), reset to 1 when a poll found work ([arena-metadata-86]) or to `idle_poll_interval` when it did not
    /// ([arena-metadata-87]). A zero init would make the first decrement underflow the `u32` in release, which is the trap
    /// worth remembering; an earlier note in this file claimed [arena-metadata-88] divided by it, and [arena-metadata-88] does no such
    /// thing (the nearby arithmetic there is `Budget == 2`, with no field involved).
    pub cadence: u32,
    /// [arena-metadata-89]. Starts at **1**. See [`ArenaState::cadence`] for the countdown.
    pub remote_polls: u32,

    /// [arena-metadata-90] `last_slot hot{}`; see [`HotSlot`].
    pub hot: HotSlot,

    /// [arena-metadata-91] `static constexpr unsigned hint_count` + `alignas(64) run_hint hints[hint_count]{}`.
    ///
    /// `hint_count` ([arena-metadata-92]) is just `__fib_hint_count` = [`HINT_COUNT`], a compile-time constant with no
    /// runtime state, so it needs no field of its own.
    pub hints: HintTable,

    /// [arena-metadata-93] `__fib_magazine<__fib_run_batch> recent[__fib_classes_by_size.count]{}`: per-capacity run caches.
    ///
    /// Length is [`crate::runs::CLASS_MAGAZINES`] ([arena-metadata-94]), computed from the class table as last-entry
    /// magazine index + 1 ([arena-metadata-95]) - **not** FIB_CLASSES. The two differ (25 vs 129) and using
    /// 129 would add roughly 120 KB per arena, since each [`crate::runs::StackMagazine`] is `MAGAZINE_DEPTH`
    /// triples of a pointer, a `NonNull<Run>` and a `u32`.
    ///
    /// Element type is `runs::Magazine`, the cargo-feature-resolved alias ([arena-metadata-96]), because the
    /// stack form is ~1160 bytes and the batch form 24, and an enum holding both would force every entry to
    /// 1160. That reasoning is recorded at [arena-metadata-97] and is the reason this is not an enum here.
    pub recent: [Magazine; crate::runs::CLASS_MAGAZINES],

    /// [arena-metadata-98] `__mpsc_free_queue<64> inbox{}`: the cross-thread free inbox.
    ///
    /// The 64 is written at this use site in the C++ and is not a config constant, so it is a literal here
    /// rather than a named import. `MpscFreeQueue::new` ([arena-metadata-99]) asserts `N >= 2` and a power of two
    /// which 64 satisfies. Each `Cell` is `#[repr(align(64))]` ([arena-metadata-100]) and the tail/head counters are
    /// each alone on a line ([arena-metadata-101], [arena-metadata-101]), so the field is 64 * 64 + 128 = 4224 bytes.
    pub inbox: MpscFreeQueue<64>,

    /// Bounded overflow ring for cross-thread frees when [`ArenaState::inbox`] is full.
    ///
    /// Upstream appends an intrusive `Deferred` node to a lock-protected overflow list. This port
    /// has no per-allocation deferred node to borrow from a foreign thread, so the overflow is a
    /// second 64-slot ring of the same queue type. It has the same producer/consumer contract, and
    /// a foreign push beyond 128 outstanding blocks is refused with `false` (backpressure) rather
    /// than lost. The two upstream list fields (`overflow_head`, `overflow_tail`) and
    /// `overflow_lock` remain for layout parity and are not read by this bounded fallback.
    pub overflow: MpscFreeQueue<64>,

    /// [arena-metadata-102] `micron::atomic_token<usize> pending{ 0 }`: deferred-free bookkeeping.
    ///
    /// `AtomicUsize`. `pending` is `fetch_add`-ed from `__remote_push` ([arena-metadata-103]) - a foreign thread
    /// acquire-loaded on the drain paths ([arena-metadata-104], [arena-metadata-104]) plus relaxed-loaded in the poll checks ([arena-metadata-104]
    /// [arena-metadata-105]), so it is genuinely cross-thread state regardless of whose arena it names. `atomic_token` is
    /// micron's atomic-with-a-tag wrapper; the port models it as a plain atomic because the operations the
    /// header uses (`fetch_add`, `get`, `store`, `sub_fetch`) are all whole-value ones and no tag is read.
    pub pending: AtomicUsize,

    /// [arena-metadata-106] `micron::atomic_flag overflow_lock{}`: guards the two overflow pointers below, and pairs
    /// `free_guard<>` at [arena-metadata-107], [arena-metadata-107], [arena-metadata-107]. `SpinLock` ([arena-metadata-107]) is the ported form of that
    /// pairing.
    ///
    /// Reached from a foreign thread, so it is *not* protected by the arena gate: `__remote_push` ([arena-metadata-108])
    /// takes this lock instead of the gate, and `overflow_lock` is why the overflow list can be appended to
    /// while the owner is mid-allocation.
    pub overflow_lock: SpinLock,

    /// [arena-metadata-109] `__fib_deferred *overflow_head{}, *overflow_tail{}`: the lock-protected overflow list.
    ///
    /// A tail pointer as well as a head, because `__remote_push` appends: `overflow_tail->next = d` ([arena-metadata-110])
    /// `overflow_tail = d` ([arena-metadata-111]), and the drain resets the tail when the head empties ([arena-metadata-111]). Both are
    /// `None` on a fresh arena, matching `{}`.
    pub overflow_head: Option<NonNull<Deferred>>,
    /// [arena-metadata-112]. See [`ArenaState::overflow_head`].
    pub overflow_tail: Option<NonNull<Deferred>>,
}

impl ArenaState {
    /// The brace-or-equal initialisers of [arena-metadata-113], i.e. what `__arena() = default` ([arena-metadata-113]) produces.
    ///
    /// Not `const`. `MpscFreeQueue::new` ([arena-metadata-114]) builds its cells with `core::array::from_fn`
    /// ([arena-metadata-115]), which cannot run in a const context. That blocks a `const`-initialised `thread_local!`
    /// arena, which is what U7's bootstrap would otherwise want, since a const constructor is what lets a
    /// thread free its own arena without first running allocator code. Recorded as an open item for U7 rather
    /// than worked around here: the fix, if one is needed, is a `from_fn`-free `new_const` in `mpsc.rs`, which
    /// is a file this lane does not own. The alternative - leaking the inbox's const-ness into
    /// `ArenaState::new` - is exactly what this signature already does.
    ///
    /// Three non-zero initialisers are the ones a reader would otherwise normalise into uniformity:
    /// `populate_write` true ([arena-metadata-116]), `hint_class` 1 ([arena-metadata-116]), `remote_polls` 1 ([arena-metadata-116]).
    #[must_use]
    pub fn new() -> Self {
        ArenaState {
            windows: None,
            standby: None,
            ranks: [None; RANK_COUNT],
            inventory: crate::tree::new_inventory(),
            rank_mask: 0,
            next_layout: NEXT_LAYOUT_INITIAL,
            parked_count: [0; RANK_COUNT],
            active: [None; FIB_CLASSES],
            vacant: [None; FIB_CLASSES],
            parked: [None; RANK_COUNT],
            quarantined: [None; RANK_COUNT],
            large: None,
            idle_direct: None,
            retired_direct: None,
            direct_cache: [None; DIRECT_CACHE_BINS],
            idle_window: None,
            spare: Region::new(),
            last_temporal: [Chunk::EMPTY; LAST_TEMPORAL_LEN],
            window_count: 0,
            free_pages: AtomicUsize::new(0),
            mapped_bytes: AtomicUsize::new(0),
            tier_bytes: [const { AtomicUsize::new(0) }; 5],
            retained_bytes: 0,
            provisioned: false,
            populate_write: true,
            temporal_used: false,
            hint_class: 1,
            hint_filled: 0,
            cadence: 0,
            remote_polls: 1,
            hot: HotSlot::default(),
            hints: HintTable::new(),
            // `const { ... }` rather than a plain repeat expression: `StackMagazine` is not `Copy`
            // ([arena-new-3]), and an array repeat needs either Copy or a const block.
            recent: [const { Magazine::new() }; crate::runs::CLASS_MAGAZINES],
            inbox: MpscFreeQueue::new(),
            overflow: MpscFreeQueue::new(),
            pending: AtomicUsize::new(0),
            overflow_lock: SpinLock::new(),
            overflow_head: None,
            overflow_tail: None,
        }
    }

    /// `account` ([arena-new-4]). A release store of an already-computed value.
    ///
    /// The arithmetic stays at the call sites, which is what makes this faithful rather than convenient:
    /// upstream writes `account(counter, counter + value)`, so the read is a *plain* load, not part of a
    /// read-modify-write. There is no `fetch_add` here and there must not become one - the C++ has a
    /// window between the load and the store, and collapsing that into one atomic operation would be a
    /// strengthening that changes what the surrounding code is allowed to assume.
    ///
    /// Release ordering is what publishes the counter to a reader that also observed the structural change
    /// beside it: `prepare_window` accounts `free_pages` ([arena-new-5]) then `mapped_bytes` ([arena-new-5])
    /// `__available_buffer` ([arena-new-6]) loads `free_pages` from another thread. A reader that sees the new
    /// `mapped_bytes` therefore also sees the new `free_pages`, because the stores are program-ordered and
    /// release gives that direction. The reverse is not provided and upstream does not ask for it.
    ///
    /// No `dead_code` allowance: it has four production callers now - `untrack_window`, twice in `prepare_window`
    /// (the `free_pages` credit and the `mapped_bytes` credit), and `discard_window` (the `mapped_bytes` debit).
    /// An earlier revision carried `cfg_attr(not(test), allow(dead_code, reason = "first production call is in
    /// prepare_window, later in U2"))`, which became false as soon as those landed - and a stale allowance is not
    /// inert, it silently licenses deleting a live function. Removal was verified by building
    /// `cargo clippy -p fibmalloc-core --lib` with the attribute gone: no `never used` diagnostic.
    fn account(counter: &AtomicUsize, value: usize) {
        counter.store(value, Ordering::Release);
    }

    /// `sync_ranks` ([arena-account-1]): move the per-rank list heads and the arena's `rank_mask` from a
    /// window's before-state to its after-state.
    ///
    /// Iteration is over `previous ^ current`, lowest set bit first, via `trailing_zeros` for
    /// `micron::countr_zero`. That is the whole cost model: a window whose tree mask gained two ranks touches
    /// two ranks, not `RANK_COUNT`. Visiting all 13 would still be correct but would hide the invariant that
    /// `rank_mask` only ever changes where a specific window changed.
    ///
    /// # The bit-width trap
    ///
    /// `changed` is a `u32`, so `i` can reach 31, while `ranks` and the window's link arrays are
    /// `[..; RANK_COUNT]` = 13 long. Upstream gets away with this because a `u16` tree mask ([arena-account-2])
    /// cannot set bits 16..31 and `__fib_rank_count` is `max_rank + 1` ([arena-account-3]), so every reachable
    /// bit is in range. The guard is a named bounds check plus a debug assertion, so a caller that ever passes
    /// something other than a tree mask fails at index 13 with a message rather than inside the indexing.
    ///
    /// # Safety of the link surgery
    ///
    /// Each write targets a field of a window reached through `NonNull`. Disjointness: `self.ranks[i]`,
    /// `w.next_rank[i]`, `w.prev_rank[i]`, and `prev`'s links are different objects or different fields. The
    /// one case where two could coincide is `prev == w`, which the caller's invariant rules out - `w` is only
    /// in rank `i`'s list if it is linked there, and a list has no self-loops because insert at head ([arena-account-4])
    /// and unlink ([arena-account-5]) both run only over bits that changed. U3's tests exercise the self-loop
    /// shape deliberately; see `sync_ranks_*` in `arena_test`.
    ///
    /// No `dead_code` allowance: called from `prepare_window` (the insert direction) and from `untrack_window`
    /// (the removal direction). Same history as [`Self::account`] above - the
    /// `cfg_attr(not(test), allow(dead_code, ...))` that used to sit here named `prepare_window` as a *future*
    /// caller after `prepare_window` had landed, and dropping it produced no `never used` warning under
    /// `cargo clippy -p fibmalloc-core --lib`.
    fn sync_ranks(&mut self, w: &mut Window, previous: u32, current: u32) {
        let mut changed = previous ^ current;
        while changed != 0 {
            let i = changed.trailing_zeros() as usize;
            changed &= changed - 1;
            if i >= RANK_COUNT {
                // Unreachable from any in-tree caller: both arguments come from a `u16` tree mask, so bits
                // 16..31 are never set, and `RANK_COUNT` = 13 > the 12 bits a real mask can occupy. Kept as a
                // bounds check rather than an assumption because the arrays below would panic on an
                // out-of-range index in a release build too - this just makes it a named failure instead of an
                // indexing one, and the debug assertion makes it loud in tests.
                debug_assert!(false, "rank bit {i} is outside the {RANK_COUNT}-entry rank arrays");
                continue;
            }
            if current & (1u32 << i) != 0 {
                // Push at head ([arena-sync-ranks-1]). The old head's `prev_rank` becomes this window.
                let head = self.ranks[i];
                let me = NonNull::from(&mut *w);
                w.next_rank[i] = head;
                if let Some(mut h) = head {
                    // SAFETY: `h` is a live window in this arena's rank list, and only its `prev_rank[i]`
                    // field is written; the borrow of `w` above is a different object.
                    unsafe { h.as_mut().prev_rank[i] = Some(me) };
                }
                self.ranks[i] = Some(me);
                self.rank_mask |= 1u32 << i;
            } else {
                // Unlink ([arena-sync-ranks-2]). Splice over `w`, then clear its own links.
                let (prev, next) = (w.prev_rank[i], w.next_rank[i]);
                if let Some(mut p) = prev {
                    // SAFETY: as above; `p` is `w`'s predecessor in list `i`, a distinct window.
                    unsafe { p.as_mut().next_rank[i] = next };
                } else {
                    self.ranks[i] = next;
                }
                if let Some(mut n) = next {
                    // SAFETY: `n` is `w`'s successor in list `i`, a distinct window.
                    unsafe { n.as_mut().prev_rank[i] = prev };
                }
                w.next_rank[i] = None;
                w.prev_rank[i] = None;
                // [arena-sync-ranks-3] re-reads the head after the splice, so this tests the *new* head, not the old one.
                if self.ranks[i].is_none() {
                    self.rank_mask &= !(1u32 << i);
                }
            }
        }
    }

    /// Stop accounting one window and take it out of every rank list, `untrack_window` ([arena-sync-ranks-4]).
    ///
    /// The three statements are `w.tree.track(nullptr)` ([arena-sync-ranks-5]), `sync_ranks(w, w.tree.mask, 0)` ([arena-sync-ranks-5])
    /// the `free_pages` give-back ([arena-sync-ranks-6]), and their order matters: `track` detaches the tree from the arena's
    /// inventory, so any later `put`/`take` on this window is unaccounted, while `sync_ranks` still needs the
    /// window's *own* mask to know which lists to unlink from. `track` does not touch `mask` ([arena-sync-ranks-7]
    /// moves only counts and the `tracked` flag), so reading `tree.mask()` after it is the same value [arena-sync-ranks-8] reads.
    ///
    /// The `free_pages` term is `region.bytes / FIB_UNIT - pages_in_use`: the window's pages that are mapped but
    /// not currently handed out. It is the exact inverse of the credit [`Self::prepare_window`] gives at [arena-sync-ranks-9]
    /// (`free_pages + units`, from the same `region.bytes / FIB_UNIT`), because `prepare_window` credits the
    /// *whole* window up front while `reserve_run` ([arena-sync-ranks-10]) and `release_run` ([arena-sync-ranks-10]) move credit out and back in
    /// as runs come and go. That is also why this is safe on a window with live runs: `pages_in_use` is written
    /// only by those two and never by `prepare_window`, so a handed-out run is not counted twice.
    ///
    /// Precondition: the window is one `prepare_window` finished, i.e. it reached [arena-sync-ranks-11]/[arena-sync-ranks-11]. Those two set
    /// `tracked` and the rank-list links together and this function clears them together, so `tracked` doubles as
    /// "is linked in `ranks`". A window that never got there - a `standby` left behind by a mid-body failure, or a
    /// fresh `metadata()` object - is *not* a valid argument: it is unaccounted and unlinked, so the `sync_ranks`
    /// below would splice a non-existent node out of lists whose real heads belong to other windows and null the
    /// heads, and the `free_pages` subtraction would debit credit that was never given. The assertion makes that a
    /// named failure; in a release build it would silently corrupt the arena.
    ///
    /// Upstream guards the *call*, not the body: `discard_window` invokes this only `if ( !w.frozen )` ([arena-sync-ranks-12])
    /// and `reclaim` skips both the rank sync and the credit for a frozen window ([arena-sync-ranks-13]). That guard
    /// belongs to the callers, so it is not replicated here.
    pub(crate) fn untrack_window(&mut self, w: &mut Window) {
        debug_assert!(
            w.tree.tracked(),
            "untrack_window: only a window that `prepare_window` finished is tracked and rank-linked"
        );
        // [arena-untrack-window-1]: detach from the inventory. `into = None` is what clears `tracked` ([arena-untrack-window-1]). This tree's
        // `track` also asserts `from.is_some() == self.tracked` ([arena-untrack-window-2]), which the precondition
        // above is what satisfies; upstream's `track(nullptr)` needs no `from` because the tree holds the pointer.
        w.tree.track(Some(&mut self.inventory), None);
        // [arena-untrack-window-3]: the window leaves every rank list it was in, so no `ranks[i]` can outlive the mapping.
        let previous = u32::from(w.tree.mask());
        self.sync_ranks(w, previous, 0);
        // [arena-untrack-window-4]: give the unused half of the window's pages back.
        let units = w.region.bytes / FIB_UNIT;
        debug_assert!(
            usize::from(w.pages_in_use) <= units,
            "untrack_window: pages_in_use ({}) exceeds the window's own units ({units})",
            w.pages_in_use
        );
        let free = self.free_pages.load(Ordering::Relaxed);
        Self::account(&self.free_pages, free - (units - usize::from(w.pages_in_use)));
    }

    /// Provision one window, `prepare_window` ([arena-untrack-window-5]), the largest single body in U2.
    ///
    /// Two phases in one function, which is why it has five exits and not two. Phase 1 ([arena-untrack-window-6]) acquires a
    /// window object and backs it; phase 2 ([arena-untrack-window-7]) touches pages into it and, only once the window is
    /// full, publishes, tracks and links it. `standby` is the seam: [arena-untrack-window-8] re-enters on a later call, so a caller
    /// that gets `false` here can still have left real state behind.
    ///
    /// # State at each return
    ///
    /// | line | result | `standby` | where the window is | counters |
    /// |---|---|---|---|---|
    /// | [arena-untrack-window-9] | `false` | unchanged | nowhere: `metadata` returned null, nothing was mapped | untouched |
    /// | [arena-untrack-window-10] | `false` | still null | `idle_window`, unbacked | untouched |
    /// | [arena-untrack-window-11] | `true` | **the window** | backed, partially touched, not in `windows` | untouched |
    /// | [arena-untrack-window-12] | `false` | cleared | `idle_window`, unbacked | untouched |
    /// | [arena-untrack-window-13] | `true` | cleared | `windows` head: ranked, tracked, published | both moved |
    ///
    /// Row 3 is the one that reads wrong: a `true` return that leaves `standby` set and moves no counter, so
    /// "returned true" does not mean "a window was added". Plan §6 hazard [arena-untrack-window-14] needs the converse property
    /// that no success path reaching full occupancy skips `++window_count`, and that holds: [arena-untrack-window-15] is guarded by
    /// `w.touched < units`, and every path past it runs [arena-untrack-window-16]. `boot`'s loop therefore terminates.
    ///
    /// Upstream takes `minimum_rank` as a defaulted parameter (`u8 minimum_rank = 0`). Rust has no defaults, so
    /// callers pass it; the C++ call sites are [arena-untrack-window-17] (`rank`), [arena-untrack-window-17], [arena-untrack-window-17], [arena-untrack-window-17] (`__fib_units`).
    ///
    /// # Deviations from the C++, 1-3 forced by the language, 4 added on purpose
    ///
    /// 1. `tree.init(None, ..)` ([arena-untrack-window-18]). Our [`crate::tree::FibTree::init`] takes the inventory and asserts
    ///    `inv.is_some() == self.tracked` via `check_inv` ([arena-untrack-window-19], [arena-untrack-window-19]); a window that has not
    ///    reached `track` yet is untracked, so `None` is the only honest argument. Upstream's `init` has no
    ///    inventory parameter, so it needs no equivalent.
    /// 2. `sync_ranks` receives `&mut *w_ptr` ([arena-untrack-window-20]). Holding a `&mut Window` borrowed *out of* `self.standby`
    ///    across a `self.sync_ranks(..)` call would be two live borrows of `self`. The reborrow is not a
    ///    relaxation: the window is a separate mapping, never an alias of `ArenaState`.
    /// 3. `madvise` is called through `libc::madvise` and the error is read from `errno`, **not** through
    ///    `libc::syscall` comparing a negated code. This is a deliberate divergence from upstream's *plumbing*
    ///    that preserves its *semantics*. `micron::madvise` ([arena-untrack-window-21]) is literally
    ///    `return (int)micron::syscall(SYS_madvise, addr, len, advice);`, and micron's `syscall` is inline
    ///    assembly, so the value it hands back is a negated errno - which is why [arena-untrack-window-22] compares against
    ///    `-error::out_of_memory`. Rust's `libc::syscall` is **not** the same instrument: it is glibc's variadic
    ///    wrapper, and glibc translates the kernel's negated code back into `errno` and returns -1. Measured on
    ///    this board by `probes-sam/prepare-window-sam.c`: a populate-write against a read-only mapping gives
    ///    `madvise() == -1, errno == 22` and `syscall(SYS_madvise, ...) == -1` as well, i.e. the two libc entry
    ///    points agree with each other and neither returns -22. Writing upstream's comparison against
    ///    `libc::syscall` would therefore make the ENOMEM arm dead code that silently falls through to latching
    ///    the flag off - a real out-of-memory would be misreported as "kernel too old". The observable behaviour
    ///    (success skips touching, ENOMEM returns with `standby` kept, anything else latches) matches upstream
    ///    exactly; only how the code number is obtained differs. [arena-untrack-window-23] uses `libc::syscall` for
    ///    `membarrier`, where the return value is only tested against zero, so that site is unaffected by the
    ///    distinction.
    /// 4. The `debug_assert` on `minimum_rank` before the ladder is **ours, not upstream's**. Upstream's loop is
    ///    bare - `while (__fib_layouts[next_layout].max_rank < minimum_rank) ++next_layout;` at [arena-untrack-window-24] - and it
    ///    terminates only because `LAYOUTS[3].max_rank` equals `MAX_RANK`, so a *valid* rank stops the walk on the
    ///    last entry. A rank above the maximum walks off the array in C++, which is silent UB. Plan §9.10 asks for
    ///    "the new `debug_assert`" by name, so the port adds one that names the caller in a debug build. The
    ///    assert is debug-only as the plan specifies, so release behaviour differs from a hypothetical clamped
    ///    port: an invalid rank reaches `LAYOUTS[4]` and panics on the index rather than serving a wrong shape.
    ///
    /// # Probe
    ///
    /// `probes-sam/prepare-window-sam.c` reproduces the two measurements this body depends on - the madvise
    /// return convention and the `PROT_*` bit values - on this hardware, and `arena_test.rs` covers the state
    /// transitions. The [arena-untrack-window-25] publish-failure path is not reachable by test on this board. The reason is a
    /// property of the code, not a gap in effort: [`crate::region::publish`] has four false returns, three in the
    /// in-reservation branch ([arena-untrack-window-26], [arena-untrack-window-26], [arena-untrack-window-26]) and one in the out-of-reservation branch
    /// ([arena-untrack-window-27]), and a window that `region::back` just carved from the reservation takes the first
    /// branch with all three checks passing. The test records that rather than faking it.
    pub fn prepare_window(&mut self, pages: usize, minimum_rank: u8) -> bool {
        // Plan §6 hazard [arena-prepare-window-1], as the lane doc requires: name the caller bug rather than clamp the index away.
        // A `min(next_layout, 3)` would silently serve a rank no shape can provide. The scan below is known to
        // terminate because of this bound, and that is measured, not assumed: `LAYOUTS` max_ranks are 5, 8, 11,
        // 12 ([arena-prepare-window-2]) and MAX_RANK is 12, so index 3 always satisfies the comparison. Without
        // the bound a debug build aborts here and a release build panics on the `LAYOUTS[4]` index; upstream
        // would read past a 4-entry table in silence - see the deviations note above for that divergence.
        debug_assert!(
            usize::from(minimum_rank) <= MAX_RANK as usize,
            "minimum_rank {minimum_rank} exceeds MAX_RANK {MAX_RANK}, so the layout ladder has no satisfying entry"
        );

        // - phase 1 ([arena-prepare-window-3]): acquire a window and back it
        if self.standby.is_none() {
            // [arena-prepare-window-4]: reuse a recycled window (which [arena-prepare-window-4] re-zeroes with placement-new) or map a fresh
            // one. `metadata` already value-initialises, so both arms yield the same all-zero object; the
            // re-zero here is what keeps that true for a window that was used, discarded and handed back.
            let mut w = match self.idle_window {
                Some(mut head) => {
                    // SAFETY: `idle_window` is a singly-linked list of live windows that are not in `windows`
                    // ([arena-prepare-window-5], [arena-prepare-window-5], [arena-prepare-window-5] are its only writers) and are not yet unmapped.
                    let win = unsafe { head.as_mut() };
                    self.idle_window = win.next;
                    *win = Window::value_initialised();
                    NonNull::from(win)
                }
                None => match metadata::<Window>() {
                    Some(p) => p,
                    // [arena-prepare-window-6]: nothing was acquired, so there is nothing to unwind.
                    None => return false,
                },
            };

            // [arena-prepare-window-7]: the growth ladder. Unbounded upstream - a `while` with no bound check against a 4-entry
            // table - and safe here only by the assert above. `next_layout` itself needs no bound: it is 0 at
            // rest (`NEXT_LAYOUT_INITIAL`, this profile taking the 0 arm because `PROVISIONED` measured false),
            // and the only increments are this scan and [arena-prepare-window-8]'s `if (next_layout < 3)`.
            while LAYOUTS[self.next_layout].max_rank < minimum_rank {
                self.next_layout += 1;
            }
            let layout = self.next_layout;
            // [arena-prepare-window-9]. `w.bytes` is still 0 here because `back` has not run, so the byte count comes from
            // the layout exactly as [arena-prepare-window-10] computes it, not from the region.
            // SAFETY: `w` is either a live mapping just returned by `metadata`, or a live window taken off
            // `idle_window` above.
            let win = unsafe { w.as_mut() };
            win.layout = layout;
            // [arena-prepare-window-11]. `__default_persistent_mode` resolves to `PERSISTENT_MODE`, measured false on this profile.
            win.trim = !PERSISTENT_MODE && self.window_count >= INITIAL_WINDOWS + 8;
            let bytes = usize::from(LAYOUTS[layout].pages) * FIB_UNIT;

            // [arena-prepare-window-12], an `if constexpr (hot_enabled && retain_budget)`. Both operands are compile-time
            // constants upstream, so on this profile - `HOT_ENABLED` measured true, `RETAIN_BUDGET` measured 0 -
            // the body is not compiled at all and `retained` keeps its value-initialised false. A plain runtime
            // `&&` would instead *execute* the test with a zero budget, where `bytes <= 0 - 0` holds trivially,
            // so every trimmed full window would be marked retained and [arena-prepare-window-13] would then add 2 MiB each
            // `retained_bytes` against a budget of 0. Wrapping the guard in a const block reproduces the
            // `constexpr` rather than approximating it.
            if const { HOT_ENABLED && RETAIN_BUDGET != 0 } {
                // [arena-prepare-window-14]: a full-shape allocation that still fits the retain budget is kept instead of trimmed.
                // `__fib_units * __fib_unit` is `FIB_UNITS * FIB_UNIT`. `retained_bytes <= RETAIN_BUDGET` holds
                // inductively (it only grows by `w.bytes` at [arena-prepare-window-15], and only for windows that passed this same
                // test), so the subtraction cannot underflow and no saturating form is needed.
                if win.trim
                    && bytes == FIB_UNITS * FIB_UNIT
                    && bytes <= RETAIN_BUDGET - self.retained_bytes
                {
                    win.retained = true;
                    win.trim = false;
                }
            }

            // [arena-prepare-window-16]: the spare region wins over a fresh back, because those pages are already mapped.
            // `spare.base` is a raw pointer, so upstream's `spare.base &&` is an explicit null test here.
            if HOT_ENABLED && !self.spare.base.is_null() && self.spare.bytes == bytes {
                // [arena-prepare-window-17]: move the region in, clear the spare, and count the whole window as touched
                // the pages are populated, which is the only reason this arm exists. Field-by-field rather than
                // `win.region = self.spare`, because `frozen` is an `AtomicBool` (it must stay readable from a
                // foreign thread, [arena-prepare-window-18]) and Region is therefore not Copy; Clone would also need
                // a borrow of `self.spare` that outlives the write to `win.region`.
                win.region.base = self.spare.base;
                win.region.bytes = self.spare.bytes;
                win.region.reservation = self.spare.reservation;
                win.region.direct = self.spare.direct;
                win.region.outside = self.spare.outside;
                win.region.owner = self.spare.owner;
                win.region
                    .frozen
                    .store(self.spare.frozen.load(Ordering::Relaxed), Ordering::Relaxed);
                self.spare = Region::new();
                win.touched = bytes / FIB_UNIT;
            } else if !crate::region::back(
                unsafe { &mut w.as_mut().region },
                self.owner_token(),
                bytes,
                false,
            ) {
                // [arena-prepare-window-19]: hand the *unused* object to the idle list. `back` writes `out` only on success
                // ([arena-prepare-window-20]), so the window is still the all-zero object phase 1 created and next is
                // null-or-whatever, which the two lines below overwrite anyway.
                // SAFETY: `w` is live and on no other list - either freshly mapped, or popped off `idle_window`
                // above and not yet pushed back.
                let win = unsafe { w.as_mut() };
                win.next = self.idle_window;
                self.idle_window = Some(w);
                return false;
            }
            // [arena-prepare-window-21]. The two returns above both happen with `standby` still null, which matches the C++ and is
            // why [arena-prepare-window-22]/[arena-prepare-window-22]/[arena-prepare-window-22] can read `standby` as ordinary state rather than a scope-local.
            self.standby = Some(w);
        }

        // - phase 2 ([arena-prepare-window-23]): touch, publish, link
        // Upstream writes `auto &w = *standby;` and keeps using `w` after `standby = nullptr` at [arena-prepare-window-24], which is
        // fine in C++ and needs a pointer rather than a borrow here: a `&mut Window` reaching through
        // `self.standby` would keep `self` borrowed across `self.sync_ranks(..)`.
        //
        // SAFETY: `standby` is non-null on every path to here - it was either set on entry, or assigned
        // immediately above. Both early returns in phase 1 happened while it was still null.
        let mut w_ptr = self.standby.expect("phase 1 sets standby on every path that reaches here");
        // [arena-prepare-window-25]. `units` comes from the region's accessible bytes, so a window that reached here via
        // `standby` reuse has the same value the first call computed. Scoped so the shared reference is provably
        // dead before the first store below: `NonNull::as_ref` hands back an unbounded lifetime, so the borrow
        // checker cannot see the overlap and cannot police it - the scoping is what makes it visible.
        let (units, end, offset, length) = {
            // SAFETY: `w_ptr` is a live window owned by this arena.
            let win = unsafe { w_ptr.as_ref() };
            let units = win.region.bytes / FIB_UNIT;
            let end = units.min(win.touched + pages);
            let offset = win.touched * FIB_UNIT;
            (units, end, offset, (end - win.touched) * FIB_UNIT)
        };

        // [arena-prepare-window-26]: ask the kernel to prefault, and latch the request off if it reports anything except
        // being out of memory. The guard is upstream's exactly: at least four system pages, starting on a
        // system-page boundary. `PAGE_SIZE` is how this port resolves `__system_pagesize` (lane doc §3.2), and
        // [arena-prepare-window-27] fixes it as a compile-time constant rather than a `sysconf` read, which is what
        // makes it agree with `FIB_UNIT` by construction - unlike micron's runtime value.
        //
        // `length` is 0 when `pages` is 0 or when `end == w.touched`, and `0 >= 4 * PAGE_SIZE` is false, so the
        // no-op call the C++ would make is skipped for the same reason it is there.
        if self.populate_write && length >= 4 * PAGE_SIZE && offset % PAGE_SIZE == 0 {
            // The convention, measured by `probes-sam/prepare-window-sam.c` on this board rather than assumed.
            // Upstream's `micron::madvise` ([arena-prepare-window-28]) is a raw inline-assembly syscall, so it returns
            // the *negated* errno and [arena-prepare-window-29] can compare `== -error::out_of_memory`. glibc gives the Rust port
            // no such function: both `libc::madvise` and `libc::syscall` translate the failure into `errno`
            // and return -1 (measured: both give -1 with `errno = 22` for the same rejected advice), so the code
            // is read from `errno` and the comparison is `errno == ENOMEM`, not `status == -ENOMEM`. See the
            // deviations note above, item 3.
            //
            // `base + offset` is inside the mapping (`offset < units * FIB_UNIT == bytes`) and `length` stays
            // within it because `end <= units`. The advice is advisory: a kernel that rejects it changes only
            // our flag. `base` is non-null because phase 1 either moved in a spare or succeeded through `back`,
            // both failure paths having returned. A syscall is unsafe regardless of memory safety.
            let status = unsafe {
                libc::madvise(
                    w_ptr.as_ref().region.base.add(offset).cast(),
                    length,
                    MADV_POPULATE_WRITE,
                )
            };
            let err = if status == 0 { 0 } else { unsafe { *libc::__errno_location() } };
            if status == 0 {
                // [arena-prepare-window-30]: the pages are there, so skip the touching loop entirely. This is the difference
                // between one syscall and 511 page faults.
                // SAFETY: live window.
                unsafe { w_ptr.as_mut() }.touched = end;
            } else if err == ENOMEM {
                // [arena-prepare-window-31]: allocation failed, which is a real failure, not an unsupported kernel. Returns
                // with `standby` still set, so a later call resumes on this same window.
                return false;
            } else {
                // [arena-prepare-window-32]: anything else - `EINVAL` (22, measured above as what this kernel reports for a
                // populate-write against a mapping that cannot take it) being the common one below 5.14 -
                // latches the request off for the life of the arena. One failed experiment rather than one per
                // window.
                self.populate_write = false;
            }
        }

        // [arena-prepare-window-33]: touch one byte per unit, which is what actually faults the pages in. The C++ casts
        // `volatile byte *` so the compiler cannot delete a loop whose only effect is side effects on the
        // MMU; `write_volatile` is the same instrument. `add` rather than `offset` because the pointer is
        // derived from `base` and the arithmetic must stay inside the mapping on every iteration.
        // SAFETY: the region was backed above, so `[base, base + bytes)` is writable. Each store lands at
        // `touched * FIB_UNIT` with `touched < end <= units`, so it is inside that range, and the stride is
        // `FIB_UNIT` = one system page, so no store falls in a guard page.
        unsafe {
            let win = w_ptr.as_mut();
            while win.touched < end {
                core::ptr::write_volatile(win.region.base.add(win.touched * FIB_UNIT), 0);
                win.touched += 1;
            }
        }

        // [arena-prepare-window-34]: not full yet. A successful return that leaves `standby` holding this window and moves no
        // counter; the caller's next `prepare_window` continues from here rather than from phase 1.
        // SAFETY: live window.
        if unsafe { w_ptr.as_ref() }.touched < units {
            return true;
        }

        // [arena-prepare-window-35]: seed the free lists from the layout. Deviation 1 above is why the inventory is `None`: the
        // tree is still untracked until [arena-prepare-window-36], and `check_inv` ([arena-prepare-window-36]) would report the mismatch.
        // SAFETY: live window.
        let layout = unsafe { w_ptr.as_mut() }.layout;
        // SAFETY: live window.
        unsafe { w_ptr.as_mut() }.tree.init(None, layout);

        // [arena-prepare-window-37]: make the region findable, and undo everything if that fails.
        // SAFETY: the window is live and backed, and it outlives its publication in both directions - the
        // success path below links it into `windows`, the failure path unlinks then unbacks it.
        if !unsafe { crate::region::publish(&w_ptr.as_ref().region, true) } {
            // [arena-prepare-window-38]. Paired with the call above, and reached only because that call returned false, so the
            // region was never active; `publish(_, false)` is the C++'s own rollback and is a no-op write of
            // nulls over slots that already hold nulls in the in-reservation case.
            // SAFETY: the region is live, and this is the undo of the line above.
            unsafe { crate::region::publish(&w_ptr.as_ref().region, false) };
            // [arena-prepare-window-39]. `unback`'s precondition is that the region is not published and unreferenced; both hold
            // since publication just failed and nothing else has seen this window.
            // SAFETY: as above.
            unsafe { crate::region::unback(&w_ptr.as_ref().region) };
            // [arena-prepare-window-40]: recycle the object, drop the seam, report failure.
            // SAFETY: live window, not on any list.
            let win = unsafe { w_ptr.as_mut() };
            win.next = self.idle_window;
            self.idle_window = Some(w_ptr);
            self.standby = None;
            return false;
        }

        // [arena-prepare-window-41]: splice at the head of `windows`, doubly linked, exactly as `sync_ranks` links rank
        // lists but in the window's own `next`/`prev` pair.
        // SAFETY: live window.
        let win = unsafe { w_ptr.as_mut() };
        win.next = self.windows;
        if let Some(mut head) = self.windows {
            // SAFETY: `head` is the current list head, a distinct live window.
            unsafe { head.as_mut() }.prev = Some(w_ptr);
        }
        self.windows = Some(w_ptr);
        // [arena-prepare-window-42]: start accounting this window's free blocks into the arena's inventory. This is where `tracked`
        // flips ([arena-prepare-window-43]), and it is why `inventory` must never move: the tree holds no pointer (deviation
        // 1; [arena-prepare-window-44] explains the explicit-parameter design), but every later call has to name the same
        // array, which is what `NonNull`-handed arenas make possible.
        // SAFETY: `w_ptr` is the window just linked, and `self.inventory` is a distinct field of the arena that
        // owns it. No other borrow of `self` or of the window is live at this call.
        unsafe { w_ptr.as_mut() }.tree.track(None, Some(&mut self.inventory));
        // [arena-prepare-window-45]: the arena's rank lists take on this window's non-empty ranks. `previous` is 0 because the
        // window was just value-initialised, so its `next_rank`/`prev_rank` pairs are all null and it is on no
        // rank list - which also makes the call insensitive to a stale `tree.mask`.
        // SAFETY: `w_ptr` denotes the window linked above; it is not borrowed by the `track` call, which ended,
        // and `self.sync_ranks` cannot alias the window because the window is a separate mapping.
        let mask = unsafe { w_ptr.as_ref() }.tree.mask();
        self.sync_ranks(unsafe { &mut *w_ptr.as_ptr() }, 0, u32::from(mask));
        // [arena-prepare-window-46], in order. `window_count` and `retained_bytes` are plain: every site is owner-only, per
        // shape decision 2. The two `account`ed counters are read-modified, so the load and the release store
        // are not one step; that is accepted because there is exactly one writer (the owner thread), so only
        // foreign readers need the ordering, and plan §3 records the same decision for the other twelve sites.
        self.window_count += 1;
        // [arena-prepare-window-47]: the second `if constexpr`. Dead on this profile for the same measured reason as [arena-prepare-window-47]
        // and kept so the structure is auditable against the C++ instead of being silently absent.
        if const { HOT_ENABLED && RETAIN_BUDGET != 0 } {
            // SAFETY: live window.
            let win = unsafe { w_ptr.as_ref() };
            if win.retained {
                self.retained_bytes += win.region.bytes;
            }
        }
        let free = self.free_pages.load(Ordering::Relaxed);
        Self::account(&self.free_pages, free + units);
        // [arena-prepare-window-48]: the ladder steps up at most once per fully provisioned window and stops at 3.
        if self.next_layout < 3 {
            self.next_layout += 1;
        }
        // [arena-prepare-window-49] reads `w.bytes` after [arena-prepare-window-49], and nothing between them changes it.
        // SAFETY: live window.
        let backed = unsafe { w_ptr.as_ref() }.region.bytes;
        let mapped = self.mapped_bytes.load(Ordering::Relaxed);
        Self::account(&self.mapped_bytes, mapped + backed);
        // [arena-prepare-window-50]: the seam closes, and ownership of the window now rests entirely with `windows`.
        self.standby = None;
        true
    }

    /// Pre-touch the free-list supply so later grants come from an already-populated window, `advance_window`
    /// ([arena-prepare-window-51]).
    ///
    /// Upstream's only caller is reserve_run ([arena-prepare-window-52]), inside if constexpr (!__default_persistent_mode) if
    /// provisioned) ([arena-prepare-window-53]), which is U3. So this is deliberately not wired into the window path yet:
    /// calling it from `prepare_window` would be an invention. It lands here because U2 owns the function per the
    /// plan's U2 row, and because both early-outs read `standby`, which U2 also owns.
    ///
    /// `w` is a const reference upstream ([arena-prepare-window-54]) and only `pages_in_use` and `region.bytes` are read from it, so
    /// it stays `&Window` here and the read-only status becomes part of the signature. The arena itself has to be
    /// `&mut`, because [arena-prepare-window-55] calls `prepare_window`; a `&self` receiver with a raw-pointer cast to `&mut` would be
    /// UB the moment any caller held the arena immutably, so the signature names the mutability instead of hiding
    /// it. That is sound because windows are never stored inside `ArenaState` - `metadata` maps them separately -
    /// so a `&Window` argument cannot alias the `&mut self` receiver.
    ///
    /// Three exits, all of which must be preserved, because each is a *decision not to provision* and a version
    /// that fell through all three would map windows until the reservation was exhausted:
    ///
    /// 1. [arena-prepare-window-56] - `!standby && supply > next / units`. Stops as soon as the projected yield covers the demand
    ///    partway through the rank walk rather than after it.
    /// 2. [arena-prepare-window-57] - `!standby && supply > 2 && pages_in_use * 4 < bytes / FIB_UNIT`. Keeps provisioning going while
    ///    the window is still mostly untouched, and stops when the window is already well committed.
    /// 3. [arena-prepare-window-58] - the `prepare_window(batch)` tail, which is the whole point of the function.
    ///
    /// Both [arena-prepare-window-59] and [arena-prepare-window-59] read through `standby`, which is an `Option<NonNull<Window>>` here and therefore an
    /// `unsafe` dereference the borrow checker cannot check; the justification is at each read. `prepare_window` at
    /// [arena-prepare-window-60] can validly replace the `standby` this function just read, so both values are copied to locals before
    /// the call rather than held across it.
    ///
    /// # Wiring status, and why the suppression is `cfg_attr(not(test), ...)`
    ///
    /// Not yet reachable from production code: `reserve_run` ([arena-prepare-window-61]) is U3. The tests in `arena_test.rs` do call
    /// this, so the gap is test-only and the allow is narrowed to `cfg_attr(not(test), ...)`: on the lib test
    /// target `test` is set, the attribute drops away, and the lint runs for real against the module's callers.
    ///
    /// The narrowing was measured both ways, because the shape is easy to get backwards. `arena_test` is mounted
    /// `#[cfg(test)]` ([arena-prepare-window-62]), so its six calls exist only on the test target; that is precisely what
    /// makes the narrow form valid here and made it invalid when this attribute was first written, before those
    /// tests landed, at which point `cfg_attr(not(test), ...)` failed under
    /// `cargo clippy -p fibmalloc-core --lib --all-targets` with `warning: method advance_window is never used`
    /// attributed to `fibmalloc-core (lib test)`. A lib-only clippy run cannot see either case because `--lib`
    /// skips the test target; only `--all-targets` settles it.
    ///
    /// Keeping it unconditional would have been the quieter error, which is how the three stale allowances
    /// described at [`metadata`] and [`ArenaState::account`] survived until revision `65ddae0`: an unconditional
    /// `allow(dead_code)` keeps silencing a function after its last caller is deleted.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "no production caller yet: reserve_run's provisioning arm is gated on `provisioned`, \
            which no test path sets; arena_test.rs is the only caller that reaches it"
        )
    )]
    fn advance_window(&mut self, w: &Window, rank: u8, units: usize) {
        debug_assert!(units != 0, "advance_window: units comes from sizes[rank], which is never 0");
        // [arena-advance-window-1]: `__fib_layouts[standby ? standby->layout : next_layout].pages`. The standby's *own* layout, not
        // the arena's cursor, because a half-provisioned window is mid-ladder.
        let standby_layout = match self.standby {
            Some(sb) => {
                // SAFETY: `standby` only ever holds a window `prepare_window` mapped at [arena-advance-window-2] and has not
                // freed, and the U2 caller (`reserve_run`) is the owner thread, so the mapping is live.
                unsafe { sb.as_ref() }.layout
            }
            None => self.next_layout,
        };
        // `standby->layout` is only ever assigned from `next_layout` ([arena-advance-window-3]), and `next_layout` starts at
        // `NEXT_LAYOUT_INITIAL` (0 on this profile, since `PROVISIONED` measured false) and has two writers: the
        // [arena-advance-window-4] advance, which is explicitly clamped (`if ( next_layout < 3 )`), and `prepare_window`'s [arena-advance-window-4]
        // ladder walk, which is *not* clamped upstream and is bounded here by the `minimum_rank` precondition
        // assert in that function. So a reachable `next_layout` is 0..=3 unless `prepare_window` ran with a rank no
        // shape serves. The ladder has 4 entries ([arena-advance-window-5], four `__fib_layout` constructors), *not* `RANK_COUNT`
        // an earlier draft of this comment said 13, having taken the number from the rank tables instead.
        debug_assert!(
            standby_layout < LAYOUTS.len(),
            "advance_window: layout {standby_layout} is outside the {}-entry ladder",
            LAYOUTS.len()
        );
        let next = usize::from(LAYOUTS[standby_layout].pages);
        // [arena-advance-window-6]: the supply walk. `~0u << rank` becomes `u32::MAX << rank`, matching `rank_mask`'s width.
        // Upstream indexes `inventory` and `entries` by whatever `rank` and `countr_zero` produce and leaves the
        // out-of-range case undefined. The guards below keep it in range without changing what a well-formed
        // caller sees: `rank` comes from a run's rank and is bounded by `MAX_RANK` (12, since `RANK_COUNT` =
        // `MAX_RANK + 1` = 13), and `rank_mask` bits are bounded because `sync_ranks` only ever sets bit `i` for
        // `i = countr_zero(previous ^ current)` where both operands are a window's own `mask()` ([arena-advance-window-7], a
        // `u16` whose top set bit is at most `LAYOUTS[3].max_rank` = 12 - measured, not assumed).
        let mut supply = 0usize;
        let rank_idx = usize::from(rank);
        if rank_idx < RANK_COUNT {
            let mut bits = self.rank_mask & (u32::MAX << rank);
            while bits != 0 {
                let source = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                if source >= RANK_COUNT {
                    debug_assert!(
                        false,
                        "advance_window: rank bit {source} is outside the {RANK_COUNT}-entry tables"
                    );
                    continue;
                }
                supply +=
                    self.inventory[source] * usize::from(crate::topology::YIELDS[source][rank_idx]);
                // [arena-advance-window-8]. Note this is *inside* the loop: the walk stops at the first rank that covers demand.
                if self.standby.is_none() && supply > next / units {
                    return;
                }
            }
        } else {
            debug_assert!(
                false,
                "advance_window: rank {rank} is outside the {RANK_COUNT}-entry tables"
            );
        }
        // [arena-advance-window-9]: `w.bytes / __fib_unit` is the window's whole usable span in pages.
        if self.standby.is_none()
            && supply > 2
            && usize::from(w.pages_in_use) * 4 < w.region.bytes / FIB_UNIT
        {
            return;
        }
        // [arena-advance-window-10]. `standby->touched` is read again, and again is the live window the same argument covers. The
        // value is copied out because `prepare_window` below can replace `standby` entirely.
        let already_touched = match self.standby {
            Some(sb) => {
                // SAFETY: as above, and no `&mut` to the arena exists yet at this point.
                unsafe { sb.as_ref() }.touched
            }
            None => 0,
        };
        // Upstream subtracts unguarded ([arena-advance-window-11]). `touched` is only ever advanced to `end` within the standby's own
        // layout, so it cannot pass `pages` for a live standby; the assert names that as an invariant rather than
        // trusting it, because a release-mode underflow here would feed a huge `batch` to `prepare_window`.
        debug_assert!(
            already_touched <= next,
            "advance_window: standby touched {already_touched} exceeds its layout's {next} pages"
        );
        let remaining = next - already_touched;
        // [arena-advance-window-12]: "spread the first writes over the grants left at this rank". `micron::min`/`max` map
        // the inherent methods; the `64` and `2` literals are upstream's own caps on batch size.
        let batch = usize::min(64, usize::max(2, (remaining + supply) / (supply + 1)));
        // [arena-advance-window-13]. `minimum_rank` is 0 because upstream passes only the page count here; the ladder walk inside
        // `prepare_window` then starts from the arena's cursor, which is the state [arena-advance-window-14] just read.
        self.prepare_window(batch, 0);
    }

    /// Tear a window down and put its object on the idle list, `discard_window` ([arena-advance-window-15]).
    ///
    /// `recycle` is upstream's defaulted second parameter ([arena-advance-window-16]); Rust has no default arguments so callers name
    /// it. The three upstream call sites pass `false` for the destructor drain ([arena-advance-window-17]), `true` for the
    /// idle-window reclaim ([arena-advance-window-18]), and a propagated value from `free` ([arena-advance-window-18]).
    ///
    /// The statement order is the interesting part and is preserved exactly:
    ///
    /// 1. un-publish ([arena-advance-window-19]) before anything else, because [`crate::region::unback`] requires it.
    /// 2. `untrack_window` ([arena-advance-window-20]), gated on `!frozen`. This is what removes the window from every
    ///    `ranks[i]`, so it *must* precede the unmap: a rank head pointing at released address space is a live
    ///    use-after-free for the next `sync_ranks`, which writes through the head it finds there.
    /// 3. unlink from the `windows` list by identity ([arena-advance-window-21]).
    /// 4. hand the mapping to `spare` or release it ([arena-advance-window-22]), the only place `recycle` is read.
    /// 5. counters ([arena-advance-window-23]), then the idle push ([arena-advance-window-23]).
    ///
    /// Step 4 aliases the window's region into `spare` while the object still goes on `idle_window`, which looks
    /// like a double owner. It is upstream's own behaviour and it is safe here for a specific reason: nothing
    /// unbacks an idle window, and the next `prepare_window` that adopts `spare` clears it ([arena-advance-window-24]: assign
    /// `spare` in, `spare = {}`, set `touched`), mirrored below, before any window can point at those pages twice.
    ///
    /// # Safety
    ///
    /// `w` must be a live window currently linked in [`Self::windows`] - i.e. one `prepare_window` returned
    /// `true` for and nothing has discarded. Anything else breaks `untrack_window`'s precondition or
    /// corrupts the `windows` list through the identity unlink.
    ///
    /// `untrack_window` is written as a code span rather than an intra-doc link because it is `pub(crate)` while
    /// this method is `pub`: rustdoc warns on a public item linking to a private one, and the gate counts doc
    /// warnings as a violation regardless of `cargo doc`'s exit code. A link definition does not suppress it.
    ///
    /// `unsafe` rather than a safe function with a doc comment, because the unlink step dereferences `w.prev` and
    /// `w.next` as they stand: if either link is stale the function writes through a dangling pointer, which would
    /// be UB reachable from plain safe code. Upstream cannot express that distinction and simply trusts `windows`
    /// ([arena-advance-window-25]). The safety note above lists what a caller must guarantee.
    pub unsafe fn discard_window(&mut self, w: &mut Window, recycle: bool) {
        // The list-membership half of the precondition, debug-only because the walk is O(n). The liveness half is
        // what `untrack_window`'s `tracked` assertion covers.
        let target = NonNull::from(&*w);
        debug_assert!(
            {
                let mut found = false;
                let mut cur = self.windows;
                while let Some(p) = cur {
                    if p == target {
                        found = true;
                        break;
                    }
                    // SAFETY: the caller guarantees a live, consistently linked `windows` list.
                    cur = unsafe { p.as_ref() }.next;
                }
                found
            },
            "discard_window: the window is not in this arena's `windows` list"
        );
        // [arena-discard-window-1]. The return value is upstream's too and is likewise ignored: un-publishing a range that is
        // still in the reservation always succeeds, and the failure arms are about *activating*.
        // SAFETY: `w` is a live published window per the precondition, and this is the owner thread.
        let _ = unsafe { crate::region::publish(&w.region, false) };
        // [arena-discard-window-2]: a frozen window is outside the accounting and outside the rank lists already.
        if !w.region.frozen.load(Ordering::Relaxed) {
            self.untrack_window(w);
        }
        // [arena-discard-window-3]: plain doubly-linked unlink.
        match w.prev {
            // SAFETY: `prev` is a live window in this arena's list, by the same precondition.
            Some(mut p) => unsafe { p.as_mut().next = w.next },
            // [arena-discard-window-4]: `w` was the head.
            None => self.windows = w.next,
        }
        if let Some(mut n) = w.next {
            // SAFETY: as above, for the successor.
            unsafe { n.as_mut().prev = w.prev };
        }
        // [arena-discard-window-5]: "only trim may keep the backing", and only if the slot is free. `spare.base &&` is an
        // explicit null test because `base` is a raw pointer here.
        let bytes = w.region.bytes;
        if HOT_ENABLED
            && recycle
            && w.trim
            && !w.region.frozen.load(Ordering::Relaxed)
            && self.spare.base.is_null()
            && bytes == FIB_UNITS * FIB_UNIT
        {
            // `spare = w` is a region slice-assignment upstream; field-by-field here for the same reason
            // `prepare_window` gave for the reverse direction (`frozen` is an `AtomicBool`, so `Region` is not
            // `Copy`). `owner` is `Option<Owner>`, which *is* `Copy`, hence the direct assignments.
            self.spare.base = w.region.base;
            self.spare.bytes = w.region.bytes;
            self.spare.reservation = w.region.reservation;
            self.spare.direct = w.region.direct;
            self.spare.outside = w.region.outside;
            self.spare.owner = w.region.owner;
            self.spare.frozen.store(w.region.frozen.load(Ordering::Relaxed), Ordering::Relaxed);
        } else {
            // [arena-discard-window-6]. SAFETY: unpublished at step 1, untracked at step 2, and unlinked at step 3, so nothing
            // can reach this range through a lookup, a rank list or the window list.
            unsafe { crate::region::unback(&w.region) };
        }
        // [arena-discard-window-7].
        self.window_count -= 1;
        // [arena-discard-window-8]: the dead arm on this profile, kept for auditability, as at [arena-discard-window-8].
        // Collapsed into one condition (`clippy::collapsible_if`); upstream writes it as two nested `if`s, the
        // outer an `if constexpr`.
        if const { HOT_ENABLED && RETAIN_BUDGET != 0 } && w.retained {
            self.retained_bytes -= bytes;
        }
        // [arena-discard-window-9]: the exact inverse of `prepare_window`'s [arena-discard-window-9] credit, same `w.bytes`, read after the unback
        // because `unback` does not modify the region (measured: [arena-discard-window-10] only reads it).
        let mapped = self.mapped_bytes.load(Ordering::Relaxed);
        Self::account(&self.mapped_bytes, mapped - bytes);
        // [arena-discard-window-11]: the object goes back to the idle list with its links cleared by `untrack_window`
        // above; `next` is the only field that has to be re-pointed.
        w.next = self.idle_window;
        self.idle_window = Some(NonNull::from(w));
    }

    /// Detach a run from its class list. `unlink_run` ([arena-discard-window-12]).
    ///
    /// Returns whether a link was actually broken, i.e. `r.listed` at entry. Upstream returns `void`; the bool is
    /// a Rust-side addition so the tests can assert the idempotence guard fires, and U3b's callers can discard it.
    ///
    /// The five C++ statements map as follows. Order matters twice over: `r.prev` and `r.next` are each read
    /// before being cleared, and `listed` is cleared last so nothing below has to re-test it.
    ///
    /// | line | C++ | Rust behaviour |
    /// |---|---|---|
    /// | [arena-discard-window-13] | `if ( !r.listed ) return;` | the guard: unlinking a run that is not on a list is a no-op, not a corruption |
    /// | [arena-discard-window-14] | `r.prev ? r.prev->next = r.next : active[r.cls] = r.next` | a null `prev` means this run *is* the head, which is why the head is written rather than a neighbour dereferenced |
    /// | [arena-discard-window-15] | `if ( r.next ) r.next->prev = r.prev` | the tail case: no successor, so no back-pointer to fix |
    /// | [arena-discard-window-16] | `r.prev = r.next = nullptr` | both links cleared together |
    /// | [arena-discard-window-17] | `r.listed = false` | the membership bit follows the pointers |
    ///
    /// Clearing `prev`/`next` is what makes a sole-element list go back to a null head at [arena-discard-window-18] instead of
    /// leaving the run as its own successor.
    ///
    /// # Safety
    ///
    /// The two neighbours are reached through `as_mut()`. That is only sound while this arena owns them, i.e. no
    /// second `&mut Run` into the same list is live at the same time. Every caller obtains the run out of
    /// `active[r.cls]`, and the lists here are arena-owned, single-threaded under the gate, and acyclic, which is
    /// the same trust [`Self::list_run`] and U3b's eviction walk place in the links.
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "first production caller is U3b's release_run/evict path")
    )]
    pub fn unlink_run(&mut self, r: &mut Run) -> bool {
        if !r.listed {
            // [arena-unlink-run-1].
            return false;
        }
        let next = r.next;
        let prev = r.prev;
        match prev {
            // [arena-unlink-run-2]. Removing from the middle or the end: the predecessor adopts our successor, which is null
            // when this run was the tail, so the list terminates correctly either way.
            Some(mut p) => unsafe { p.as_mut().next = next },
            // [arena-unlink-run-3]. Removing the head, so the head becomes our successor. `cls` is not re-checked here the way
            // [`Self::list_run`] checks it: this branch only rewrites a slot that already named this run, so a
            // valid `listed` run implies a valid `cls` by construction. The [arena-unlink-run-4] index can still panic on a
            // corrupt `cls`, which is the intended failure - see `list_run` for why the value is bounded.
            None => self.active[usize::from(r.cls)] = next,
        }
        // [arena-unlink-run-5].
        if let Some(mut n) = next {
            unsafe { n.as_mut().prev = prev };
        }
        // [arena-unlink-run-6].
        r.prev = None;
        r.next = None;
        r.listed = false;
        true
    }

    /// Push a run onto the front of its class list. `list_run` ([arena-unlink-run-7]).
    ///
    /// Unconditional, exactly like the C++. There is no `listed` test, so calling this on a run that is already
    /// linked makes the run its own predecessor and drops the old head's prefix from the list. [`Self::unlink_run`]
    /// is the idempotent half; here the precondition belongs to the caller, and U3b's `release_run` satisfies it
    /// by unlinking first.
    ///
    /// | line | C++ | Rust behaviour |
    /// |---|---|---|
    /// | [arena-unlink-run-8] | `r.next = active[r.cls]` | the old head becomes our successor |
    /// | [arena-unlink-run-9] | `if ( r.next ) r.next->prev = &r` | the old head now points back at us; skipped when the list was empty |
    /// | [arena-unlink-run-10] | `active[r.cls] = &r` | we become the head |
    /// | [arena-unlink-run-11] | `r.listed = true` | the membership bit is set after the pointers, so no observer of `listed` can see a half-linked run |
    ///
    /// # Safety
    ///
    /// Same neighbour ownership as [`Self::unlink_run`], plus `r.cls < FIB_CLASSES`. The class byte comes from
    /// [`crate::runs::classes_by_size`], whose entries are `capacity / 32` ([arena-unlink-run-12]) over a table that
    /// stops at 4096 bytes, so a real value is at most 128 against a 129-entry array (`FIB_CLASSES`,
    /// [arena-unlink-run-13]) - the array is sized for the whole table, not for the four provisioned tiers. A `cls`
    /// outside that is a corrupt run: the debug assert names it and the early return keeps a release build from
    /// writing out of bounds.
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "first production caller is U3b's release_run path")
    )]
    pub fn list_run(&mut self, r: &mut Run) {
        debug_assert!(
            usize::from(r.cls) < FIB_CLASSES,
            "list_run: class {} is outside the {FIB_CLASSES}-entry active list",
            r.cls
        );
        if usize::from(r.cls) >= FIB_CLASSES {
            return;
        }
        // [arena-list-run-1].
        r.next = self.active[usize::from(r.cls)];
        // [arena-list-run-2].
        if let Some(mut n) = r.next {
            unsafe { n.as_mut().prev = Some(NonNull::from(&mut *r)) };
        }
        // [arena-list-run-3].
        self.active[usize::from(r.cls)] = Some(NonNull::from(&mut *r));
        r.listed = true;
    }

    /// Whether every published run in `w.runs[first..end]` is reclaimable. `can_reclaim` ([arena-list-run-4]).
    ///
    /// A subtree cannot be torn down while one of its runs is still reachable through a list the allocator hands
    /// out of, still draining, still quarantined, or still holding a live object. Those are four separate C++
    /// tests, in this order:
    ///
    /// | line | C++ | Rust behaviour |
    /// |---|---|---|
    /// | [arena-list-run-5] | `if ( !r.node ) continue;` | a run that was never published to the tree blocks nothing, so it is skipped rather than counted |
    /// | [arena-list-run-6] | `r.temporal \|\| r.retired \|\| quarantined[r.rank] == &r` | three blockers; the quarantine test is pointer identity against this exact run, not a value compare |
    /// | [arena-list-run-7] | `if constexpr ( __fib_provisioned ) if ( __fib_class_demand[r.cls] )` | see the demand note below |
    /// | [arena-list-run-8] | `if ( r.used ) for ( slot < r.slots ) if ( r.has(slot) )` | `used` is the cheap gate in front of a 128-slot scan |
    ///
    /// The `// NOTE: used includes cached slots` comment at [arena-list-run-9] is load-bearing and remains true here:
    /// [`Run::used`] counts slots handed out and not yet returned, which includes a slot resting in a magazine,
    /// and a remote free does not decrement it. That is why this function can be a pure read with no fence - the
    /// run stays un-reclaimable until its owner drains it, and [`Run::has`] is the acquire load paired with the
    /// release store in [`Run::set`].
    ///
    /// The demand branch at [arena-list-run-10] cannot fire in this build, and for two independent reasons: `__fib_provisioned`
    /// measures **false** on this profile ([arena-list-run-11], pinned at compile time by const _:  =
    /// assert!(!PROVISIONED,...) at [arena-list-run-12] because BYTES_PER_WORKER is 0 and the demand table is
    /// zero), *and* [`crate::config::CLASS_DEMAND`] is the all-zero default ([arena-list-run-13]). Upstream folds the
    /// arm out entirely under `if constexpr`. Ported unconditionally anyway so the predicate still matches the C++
    /// if provisioning is ever enabled, and because it costs one indexed load behind the `node` gate.
    ///
    /// `end` is clamped to the run array and an empty range returns `true`, matching the vacuous C++ loop: a
    /// caller that computes a zero-width span gets "reclaimable", not a failure.
    ///
    /// # Panics
    ///
    /// Never. Both indexes are bounded: `end` clamped to the run array, `cls` to `FIB_CLASSES - 1` for the demand
    /// read, the slot loop to [`crate::config::RUN_SLOTS`] against [`Run`]'s fixed `live` array, and `first` goes
    /// through `get()` so a caller passing `first > runs.len()` yields an empty iteration rather than a panic.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "only production caller so far is reclaim_for's whole-window scan, below, which \
            reserve_run reaches; discard_window/purge still have to reach it"
        )
    )]
    pub fn can_reclaim(&self, w: &Window, first: usize, end: usize) -> bool {
        for r in w.runs.get(first..end.min(w.runs.len())).unwrap_or(&[][..]) {
            // [arena-can-reclaim-1]. Node id 0 is the reserved nil sentinel ([arena-can-reclaim-1]), i.e. "not in the tree".
            if r.node == 0 {
                continue;
            }
            // [arena-can-reclaim-2]. An out-of-range rank cannot name a quarantine slot, so it cannot *be* the quarantined run;
            // reading it as un-quarantined matches every other `quarantined` reader, which only indexes ranks this
            // tree bounds (`sync_ranks` skips `i >= RANK_COUNT` at [arena-can-reclaim-3]).
            let quarantined = usize::from(r.rank) < RANK_COUNT
                && self.quarantined[usize::from(r.rank)]
                    .is_some_and(|q| q.as_ptr() == core::ptr::from_ref(r).cast_mut());
            if r.temporal || r.retired != 0 || quarantined {
                return false;
            }
            // [arena-can-reclaim-4]. Clamped rather than trusted, because `cls` is a raw `u8` and its 0..=128 range is an
            // emergent property of the size table, not a type-level guarantee this function can see.
            if crate::config::CLASS_DEMAND[usize::from(r.cls).min(FIB_CLASSES - 1)] != 0 {
                return false;
            }
            // [arena-can-reclaim-5]. The `used` gate first: a run with nothing outstanding has no live slot by construction
            // so the acquire loads are skipped entirely.
            if r.used != 0 {
                let slots = usize::from(r.slots).min(crate::config::RUN_SLOTS);
                for slot in 0..slots {
                    if r.has(slot) {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// Push a run onto the front of its rank's parked list. `park` ([arena-can-reclaim-6]).
    ///
    /// This is the singly-linked half: `parked[rank]` is walked through `next` only, so there is no backward link
    /// to maintain here. The cost is that `park` overwrites the same `next` the class list uses, so a caller that
    /// parks a listed run corrupts both lists at once - detaching first is the caller's obligation, not this one's.
    ///
    /// | line | C++ | Rust behaviour |
    /// |---|---|---|
    /// | [arena-can-reclaim-7] | `const auto rank = r.rank;` | captured first, so the head write and the counter increment agree even if a caller mutates the byte meanwhile |
    /// | [arena-can-reclaim-8] | `r.next = parked[rank]` | the old head becomes our successor |
    /// | [arena-can-reclaim-9] | `parked[rank] = &r` | we become the head |
    /// | [arena-can-reclaim-10] | `++parked_count[rank]` | the count U3b's eviction compares against [`PARKED_LIMIT`] |
    /// | [arena-can-reclaim-11] | `r.parked = true` | the membership bit, set after the list is consistent |
    ///
    /// What `park` deliberately does *not* do, since U3b depends on the boundary: it does not unlink from `active`,
    /// does not clear `listed`, and does not enforce `parked_limit`. Upstream's caller `cache_whole` ([arena-can-reclaim-12])
    /// checks `parked_count[rank] == parked_limit` at [arena-can-reclaim-13] before calling this at [arena-can-reclaim-13], and that limit test is
    /// a U3b function. A run can therefore be both `listed` and `parked` if a caller parks it without unlinking -
    /// upstream has the same hole and closes it at the call sites, not here.
    ///
    /// Returns `false` and changes nothing for an out-of-range rank. Upstream would index off the end of both
    /// arrays, and `rank` is a raw `u8` this function cannot assume was normalised.
    ///
    /// The counter increment is saturating rather than wrapping: a `parked_count` that wraps to a small value
    /// silently agrees with neither the list length nor the limit test, which is worse than a stalled count.
    /// Unreachable unless the list is already corrupt, since the limit is 256 and the counter is 32-bit.
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "first production callers are U3b's cache_whole/release_run")
    )]
    pub fn park(&mut self, r: &mut Run) -> bool {
        let rank = usize::from(r.rank);
        if rank >= RANK_COUNT {
            debug_assert!(
                false,
                "park: rank {} is outside the {RANK_COUNT}-entry parked arrays",
                r.rank
            );
            return false;
        }
        // [arena-park-1].
        r.next = self.parked[rank];
        // [arena-park-2].
        self.parked[rank] = Some(NonNull::from(&mut *r));
        // [arena-park-3].
        self.parked_count[rank] = self.parked_count[rank].saturating_add(1);
        // [arena-park-4].
        r.parked = true;
        true
    }

    /// Return one run's whole grant to the buddy tree, `release_run` ([arena-park-5]).
    ///
    /// The only path by which a page stops belonging to a run, so it is what every reclaim arm leans
    /// on: `reclaim_subtree` ([arena-park-6]), `reclaim_for` ([arena-park-6]), `reserve_run`'s parked-victim arm ([arena-park-6])
    /// `vacate_slot` ([arena-park-7]), `quarantine_run` ([arena-park-7]), three arms of `release` ([arena-park-7], [arena-park-7], [arena-park-7])
    /// and `freeze` ([arena-park-8]). The destructor is not one of them: `~__arena` ([arena-park-8]) calls
    /// `discard_window` per window, which reaches this through the runs it drops, not directly.
    ///
    /// # Why the window is an argument, not read from `r.window`
    ///
    /// Upstream writes `auto &w = *r.window;` ([arena-park-9]). This port takes `&mut Window` from the caller
    /// for two independent reasons:
    ///
    /// - [`Run::window`] is `Option<NonNull<Window>>` ([arena-park-10]) and is written in exactly one place
    ///   [`Self::reserve_run`] ([arena-park-11]). Every other run - hand-built, magazine-held, or a page never
    ///   granted - has `None`, and the write is never undone, so the field cannot distinguish a live grant from
    ///   a released one either. Reading it here would panic on the `None` cases and be uninformative on the
    ///   released one, in code that looks correct.
    /// - [`Run::set`] made the same choice a phase earlier and documented it ([arena-park-12]):
    ///   passing the window "makes the write explicit and lets the borrow checker confirm the window
    ///   is live". `release_run` needs that more than `set` does, because it writes `w.start[..]`,
    ///   `w.tree`, `w.pages_in_use` and `w.runs_in_use`, and can then hand `w` to
    ///   [`Self::discard_window`], which can unmap the pages `r` lives on.
    ///
    /// Every upstream caller already has the window in scope (`reclaim_subtree` and `reclaim_for` take
    /// it as a parameter; `vacate_slot` and `freeze` reached `r` through it), so this costs nothing at
    /// the call sites and retires a field that is otherwise dead weight.
    ///
    /// # Ordering, which is load-bearing in three places
    ///
    /// 1. **Hints before any teardown** ([arena-park-13]). The comment at [arena-park-13] - "release_run clears
    ///    the page hints as it reclaims each run" - is why `evict` sweeps the whole table only in the
    ///    `Whole` case ([arena-park-14]): a partial eviction leaves the runs it does not reclaim
    ///    their hints stay valid because each run's own `release_run` cleared its entries. Moving this
    ///    loop after the `discard_window` call at the end would read the hints of a window whose pages
    ///    have gone back to the reservation.
    /// 2. **`w.start[..]` before `tree.release`** ([arena-park-15]). `start` is the publish channel: a
    ///    foreign thread does an acquire load on it ([arena-park-16]) to find the run for a page, and must never
    ///    see an index whose node has already rejoined the free lists. Release ordering kept.
    /// 3. **mask read before, mask read after** ([arena-park-17]). `sync_ranks` diffing the two is
    ///    precisely how a rank appears or vanishes from `ranks[]`. Same before/after pair as
    ///    prepare_window at [arena-park-18] (landed at [arena-park-18]).
    ///
    /// # Deviations, 1-3 forced by Rust, 4 forced by a stronger invariant
    ///
    /// 1. `Some(r_id) == ` replaces `== &r` ([arena-park-19], [arena-park-19], [arena-park-19]), where `r_id` is the identity handle
    ///    described under the signature: compared only, never dereferenced.
    /// 2. `micron::atom::store(&w.start[i], u16{0}, release)` becomes
    ///    `w.start[i].store(0, Ordering::Release)`; `start` is already `[AtomicU16; FIB_UNITS]`
    ///    ([arena-park-20]).
    /// 3. `r.node = 0` ([arena-park-21]) happens *before* the discard call rather than after it, so no borrow of
    ///    `r` is live across a step that can unmap its backing. Upstream can interleave freely; we
    ///    cannot, and the observable order is unchanged because nothing reads `r` after [arena-park-22].
    /// 4. **The inventory argument is keyed on `tracked`, not on `frozen`.** Upstream calls
    ///    `w.tree.release(r.node)` unconditionally ([arena-park-23]) and guards only the *accounting* on
    ///    `!w.frozen` ([arena-park-24]). Our [`crate::tree::FibTree::release`] takes
    ///    `Option<&mut Inventory>` and `check_inv` ([arena-park-25]) asserts `inv.is_some() == tracked`, so
    ///    the argument has to agree with the tree's own state or the assert trips. [`crate::tree::FibTree::tracked`]
    ///    is public ([arena-park-26]), so this reads it directly instead of inferring it - frozen is used
    ///    only where upstream uses it, for the sync, the credit and the discard test.
    ///
    ///    The two do coincide, and that is a proved property rather than a hope: `untrack_window` has
    ///    exactly two callers upstream. `discard_window` invokes it `if ( !w.frozen )` ([arena-park-27])
    ///    `freeze(byte *)` runs `evict(w); untrack_window(w);` ([arena-park-28]) in its **window** branch
    ///    *before* `r->frozen = true` ([arena-park-29]); its other branch is `r->direct`, which has no window
    ///    therefore never reaches this function. So a window is tracked if and only if it is unfrozen, and
    ///    the `debug_assert` below states that link so a future `freeze` port cannot break it silently.
    ///
    /// # Out-of-range indices are skipped, never folded
    ///
    /// Three of the steps below index by a value this function cannot trust: `r.node` (a `u16` the tree
    /// wrote), `r.cls` and `r.tier` (both raw `u8`, [arena-park-30], [arena-park-30]). Each is debug-asserted and
    /// on failure in release, **that one step is skipped**. None of them is wrapped with `%`:
    ///
    /// - folding `r.node` would `tree.release` a *different* node than the one this run holds, which
    ///   corrupts the buddy lists twice over (the wrong block is freed, the right one is leaked). A
    ///   skipped release leaks one block and corrupts nothing.
    /// - folding `r.cls` would clear another class's [`Self::vacant`] entry, which is exactly the
    ///   cross-class aliasing [`Self::list_run`] refuses to perform. Skipping is not merely safer here,
    ///   it is *correct*: `vacant` is only ever indexed by a real class, so a run whose `cls` is out of
    ///   range cannot be in it, and there is nothing that needs clearing.
    /// - folding `r.tier` would credit the wrong tier, so the sum of `tier_bytes` silently drifts. No
    ///   option is good - skipping leaks the credit, folding misattributes it - and neither is chosen
    ///   for correctness; both avoid the write past the end of a five-element array, which is what
    ///   actually matters. `runs::tier`'s five arms ([arena-park-31]) make the case unreachable.
    ///
    /// `units` is *not* clamped for the same reason it is not validated: `sizes[node.rank]` indexes a
    /// table of `SIZES_LEN` = 16 ([arena-park-32]) entries while `MAX_RANK_LIMIT` is 12 ([arena-park-32])
    /// and [arena-park-33] already asserts every node's `rank <= MAX_RANK_LIMIT` when the table is
    /// built. So `node.rank` cannot reach the last three slots, and the index is safe by construction
    /// rather than by anything this function does.
    ///
    /// # `units` come from the *node's* rank, never from `r.rank`
    ///
    /// [arena-park-34] reads `nodes[r.node].rank` and takes `sizes` of *that*. A run's own `rank` normally
    /// agrees, but `park` puts a run in `parked[r.rank]` ([arena-park-35]) and `take_parked` removes from
    /// `parked[rank]` using its own argument ([arena-park-36]), while the tree keys
    /// the block by its node; if the two ever diverge the tree must win, because releasing the wrong span
    /// corrupts the buddy lists. So `r.rank` is deliberately not consulted here, and [`Self::park`]'s own
    /// bound guard is not a substitute for that choice.
    ///
    /// # The signature takes a page, not a `&mut Run`
    ///
    /// Upstream writes `release_run(__fib_run &r, ...)` and reaches the window through `r.window`
    /// ([arena-park-37]). Neither is possible here, for two *different* reasons, and both had to be settled before
    /// this could be called at all:
    ///
    /// - **Aliasing.** `r` is `w.runs[page]`, so a `(&mut Window, &mut Run)` pair is two overlapping
    ///   mutable borrows of one allocation: the caller could not write it, and a raw-pointer version would
    ///   be a stacked-borrows violation on top of the tree writes this function performs.
    /// - **`r.window` is written only on the grant path** in this port ([arena-park-38], assigned by
    ///   [`Self::reserve_run`] at [arena-park-39] and never cleared), so it is None for an un-granted page
    ///   cannot say whether a set one is still live. Reading it would panic or be uninformative, in code that
    ///   looks correct.
    ///
    /// So the window is a parameter and the run is addressed by page within it. Every upstream call site
    /// already has the page in hand - [arena-park-40], [arena-park-40] and `evict`'s loop at [arena-park-40] all get `r` from
    /// `w.runs[page]` inside a page loop - and the two that do not (`vacate_slot` [arena-park-41]
    /// `quarantine_run` [arena-park-42]) can recover it as `nodes[r.node].start`, which is the same value [arena-park-42]
    /// uses.
    ///
    /// # No pointer to the run is kept across a window access
    ///
    /// [`Self::unlink_run`] and `sync_ranks` both need to act while "the run" is still in scope, so
    /// some handle has to survive them. A pointer that outlives a later `&mut` access through `w` cannot
    /// survive it under Stacked Borrows: `sync_ranks(w, ..)` re-borrows the whole `Window`, invalidating any
    /// child tag pointed into `w.runs`, and the write at `r.node = 0` would then be through a dead pointer.
    /// The borrow checker does not see this because `w` and `self` are separate objects.
    ///
    /// So the only handle held across those calls is one that is **compared and never dereferenced** -
    /// pointer identity against the values already stored in `hints`/`hot`/`vacant`, which needs no tag to be
    /// live. Every actual read or write of the run takes a fresh borrow of `w.runs[page]` at its own point of
    /// use, which is also why `node`, `cls` and `tier` are read into locals up front.
    ///
    /// `Run::window` is populated for granted runs by [`Self::reserve_run`] ([arena-park-43]), so a caller that
    /// reaches a run without its page can read it. That is deliberately *not* how this port resolves the
    /// argument: the field is only ever written on the grant path, so a run a test parked directly has no
    /// window to name, and a parameter that works for both is easier to reason about than a field that works
    /// for one. Recorded so the signature is not mistaken for an oversight now that the field exists.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "only production caller so far is reserve_run's release arm, below, and reclaim_for's \
            release loop; park/teardown and discard_window still have to reach it"
        )
    )]
    pub fn release_run(&mut self, w: &mut Window, page: usize, discard_idle: bool) {
        if page >= FIB_UNITS {
            debug_assert!(false, "release_run: page {page} is outside the {FIB_UNITS}-page window");
            return;
        }
        // Identity handle for this run, used only for `==` against pointers already held elsewhere. It is
        // never dereferenced, so it stays legal across the `&mut Window` accesses further down.
        let r_id = NonNull::from(&mut w.runs[page]);
        let node_id = w.runs[page].node;

        // [arena-release-run-1]. `node_id == 0` is the "no run here" marker ([arena-release-run-1]) and every upstream caller
        // filters on it first ([arena-release-run-2], [arena-release-run-2], [arena-release-run-2]); releasing node 0 would hand back the forest
        // root's block, so it is refused rather than trusted.
        let nodes = &crate::topology::TOPOLOGY.nodes[..];
        debug_assert!(node_id != 0, "release_run: page {page} has no run (node 0)");
        if node_id == 0 || usize::from(node_id) >= nodes.len() {
            return;
        }
        let node = nodes[usize::from(node_id)];
        let units = usize::from(crate::topology::TOPOLOGY.sizes[usize::from(node.rank)]);
        let cls = usize::from(w.runs[page].cls);
        let tier = usize::from(w.runs[page].tier);

        // [arena-release-run-3], inside `if constexpr ( hot_enabled )`, which is *true* at this profile
        // (asserted in the layout-guards `const _: ()` block below, alongside `TRIM_THRESHOLD`). Two arms,
        // because a small slot can start on any page of the
        // run while a whole grant is only ever looked up by its first page - [arena-release-run-4] says so.
        if HOT_ENABLED {
            // [arena-release-run-5]: `reinterpret_cast<uintptr_t>(w.base) / __fib_unit + node.start`. `Window` has no
            // `base`; the region carries it, read the same way at [arena-release-run-6] and [arena-release-run-6]. Divided
            // by `FIB_UNIT`, not `PAGE_SIZE`, because hint indices are unit indices ([arena-release-run-7]).
            let first = (w.region.base as usize) / FIB_UNIT + usize::from(node.start);
            let pages = if cls != 0 { units } else { 1 };
            let me = Some(r_id);
            for i in 0..pages {
                // `hint_index` masks to `hint_count - 1` ([arena-release-run-8], the mask is [arena-release-run-8]), so this cannot
                // leave the table.
                let slot = hint_index(first + i) as usize;
                if self.hints.peek(slot).run == me {
                    *self.hints.slot(slot) = RunHint::EMPTY;
                }
            }
        }

        // [arena-release-run-9]: drop our hot slot. Whole-assignment is what `hot = {}` means; `HotSlot::default()` is
        // the same zero value used at construction ([arena-release-run-10]).
        if self.hot.run == Some(r_id) {
            self.hot = HotSlot::default();
        }

        // [arena-release-run-11]: the class's vacant-run pointer. `cls == 0` is upstream's falsy "unclassified" and is
        // load-bearing: index 0 of `vacant` ([arena-release-run-12]) is a real slot that must survive the
        // release of an unclassified run. An out-of-range `cls` clears nothing, per the note above.
        if cls != 0 && cls < FIB_CLASSES && self.vacant[cls] == Some(r_id) {
            self.vacant[cls] = None;
        }

        // [arena-release-run-13]: leave the class list if we are on it. The return value is upstream's too and is
        // ignored, because `unlink_run` reports only whether it detached anything. Fresh borrow of the
        // element, and `self`/`w` are separate objects, so the two mutable borrows do not overlap.
        if w.runs[page].listed {
            self.unlink_run(&mut w.runs[page]);
        }

        // [arena-release-run-14]: retract the publish array across the whole span, release-ordered. `node.start`
        // and `units` both come from the tree, so the range is inside `FIB_UNITS` by construction; the
        // clamps are belt-and-braces for a hand-built window in tests.
        let span_start = usize::from(node.start).min(FIB_UNITS);
        let span_end = (span_start + units).min(FIB_UNITS);
        // Slicing rather than indexing by a loop variable: same single pass over the node's span, and it
        // avoids the `clippy::needless_range_loop` finding that indexing here draws.
        for slot in &w.start[span_start..span_end] {
            slot.store(0, Ordering::Release);
        }

        // [arena-release-run-15]. Mask snapshot *before* the release, mirroring `prepare_window`'s [arena-release-run-15].
        let before = u32::from(w.tree.mask());
        // Deviation 4: `frozen` gates the sync, the credit and the discard, exactly as [arena-release-run-16] and [arena-release-run-16] do.
        let frozen = w.region.frozen.load(Ordering::Relaxed);
        // The tree's own state decides the inventory argument ([arena-release-run-17]), and deviation 4 records why
        // that agrees with `!frozen` rather than leaving it implicit.
        let tracked = w.tree.tracked();
        debug_assert!(
            tracked == !frozen,
            "release_run: tracked={tracked} but frozen={frozen}; freeze/untrack_window is the link \
             (`[c4]`, `[c5]`) and one of them has moved without the other"
        );
        if tracked {
            // SAFETY: `self.inventory` is a field of the arena, not of the window, so it keeps its
            // address across this call - the property [arena-release-run-18] records as the reason
            // `ArenaState` must never move, and the same borrow `prepare_window` hands to `track` at
            // [arena-release-run-19]. `w.tree` is a separate allocation, so `w` and `self.inventory` are not two
            // borrows of one object; see deviation 2 on prepare_window ([arena-release-run-20]).
            w.tree.release(Some(&mut self.inventory), node_id);
        } else {
            w.tree.release(None, node_id);
        }

        // [arena-release-run-21]: a frozen window is outside the rank lists and outside the accounting already.
        if !frozen {
            self.sync_ranks(w, before, u32::from(w.tree.mask()));
            let free = self.free_pages.load(Ordering::Relaxed);
            Self::account(&self.free_pages, free + units);
        }

        // [arena-release-run-22]. Both counters are `u16` ([arena-release-run-22], [arena-release-run-22]) and both go down by amounts
        // the grant itself added, so a borrow past zero means the bookkeeping was already wrong; the
        // saturating form is chosen for the same reason `park`'s count is ([arena-release-run-23]) - a
        // clamped counter stalls reclaim, a wrapped one can discard a window that still has runs on it.
        debug_assert!(
            usize::from(w.pages_in_use) >= units && w.runs_in_use >= 1,
            "release_run: window counters ({}, {}) cannot absorb a {units}-unit release",
            w.pages_in_use,
            w.runs_in_use
        );
        w.pages_in_use = w.pages_in_use.saturating_sub(units as u16);
        w.runs_in_use = w.runs_in_use.saturating_sub(1);

        // [arena-release-run-24]: the tier charge. `tier` is `u8` in `0..=4` by `runs::tier`'s five arms
        // ([arena-release-run-25], invariant recorded at [arena-release-run-25]); the skip makes that a
        // non-safety-critical assumption rather than a write past the end of five `AtomicUsize`s.
        debug_assert!(
            tier < self.tier_bytes.len(),
            "release_run: tier {tier} is not one of the five"
        );
        if tier < self.tier_bytes.len() {
            let charged = self.tier_bytes[tier].load(Ordering::Relaxed);
            let owed = units * FIB_UNIT;
            Self::account(&self.tier_bytes[tier], charged.saturating_sub(owed));
        }

        // [arena-release-run-26]: the run is void. This is what makes the `if ( r.node )` walks in `reclaim_for`
        // `evict` skip the page, so it must precede the discard. Deviation 3: before, not after. Fresh
        // borrow, not `r_id`: see the note on pointer lifetime above.
        w.runs[page].node = 0;

        // [arena-release-run-27]: the last run out can empty the window. The comparison is strict (`>`), which is the
        // difference between keeping and discarding the limit-th window; `WINDOW_LIMIT` is 9 at this
        // profile (asserted in the same layout-guards block). A frozen window is discardable at any count, since
        // reclaiming its pages is the whole point of freezing it.
        if discard_idle && w.runs_in_use == 0 && (frozen || self.window_count > WINDOW_LIMIT) {
            // SAFETY: `w` is a live window linked in `self.windows`, which is the same precondition
            // discard_window states at [arena-release-run-28]; the caller reached r through it.
            // No borrow of `r` survives to here - `r.node` above was the last touch.
            unsafe { self.discard_window(w, true) };
        }
    }

    /// Forget every reference this arena holds to `w`, `evict` ([arena-release-run-29]).
    ///
    /// This is the half of retirement that makes a window safe to unmap. [`Self::release_run`] returns a
    /// run's grant to the buddy tree; `evict` removes the *pointers*, and both are needed. A window can be
    /// fully coalesced in the tree and still be named by a magazine slot or a `vacant` entry, and the next
    /// allocation then writes to unmapped memory. Upstream's callers are all whole-window:
    /// `reclaim_for` ([arena-release-run-30]), `freeze` ([arena-release-run-30]), `purge` ([arena-release-run-30]). The one partial caller is
    /// `reclaim_subtree`'s `evict<false>(w, node.start, end)` ([arena-release-run-31]), which is not reachable yet because
    /// `reclaim_subtree` is U4 - the partial form is ported now so the shape is settled before then.
    ///
    /// # The predicate is the one real departure, and it is forced
    ///
    /// Upstream tests `r->window == &w` ([arena-release-run-32]). `Run::window` exists ([arena-release-run-32]) but is written in one
    /// place only, [`Self::reserve_run`] at [arena-release-run-33]. A port written against that field would compare
    /// `None` for every run that never went through `reserve_run` - which includes every run a test builds - and
    /// would evict nothing at all; the worst available failure mode, since the allocator keeps working and the
    /// first teardown faults. The alternatives were considered and rejected:
    ///
    /// - Populating the field first, which `reserve_run` now does, still leaves it `None` for the hand-built
    ///   and magazine runs this function is called on, and stale for a run whose window was discarded after
    ///   release. A field that looks authoritative but is only correct on one path is worse than no field,
    ///   because the `==` test reads as a complete check.
    /// - Slot containment is a layout fact rather than a convention: a window owns exactly one run per unit,
    ///   `runs: [Run; FIB_UNITS]` ([arena-release-run-34]), so `p` is in `w` iff `p == &raw w.runs[i]` for some `i`.
    ///   It cannot go stale, because nothing has to remember to maintain it.
    /// - Containment is also the only question that *can* be answered for a magazine slot, where `node` may
    ///   already be zeroed while the pointer survives.
    ///
    /// The revisit that `reserve_run`'s arrival called for was done, and containment stays. The field is now
    /// live for granted runs, but it still cannot answer the question this function asks: for an un-granted or
    /// hand-built page it is `None`, and once set it is never cleared, so a released run goes on naming its
    /// window. Containment is the same test with neither gap, which is the property the bullet above calls a
    /// layout fact rather than a convention. Where the field *is* live the two agree, and `evict`'s own page
    /// loop asserts exactly that over every slot ([arena-release-run-35]).
    ///
    /// # `template<bool Whole>` becomes a runtime argument
    ///
    /// `Whole` picks the extent at compile time ([arena-release-run-36]) and drops one branch from each caller. A Rust
    /// const generic would need unstable `const { bool }`, and the difference is two comparisons, so the
    /// parameter is `whole: bool`. C++'s defaults are not hidden behind a wrapper: [arena-release-run-37]'s
    /// `first = 0, end = 0` and [arena-release-run-38]'s `Whole = true` are all stated at each callsite, so a partial
    /// eviction cannot be written by accident and a whole one cannot be mistaken for a partial one.
    ///
    /// `end` is ignored when `whole` because [arena-release-run-39] overwrites it, and `first` is ignored entirely because
    /// the range test is short-circuited by `Whole ||`. Both are still required parameters, to give the
    /// partial form somewhere to put its arguments.
    ///
    /// # Ordering, and the one place the walk must not be merged
    ///
    /// Pass order is upstream's: hot ([arena-release-run-40]), hints ([arena-release-run-40]), magazines ([arena-release-run-40]), page walk ([arena-release-run-40])
    /// temporal ([arena-release-run-41]). Two things genuinely cannot move:
    ///
    /// 1. **`run.next` is read after the unlink, not before.** `unlink_run` nulls it ([arena-release-run-42])
    ///    and the parked splice ([arena-release-run-43]) reads it, so the unlink sits between the two in upstream and a
    ///    reordering here would quietly change what a caller bug does. The note above the splice covers why
    ///    that is not just a style point.
    /// 2. **The page walk does not consult `classify`.** Upstream writes `for ( page = first; page < end;
    ///    ++page) ([arena-release-run-44]) and trusts the range, and that is *not* the same predicate as inside: inside
    ///    also requires window membership, which for a slot of `w` is automatic. Folding the test in would be
    ///    harmless for the whole form and wrong for the partial one, where the range test is suppressed by
    ///    `Whole ||` everywhere else and `first..end` is the only thing naming the extent.
    ///
    /// Upstream's comment at [arena-release-run-45], "release_run clears the page hints as it reclaims each run", sits above
    /// a function that never calls `release_run`. It is a note about why the purge below is safe to do
    /// unconditionally, not a description of what follows it.
    ///
    /// # Failure handling
    ///
    /// Nothing here can fail: every removal is an independent slot write, with no allocation and no unmap,
    /// so there is no partial state and no error to return. Every index that a corrupted run could move goes
    /// through `get_mut`, deliberately, including where the value "cannot" be out of range - `purge` runs on
    /// windows being abandoned, and an out-of-range `cls` or `rank` there must skip an entry rather than
    /// index past an array. That is stricter than upstream, which is undefined behaviour on the same input.
    ///
    /// # Complexity
    ///
    /// O(`end - first` + `CLASS_MAGAZINES`) for the passes this window drives, plus O(`HINT_COUNT`) for the
    /// whole-form hint purge ([arena-release-run-46]), which is a full-table sweep by design. The `vacant` and `quarantined`
    /// clears are single identity tests ([arena-release-run-47]), not searches. The parked splice ([arena-release-run-47])
    /// is the only linear-in-a-list step; `parked_limit` is 256 ([arena-release-run-48]), and `cache_whole` refuses to park
    /// past it ([arena-release-run-49]), so the walk is bounded even though nothing in *this* function enforces it.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "only production caller so far is reclaim_for's whole-window evict, below; \
            discard_window/purge are not wired yet"
        )
    )]
    pub(crate) fn evict(&mut self, w: &mut Window, whole: bool, first: usize, end: usize) {
        // [arena-evict-1]. The whole form takes the window's own extent and discards the caller's `end`.
        // `w.layout` is only ever assigned a `next_layout` that cleared the ladder bound in
        // prepare_window ([arena-evict-2]), so the index is in range for any live window; the guard keeps
        // a hand-built or corrupted window from panicking inside a teardown path.
        let end = if whole {
            LAYOUTS.get(w.layout).map_or(FIB_UNITS, |l| usize::from(l.pages))
        } else {
            end
        };
        let base = w.runs.as_ptr();
        let stride = size_of::<Run>();

        // [arena-evict-3], with membership from the slot index instead of the never-assigned `r.window`.
        //
        // The range test is done on the unsigned difference, matching `unsigned(x - first) < end - first`
        // at [arena-evict-4]: `wrapping_sub` reproduces C++'s modular arithmetic, which is what makes a `page`
        // below `first` come out false rather than panicking. `end - first` can itself underflow when a
        // caller passes `end < first`, and in C++ that wraps to a huge extent that admits every page. The
        // port keeps that, because an empty range would silently skip eviction and a full one faults loudly.
        let classify = move |p: NonNull<Run>| -> bool {
            let offset = (p.as_ptr() as usize).wrapping_sub(base as usize);
            if offset >= stride * FIB_UNITS || !offset.is_multiple_of(stride) {
                return false;
            }
            whole || (offset / stride).wrapping_sub(first) < end.wrapping_sub(first)
        };

        // The hot slot, [arena-evict-5]. The guard is `hot.run`, *not* `hot.available`: a run can be hot
        // with nothing checked out of it, and it still has to be forgotten. `available` only selects the
        // `used`/`vacant_bits` update ([arena-evict-6]); `hot = {}` then resets all four members together
        // ([arena-evict-7]), which is `HotSlot::default()`.
        //
        // Upstream does not unlink the run from its class list here, and does not need to: `unlink_run`
        // ([arena-evict-8]) tests `listed` and returns, and `list_run`/`vacate_slot` rewrite the links on the next
        // push. So the reset leaves a run that is still linked but no longer hot, which is a state the list
        // tolerates. The port matches that rather than "improving" it: adding an unlink here would make the
        // hot path differ from upstream's for no observable gain, and `unlink_run` already no-ops for a run
        // that is not `listed`.
        if let Some(mut hr) = self.hot.run
            && classify(hr)
        {
            if self.hot.available {
                let slot = usize::try_from(self.hot.slot).unwrap_or(usize::MAX);
                // SAFETY: `hr` is a live run - it is in some window this arena still tracks, and the
                // phase-4 invariant is that a cached run outlives the eviction pass. `available` is set
                // alongside `slot` at every writer ([arena-evict-9], [arena-evict-9], [arena-evict-9], [arena-evict-9]), so `slot` is one
                // this run actually holds; the bound is a corruption guard, not part of the contract.
                //
                // `used` decrements with `wrapping_sub` because [arena-evict-10] is `--hot.run->used` on an
                // unsigned field with no guard. Wrapping keeps a bookkeeping bug visible as a run that
                // now looks maximally busy, where a panic would hide it inside a teardown path.
                let r = unsafe { hr.as_mut() };
                debug_assert!(
                    slot < crate::config::RUN_SLOTS,
                    "evict: hot.slot {slot} is out of range"
                );
                r.used = r.used.wrapping_sub(1);
                if slot < crate::config::RUN_SLOTS {
                    r.vacant_bits[slot / 64] |= 1u64 << (slot % 64);
                }
            }
            self.hot = HotSlot::default();
        }

        // [arena-evict-11]. Upstream writes `if constexpr ( hot_enabled && Whole )`; `HOT_ENABLED` is a
        // compile-time constant here too and the file's precedent for that shape is `if const { ... }`
        // ([arena-evict-12]), but whole is a runtime value, so the pair is a plain `&&`. A whole-window
        // eviction purges the *entire* hint table, including entries naming runs in other windows: the
        // table stores a page tag and a run pointer and nothing that identifies a window, so it cannot
        // say which hints are stale. Dropping them all is the conservative direction - losing a hint
        // costs a re-lookup, keeping a wrong one costs a fault into an unmapped sheet.
        if whole && HOT_ENABLED {
            self.hints.clear_all();
        }

        // [arena-evict-13]. `Magazine::evict` takes `impl Fn` by value ([arena-evict-13]), so classify is moved into
        // each magazine rather than borrowed; it is `Copy` - it captures only integers and one pointer - which
        // is what lets the same closure serve every magazine and still be live for the passes below.
        //
        // This pass has to come before the page walk, for a reason unrelated to borrows: `Magazine::evict`
        // writes `used` and `vacant_bits` through the run pointers it holds ([arena-evict-14]), so it
        // needs those runs still intact, and the page walk is what starts clearing run state.
        for m in self.recent.iter_mut() {
            m.evict(classify);
        }

        // [arena-evict-15]. The page walk, over the extent and not over the whole array: for the whole form
        // `end` is the layout's page count, so a window never touches pages it never committed.
        //
        // Upstream reads `r.listed`, `r.parked`, `r.cls` and `nodes[r.node].rank`, and this port must read
        // them before calling `unlink_run`, because that call clears `listed` and nulls both links
        // ([arena-evict-16]). C++ has the same exposure and dodges it by hoisting the rank only.
        // Tripwire for the interim deviation above, not a correctness check for this function. `reserve_run`
        // now writes the field ([arena-evict-17]), so this is live: any run that reaches evict carrying a
        // `window` other than the one whose array holds it fires here, rather than leaving slot containment
        // and `r.window == &w` ([arena-evict-18]) quietly disagreeing until teardown. Runs that never went through
        // `reserve_run` are still `None`, which the `is_none()` arm accepts - that is the population the
        // substitution is standing in for.
        debug_assert!(
            (0..FIB_UNITS).all(|q| {
                let slot = &w.runs[q];
                slot.window.is_none() || slot.window == Some(NonNull::from(&*w))
            }),
            "evict: a run in `w.runs` carries a `window` that is not `w`. Slot containment is standing in \
             for `r.window == &w` ([c6]) and the substitution is only sound while the field names \
             the owning window - see the deviation note above this function"
        );
        let nodes = &crate::topology::TOPOLOGY.nodes;
        for page in first.min(FIB_UNITS)..end.min(FIB_UNITS) {
            let Some(run) = w.runs.get_mut(page) else {
                continue;
            };
            // [arena-evict-19]. A zero `node` is the "no run here" marker ([arena-evict-19], `FIB_NIL == 0` at
            // [arena-evict-20]), so an unreserved slot is skipped. Every upstream caller filters on it the
            // same way ([arena-evict-21], [arena-evict-21]).
            if run.node == 0 {
                continue;
            }
            // Pointer identity for the slot tests, derived from the array base rather than from `&run`:
            // `run` is already a `&mut` into this element, and the value is only ever compared by address,
            // never read or written through. Same arithmetic as `classify`, so `p` is by construction the
            // address that maps back to `page`.
            //
            // SAFETY: `base` addresses a non-empty array of a sized type so it is non-null, and `page` is
            // below `FIB_UNITS` because the loop range is clamped, so the offset is in bounds. The cast to
            // mutable is sound because `w` is `&mut` here; `base` itself stays a `*const` because every
            // other use of it is an address comparison that must not imply write permission.
            let p = unsafe { NonNull::new_unchecked((base as *mut Run).add(page)) };
            // The rank comes from the node, as upstream does at [arena-evict-22], not from `run.rank`. They agree for
            // any run `reserve_run` produced - it sets `r.rank = rank` ([arena-evict-23]) from the value it took out
            // of the tree at [arena-evict-24] - but the tree is what has to stay consistent, so its record wins. Same
            // choice and same reasoning as `release_run` at [arena-evict-25].
            let rank = match nodes.get(usize::from(run.node)) {
                Some(n) => usize::from(n.rank),
                None => continue,
            };
            // Order is upstream's: unlink ([arena-evict-26]) then splice ([arena-evict-26]). It matters more here than the
            // code shows, because `active` and `parked` are *different* lists that share one `next` field,
            // and `unlink_run` nulls it. So if a run were ever both `listed` and `parked`, the unlink would
            // destroy the parked chain before the splice could walk it, and the splice would then walk off
            // the end of a list whose head no longer leads to it.
            //
            // That state is unreachable in upstream, and this is the evidence: `park` is called from
            // `cache_whole` ([arena-evict-27]) and from `reclaim` ([arena-evict-27]), and `cache_whole`'s three callers all test
            // `!r->cls` first ([arena-evict-28], [arena-evict-28], [arena-evict-28]) while `reclaim` reaches `park` only after the
            // `if ( r->cls )` block returns ([arena-evict-29], [arena-evict-29]). `list_run` in turn is called for classed runs
            // only ([arena-evict-30], [arena-evict-30], [arena-evict-30]). So a parked run has `cls == 0` and is never `listed`.
            //
            // [`Self::park`] documents that *its own* caller may park a linked run without unlinking
            // ([arena-evict-31]), which is the same hole upstream leaves and closes at the callsites instead.
            // Keeping upstream's order keeps the two implementations identical where they are observable;
            // swapping it would make a caller bug corrupt the parked list here and not there.
            if run.listed {
                self.unlink_run(run);
            }
            // [arena-evict-32]. The parked list is singly-linked through `next` alone, with no backward link
            // to lean on ([arena-evict-33]), so removal is a predecessor walk over that field.
            if run.parked {
                // Upstream's `while ( *link != &r ) link = &(*link)->next;` ([arena-evict-34]) assumes membership
                // dereferences unconditionally, so a run flagged `parked` that is not actually in the list
                // walks off the end into freed memory. The port stops at null and treats "not found" as "do
                // not splice": the flag is still cleared, so the run is forgotten either way, but
                // `parked_count` is not decremented for a removal that did not happen and no list head is
                // rewritten from a chain that was never walked.
                let mut link = self.parked.get(rank).copied().flatten();
                let mut prev: Option<NonNull<Run>> = None;
                let mut found = false;
                while let Some(cur) = link {
                    if cur == p {
                        found = true;
                        break;
                    }
                    // SAFETY: a parked list holds live runs, since `park` only links runs from a mapped
                    // window and nothing else splices them out.
                    prev = Some(cur);
                    link = unsafe { cur.as_ref() }.next;
                }
                if found {
                    // [arena-evict-35]. `run.next` is deliberately read *here*, after the unlink above, because that
                    // is where upstream reads it, and the difference is not cosmetic: if a caller ever did
                    // park a listed run, `unlink_run` would already have spliced `run`'s class-list
                    // neighbours using the parked chain as the replacement ([arena-evict-36]), and the
                    // damage is done before this line. Capturing `next` earlier would paper over that in
                    // this function while leaving the other list still wrong, which is worse than matching
                    // upstream exactly.
                    match prev {
                        Some(mut q) => unsafe { q.as_mut() }.next = run.next,
                        None => {
                            if let Some(head) = self.parked.get_mut(rank) {
                                *head = run.next;
                            }
                        }
                    }
                    // [arena-evict-37]. Saturating, because a count that has already gone wrong must not wrap down
                    // and then let `cache_whole`'s limit test ([arena-evict-38]) park without bound.
                    if let Some(c) = self.parked_count.get_mut(rank) {
                        *c = c.saturating_sub(1);
                    }
                }
                // [arena-evict-39]. Cleared whether or not the walk found the run, because `parked` is what
                // `__is_cached` ([arena-evict-40]) tests and the run is gone regardless of which list believed it.
                run.parked = false;
                // [arena-evict-41], but only on the found path. Upstream clears `next` unconditionally; for an
                // unfound run that `next` may be a live class chain, and nulling it would corrupt a list
                // this function has no claim on.
                if found {
                    run.next = None;
                }
            }
            // [arena-evict-42]. `cls` is 1-based and `vacant` has `FIB_CLASSES` entries, so `cls` indexes directly
            // zero means "whole grant, never in `vacant`" - upstream's guard is that same `r.cls &&`, which
            // is why the test is on the byte rather than on the slot.
            if run.cls != 0
                && let Some(slot) = self.vacant.get_mut(usize::from(run.cls))
                && *slot == Some(p)
            {
                *slot = None;
            }
            // [arena-evict-43]. Indexed by the node's rank, while [`Self::can_reclaim`] tests `quarantined[r.rank]`
            // ([arena-evict-44]). Upstream is inconsistent about which rank it uses at the two sites; the equality at
            // [arena-evict-45] is what makes that safe, and it is recorded rather than fixed so the divergence is
            // visible if `reserve_run` ever breaks it.
            if let Some(slot) = self.quarantined.get_mut(rank)
                && *slot == Some(p)
            {
                *slot = None;
            }
        }

        // [arena-evict-46], whole form only. The test is on the memo's *stored address* against the window's
        // mapping, `entry.ptr - w.base < w.bytes`, not on whether some slot holds that run. That catches a
        // memo naming an address inside the sheet whose run has already been released to the tree and so no
        // longer appears in `w.runs` anywhere the walk could find it.
        //
        // A null `ptr` survives, and that is correct rather than a miss: `wrapping_sub` against a non-null
        // base yields a huge offset, so an empty entry (`Chunk::EMPTY`, [arena-evict-47]) is not "stale".
        // Clearing empty entries too would be harmless but would also be a different function.
        //
        // The partial form leaves every memo alone, upstream's choice under `if constexpr ( Whole )`, and
        // the reason is that a partial eviction unmaps nothing: the address stays valid and the extent it
        // describes was never in question.
        if whole && w.region.bytes != 0 {
            let base_addr = w.region.base as usize;
            let bytes = w.region.bytes;
            for c in self.last_temporal.iter_mut() {
                if (c.ptr as usize).wrapping_sub(base_addr) < bytes {
                    *c = Chunk::EMPTY;
                }
            }
        }
    }

    /// Evict, de-account, then discard a whole window, `purge` ([arena-evict-48]).
    ///
    /// ```cpp
    /// evict(w);
    /// for ( auto &run : w.runs )
    ///   if ( run.node )
    ///     account(tier_bytes[run.tier], tier_bytes[run.tier] - usize(sizes[nodes[run.node].rank]) * __fib_unit);
    /// discard_window(w, recycle);
    /// ```
    ///
    /// The order is the function. [`Self::evict`] drops every cached, hinted and temporal reference to runs in
    /// this window; the loop then debits the tier accounting while the runs are still readable; only then does
    /// [`Self::discard_window`] un-publish and unmap. Debiting after the discard would read `node` and `tier`
    /// out of unmapped memory, and debiting before the evict would leave a magazine holding a run whose bytes
    /// have already been charged back to the tree.
    ///
    /// # Why the loop walks the whole array and not the layout extent
    ///
    /// `Window::runs` is `[Run; FIB_UNITS]`, matching `__fib_run runs[__fib_units]{}`
    /// ([arena-evict-49]), and the range-for covers all of it. [`Self::evict`] by contrast walks
    /// `first..end` with `end` taken from the layout ([arena-evict-50]), so the two loops deliberately cover different
    /// ranges. That is upstream's shape rather than a bound to tidy: an entry past the layout extent carries
    /// `node == 0` for any window this file produced, and the `run.node` guard is what makes the wider walk
    /// unobservable. Clamping it here would make the two functions agree at the cost of a difference from the
    /// C++ that nobody asked for, and a recycled window whose tail was written by a wider layout is exactly
    /// the case where the clamp would silently under-debit.
    ///
    /// # Callers, and why this has none yet
    ///
    /// Six sites call `purge`: `cache_slot` ([arena-evict-51]), `cache_whole` ([arena-evict-51]), `release` ([arena-evict-51])
    /// `__release_worker_cache` ([arena-evict-52]), `__hot_pop` ([arena-evict-52]) and `reset_page` ([arena-evict-52]). None of them exists in
    /// this crate yet, so `whole` is *not* one of them: it charges `tier_bytes` at [arena-evict-53] and hands the run
    /// straight to `hot`, but it never frees, and freeing is what reaches `purge`. Hence the dead-code allowance
    /// below rather than a caller.
    ///
    /// The plan assigns `purge` to U11, the freeze-and-purge unit spanning [arena-evict-54] to [arena-evict-54], and makes U12
    /// depend on U11, so this is U11 work pulled forward rather than U12 work. The plan's own caller table listed
    /// `vacate_slot` at [arena-evict-55]; that is wrong
    /// the line number is right - `vacate_slot` is [arena-evict-56] and never calls `purge`, while [arena-evict-56] falls
    /// inside `cache_slot` ([arena-evict-57]) - and it omitted `reset_page` altogether. Both are corrected there.
    /// Read the callsites from the source rather than from a table: the caller list is what decides whether a
    /// pulled-forward unit is load-bearing, and here it also decides the unit.
    ///
    /// # Safety
    ///
    /// `w` must be a live window currently linked in [`Self::windows`], the same precondition
    /// [`Self::discard_window`] states and forwards to. `purge` cannot weaken it: it unmaps the window.
    ///
    /// `recycle` is a required parameter rather than a default, per the convention recorded on
    /// [`Self::evict`]: upstream's `recycle = true` ([arena-evict-58]) is spelled at each callsite, and [arena-evict-58]
    /// [arena-evict-59] both pass `false`, so a hidden default would be wrong for a third of the callers.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "all six upstream callsites are unported; reachable from arena tests until then"
        )
    )]
    pub(crate) unsafe fn purge(&mut self, w: &mut Window, recycle: bool) {
        // [arena-purge-1]. The whole form: it clears the hint table and the temporal memos, which the partial form
        // leaves alone because a partial eviction unmaps nothing. `first`/`end` are inert in that form and are
        // passed as the caller's defaults would be.
        self.evict(w, true, 0, 0);

        // [arena-purge-2], one debit per run that still has a tree node. `node` is not zeroed by `evict`, which
        // is why the walk sees the same set of runs upstream's does.
        let nodes = &crate::topology::TOPOLOGY.nodes[..];
        let sizes = &crate::topology::TOPOLOGY.sizes[..];
        for run in w.runs.iter() {
            if run.node == 0 {
                continue;
            }
            // Out-of-range node reads as "no run here", matching [`Self::evict`], which skips the same way.
            let Some(node) = nodes.get(usize::from(run.node)) else {
                continue;
            };
            let Some(units) = sizes.get(usize::from(node.rank)).copied() else {
                continue;
            };
            let tier = usize::from(run.tier);
            // `tier` is `u8` and `tier_bytes` has five entries. The guard makes that a checked assumption
            // rather than an index past the end, and is the same shape `release_run` uses for the same field.
            debug_assert!(
                tier < self.tier_bytes.len(),
                "purge: tier {tier} is not one of the five"
            );
            if tier < self.tier_bytes.len() {
                let charged = self.tier_bytes[tier].load(Ordering::Relaxed);
                let owed = usize::from(units) * FIB_UNIT;
                Self::account(&self.tier_bytes[tier], charged.saturating_sub(owed));
            }
        }

        // [arena-purge-3]. Upstream's default `recycle = true` is not hidden here; the caller states it.
        //
        // SAFETY: the caller guarantees `w` is a live window currently linked in `self.windows`, which is
        // the precondition discard_window states ([arena-purge-4]) and this function forwards
        // unchanged. Nothing above can invalidate it: `evict` removes references to the window's *runs*,
        // never the window's own link in the list.
        unsafe { self.discard_window(w, recycle) };
    }

    /// Try to free enough runs to satisfy `rank`, `reclaim_for` ([arena-purge-5]).
    ///
    /// Walks the window list looking for a sheet the whole of which can be reclaimed, and
    /// releases all of its runs in place. This is the whole-window reclaim path; the partial
    /// path (`reclaim_subtree`, [arena-purge-6]) that reclaims one subtree is not ported because
    /// `SUBTREE_RECLAIM` is `false` in the shipped riscv64 profile and hard-asserted off at
    /// [crate::config::SUBTREE_RECLAIM] ([arena-purge-7]). Upstream's if constexpr
    /// (__fib_subtree_reclaim) at [arena-purge-8] is therefore a compile-time no-op, so the
    /// `continue` at [arena-purge-9] is unconditional here. This is represented by the comment at the
    /// call site rather than a dead call, so a later flip of the config constant shows up as a
    /// missing symbol instead of silently staying inert.
    ///
    /// Two independent budgets bound the walk, both from [arena-purge-10]:
    /// - `links` (8): the number of windows stepped over, decremented once per iteration in the
    ///   loop increment ([arena-purge-11]), so it also charges skipped windows. This is the traversal cost
    ///   ceiling, keeping a long free list from making allocation unbounded.
    /// - `candidates` (2): the number of windows that pass the eligibility filter at [arena-purge-12]
    ///   decremented only after a window is *not* skipped ([arena-purge-13]). This is the work ceiling.
    ///
    /// A skipped window consumes a `links` unit but not a `candidates` unit, so eight cold or
    /// oversized windows can exhaust the walk before two eligible ones are examined. That is
    /// upstream's behaviour and the port keeps it: `links` bounds how far we look, `candidates`
    /// bounds how hard we try.
    ///
    /// # Safety
    ///
    /// Requires the same window-list integrity as [`Self::discard_window`]: `self.windows` is
    /// either null or a chain of live, consistently linked, region-allocated windows, none of
    /// which is the borrow passed elsewhere. Windows are reached through `NonNull` and live in
    /// region memory, not inside `self`, so the `&mut Window` obtained here does not alias
    /// `&mut self`, which is what lets [`Self::evict`] and [`Self::release_run`] be called with
    /// both while the walk continues through `w.next`.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "first production caller is U3b's reserve_run, below; new_small and alloc_whole, \
            which are reserve_run's own callers, are U4"
        )
    )]
    pub(crate) fn reclaim_for(&mut self, rank: u8) -> bool {
        let mut cur = self.windows;
        let mut links: u32 = 8;
        let mut candidates: u32 = 2;
        // [arena-reclaim-for-1] `for ( auto *w = windows; w && links && candidates; w = w->next, --links )`.
        // The `w &&` test is the `while let`; `links && candidates` is the guard below; the
        // `w = w->next, --links` increment runs on every non-returning exit, i.e. each `continue`.
        while let Some(mut p) = cur {
            if links == 0 || candidates == 0 {
                break;
            }
            // SAFETY: `p` is a live window in this arena's list, by the function's precondition
            // (the same one [`Self::discard_window`] relies on for its own walk).
            let w = unsafe { p.as_mut() };

            // [arena-reclaim-for-2] eligibility filter. `w.layout` is only ever a `next_layout` that cleared the
            // ladder bound in [`Self::prepare_window`] ([arena-reclaim-for-3]), so it is in range for any
            // live window; the `.get` guard keeps a hand-built or corrupted window from indexing
            // past `LAYOUTS` - such a window is treated as skipped, which is the safe reading of
            // upstream's otherwise-undefined `__fib_layouts[w->layout]`.
            let Some(layout) = LAYOUTS.get(w.layout) else {
                cur = w.next;
                links -= 1;
                continue;
            };
            if w.region.frozen.load(Ordering::Relaxed)
                || w.trim
                || w.runs_in_use == 0
                || layout.max_rank < rank
            {
                cur = w.next;
                links -= 1;
                continue;
            }

            // [arena-reclaim-for-4]. Only an eligible window charges the work budget.
            candidates -= 1;
            // `pages` is the whole-window extent. Clamped to the run array length so the release
            // loop below cannot index past `runs` on a hand-built window; for any real layout
            // `pages` is already within `FIB_UNITS` and the clamp is inert. `can_reclaim` does its
            // own internal clamp, so passing the clamped value changes nothing there either.
            let pages = (usize::from(layout.pages)).min(w.runs.len());

            // [arena-reclaim-for-5]: whole-window reclaim is only possible if every live run passes
            // `can_reclaim`. If not, upstream's `reclaim_subtree` is a compile-time no-op
            // (`SUBTREE_RECLAIM == false`) and we move on.
            if !self.can_reclaim(&*w, 0, pages) {
                cur = w.next;
                links -= 1;
                continue;
            }

            // [arena-reclaim-for-6]. Whole-window evict: drop every cached/temporal reference to runs in this
            // window before the runs are actually released, so nothing later reaches a freed run.
            self.evict(w, true, 0, 0);
            // [arena-reclaim-for-7]. Release each real run (a set `node`, not the nil sentinel). The
            // loop re-reads `node` each step because `release_run` zeroes it, which is harmless
            // (already-released slots stay zero) and matches upstream's `if (auto &r = w->runs[i];
            // r.node)` filter exactly.
            for i in 0..pages {
                if w.runs[i].node != 0 {
                    self.release_run(w, i, false);
                }
            }
            // [arena-reclaim-for-8].
            return true;
        }
        // [arena-reclaim-for-9].
        false
    }

    /// Carve one grant of `rank` out of some window, `reserve_run` ([arena-reclaim-for-10]).
    ///
    /// This is the function that puts a run into existence, and therefore the only one that can fill in
    /// `Run::window` and `r.rank`. Both matter elsewhere: `evict` substitutes a containment test for
    /// `r->window == &w` ([arena-reclaim-for-11]) precisely because nothing set the field before now, and [`Self::park`]
    /// files a run under `r.rank` while [`Self::can_reclaim`] tests `quarantined[r.rank]` against the node's
    /// own rank ([arena-reclaim-for-12]) - an equality [arena-reclaim-for-12] is what guarantees.
    ///
    /// # Shape
    ///
    /// Three parts, in order:
    ///
    /// 1. [arena-reclaim-for-13] - is there already a grant at `rank` or above (`possible`)? If not, try to *create*
    ///    capacity two different ways: the parked-victim arm ([arena-reclaim-for-14]) and, only when
    ///    `hot_enabled`, a whole-window reclaim ([arena-reclaim-for-15]).
    /// 2. [arena-reclaim-for-16] - still nothing: map windows until there is. This is the only unbounded loop and the
    ///    only place a fresh window appears.
    /// 3. [arena-reclaim-for-17] - take a node out of the chosen window's tree and initialise the run that covers it.
    ///
    /// # Deviations, and why each is forced
    ///
    /// *Returning a handle.* Upstream returns `__fib_run *` into `w.runs[]`. A Rust `&mut Run` cannot outlive
    /// the `&mut Window` it came from, and windows are reached through `NonNull`, so the port returns
    /// `Option<NonNull<Run>>` - which is also what every other run-holding field here already uses
    /// (`parked`, `vacant`, `hot.run`).
    ///
    /// *The victim's window.* Upstream writes `release_run(*victim)` ([arena-reclaim-for-18]) and lets the callee read
    /// `*victim->window` ([arena-reclaim-for-19]). This port's [`Self::release_run`] takes the window as an argument, so the
    /// walk has to *find* it: each parked list spans every window, so `parked[i]` holds runs from arbitrary
    /// windows and the containing window must be located before the release. Containment is derived the same
    /// way evict derives it ([arena-reclaim-for-20]), from the run array's base address and stride
    /// rather than from the field.
    ///
    /// *Which parked run is the victim.* `parked[i]` is a plain `__fib_run *` head with no dummy node
    /// ([arena-reclaim-for-21], and `park` at [arena-reclaim-for-21] pushes the new run in front), so `parked[i]->next` at [arena-reclaim-for-21] is the
    /// **second** element, not the first. That is the mechanism behind the comment at [arena-reclaim-for-22]: `parked_count[i]
    /// < 2` guarantees the second element exists, and releasing it leaves the head parked. A version that took
    /// the head would break the "keep one grant" rule the loop exists to enforce.
    ///
    /// *`micron::countr_zero(possible)`* maps to `u32::trailing_zeros`. The index is safe without a guard:
    /// the loop only reaches [arena-reclaim-for-23] with possible != 0, and sync_ranks only sets bit i for i <
    /// RANK_COUNT ([arena-reclaim-for-24]), so a set bit always names an existing ranks entry. Upstream
    /// leaves the case undefined; here it is unreachable for a constructed arena and the bound is stated
    /// rather than assumed.
    ///
    /// *Out-of-range `rank`.* Upstream indexes `parked[i]` and `nodes[id].rank`-derived sizes with no bound
    /// check, so a `rank` above `max_rank` is undefined behaviour. `take` already refuses it ([arena-reclaim-for-25]
    /// returns `FIB_NIL`), so the loop at [arena-reclaim-for-26] is the only live risk: `prepare_window` would map windows
    /// forever for a rank no layout can hold. The guard is a `debug_assert` plus the ladder's own bound
    /// rather than a new failure mode, because every in-tree caller derives `rank` from a layout's
    /// `max_rank`.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "first production callers are new_small ([c7]) and alloc_whole ([c8]), both U4; \
            the run-list and cache functions that need a granted run are not landed yet"
        )
    )]
    pub fn reserve_run(&mut self, rank: u8) -> Option<NonNull<Run>> {
        debug_assert!(
            usize::from(rank) <= MAX_RANK as usize,
            "reserve_run: rank {rank} exceeds MAX_RANK {MAX_RANK}, so no layout can satisfy it"
        );

        // [arena-reserve-run-1] `unsigned possible = rank_mask & (~0u << rank)`: any window with a free block at `rank`
        // larger. `u32::MAX << rank` matches `rank_mask`'s width; the shift cannot overflow because `rank <=
        // 12 < 32` for every in-tree caller, and the assert above is what makes that a checked fact.
        let mut possible = self.rank_mask & (u32::MAX << rank);

        // [arena-reserve-run-2]. Nothing available, so make some.
        if possible == 0 {
            // [arena-reserve-run-3]: convert parked grants into free ones. Parking a whole grant keeps it *out* of its
            // window's tree, so releasing one puts blocks back and can lift `rank_mask`. The walk starts at the
            // requested rank and goes up, because a larger cached grant can satisfy a smaller request once it
            // is back in the forest.
            let mut i = usize::from(rank);
            while i < RANK_COUNT {
                // [arena-reserve-run-4]. `< 2`, not `< 1`: the second parked run is the victim and the head is kept.
                if self.parked_count[i] < 2 {
                    i += 1;
                    continue;
                }
                // [arena-reserve-run-5], the splice out of the second element. Borrowed as a copy of the pointer, not
                // held: [arena-reserve-run-6] mutates the run's own fields and its window.
                let Some(mut head) = self.parked[i] else {
                    // Reachable only from corruption: the count said two, so a head must exist. Refusing to
                    // release (rather than unwrapping) keeps a bad count from taking the whole grant path
                    // down with it; the walk simply finds nothing here.
                    debug_assert!(
                        false,
                        "reserve_run: parked_count[{i}] says {} but the list is empty",
                        self.parked_count[i]
                    );
                    i += 1;
                    continue;
                };
                // SAFETY: `head` is a live parked run - `park` only ever stores runs taken from a tracked
                // window (the push at [arena-reserve-run-7]) and the phase-4 invariant is that a parked run
                // outlives the arena entry that names it. The borrow ends at the copy, before anything is
                // mutated.
                let second = unsafe { head.as_mut() }.next;
                let Some(mut victim) = second else {
                    debug_assert!(
                        false,
                        "reserve_run: parked list {i} has a count of {} but one link",
                        self.parked_count[i]
                    );
                    i += 1;
                    continue;
                };
                // [arena-reserve-run-8] `parked[i]->next = victim->next`.
                // SAFETY: `head` as above, still live, and `victim` is the run behind it.
                unsafe { head.as_mut() }.next = unsafe { victim.as_ref() }.next;
                // [arena-reserve-run-9]. Unparking is a counter debit and the flag; the links were just rewritten.
                self.parked_count[i] -= 1;
                // SAFETY: `victim` is the run being released, live until `release_run` returns it to the tree.
                unsafe { victim.as_mut() }.parked = false;

                // [arena-reserve-run-10] `release_run(*victim)`. The window has to be found first, since this port's
                // `release_run` names it rather than reading `victim->window`.
                // SAFETY: `victim` addresses a `Run` inside some tracked window; the reads below are the
                // address and rank fields of a live run, and no mutable borrow is held across them.
                let v_rank = usize::from(unsafe { victim.as_ref() }.rank);
                let v_addr = victim.as_ptr() as usize;
                let mut released = false;
                let mut cw = self.windows;
                while let Some(mut cp) = cw {
                    // SAFETY: `cp` walks this arena's own window list.
                    let cwin = unsafe { cp.as_mut() };
                    let base = cwin.runs.as_ptr() as usize;
                    let offset = v_addr.wrapping_sub(base);
                    if offset < size_of::<Run>() * FIB_UNITS
                        && offset.is_multiple_of(size_of::<Run>())
                    {
                        self.release_run(cwin, offset / size_of::<Run>(), true);
                        released = true;
                        break;
                    }
                    cw = cwin.next;
                }
                // A parked run whose window is gone cannot be released, and [arena-reserve-run-11] has no answer for that
                // either (it would dereference a dangling `r.window`). Leaving `possible` unchanged means the
                // [arena-reserve-run-12] loop takes over; the debug assertion names the state instead of hiding it.
                debug_assert!(
                    released,
                    "reserve_run: parked rank {v_rank} run was in no tracked window"
                );

                // [arena-reserve-run-13]: recompute, then leave the loop **unconditionally**. Upstream releases at most
                // one victim per `reserve_run` call - the `break` is not guarded by `possible` - which is what
                // the comment at [arena-reserve-run-14] means by "keep one grant per rank so alternating sizes can reuse
                // both": converting the whole parked stock at once would empty the cache the next request
                // needs. If this release did not produce capacity, the [arena-reserve-run-15] reclaim arm and then the [arena-reserve-run-15]
                // window loop take over, in that order.
                possible = self.rank_mask & (u32::MAX << rank);
                break;
            }

            // [arena-reserve-run-16], `if constexpr (hot_enabled)`. True on this profile, so the arm is compiled in as a
            // runtime `if` rather than erased. `sizes[rank] > 8` is upstream's cheap test for "a grant this big
            // is worth a whole window": reclaiming discards every run in the target sheet, so it is spent only
            // on ranks that hold more than a few pages. The short-circuit is load-bearing, not cosmetic: a
            // small rank must not trigger a window teardown.
            //
            // `SIZES[usize::from(rank)]` would be the direct translation, but `rank` is a raw `u8` here and the
            // table is `MAX_RANK + 1` entries, so an out-of-range rank is skipped rather than indexing past it.
            if possible == 0
                && HOT_ENABLED
                && usize::from(rank) < crate::topology::TOPOLOGY.sizes.len()
                && crate::topology::TOPOLOGY.sizes[usize::from(rank)] > 8
                && self.reclaim_for(rank)
            {
                possible = self.rank_mask & (u32::MAX << rank);
            }
        }

        // [arena-reserve-run-17]. Still nothing: `prepare_window` maps a sheet big enough for `rank` (the ladder at
        // [arena-reserve-run-18] walks `next_layout` up until `max_rank >= minimum_rank`). A `false` return means the
        // reservation is exhausted, which is the only failure this function reports.
        while possible == 0 {
            if !self.prepare_window(FIB_UNITS, rank) {
                return None;
            }
            possible = self.rank_mask & (u32::MAX << rank);
        }

        // [arena-reserve-run-19] `auto &w = *ranks[countr_zero(possible)]`: the *smallest* adequate rank, not the requested
        // one. Taking from a larger window's tree splits blocks down and leaves the siblings in the forest,
        // so the choice is a fragmentation decision and not interchangeable with `ranks[rank]`.
        let chosen = possible.trailing_zeros() as usize;
        let Some(mut w_ptr) = self.ranks[chosen] else {
            debug_assert!(
                false,
                "reserve_run: rank bit {chosen} is set but ranks[{chosen}] is null"
            );
            return None;
        };

        // [arena-reserve-run-20]. `before` is read *before* the take, and the pair is what `sync_ranks` diffs. A
        // borrow-split rather than a copy, and it is legal for the same reason `reclaim_for`'s is: windows are
        // separately mapped from `ArenaState`, so `&mut Window` cannot alias `&mut self`.
        // SAFETY: `w_ptr` names a window on `ranks[chosen]`, which `sync_ranks` only populates for tracked
        // windows ([arena-reserve-run-21]), so it is live and in this arena's list.
        let w = unsafe { w_ptr.as_mut() };
        let before = w.tree.mask();
        // [arena-reserve-run-22] `w.tree.take(rank)` returns the node id, or `FIB_NIL` if the tree cannot satisfy the rank.
        // Upstream ignores the nil case here, because `rank_mask` was just shown to have a bit at or above
        // `rank` - which is exactly the invariant `sync_ranks` maintains between a window's `tree.mask()` and
        // its presence on a rank list. Taking the `Option` seriously and bailing is safer than trusting it,
        // and costs one branch on a path that is about to split nodes anyway.
        let id = w.tree.take(Some(&mut self.inventory), rank);
        if id == crate::config::FIB_NIL {
            debug_assert!(
                false,
                "reserve_run: ranks[{chosen}] advertises rank {rank} but its tree took nil"
            );
            return None;
        }
        let after = w.tree.mask();
        self.sync_ranks(w, u32::from(before), u32::from(after));

        // [arena-reserve-run-23]. Both read the *node*, not the requested rank, because that is what the C++ does. The
        // two agree by construction here: `take` ([arena-reserve-run-24]) loops until `source == want`, so the node it
        // hands back is always at `rank` exactly - a descent from a larger block ends on a node of the asked
        // size, never a bigger one. Reading the node is therefore a faithfulness choice, not a semantic
        // difference, and it is the robust one: the tree's own record is what has to stay consistent, so
        // deriving the extent from it matches [`Self::release_run`], which sizes the span the same way. `at`
        // is the page within the window.
        let nodes = &crate::topology::TOPOLOGY.nodes[..];
        let node = nodes[usize::from(id)];
        let units = usize::from(crate::topology::TOPOLOGY.sizes[usize::from(node.rank)]);
        let at = usize::from(node.start);
        // `at` indexes `w.runs` directly, as [arena-reserve-run-25] does. A window whose tree advertised a node past its own
        // extent would panic here rather than write outside the array, which is the loud failure: `init`
        // ([arena-reserve-run-26]) builds the forest from the layout's page count, so for any window this arena mapped
        // the index is in range by construction.

        // [arena-reserve-run-27]. Zero the slot, then fill the seven fields a grant needs. `r = {}` in C++ erases the
        // list links, the cached flags and `used`/`retired` along with everything else; `Run::new()` is the
        // same value-initialisation ([arena-reserve-run-28]), so the assignment is not merely convenient, it is what
        // prevents a recycled page from carrying a previous run's `parked`/`listed` flags into a new grant.
        let addr = w.region.base.wrapping_add(at * FIB_UNIT);
        let w_id = NonNull::from(&mut *w);
        // The reset and the field writes are one statement in the C++ ([arena-reserve-run-29]); kept adjacent here so
        // no reader has to check whether an intervening branch could observe a half-initialised run.
        let r = &mut w.runs[at];
        *r = Run::new();
        r.window = Some(w_id);
        r.trim = w.trim;
        r.node = id;
        r.rank = rank;
        r.address = addr;

        // [arena-reserve-run-30]: the window's own counters and the arena's page credit. `pages_in_use` moves by the
        // granted extent, not by 1, because a grant covers `units` pages - the same `units` that
        // [`Self::release_run`] debits at [arena-reserve-run-31], which is what makes the two counters net to zero
        // over a grant/release pair. Saturating for the same reason that function saturates: a wrapped
        // counter can make an empty window look loaded, or the reverse.
        debug_assert!(
            units <= usize::from(u16::MAX),
            "reserve_run: {units} units does not fit the u16 page counter"
        );
        w.runs_in_use = w.runs_in_use.saturating_add(1);
        w.pages_in_use = w.pages_in_use.saturating_add(units as u16);
        let free = self.free_pages.load(Ordering::Relaxed);
        Self::account(&self.free_pages, free - units);

        // [arena-reserve-run-32], `if constexpr ( !__default_persistent_mode ) if ( provisioned )`. `PERSISTENT_MODE`
        // is false on this profile ([arena-reserve-run-33]), so the outer test reduces to provisioned, which is a
        // runtime flag set by boot ([arena-reserve-run-34]). The order is upstream's and it matters: advance_window
        // reads `w.pages_in_use`, and [arena-reserve-run-35] has just raised it, so a call before the increment would project
        // a window as less committed than it is and provision more sheets than needed.
        if !PERSISTENT_MODE && self.provisioned {
            self.advance_window(w, rank, units);
        }

        // [arena-reserve-run-36]. The handle is taken last, after `advance_window`, because that call can link new windows
        // and re-rank this one; the address itself is stable either way (`runs` is an inline array of a
        // separately mapped window), but returning it after the final mutation of the window is the order
        // that leaves no borrow live across a call that takes `&mut self`.
        Some(NonNull::from(&mut w.runs[at]))
    }

    // - [arena-reserve-run-37], 470-481, 494-497, 536-549
    //
    // The `take_parked` chain, pulled forward from U4 into U3b: `take_parked` is the only consumer of
    // a parked run and it reaches `spill_hot` -> `store_slot` -> `vacate_slot`, so those three come
    // with it to close the dependency chain inside one build step rather than leaving a `TODO(U4)`
    // hole in the middle of U3. store_slot bottoms out in `Magazine::put` ([arena-reserve-run-38], already
    // shipped) and `vacate_slot` in `release_run`/`list_run` (both already landed above), so nothing
    // new state is introduced; the only new field reads are `r.magazine`, `r.used`, `r.retired`,
    // `r.vacant_bits` and `r.window`, all U1 storage.

    /// Return one run's grant to the tree by resolving its window from `r.window`, the form U3b
    /// needs when a caller reaches a run by pointer rather than by page.
    ///
    /// [`Self::release_run`] deliberately takes `(&mut Window, page)` instead of a `&mut Run`, for
    /// the two reasons spelled out at its own doc: aliasing, and the fact that `r.window` is `None`
    /// for a page that was never granted. Both reasons still hold here, but these callers *do* have a
    /// granted run in hand: `vacate_slot` ([arena-reserve-run-39]) and `quarantine_run` ([arena-reserve-run-39]) are reached only from
    /// the alloc/free paths, so `r.window` is populated by [`Self::reserve_run`] ([arena-reserve-run-40]).
    /// The page is recovered as `nodes[r.node].start`, the fallback `release_run`'s doc names for
    /// exactly these two call sites (the same value its [arena-reserve-run-41] uses).
    ///
    /// A run with no window is refused, not silently released: upstream dereferences `*r.window`
    /// ([arena-reserve-run-42]), which cannot be sound for a hand-built state, so the debug assertion names it.
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "production caller is vacate_slot, below; more paths in U4")
    )]
    fn release_run_for(&mut self, r: &mut Run, discard_idle: bool) {
        let Some(mut w_ptr) = r.window else {
            debug_assert!(
                false,
                "release_run_for: run at rank {} has no window; cannot resolve the sheet to release into",
                r.rank
            );
            return;
        };
        // `nodes[r.node].start` is the page within the window the run begins on. `r.node` is a `u16`
        // the tree wrote; node 0 is the null node and an out-of-range id names no node, so the release
        // is skipped (the same policy `release_run` applies to an out-of-range node). In range,
        // `start` is below `FIB_UNITS` by the ladder bound `release_run` relies on, so the page is safe.
        let nodes = &crate::topology::TOPOLOGY.nodes[..];
        let node_id = usize::from(r.node);
        if node_id == 0 || node_id >= nodes.len() {
            debug_assert!(false, "release_run_for: run node {node_id} is not a real node");
            return;
        }
        let page = usize::from(nodes[node_id].start);
        // SAFETY: `w_ptr` is `r.window`, which [`Self::reserve_run`] set to a live tracked window and
        // never clears, so it is in this arena's list. The `&mut Window` from `w_ptr` cannot alias
        // `&mut self`: windows are separately mapped from `ArenaState` (the standing `release_run`
        // argument), so `release_run`'s `(&mut self, &mut Window)` pair is a legal split here too.
        let w = unsafe { w_ptr.as_mut() };
        self.release_run(w, page, discard_idle);
    }

    /// Cache a freed slot in its run's magazine, or fall through to [`Self::vacate_slot`],
    /// `store_slot` ([arena-release-run-for-1]).
    ///
    /// ```cpp
    /// if ( !recent[r.magazine].put(p, r, slot) ) vacate_slot(r, slot);
    /// ```
    ///
    /// One line of substance. `Magazine::put` returns false when the pile is full, and that refusal
    /// is the whole condition: a full magazine means the slot is not cheaply cacheable, so it goes
    /// back to the run's own vacancy bitmap instead. The index is `r.magazine`, a raw `u8`
    /// ([arena-release-run-for-2]) against a CLASS_MAGAZINES-entry array; an out-of-range magazine cannot index
    /// `recent`, so the put is skipped and the slot is vacated, which is the correct handling for a
    /// run with no magazine rather than a fold onto a neighbouring class.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "production caller is spill_hot, below; take_slot adds the rest"
        )
    )]
    fn store_slot(&mut self, p: *mut u8, r: &mut Run, slot: usize) {
        let mag = usize::from(r.magazine);
        if mag < self.recent.len() {
            // [arena-store-slot-1]. `put` takes `&Run` for the run tag it stores in the cache slot; we hold
            // `&mut Run` and pass the shared reborrow.
            if self.recent[mag].put(p, &*r, slot) {
                return;
            }
        } else {
            debug_assert!(
                false,
                "store_slot: magazine {mag} is outside the {}-entry recent array",
                self.recent.len()
            );
        }
        self.vacate_slot(r, slot);
    }

    /// Return a single slot to its run's vacancy bitmap, re-listing the run if it became non-full,
    /// `vacate_slot` ([arena-store-slot-2]).
    ///
    /// ```cpp
    /// r.vacant_bits[slot/64] |= u64{1} << (slot % 64);
    /// if ( !--r.used && !r.retired ) {
    ///   if ( vacant[r.cls] && vacant[r.cls] != &r ) { release_run(r); return; }
    ///   vacant[r.cls] = &r;
    /// }
    /// if ( !r.listed ) list_run(r);
    /// ```
    ///
    /// The bitmap word is `slot / 64` over a two-word `[u64; 2]` ([arena-store-slot-3]), so a slot at
    /// beyond 128 is a logic error upstream shares; it is debug-asserted and, in release, skipped
    /// rather than folded, because indexing the wrong word would set another slot's bit.
    ///
    /// `!--r.used` is decrement-then-test on a `u16`, so a wrapping decrement followed by a zero test
    /// (underflow is a bookkeeping bug elsewhere; a debug panic would hide it behind a different
    /// failure and saturating would keep a wrong count, per the `Magazine::evict` precedent).
    /// `r.retired` is a `u16` count of slots awaiting reclaim ([arena-store-slot-4]), so upstream's
    /// `!r.retired` becomes `r.retired == 0`, the same zero test used at [arena-store-slot-5].
    ///
    /// The `vacant[r.cls]` arm is the substantive one: a run that has just emptied becomes that
    /// class's single vacancy-representative, unless another run already holds the slot, in which
    /// case this redundant emptied run is released whole to the tree. The comparison is by pointer
    /// identity against the stored `NonNull`, so `r` is never dereferenced through `vacant`.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "production caller is store_slot, above; cache_slot adds the rest"
        )
    )]
    fn vacate_slot(&mut self, r: &mut Run, slot: usize) {
        // [arena-vacate-slot-1].
        if slot < 128 {
            r.vacant_bits[slot / 64] |= 1u64 << (slot % 64);
        } else {
            debug_assert!(false, "vacate_slot: slot {slot} exceeds the two-word vacant bitmap");
        }
        // [arena-vacate-slot-2], decrement then test for zero.
        r.used = r.used.wrapping_sub(1);
        if r.used == 0 && r.retired == 0 {
            let cls = usize::from(r.cls);
            if cls < FIB_CLASSES {
                // `r_id` is a handle for identity only; parked across `release_run_for` it is not
                // dereferenced, and the run it names is `r` itself (borrowed mutably below).
                let r_id = NonNull::from(&mut *r);
                // [arena-vacate-slot-3]: another run already represents this class, so this emptied run is
                // redundant and goes back to the tree, and the function returns before re-listing.
                if let Some(v) = self.vacant[cls]
                    && v != r_id
                {
                    self.release_run_for(r, true);
                    return;
                }
                // [arena-vacate-slot-4]: this run becomes the class's vacant representative.
                self.vacant[cls] = Some(r_id);
            } else {
                debug_assert!(
                    false,
                    "vacate_slot: class {cls} is outside the {FIB_CLASSES}-entry vacant array"
                );
            }
        }
        // [arena-vacate-slot-5]: a run that was full and unlink'd is reachable by `take_slot` again only once re-listed.
        if !r.listed {
            self.list_run(r);
        }
    }

    /// Flush the one-slot fast path back into its run's magazine, `spill_hot` ([arena-vacate-slot-6]).
    ///
    /// ```cpp
    /// auto item = hot; hot = {}; store_slot(item.ptr, *item.run, item.slot);
    /// ```
    ///
    /// The copy-then-reset order is load-bearing: `hot` must be empty before `store_slot` runs, so a
    /// `store_slot` -> `vacate_slot` -> `release_run` chain that tests `hot.run == &r` ([arena-vacate-slot-7]) sees
    /// it already cleared. Reading the slot from the copied `item` keeps that invariant true even
    /// though `store_slot` takes the run mutably. The reset is `HotSlot::default()`, the same whole
    /// hot = {} assignment release_run uses ([arena-vacate-slot-8]).
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "production callers are take_slot/take_parked; wired further in U4"
        )
    )]
    fn spill_hot(&mut self) {
        let item = self.hot;
        self.hot = HotSlot::default();
        // The C++ gates the *caller* on `hot.available` ([arena-spill-hot-1], [arena-spill-hot-1]); `spill_hot` itself assumes a
        // run is present. A held slot with no run is representable but nonsensical, so it is asserted
        // rather than dereferenced.
        let Some(mut run_ptr) = item.run else {
            debug_assert!(!item.available, "spill_hot: hot.available is set but hot.run is null");
            return;
        };
        // SAFETY: `item.run` names the run `hot` was last assigned, which is live (a run is dropped
        // only when its window is discarded, and `release_run` clears `hot.run` when it releases the
        // hot run). `&mut Run` into a window cannot alias `&mut self` for the standing reason.
        let r = unsafe { run_ptr.as_mut() };
        self.store_slot(item.ptr, r, item.slot as usize);
    }

    /// Grant a parked run back out as a whole chunk, `take_parked` ([arena-spill-hot-2]).
    ///
    /// ```cpp
    /// parked[rank] = r.next; --parked_count[rank]; r.next = nullptr; r.parked = false;
    /// r.set(0, true); r.used = 1;
    /// if constexpr (hot_enabled) { if (hot.available) spill_hot(); hot = { r.address, &r, 0, false }; }
    /// return { r.address, r.capacity };
    /// ```
    ///
    /// This is the inverse of [`Self::park`] and the only consumer of `parked[]`: `whole` ([arena-spill-hot-3])
    /// `__hot_pop` ([arena-spill-hot-4]) pop a parked run of a requested rank and hand it back as a live grant.
    /// Being that consumer is why the whole `spill_hot` -> `store_slot` -> `vacate_slot` chain was
    /// pulled into U3b; without it this body would reach a later sub-unit.
    ///
    /// # Deviations
    ///
    /// 1. `parked[rank]` and `parked_count[rank]` are indexed by the **argument** `rank`, matching
    ///    upstream ([arena-spill-hot-5]), *not* `r.rank`. `park` inserts at `r.rank`, so the two agree for
    ///    any run `park` placed, but a caller drives this by its requested rank. An out-of-range
    ///    `rank` is refused with [`Chunk::EMPTY`] rather than indexing past the arrays.
    /// 2. `r.set(0, true)` needs the window. Upstream reaches it through `r->window->live_objects`;
    ///    [`crate::runs::Run::set`] takes the `&Window` as an argument ([arena-spill-hot-6]), and `r.window`
    ///    is the grant-path field ([`Self::reserve_run`], [arena-spill-hot-7]). A parked run came from a
    ///    grant, so the field is set; if it somehow is not, the set is skipped under a debug
    ///    assertion (the liveness byte would still move, only the `live_objects` count would not).
    /// 3. The returned length widens `r.capacity` (`u32`, [arena-spill-hot-8]) to the C++ `chunk::size_type`.
    ///
    /// The `hot` write order mirrors `reserve_run`'s: the run's own fields are finalised before
    /// `spill_hot` runs, so the run `hot` ends up naming (this `r`) is fully initialised, and
    /// any prior hot owner (a different run) is flushed with `hot` already cleared.
    pub fn take_parked(&mut self, r: &mut Run, rank: usize) -> Chunk {
        if rank >= RANK_COUNT {
            debug_assert!(
                false,
                "take_parked: rank {rank} is outside the {RANK_COUNT}-entry parked arrays"
            );
            return Chunk::EMPTY;
        }
        // [arena-take-parked-1]: pop `r` off the head of `parked[rank]` by re-pointing the head at its successor.
        self.parked[rank] = r.next;
        // [arena-take-parked-2]. Saturating: the count is maintained by `park`/`reserve_run` and should never be zero
        // here (the caller popped a non-null head), but a mismatched hand-built state must not wrap.
        self.parked_count[rank] = self.parked_count[rank].saturating_sub(1);
        // [arena-take-parked-3]: `r` is now detached from the parked list and no longer flagged parked.
        r.next = None;
        r.parked = false;
        // [arena-take-parked-4] `r.set(0, true)`: slot 0 is the whole grant, mark it live and bump the window's
        // live-object count. The return value ("window became empty") drives a trim, which a grant
        // does not consult, so it is dropped. Deviation 2 above covers a missing window.
        if let Some(wp) = r.window {
            // SAFETY: `r.window` names the tracked window this run was granted from and never
            // cleared. `wp` is a copy of the `NonNull` out of `r.window`, so it borrows neither `r`
            // nor `self`; the shared `&Window` lives only across `set`, which takes `&self` and
            // touches no `&mut self` state (it bumps `live_objects`, an `AtomicUsize`). The C++ does
            // the same write through a raw `window->live_objects` while holding only `&r`.
            let w = unsafe { wp.as_ref() };
            let _ = r.set(0, true, w);
        } else {
            debug_assert!(false, "take_parked: parked run has no window; live_objects not bumped");
        }
        // [arena-take-parked-5]: one live unit (the whole run).
        r.used = 1;
        // [arena-take-parked-6], inside `if constexpr (hot_enabled)`, true on this profile. Flush any prior hot
        // owner first (a *different* run, back to its own magazine), then adopt this run as the new hot
        // slot, marked not-available (`{ ..., false }`) exactly as upstream and as `take_slot` [arena-take-parked-7].
        if HOT_ENABLED {
            if self.hot.available {
                self.spill_hot();
            }
            self.hot = HotSlot {
                ptr: r.address,
                run: Some(NonNull::from(&mut *r)),
                slot: 0,
                available: false,
            };
        }
        // [arena-take-parked-8].
        Chunk { ptr: r.address, len: usize::try_from(r.capacity).unwrap_or(usize::MAX) }
    }

    /// Make a run's slot geometry visible to non-owner threads, `publish_run` ([arena-take-parked-9]).
    ///
    /// ```cpp
    /// const auto at = __fib_topology.nodes[r.node].start;
    /// const unsigned end = at + __fib_topology.sizes[r.rank];
    /// for ( unsigned i = at; i < end; ++i )
    ///   micron::atom::store(&r.window->start[i], u16(at + 1), micron::atomic_release);
    /// ```
    ///
    /// `start[]` is the publish channel: a finder thread reads `window->start[page]` and a non-zero
    /// value means "a run begins at that page", which is the only way `run_at` ([arena-take-parked-10]) can
    /// locate a run without the tree. The value written is `at + 1`, not `at`, so that zero stays
    /// free as the "no run here" marker - the same encoding [`Self::release_run`] retracts at
    /// [arena-take-parked-11] by storing 0 across the identical span. Release ordering is the whole point:
    /// the run's own fields (`cls`, `stride`, `slots`) are written before this call and must be
    /// visible to anyone who sees the publish, which is what upstream's warning comment at [arena-take-parked-12] is
    /// about. `run_at` pairs the read with an *acquire*, which is the other half of the release here.
    ///
    /// # Deviations
    ///
    /// 1. An associated function rather than a member. It reads no arena state at all: the window
    ///    comes from `r.window`, the extent from `r.node`/`r.rank`, the sizes table from the
    ///    `TOPOLOGY` static. `Self::account` is precedent for dropping an unused receiver.
    /// 2. The span is clamped to `FIB_UNITS` and both node lookups are range-checked, where the C++
    ///    indexes unguarded. A hand-built run whose `node`/`rank` disagree with the window extent
    ///    would otherwise write past `start[]`. `release_run` applies the same two clamps for the
    ///    same reason ([arena-take-parked-13]).
    /// 3. `r.rank` is read as upstream does - *not* `nodes[r.node].rank`. The two agree for every
    ///    run [`Self::reserve_run`] granted, because `tree::take` descends to the requested rank
    ///    exactly ([arena-take-parked-14]), and that identity is what makes `end` the true span.
    pub fn publish_run(r: &mut Run) {
        // [arena-publish-run-1]. `node` is a `u16` the tree wrote; node 0 is the null node, so it names no span.
        let nodes = &crate::topology::TOPOLOGY.nodes[..];
        let node_id = usize::from(r.node);
        if node_id == 0 || node_id >= nodes.len() {
            debug_assert!(false, "publish_run: run node {node_id} is not a real node");
            return;
        }
        let at = usize::from(nodes[node_id].start);
        // [arena-publish-run-2]. `rank` indexes `sizes`, which has `MAX_RANK + 1` reachable entries; an
        // out-of-range rank cannot name an extent, so the run is left unpublished rather than
        // borrowing a neighbouring rank's size and writing a wrong span.
        let rank = usize::from(r.rank);
        let sizes = &crate::topology::TOPOLOGY.sizes[..];
        if rank >= sizes.len() {
            debug_assert!(false, "publish_run: run rank {rank} is outside the sizes table");
            return;
        }
        let end = at + usize::from(sizes[rank]);
        // [arena-publish-run-3]. The window is reached as a shared reference because `start` is an array of
        // atomics: publishing needs interior mutability, not unique ownership. That matters for the
        // signature above - a caller holding `&mut Run` can publish without also borrowing the
        // window mutably, so `self` and the run stay disjoint exactly as in `vacate_slot`.
        // SAFETY: `r.window` names the live tracked window that granted this run
        // ([`Self::reserve_run`], [arena-publish-run-4]) and outlives the publish; a run with no window is
        // refused below rather than dereferenced.
        let Some(wp) = r.window else {
            debug_assert!(false, "publish_run: run has no window; nothing to publish into");
            return;
        };
        let w = unsafe { wp.as_ref() };
        // Deviation 2: both ends clamped, so the slice is inside the array whatever `node` claims.
        let span_start = at.min(FIB_UNITS);
        let span_end = end.min(FIB_UNITS);
        // The value is `at + 1`, which fits `u16` because `at < FIB_UNITS` (511) by the clamp. The
        // loop is a shared-reference store pass, so no `&mut` aliasing question arises here.
        let marker = (at + 1) as u16;
        for slot in &w.start[span_start..span_end] {
            slot.store(marker, Ordering::Release);
        }
    }

    /// Grant a fresh multi-slot run for size class `cls`, `new_small` ([arena-publish-run-5]).
    ///
    /// ```cpp
    /// const usize stride = ((usize(cls) * 32 + __fib_head + __fib_rz + 31) / 32) * 32;
    /// const usize goal = cls > 16 ? 16 : 8;
    /// const usize pages = min((stride * goal + __fib_unit - 1) / __fib_unit, max_size);
    /// auto *r = reserve_run(__fib_ranks.entries[pages]);
    /// ```
    ///
    /// The shape of the request is the interesting part. `stride` is the slot pitch rounded up to a
    /// 32-byte multiple and padded past the header and redzone, `goal` is how many slots the run
    /// should hold (small classes want more of them), and `pages` converts "`goal` slots of this
    /// pitch" into a page count that then picks a buddy rank. So `new_small` is the *demand* side of
    /// the tree: it turns a size class into a rank and lets [`Self::reserve_run`] satisfy it.
    ///
    /// Unlike [`Self::take_parked`], which adopts an already-published run, this one initialises
    /// every field from scratch and therefore owns the publish/list/account ordering: geometry first
    /// ([`Self::publish_run`]), then the accounting credit, then the class list. Reversing publish
    /// and list would let a finder thread see a listed run whose `start[]` entry was still zero.
    ///
    /// # Deviations
    ///
    /// 1. `cls == 0` is refused. The C++ reads `__fib_classes_by_size.entries[cls - 1]` ([arena-publish-run-6])
    ///    with `cls` a `u8`, so `cls = 0` promotes to the index `-1` on a 128-element array
    ///    ([arena-publish-run-7]). No upstream caller can reach it, and all three were checked here:
    ///    `allocate` passes `entries[(n-1)/32].cls` ([arena-publish-run-8]), whose members are all `>= 1` because
    ///    `capacity / 32` with `capacity >= 32` ([arena-publish-run-9], ported at [arena-publish-run-9]);
    ///    `__hint_pop` reads the same table ([arena-publish-run-10]); and `boot` iterates `hint_class`, initialised
    ///    to 1 ([arena-publish-run-11]) and only ever incremented ([arena-publish-run-11]). In Rust the expression wraps
    ///    `usize::MAX - 1` instead of faulting, so the guard is stated rather than transcribed.
    /// 2. The `RANKS[pages]` lookup is safe here *without* upstream's extra clamp. The table is
    ///    documented ([arena-publish-run-12]) as returning 13 past 377 units, which would index
    ///    one past the heads array; `pages` is clamped to `sizes[max_rank]` = 377 at [arena-publish-run-13] before
    ///    the lookup, so the value can never reach that region. Measured over every accepted class on
    ///    all three header/redzone shapes: the largest `pages` is 16 on this profile (17 at
    ///    `head=64`), against a 377-unit clamp.
    /// 3. Field-width conversions are checked instead of implicit. `stride` and `capacity` narrow
    ///    into `u16`/`u32` fields in [`crate::runs::Run`] where the C++ drops the `usize` silently.
    ///    Measured over every accepted class on all three header/redzone shapes: the largest stride
    ///    is 4096 on this profile (4192 with `head=64` and a redzone) and the largest capacity is
    ///    4096, so neither check can bind. `slots` needs no check because the `RUN_SLOTS` min caps it
    ///    at 128.
    /// 4. Nothing bails out after [`Self::reserve_run`] succeeds. A granted run whose node lookup
    ///    failed would otherwise be leaked: this function cannot return the extent to the tree
    ///    without first reading that same node. So the fallible checks are hoisted above the grant,
    ///    and the two that cannot be (the node and sizes lookups, which depend on what the tree
    ///    handed back) fall back to the run's own `rank`, which `reserve_run` set to the requested
    ///    rank and which `tree::take` guarantees equals the node's. A mismatch is therefore
    ///    self-correcting rather than leaky, and the debug assertion still names it.
    pub fn new_small(&mut self, cls: u8) -> Option<NonNull<Run>> {
        let cls = usize::from(cls);
        // Deviations 1 and 4: every fallible check runs *before* the grant, because there is no way
        // to hand a `reserve_run` result back without releasing it into a window, and this function
        // does not know the page until after the run exists.
        // Deviation 1: class 0 has no capacity and no magazine entry.
        if cls == 0 {
            debug_assert!(false, "new_small: class 0 has no capacity and no magazine entry");
            return None;
        }
        // The class table is `CLASS_TABLE_ENTRIES` (128) entries indexed by `cls - 1`, so a class
        // above it names no capacity. `boot` only ever iterates `hint_class` up to `FIB_CLASSES`
        // (129 exclusive), so this arm is unreachable from upstream callers but reachable through
        // this `pub` signature from a test or a future caller.
        let table = &crate::runs::CLASSES_BY_SIZE[..];
        if cls > table.len() {
            debug_assert!(
                false,
                "new_small: class {cls} is past the {}-entry class table",
                table.len()
            );
            return None;
        }
        // [arena-new-small-1]. Reuses [`crate::runs::stride_for`], which is the same rounding and is already
        // pinned by `runs_test.rs`; the C++ writes the `+ 31) / 32` form of the same ceiling.
        let stride = crate::runs::stride_for(cls as u8);
        // Deviation 3: `stride` narrows to a `u16` field. Measured across every accepted class and
        // all three header/redzone shapes the largest value is 4192, so this cannot bind in
        // practice; checked rather than cast so a config change fails here instead of corrupting the
        // geometry, and checked before the grant for the reason above.
        let stride16 = u16::try_from(stride).ok()?;
        // [arena-new-small-2]. `capacity` is `cls * 32` and `cls <= 128`, so 4096 max, inside `u32` by width.
        let capacity = u32::try_from(cls * 32).ok()?;
        // [arena-new-small-3]. `cls` here is the *class*, so the threshold is a class index, not a size.
        let goal = if cls > 16 { 16 } else { 8 };
        // [arena-new-small-4], rounded up to whole pages and then clamped to the largest single block. The clamp
        // is deviation 2's safety argument, so it stays even though no class needs it.
        let max_units = usize::from(
            crate::topology::TOPOLOGY.sizes[usize::from(crate::topology::TOPOLOGY.max_rank)],
        );
        let pages = (stride * goal).div_ceil(FIB_UNIT).min(max_units);
        // [arena-new-small-5]. `RANKS` is indexed by unit count; `pages >= 1` because `stride >= 32`
        // `goal >= 8`, so entry 0 (unused, zero) is never consulted.
        let rank = crate::topology::RANKS[pages.min(FIB_UNITS)];
        // The grant. Nothing below this point may bail out without returning the run, hence the
        // hoisting above and the infallible fallbacks below.
        let mut rp = self.reserve_run(rank)?;
        // SAFETY: `reserve_run` returned the handle, so the run is live inside a tracked window, and
        // no other borrow of it is held. Each reborrow below ends before the next `&mut self` call,
        // and window memory cannot alias `ArenaState` (the standing `release_run` argument).
        let r = unsafe { rp.as_mut() };
        // [arena-new-small-6]. The *node's* rank again, matching reserve_run's choice at [arena-new-small-6]
        // for the same reason: the tree's record is what has to agree with the released span.
        // Deviation 4: neither lookup can fail for a run `reserve_run` just handed back - it wrote
        // `r.node` from `tree::take` and `r.rank` from the requested rank, which `take` honours
        // exactly - so rather than abandoning a live grant on a `None` these arms fall back to the
        // run's own `rank` field under a debug assertion. The fallback names the same extent, so a
        // hypothetical mismatch degrades to a value reached by another correct route instead of a
        // leak, and the assertion still records the inconsistency.
        let nodes = &crate::topology::TOPOLOGY.nodes[..];
        let sizes = &crate::topology::TOPOLOGY.sizes[..];
        let node_rank = nodes.get(usize::from(r.node)).map(|n| n.rank).unwrap_or_else(|| {
            debug_assert!(false, "new_small: reserved run node {} is not a real node", r.node);
            r.rank
        });
        let units = match sizes.get(usize::from(node_rank)) {
            Some(u) => usize::from(*u),
            None => {
                debug_assert!(false, "new_small: rank {node_rank} is outside the sizes table");
                // Indexing is safe: `sizes` is non-empty and every rank is bounded by its length
                // after the clamp, so the fallback cannot itself panic.
                usize::from(sizes[usize::from(r.rank).min(sizes.len() - 1)])
            }
        };
        let bytes = units * FIB_UNIT;
        // [arena-new-small-7]. Geometry, in upstream's order.
        r.cls = cls as u8;
        r.magazine = table[cls - 1].magazine;
        r.stride = stride16;
        // [arena-new-small-8]. Reuses [`crate::runs::reciprocal_for`], whose `div_ceil` form is arithmetically
        // identical to upstream's `(65536u + stride/32 - 1) / (stride/32)` and additionally refuses a
        // zero stride; `stride >= 32` here, so the two always agree.
        r.reciprocal = crate::runs::reciprocal_for(stride);
        // [arena-new-small-9]. The 128 cap is the live-byte array's width (`RUN_SLOTS`), and `bytes / stride` is
        // how many pitches fit the grant; the min is what keeps `slots` inside the bitmap and makes
        // the `u16` conversion below infallible.
        r.slots = (crate::config::RUN_SLOTS.min(bytes / stride)) as u16;
        // [arena-new-small-10]: both bitmap words seeded from the slot count, so a slot that does not exist
        // is never advertised as vacant.
        r.vacant_bits[0] = r.allowed(0);
        r.vacant_bits[1] = r.allowed(1);
        // [arena-new-small-11].
        r.capacity = capacity;
        // [arena-new-small-12]. The grant address moves past the header *after* `bytes` was taken from the node
        // because the extent is the whole grant and the payload starts later. `addr` is captured
        // here, before the publish, so the hint loop below needs no second borrow of the run.
        r.address = r.address.wrapping_add(crate::config::FIB_HEAD);
        let addr = r.address;
        // [arena-new-small-13]. `capacity - 1` because the tier boundaries are exclusive-at-the-top: a 32-byte
        // class is small (`tier(31)`), not the boundary value `tier(32)`.
        r.tier = crate::runs::tier(r.capacity as usize - 1);
        // [arena-new-small-14].
        Self::publish_run(r);
        // [arena-new-small-15]. Load-add-store through `account`, the same release-store form `release_run` uses
        // at [arena-new-small-16]; saturating so a wrong credit cannot wrap the tier total backwards.
        let tier = usize::from(r.tier).min(self.tier_bytes.len() - 1);
        let charged = self.tier_bytes[tier].load(Ordering::Relaxed);
        Self::account(&self.tier_bytes[tier], charged.saturating_add(bytes));
        // [arena-new-small-17]. After the publish, deliberately - see the ordering note above.
        self.list_run(unsafe { rp.as_mut() });
        // [arena-new-small-18], inside `if constexpr (hot_enabled)`, true on this profile. One hint per
        // page of the grant, because a finder thread can arrive at any page of the run and the hint
        // table is indexed by page.
        if HOT_ENABLED {
            let mut offset = 0usize;
            while offset < bytes {
                // SAFETY: `rp` is the live run `reserve_run` handed back and `addr` is inside its
                // grant, so `p` satisfies the `dereferenceable pointer` precondition ([arena-new-small-19]);
                // `self.hints` is owned by the state and cannot alias window memory.
                unsafe { remember_hint(&mut self.hints, addr.wrapping_add(offset), rp) };
                offset += FIB_UNIT;
            }
        }
        // [arena-new-small-20].
        Some(rp)
    }

    /// Return one slot to its run, marking it free, `cache_slot` ([arena-new-small-21]).
    ///
    /// ```cpp
    /// if ( r.set(slot, false) ) purge(*r.window);
    /// else store_slot(p, r, slot);
    /// return true;
    /// ```
    ///
    /// The branch is not "did the mark succeed". [`crate::runs::Run::set`] ([arena-new-small-22], `window: &Window`) returns
    /// whether the run's *window* became empty: it only tests anything when `!self.trim` fails
    /// ([arena-new-small-23]), and then clearing a slot decrements live_objects and asks whether that
    /// decrement reached zero. Two frees go to very different places on the strength of that one bit:
    /// an emptied window is unmapped whole by [`Self::purge`], a non-empty one just gets its slot
    /// cached by [`Self::store_slot`].
    ///
    /// That is why this function is the one [`Self::purge`]'s caller table was waiting for. `purge`
    /// unmaps, so its `NonNull<Window>` has to be a window still linked in [`Self::windows`], and the
    /// only guarantee upstream offers is the one in `Run`'s own invariant: `window` is set by
    /// [`Self::reserve_run`] ([arena-new-small-24], `r.window`) and never cleared while the run is live. A run that can
    /// be named by a freed pointer is therefore a live run in a tracked window. The six other purge
    /// callsites listed at [arena-new-small-25] are still unported; this is the first of them.
    ///
    /// # Deviations
    ///
    /// 1. A run whose `window` is null cannot reach `set`, because [`crate::runs::Run::set`] takes the
    ///    window as an argument rather than reading a raw member. Upstream would dereference null
    ///    here. That is not a reachable state for a run this arena produced, so it is debug-asserted
    ///    and then handled the only safe way: the slot is still returned to its run's vacancy bitmap
    ///    via [`Self::store_slot`], which needs no window, and the window is *not* purged. Losing a
    ///    trim on a run with no window is strictly better than unmapping an unidentified region.
    ///    [`Self::take_parked`] handles the mirror-image write the same way ([arena-new-small-26], `debug_assert!`).
    /// 2. `purge` is called with `recycle = true`, which is what upstream's defaulted second argument
    ///    ([arena-new-small-27]) evaluates to at this callsite. [`Self::purge`] makes it explicit because two of
    ///    its six callers pass `false`; this one is not among them.
    /// 3. The C++ returns `bool` and every caller forwards it ([arena-new-small-28], [arena-new-small-28]). The value is
    ///    unconditionally `true`: this function has no failure path, since neither `set` nor
    ///    `store_slot` nor `purge` can refuse. Kept as `bool` so the free path downstream mirrors
    ///    upstream rather than inventing an `Option` to describe an impossible absence.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "production callers are pop/ts_pop in U8; reachable from arena tests until then"
        )
    )]
    fn cache_slot(&mut self, p: *mut u8, r: &mut Run, slot: usize) -> bool {
        // [arena-cache-slot-1], which needs the window that `r` belongs to.
        let Some(mut wp) = r.window else {
            debug_assert!(false, "cache_slot: run at rank {} has no window", r.rank);
            self.store_slot(p, r, slot);
            return true;
        };
        // SAFETY: `wp` is `r.window`, a live tracked window per the invariant above. The shared
        // `&Window` cannot alias `&mut self` for the standing reason that window memory is separately
        // mapped from `ArenaState`; `release_run` and `take_parked` use the same argument for the same
        // field. It is also dropped before the `&mut Window` for `purge` below, which is what the
        // C++'s two separate calls amount to.
        //
        // [arena-cache-slot-2] `r.set(slot, false)`: clear the liveness byte, and on a trim-marked run find out
        // whether that emptied the window. The order inside `set` matters and is `set`'s to keep.
        let became_empty = {
            let w = unsafe { wp.as_ref() };
            r.set(slot, false, w)
        };
        if became_empty {
            // [arena-cache-slot-3]. Unmap the emptied window, recycling it as upstream's default does.
            // SAFETY: same `wp`; `purge`'s own contract ("a live window currently linked in
            // `windows`") is the invariant above, and it is discharged here rather than assumed,
            // because `purge` unmaps memory.
            unsafe { self.purge(wp.as_mut(), true) };
        } else {
            // [arena-cache-slot-4]. The ordinary free: the window still has other live objects (or does not trim).
            self.store_slot(p, r, slot);
        }
        // [arena-cache-slot-5].
        true
    }

    /// Hand out one slot of a run, `take_slot` ([arena-cache-slot-6]).
    ///
    /// ```cpp
    /// const auto cls = r->cls;
    /// if ( vacant[cls] == r ) vacant[cls] = nullptr;
    /// unsigned word = 0; auto bits = r->unused(0);
    /// if ( !bits ) { word = 1; bits = r->unused(1); }
    /// const unsigned slot = countr_zero(bits) + 64 * word;
    /// const auto rest = bits & (bits - 1);
    /// if constexpr ( hot_enabled ) recent[r->magazine].refill(*r, word, rest);
    /// else r->vacant_bits[word] = rest;
    /// r->lengths.put(slot, requested); r->set(slot, true);
    /// if ( ++r->used + r->retired == r->slots ) unlink_run(*r);
    /// auto *p = r->address + usize(slot) * r->stride;
    /// if constexpr ( hot_enabled ) { if ( hot.available ) spill_hot(); hot = { p, r, slot, false }; }
    /// return { p, r->lengths.get(slot, r->capacity) };
    /// ```
    ///
    /// The single most consequential line is [arena-cache-slot-7]: the run is unlinked from `active[cls]` at the
    /// exact moment it stops having any slot available, and [`Self::vacate_slot`] ([arena-cache-slot-8], `vacate_slot(&mut self`) is
    /// the inverse that re-lists it. Between those two points the run is invisible to allocation, which
    /// is what keeps `new_small` from being asked for a second run per request.
    ///
    /// # Deviations
    ///
    /// 1. **A run with no unused bit returns [`Chunk::EMPTY`] instead of taking slot 64.** Upstream
    ///    reads `countr_zero(0)`, which is 64 on the supported ABIs, so a fully-used run yields
    ///    `slot = 64 + 64*1 = 128`: an index past both the `[u64; 2]` bitmap and the 128-entry `live`
    ///    array, and a pointer one slot beyond the grant. That is only unreachable because every
    ///    caller tests vacancy first, which is precisely why it cannot stay invisible in Rust:
    ///    debug-asserted, and refused at runtime by returning the empty chunk. `small`'s only caller
    ///    will be the allocator entry point, where an empty chunk means "try the next class", the same
    ///    meaning `new_small` already gives it ([arena-cache-slot-9]).
    /// 2. `cls` is bounds-checked against [`FIB_CLASSES`] before it indexes `vacant`, where the C++
    ///    indexes `vacant[cls]` ([arena-cache-slot-10]) directly. `r.cls` is a raw `u8` ([arena-cache-slot-10], `pub cls: u8`); a run with a
    ///    class the array does not have cannot have a vacancy entry to clear, so the clear is skipped.
    ///    Skipping is also what a `cls == 0` whole-grant run wants: `vacant[0]` is never maintained
    ///    ([arena-cache-slot-11]), and 0 is in range, so the array test below passes and the identity
    ///    test decides.
    /// 3. `magazine` is bounds-checked against `self.recent.len()` before [`Self::store_slot`] would
    ///    check it again, because `refill` is reached here instead. Out of range means no magazine to
    ///    refill, so the write falls to the `else` arm - which is upstream's own non-`hot_enabled`
    ///    form at [arena-cache-slot-12], doing the same thing with less machinery.
    /// 4. `++r->used` is a `u16` pre-increment, kept wrapping and widened to `usize` for the
    ///    comparison with `r->slots` ([arena-cache-slot-13]), because the C++ promotes both operands to `unsigned`
    ///    there. A debug build that paniced on the increment would hide a bitmap bug behind a different
    ///    failure; the same choice as `vacate_slot`'s decrement ([arena-cache-slot-14], `wrapping_sub(1)`).
    /// 5. `requested` is an argument defaulting to 0 at the C++'s callsites (`usize requested = 0`,
    ///    [arena-cache-slot-15]). Rust has no default arguments, so callers pass it explicitly. `Lengths::put` is a
    ///    no-op and `Lengths::get` returns `capacity` on this profile ([arena-cache-slot-16]), because
    ///    redzones are off; both calls are kept anyway so the port does not silently diverge if a
    ///    profile turns them on.
    fn take_slot(&mut self, r: &mut Run, requested: usize) -> Chunk {
        let cls = usize::from(r.cls);
        // [arena-take-slot-1], deviation 2. Clearing `vacant[cls]` is what stops the reclaim machinery
        // reusing a run that is about to be full.
        if cls < FIB_CLASSES && self.vacant[cls] == Some(NonNull::from(&mut *r)) {
            self.vacant[cls] = None;
        }
        // [arena-take-slot-2]: find the first word with a vacancy, preferring word 0. `unused` reads the
        // bitmap without touching it ([arena-take-slot-3]).
        let mut word = 0usize;
        let mut bits = r.unused(0);
        if bits == 0 {
            word = 1;
            bits = r.unused(1);
        }
        // Deviation 1. `bits == 0` after both reads means the run has nothing to give.
        if bits == 0 {
            debug_assert!(
                false,
                "take_slot: run at rank {} has no vacant slot in either bitmap word",
                r.rank
            );
            return Chunk::EMPTY;
        }
        // [arena-take-slot-4]. The low bit is the next slot, so the count of trailing zeros is its number, offset
        // by the word.
        let slot = usize::try_from(bits.trailing_zeros()).unwrap_or(0) + 64 * word;
        // [arena-take-slot-5]: clear that bit, leaving the rest of the word's vacancies. Brian Kernighan's trick;
        // for a nonzero `bits` this cannot underflow.
        let rest = bits & bits.wrapping_sub(1);
        // [arena-take-slot-6]. `refill` writes `rest` back into the run's word ([arena-take-slot-6]); the else arm
        // is the same write. Deviation 3 chooses between them on the magazine bound.
        let mag = usize::from(r.magazine);
        if HOT_ENABLED && mag < self.recent.len() {
            self.recent[mag].refill(r, word, rest);
        } else {
            r.vacant_bits[word] = rest;
        }
        // [arena-take-slot-7], erased to a no-op here, see deviation 5.
        r.lengths.put(slot, requested);
        // [arena-take-slot-8] `r.set(slot, true)`: mark the slot live and bump `live_objects` if the run trims.
        // The return value ("window became empty") is what a *free* consults; a grant just made the
        // window less empty, so upstream ignores it and so does this.
        if let Some(wp) = r.window {
            // SAFETY: `r.window` names the live tracked window this run was granted from and was never
            // cleared from; `set` only touches the `live_objects` counter, an `AtomicUsize`, and cannot
            // alias `&mut self`. Same field, argument and reasoning as `take_parked` ([arena-take-slot-9], `wp.as_ref()`).
            let w = unsafe { wp.as_ref() };
            let _ = r.set(slot, true, w);
        } else {
            debug_assert!(false, "take_slot: run at rank {} has no window", r.rank);
            // The slot is still marked live in the bitmap-less sense below: `r.set` is the only writer
            // of `live[]`, so without a window the liveness byte does not move. That is upstream's
            // `window->live_objects` dereference failing, and it cannot happen for a granted run.
        }
        // [arena-take-slot-10], deviation 4: count this unit used, and if nothing is free or retired any more
        // the run leaves `active[cls]`. `retired` is the count of slots awaiting reclaim ([arena-take-slot-11]).
        r.used = r.used.wrapping_add(1);
        if usize::from(r.used) + usize::from(r.retired) == usize::from(r.slots) {
            self.unlink_run(r);
        }
        // [arena-take-slot-12]. The slot address is the run's payload base plus its pitch. `wrapping_add` because the
        // product can exceed the grant for a hand-built run, and a panic there would abort a free path
        // that is otherwise about to behave; `stride` is a `u16` ([arena-take-slot-13]), `slot < 128`, so the
        // product fits `usize` and the only question is whether the run's geometry is self-consistent.
        let p = r.address.wrapping_add(slot * usize::from(r.stride));
        // [arena-take-slot-14]. Flush any prior hot owner (a *different* run, back to its own magazine) before
        // adopting this slot, marked not-available exactly as upstream and `take_parked` do. The run
        // stored in `hot` is `r` itself, so `hot.run` keeps naming a live run for as long as `r` does.
        if HOT_ENABLED {
            if self.hot.available {
                self.spill_hot();
            }
            self.hot = HotSlot {
                ptr: p,
                run: Some(NonNull::from(&mut *r)),
                slot: slot as u32,
                available: false,
            };
        }
        // [arena-take-slot-15], deviation 5: the length comes back from `Lengths`, which without redzones is
        // `r.capacity`. Widened with `try_from` rather than `from` because this target is 64-bit, where
        // `usize: From<u32>` is deliberately not implemented; the same form `take_parked` uses at
        // [arena-take-slot-16], `usize::try_from(r.capacity)`. A `u32` always fits, so the fallback cannot bind.
        Chunk {
            ptr: p,
            len: r.lengths.get(slot, usize::try_from(r.capacity).unwrap_or(usize::MAX)),
        }
    }

    /// Allocate `n` bytes from class `cls`, `small` ([arena-take-slot-17]).
    ///
    /// ```cpp
    /// auto *r = active[cls];
    /// if ( !r ) r = new_small(cls);
    /// return r ? take_slot(r, n) : chunk{};
    /// ```
    ///
    /// Three lines, and the reason this needed `take_slot` first: `active[cls]` is a run that
    /// `Self::take_slot` keeps listed only while it has a free slot. So the head of the list is
    /// always grantable by construction, and a null head is the only case that has to ask
    /// [`Self::new_small`] for a fresh grant. The invariant is exactly the one
    /// `Self::vacate_slot` re-lists to preserve.
    ///
    /// # Deviations
    ///
    /// 1. `cls` is bounds-checked against [`FIB_CLASSES`] before indexing `active`, where the C++
    ///    indexes it directly ([arena-take-slot-18]). `active` has [`FIB_CLASSES`] entries and a class byte can
    ///    reach 255; an out-of-range class cannot name a run, so it is refused with an empty chunk
    ///    under a debug assertion, matching `vacate_slot`'s treatment of the same bound ([arena-take-slot-19], `debug_assert!`).
    /// 2. Returns [`Chunk::EMPTY`] where the C++ returns a value-initialised `chunk`, which is the
    ///    same thing: both members zero ([`Chunk::EMPTY`], [arena-take-slot-20], `pub const EMPTY: Chunk`).
    pub fn small(&mut self, cls: u8, n: usize) -> Chunk {
        let ci = usize::from(cls);
        if ci >= FIB_CLASSES {
            debug_assert!(
                false,
                "small: class {ci} is outside the {FIB_CLASSES}-entry active array"
            );
            return Chunk::EMPTY;
        }
        // [arena-small-1]: the head of the class list, granted on demand if the class is exhausted.
        let mut rp = match self.active[ci] {
            Some(r) => r,
            None => match self.new_small(cls) {
                Some(r) => r,
                // [arena-small-2], the `r ? ... : chunk{}` false arm.
                None => return Chunk::EMPTY,
            },
        };
        // SAFETY: `rp` is either the head of `active[ci]` (a live run, listed by `list_run` and
        // unlisted only by `take_slot`/`vacate_slot` in agreement with its vacancy) or the run
        // `new_small` just granted. Neither is borrowed by anything else here.
        let r = unsafe { rp.as_mut() };
        // [arena-small-3]. `take_slot` can still hand back an empty chunk for a run that turns out to have no
        // vacancy, which is deviation 1 of `take_slot` and the reason the caller of `small` needs to
        // re-check rather than assume a grant.
        self.take_slot(r, n)
    }

    /// Grant a whole run of a rank as one chunk, `whole` ([arena-small-4]).
    ///
    /// ```cpp
    /// if ( auto *r = parked[rank] ) return take_parked(*r, rank);
    /// auto *r = reserve_run(rank);
    /// if ( !r ) return {};
    /// const usize bytes = usize(__fib_topology.sizes[rank]) * __fib_unit;
    /// r->capacity = bytes - __fib_diagnostic;
    /// r->slots = 1;  r->tier = __fib_tier(size);
    /// account(tier_bytes[r->tier], tier_bytes[r->tier] + bytes);
    /// r->set(0, true); r->used = 1; publish_run(*r);
    /// if constexpr (hot_enabled) { if (hot.available) spill_hot();
    ///                              hot = {r->address, r, 0, false};
    ///                              remember_hint(r->address, r); }
    /// return { r->address, r->capacity };
    /// ```
    ///
    /// A whole-grant run is a run with exactly one slot covering the entire extent, which is why
    /// `slots = 1` and why the slot is numbered 0 everywhere downstream. `stride` and `reciprocal`
    /// stay zero from [`Self::reserve_run`]'s `Run::new()`; [`crate::runs::Run::index`] documents that
    /// the combination happens to resolve every pointer to slot 0 only at the base address, which is
    /// all a one-slot run has.
    ///
    /// Unlike `cache_whole` in the C++ ([arena-small-5]), which shares this shape, this function never
    /// reaches `purge`, which is the whole reason it could be ported before U11. `cache_whole` itself
    /// is not ported yet for exactly that reason.
    ///
    /// # Deviations
    ///
    /// 1. `rank` is range-checked against [`RANK_COUNT`] before it indexes `parked` or `sizes`, where
    ///    the C++ indexes both unguarded ([arena-small-6], [arena-small-6]). A rank past the table would panic in
    ///    Rust, so it is refused with [`Chunk::EMPTY`] under a debug assertion, matching
    ///    [`Self::take_parked`]'s deviation 1 for the same arrays.
    /// 2. Every fallible computation is hoisted above [`Self::reserve_run`], for the reason
    ///    [`Self::new_small`]'s deviation 4 gives: once a run is granted there is no way to hand the
    ///    extent back without going through `release_run`, so a bail-out after the grant would leak
    ///    it. `bytes` depends only on the *requested* rank ([arena-small-7]), never on the granted node, so
    ///    both the `sizes` lookup and the `u32` fit of `capacity` can be settled before anything is
    ///    reserved. The rank identity that makes `sizes[rank]` the true extent is the same one
    ///    `publish_run`'s deviation 3 records: `tree::take` descends to the requested rank exactly
    ///    ([arena-small-8]).
    /// 3. `capacity` saturates against [`crate::config::FIB_DIAGNOSTIC`] rather than subtracting
    ///    blindly ([arena-small-9]). Measured on this profile `FIB_DIAGNOSTIC` is 0 ([arena-small-9]) and the
    ///    largest *reachable* extent is `sizes[RANK_COUNT - 1]` = 377 units = 1,544,192 bytes; the table
    ///    runs to 1597 but only its first `RANK_COUNT` = 13 entries name an acceptable rank. So neither
    ///    the underflow nor the `u32` narrowing can bind, and both are still checked.
    /// 4. `r.set(0, true)` needs the window; [`crate::runs::Run::set`] takes it as an argument
    ///    ([arena-small-10]). Same handling as [`Self::take_parked`]'s deviation 2.
    /// 5. The returned length widens `r.capacity` (`u32`) to the C++ `chunk::size_type`.
    pub fn whole(&mut self, rank: u8, size: usize) -> Chunk {
        let ri = usize::from(rank);
        // Deviation 1. Both `parked` and `sizes` are indexed by this value.
        if ri >= RANK_COUNT {
            debug_assert!(
                false,
                "whole: rank {rank} is outside the {RANK_COUNT}-entry parked and sizes tables"
            );
            return Chunk::EMPTY;
        }
        // [arena-whole-1]. A parked run of the requested rank is handed straight back; `take_parked` pops the
        // head it was given, so passing the value read here (rather than re-reading the field) is
        // what keeps the pop consistent with the run actually at the head.
        if let Some(mut pp) = self.parked[ri] {
            // SAFETY: `park` only ever links live runs into `parked` ([arena-whole-2])
            // the phase-4 invariant is that a parked run outlives the arena entry naming it. The
            // borrow is not held across `take_parked`'s own `&mut self` use of the same bucket.
            return self.take_parked(unsafe { pp.as_mut() }, ri);
        }
        // Deviation 2: everything below is settled before the grant.
        // [arena-whole-3]. The requested rank, not the node's - upstream reads `sizes[rank]` here.
        let units = usize::from(crate::topology::TOPOLOGY.sizes[ri]);
        let bytes = units * FIB_UNIT;
        // Deviation 3.
        let capacity = match u32::try_from(bytes.saturating_sub(crate::config::FIB_DIAGNOSTIC)) {
            Ok(c) => c,
            Err(_) => {
                debug_assert!(
                    false,
                    "whole: rank {rank} spans {bytes} bytes, past the u32 capacity field"
                );
                return Chunk::EMPTY;
            }
        };
        // The grant.
        let mut rp = match self.reserve_run(rank) {
            Some(rp) => rp,
            None => return Chunk::EMPTY,
        };
        // SAFETY: `rp` is the live run `reserve_run` handed back, inside a tracked window, and no
        // other borrow of it is held. Each reborrow below ends before the next `&mut self` call, for
        // the standing reason that window memory cannot alias `ArenaState`.
        let r = unsafe { rp.as_mut() };
        // [arena-whole-4]. reserve_run value-initialised the run ([arena-whole-4]), so these are the
        // only fields a whole grant needs; `tier` comes from the *requested size*, not the extent,
        // which is why the caller's `size` argument exists at all.
        r.capacity = capacity;
        r.slots = 1;
        r.tier = crate::runs::tier(size);
        // [arena-whole-5]. Load-add-store through `account`, as new_small does at [arena-whole-5]. The tier
        // is clamped because `r.tier` is derived from this function's `size` argument, not from the
        // table, so it is the one value here a caller could push out of range.
        let tier = usize::from(r.tier).min(self.tier_bytes.len() - 1);
        let charged = self.tier_bytes[tier].load(Ordering::Relaxed);
        Self::account(&self.tier_bytes[tier], charged.saturating_add(bytes));
        // Deviation 4: [arena-whole-6]. `set` bumps the window's live-object count; a grant never consults
        // the "window became empty" return.
        if let Some(wp) = r.window {
            // SAFETY: `r.window` names the tracked window `reserve_run` just granted from
            // ([arena-whole-7]), so the `NonNull` is well-formed; the shared `&Window` lives only
            // across `set`, which touches no `&mut self` state.
            let w = unsafe { wp.as_ref() };
            let _ = r.set(0, true, w);
        } else {
            debug_assert!(false, "whole: granted run has no window; live_objects not bumped");
        }
        // [arena-whole-8]. One live unit: the whole run is the one slot.
        unsafe { rp.as_mut() }.used = 1;
        // [arena-whole-9]. After the liveness and counter writes, so a finder thread that sees the published
        // `start[]` entry also sees a run whose slot geometry is final - the ordering argument in
        // `publish_run`'s own doc.
        Self::publish_run(unsafe { rp.as_mut() });
        // [arena-whole-10], inside `if constexpr (hot_enabled)`, true on this profile. Flush any prior
        // hot owner before adopting this run, and mark the new slot not-available exactly as
        // `take_parked` does at [arena-whole-11].
        if HOT_ENABLED {
            if self.hot.available {
                self.spill_hot();
            }
            // SAFETY: `rp` is live, as above.
            let r = unsafe { rp.as_mut() };
            self.hot = HotSlot {
                ptr: r.address,
                run: Some(NonNull::from(&mut *r)),
                slot: 0,
                available: false,
            };
            // One hint, at the run's base address only - unlike `new_small`, which writes one per
            // page of its extent ([arena-whole-12]). A whole grant is found by its first page.
            unsafe { remember_hint(&mut self.hints, r.address, rp) };
        }
        // [arena-whole-13]. Deviation 5.
        let r = unsafe { rp.as_ref() };
        Chunk { ptr: r.address, len: usize::try_from(r.capacity).unwrap_or(usize::MAX) }
    }

    /// `bin` ([arena-whole-14]): the power-of-two bucket index for a byte size.
    ///
    /// ```cpp
    /// static unsigned
    /// bin(usize size) noexcept
    /// {
    ///   return micron::log2_floor(size);
    /// }
    /// ```
    ///
    /// Pure, and the only thing in U5 that is: it reads no state, so it is a `const fn` on the same
    /// pattern as [`hint_index`]. `static` in the header, so an associated function rather than a
    /// method, but it lives inside the `impl` because that is where the C++ puts it and where
    /// `dedicated` ([arena-whole-15]) will call it from once `Direct` gains its `ValueInitialised` impl.
    ///
    /// # The body is the C++ identity, kept for fidelity, not the MSRV
    ///
    /// `micron::log2_floor` ([arena-whole-16]) is literally `bit_width(x) - 1`, and `bit_width`
    /// ([arena-whole-17]) is `sizeof(T) * 8 - countl_zero(x)` with an explicit `x == 0 => 0` guard. So the
    /// faithful port writes the same identity rather than reaching for `ilog2`, and that is what this
    /// does: `countl_zero` maps to [`usize::leading_zeros`], `sizeof(T) * 8` to [`usize::BITS`], and the
    /// `- 1` lands in a signed intermediate before the `as u32`, mirroring the C++ `int` result
    /// converted to `unsigned`.
    ///
    /// The first version of this line used [`usize::bit_width`] instead, which is the same value spelled
    /// shorter. It was replaced because clippy's `incompatible_msrv` rejected it, with the measured
    /// diagnostic "current MSRV (Minimum Supported Rust Version) is 1.95.0 but this item is stable in a
    /// const context since 1.97.0", measured against the 1.95 pin the workspace carried then. That pin is
    /// now 1.102 ([arena-whole-18], inherited at [arena-whole-18]), so the constraint is gone
    /// re-measured with the intrinsic back in the body, workspace clippy under `-D warnings` exits clean.
    /// The identity form stays because it mirrors the C++ line and the micron table below, not because the
    /// toolchain refuses the shorter one. A bare `rustc` still cannot see this error class at all, since it
    /// never reads `rust-version`. After the original change: zero `incompatible_msrv`, battery at 11.
    ///
    /// `BITS - leading_zeros` is also what this repo's own micron table already prescribes for `bit_width`
    /// ([arena-whole-19]), which reserves `ilog2()` for `log2_floor`. The table said
    /// so first; I read `ilog2` as the mapping for the whole pair and did not check the second column.
    ///
    /// This spelling also needs no zero guard. `leading_zeros(0)` is the full width (64), so
    /// `bit_width(0)` comes out as `64 - 64 = 0` directly from the arithmetic; micron's
    /// `if ( x == 0 ) return 0;` ([arena-whole-20]) is defending a different definition of `countl_zero`, not a Rust
    /// one. Verified rather than assumed: `bin_zero_is_the_unsigned_wrap_not_a_panic_or_a_clamp` pins the
    /// value, and the `[equiv]` mutant that swaps `usize::bit_width` back in survives the whole battery, so
    /// the spelled-out form and the intrinsic agree on every input the tests can reach.
    ///
    /// Measured that the two spellings agree, rather than assumed it: over `0..200_000` this form and a
    /// `match size { 0 => u32::MAX, _ => size.ilog2() }` form produce zero differences. The `ilog2`
    /// spelling was rejected on two counts. [`usize::ilog2`] **panics** on 0 where `log2_floor(0)`
    /// returns `u32::MAX`, so the micron table's mapping of `log2_floor` to `usize::ilog2`
    /// ([arena-whole-21]) is not a total mapping and cannot be used blindly;
    /// and the panics-free variants are not const-callable either: `checked_ilog2(..).unwrap_or(..)` fails
    /// with `E0658 cannot call conditionally-const method Option::<u32>::unwrap_or`, and
    /// `checked_ilog2(..).map_or(..)` fails the same way on `Option::<u32>::map_or` because the predicate is
    /// a closure. Both measured from the mutant sweep, not from reading the docs. The only `ilog2`-based
    /// spelling that survives a `const fn` is an explicit `match size { 0 => u32::MAX, _ => size.ilog2() }`,
    /// which is correct and MSRV-clean, and was passed over only because it states a special case for an
    /// input the C++ handles uniformly, making the deviation harder to see than in the arithmetic form.
    ///
    /// `unsigned` is 32-bit and `usize` is 64-bit on this target, which is why the return is `u32` and
    /// not `usize`. `hint_index` ([arena-whole-22]) already returns `u32` for the same reason at [arena-whole-22].
    ///
    /// # Deviations
    ///
    /// 1. Zero. C++ `bin(0)` is `bit_width(0) - 1` = `0 - 1` = `unsigned(-1)` = `u32::MAX`. That is a
    ///    well-defined wrap of a signed value into an unsigned type, so this reproduces it rather than
    ///    clamping. It is *not* a value any caller may use: the one real consumer is
    ///    `direct_cache[bin(size)]` in `dedicated` ([arena-whole-23]), and `direct_cache` has
    ///    `DIRECT_CACHE_BINS` = 64 entries ([arena-whole-24]), so an index of `u32::MAX` is out of bounds
    ///    and the C++ would be doing undefined arithmetic on its own array. It is unreachable, because
    ///    `allocate` tests `if ( !n ) return {};` ([arena-whole-25]) before it can reach the `dedicated` branch at
    ///    [arena-whole-26], and the other call site is `bin(c.len / __fib_unit + 1)` ([arena-whole-26]), whose `+ 1` makes
    ///    the argument at least 1. Returning the C++ value anyway is the cheaper contract: a clamp to 0
    ///    would silently route a zero-size request to bin 0 and hand back a real allocation for a
    ///    request that should not have been made at all, whereas `u32::MAX` fails loudly at the index.
    ///    No debug assert, because the value is defined, not a caller error this function can prove.
    /// 2. `usize` here is the C++ `micron::usize` (a pointer-width unsigned), not a Rust type; the
    ///    parameter keeps the header's width by taking the Rust `usize` the rest of this file uses for
    ///    byte counts.
    /// 3. `bit_width` is spelled out as the arithmetic identity instead of calling the intrinsic, for the
    ///    fidelity reason above; the MSRV that first forced it no longer applies. Same value on every input.
    pub const fn bin(size: usize) -> u32 {
        // Deviation 1 and 3. Subtracting leading_zeros from BITS is micron's `bit_width` ([arena-bin-1])
        // and `0 - 1` then wraps to `u32::MAX` through the signed intermediate, which is the C++ `int`
        // converted to `unsigned`. Deliberately not `wrapping_sub` on a `u32`: measured equivalent, but it
        // hides that the C++ signedness is what makes the value well-defined.
        ((usize::BITS - size.leading_zeros()) as i32 - 1) as u32
    }

    /// The `last_temporal` bucket for a request of `n` bytes, `temporal_key` ([arena-bin-2]).
    ///
    /// ```cpp
    /// unsigned
    /// temporal_key(usize n) const noexcept
    /// {
    ///   if ( n < __fib_unit ) return __fib_classes_by_size.entries[(n - 1) / 32].cls;
    ///   return __fib_classes
    ///          + (n <= __fib_direct_limit - __fib_diagnostic ? __fib_ranks.entries[(n + __fib_diagnostic + __fib_unit - 1) / __fib_unit]
    ///                                                         : __fib_rank_count);
    /// }
    /// ```
    ///
    /// It splits requests into three bands, and the whole point of the split is that the bands are
    /// *disjoint* so they can share one flat array. Small requests (`n < __fib_unit`) key on their size
    /// class, which the [`crate::runs::CLASSES_BY_SIZE`] table already rounds, so every request that
    /// would land in the same run magazine shares one temporal slot. Larger requests key on
    /// [`crate::config::FIB_CLASSES`] plus a buddy rank, offsetting them past the whole class band; the
    /// top arm (oversize) is the single spare slot the `+ 1` in [`LAST_TEMPORAL_LEN`] reserves. The
    /// ranges are 1..=128 for the class band (the table's `cls` never returns 0), 129..=138 for ranks
    /// reachable under the direct limit, and 142 for the oversize arm, exactly as [`LAST_TEMPORAL_LEN`]
    /// documents.
    ///
    /// Reads only tables, never `self`, and is still a method rather than an associated function for the
    /// same reason [`Self::bin`] is an associated one but the reverse: the header declares it `const`, so
    /// it is called through an arena ([arena-bin-3]), unlike `bin` which is `static`. It cannot be a
    /// `const fn` because indexing a `static` array is not const-callable here, the same limit noted at
    /// [arena-bin-4]; only the arithmetic inside would qualify.
    ///
    /// # Deviations
    ///
    /// 1. Zero. C++ `temporal_key(0)` reads `entries[(0 - 1) / 32]`: `micron::usize` wraps `0 - 1` to
    ///    `usize::MAX`, so the index is `usize::MAX / 32` and the read runs off the end of the table.
    ///    That is undefined behaviour upstream, not a defined value like `bin`'s signed wrap, so there is
    ///    nothing to reproduce: a debug assertion records the violated contract, and a release build
    ///    (assertion compiled out, overflow checks off) wraps the subtraction and then panics on the
    ///    out-of-bounds table index rather than reading past the array. Unreachable from the only caller,
    ///    which tests `if ( !n ) return {};` at [arena-bin-5], three lines before calling this at [arena-bin-5].
    /// 2. The mid-arm table read needs no bound clamp. [arena-bin-6] lists [arena-bin-6] among four sites
    ///    where upstream clamps `__fib_ranks` against its length, and the clamp *is* the ternary: the
    ///    `n <= __fib_direct_limit - __fib_diagnostic` test keeps the index at or below `(262144 + 4095)
    ///    / 4096` = 64, inside the 512-entry table, and routes anything larger to the constant top arm.
    ///    A `min(FIB_UNITS)` here (as [`Self::new_small`] needs for its differently-derived `pages`) would
    ///    be dead code, so it is left out and the structure carries the guarantee.
    #[must_use]
    pub fn temporal_key(&self, n: usize) -> u32 {
        if n < FIB_UNIT {
            // Deviation 1: `n >= 1` is the caller's contract, asserted so a bad request names itself
            // rather than surfacing as an arithmetic-overflow panic.
            debug_assert!(n != 0, "temporal_key(0): the caller must reject an empty request first");
            // [arena-temporal-key-1]. `cls` is a `u8` here but a 32-bit `unsigned` in the header; widening is lossless.
            u32::from(crate::runs::CLASSES_BY_SIZE[(n - 1) / 32].cls)
        } else if n <= crate::config::FIB_DIRECT_LIMIT - crate::config::FIB_DIAGNOSTIC {
            // [arena-temporal-key-2]. Deviation 2: the ternary's guard is what bounds this index, so no extra clamp.
            // `(n + d + u - 1) / u` is `div_ceil(n + d, u)`; the ceiling form is used because clippy
            // flags the open arithmetic, and it is the same value on every input, including `d != 0`.
            let rank =
                crate::topology::RANKS[(n + crate::config::FIB_DIAGNOSTIC).div_ceil(FIB_UNIT)];
            (FIB_CLASSES + usize::from(rank)) as u32
        } else {
            // [arena-temporal-key-3] false arm. `RANK_COUNT` is `__fib_rank_count`, the spare slot for oversize requests.
            (FIB_CLASSES + RANK_COUNT) as u32
        }
    }

    /// Put a whole-granted run back on its rank's parked list, `cache_whole` ([arena-temporal-key-4]).
    ///
    /// ```cpp
    /// [[gnu::always_inline]] bool
    /// cache_whole(__fib_run &r) noexcept
    /// {
    ///   const auto rank = r.rank;
    ///   if ( r.tier > 3 || parked_count[rank] == parked_limit ) return false;
    ///   if ( r.set(0, false) )
    ///     purge(*r.window);
    ///   else {
    ///     r.used = 0;
    ///     park(r);
    ///   }
    ///   return true;
    /// }
    /// ```
    ///
    /// A whole grant is one slot at the run's base, so clearing slot 0 empties the run completely.
    /// That is where the two halves of run retirement part company here: if the run's window was
    /// being trimmed and slot 0 was its last live object, the emptiness means "unmap this window",
    /// `purge`, not "reuse this run"; otherwise the run is still worth keeping and goes on `parked`
    /// for [`Self::take_parked`] to hand out again.
    ///
    /// The `tier > 3` test is cache policy, not correctness: tier 4 is the large/direct tier, and a
    /// run that big is not worth a parked-list slot. The `parked_limit` test stops a rank's list
    /// growing without bound, which matters because [`Self::take_parked`] walks it linearly.
    ///
    /// Deviations:
    ///
    /// 1. `rank` is bounds-checked before `parked_count` is indexed and before [`Self::park`] runs.
    ///    Upstream indexes with the raw `u8` ([arena-temporal-key-5]), which for a corrupted rank byte reads up
    ///    243 bytes past a [`RANK_COUNT`]-entry array (13 entries of u32, [arena-temporal-key-6]). park
    ///    does refuse an out-of-range rank ([arena-temporal-key-7]), but that check runs after [arena-temporal-key-7] has
    ///    already read `parked_count[rank]`, so it cannot cover this site. Such a run is refused
    ///    rather than parked.
    /// 2. The window is an argument to [`crate::runs::Run::set`] ([arena-temporal-key-8], anchor
    ///    `window: &Window`) because Rust has no implicit `window->` member. A whole-granted run
    ///    always has one: `reserve_run` links it into a window and [`Self::whole`] marks liveness
    ///    through it. Absent, the run cannot be shown empty, so it is parked with the count
    ///    unchanged instead of purged - the same choice as deviation 1 of `Self::cache_slot`, for
    ///    the same reason: there is no way to purge a window that cannot be identified.
    /// 3. `parked_count` is `u32` ([arena-temporal-key-9], anchor `pub parked_count`) where the header uses
    ///    `unsigned`; it is only ever incremented and compared, so the narrower type cannot change
    ///    the outcome.
    /// 4. `r.used = 0` is a plain store of the same `u16` member the C++ writes.
    /// 5. The `&mut Run` outlives the purge. `r` points into the window this call may unmap, so the borrow
    ///    the signature carries is not proof the memory survives it. Upstream keeps the runs inside the window
    ///    ([arena-temporal-key-10], `__fib_run runs[__fib_units]`), so `purge` ([arena-temporal-key-10]) releasing that window frees
    ///    the storage `r` aliases, and every read of `r` after the call would be a use-after-free. Upstream can
    ///    spell that because [arena-temporal-key-11] returns and [arena-temporal-key-11] reads no member of `r`; this port keeps the same
    ///    discipline and touches `r` nowhere after the purge, so the aliasing is latent rather than live. The
    ///    park arm cannot be merged into the purge arm: `park` writes `r`'s list links, and would only be
    ///    sound if the window had survived.
    pub fn cache_whole(&mut self, r: &mut Run) -> bool {
        let rank = usize::from(r.rank);
        // Deviation 1. Both the count test and `park` index by this value.
        if rank >= RANK_COUNT {
            debug_assert!(
                false,
                "cache_whole: rank {} is outside the {RANK_COUNT}-entry parked arrays",
                r.rank
            );
            return false;
        }
        // [arena-cache-whole-1]. Tier 4 runs are not worth parking, and a rank at the cap cannot take another.
        if r.tier > 3 || self.parked_count[rank] as usize == PARKED_LIMIT {
            return false;
        }
        // [arena-cache-whole-2]. Slot 0 is the whole grant; clearing it reports whether the window went empty.
        let mut empty = false;
        if let Some(wp) = r.window {
            // SAFETY: deviation 2 - a whole-granted run is linked into the window this points at,
            // and that window outlives the run under the phase-4 invariant.
            let w = unsafe { wp.as_ref() };
            empty = r.set(0, false, w);
        } else {
            debug_assert!(false, "cache_whole: whole-granted run has no window");
        }
        if empty {
            // [arena-cache-whole-3]. The window is empty and was being trimmed, so give the pages back. The run
            // needs no separate unlinking: evicting a window resets its page table, and
            // `reserve_run` re-initialises a recycled slot before anyone can read it.
            if let Some(mut wp) = r.window {
                // SAFETY: same `wp`. `purge`'s contract is a live window linked in `windows`, which
                // is the invariant above, and it is discharged here because `purge` unmaps memory.
                // `recycle` ([arena-cache-whole-4], anchor `recycle: bool`) matches upstream's default.
                unsafe { self.purge(wp.as_mut(), true) };
            }
        } else {
            // [arena-cache-whole-5]. Nothing else was live, so the run is clean and reusable.
            r.used = 0;
            // `park` cannot fail here: the rank check above removed its only rejection reason.
            let parked = self.park(r);
            debug_assert!(parked, "cache_whole: park rejected a rank that was already checked");
        }
        // [arena-cache-whole-6].
        true
    }

    /// Take a large grant off the `large` list and return its storage to the idle pool,
    /// `drop_direct` ([arena-cache-whole-7]).
    ///
    /// ```cpp
    /// [[gnu::noinline]] void
    /// drop_direct(__fib_direct &d) noexcept
    /// {
    ///   __fib_publish(d, false);
    ///   if ( d.prev )
    ///     d.prev->next = d.next;
    ///   else
    ///     large = d.next;
    ///   if ( d.next ) d.next->prev = d.prev;
    ///   account(mapped_bytes, mapped_bytes - d.bytes);
    ///   account(tier_bytes[4], tier_bytes[4] - d.bytes);
    ///   __fib_unback(d);
    ///   d.next = idle_direct;
    ///   idle_direct = &d;
    /// }
    /// ```
    ///
    /// The order is the whole function. Unpublish first, so no finder thread can newly resolve the
    /// region while it is still mapped, because every later step is invisible to a thread that can
    /// no longer reach the region at all. List unlinking follows, then the accounting writes, then
    /// the unmap, and only then is the descriptor recycled: a thread that finds `d` through
    /// `idle_direct` must not be able to observe a still-published or still-linked region.
    ///
    /// The decrement uses `region.bytes`, the count handed to [`crate::region::back`], which is what
    /// `dedicated` adds at [arena-cache-whole-8] and what the C++ reads through `bytes` ([arena-cache-whole-8]
    /// stores `{ owner, base, bytes, len, .. }` in that order, so `bytes` is the backed length and
    /// `len`, ported as `Region::reservation`, is the rounded mapping `__fib_unback` releases). The
    /// two differ by the guard and alignment padding, and `Direct::capacity` differs from both by
    /// [`crate::config::FIB_DIAGNOSTIC`], so picking the wrong field would silently skew the totals.
    ///
    /// Deviations:
    ///
    /// 1. The two `account` writes are saturating subtracts rather than C++ wraparound. Upstream
    ///    computes `mapped_bytes - d.bytes` in unsigned arithmetic ([arena-cache-whole-9]); if a counter was
    ///    already short it wraps to a huge value that every later read treats as a live total,
    ///    whereas saturating to zero leaves the accounting visibly wrong rather than catastrophically
    ///    wrong. `Self::account` stores, so both keep the release ordering the header's plain
    ///    writes get from `account`'s single store ([arena-cache-whole-10], anchor `counter.store`).
    /// 2. `tier_bytes[4]` goes through `.get_mut` ([arena-cache-whole-11] uses the same subscript). The array is
    ///    `[AtomicUsize; 5]` ([arena-cache-whole-12], anchor `pub tier_bytes`), so the index is in range for
    ///    every shape in this port; the checked form costs nothing and survives a tier-count change.
    /// 3. Recycling needs `&mut Direct` for the two writes, taken from the `Option<NonNull>` the
    ///    list stores. Upstream's reference parameter is the same aliasing assumption, narrowed here
    ///    to the moment of the write.
    /// 4. [`crate::region::publish`] and [`crate::region::unback`] are `unsafe` because they unmap
    ///    live memory. Both calls discharge the same fact: `d` came off `large`, so it is a region
    ///    this arena backed and published.
    pub fn drop_direct(&mut self, mut d: NonNull<Direct>) {
        // SAFETY: `d` is a descriptor this arena allocated and linked into `large`; the caller holds
        // it because it is on that list or was just taken off it.
        let dr = unsafe { d.as_mut() };
        // [arena-drop-direct-1]. Stop lookup before anything else changes.
        // SAFETY: deviation 4 - `d` is a live region this arena published when `dedicated` linked it.
        let published = unsafe { crate::region::publish(&dr.region, false) };
        debug_assert!(published, "drop_direct: unpublish failed for a region we published");
        // [arena-drop-direct-2]. Splice out of the doubly-linked `large` list, head or interior.
        match dr.prev {
            Some(mut q) => unsafe { q.as_mut() }.next = dr.next,
            None => self.large = dr.next,
        }
        if let Some(mut nx) = dr.next {
            // SAFETY: `prev`/`next` are only ever linked to live descriptors on this same list.
            unsafe { nx.as_mut() }.prev = dr.prev;
        }
        // [arena-drop-direct-3]. `region.bytes` is the length handed to `back` (the `d.bytes` the C++ reads), not
        // `reservation`, which is the wider rounded mapping. So this is the inverse of what
        // `dedicated`'s accounting added at [arena-drop-direct-4].
        let bytes = dr.region.bytes;
        let mapped = self.mapped_bytes.load(Ordering::Relaxed);
        Self::account(&self.mapped_bytes, mapped.saturating_sub(bytes));
        if let Some(tier4) = self.tier_bytes.get_mut(4) {
            let t = tier4.load(Ordering::Relaxed);
            Self::account(tier4, t.saturating_sub(bytes));
        }
        // [arena-drop-direct-5]. Release the mapping the descriptor described.
        // SAFETY: deviation 4 - the region is unpublished and unlinked by now, so no reader can
        // resolve it while these pages go away.
        unsafe { crate::region::unback(&dr.region) };
        // [arena-drop-direct-6]. Recycle the descriptor itself, keeping `prev` as it was so a later reuse
        // that re-links it does not read a stale forward pointer off the idle chain.
        dr.next = self.idle_direct;
        self.idle_direct = Some(d);
    }

    /// Unpublish and release the backing of a region that is being abandoned mid-setup, the
    /// [arena-drop-direct-7] arm of `dedicated` pulled out so both failure paths can share it.
    ///
    /// Only called when `base` is non-null, which is upstream's own guard at [arena-drop-direct-8]: a region that
    /// never got a mapping has nothing to unpublish and nothing to release, and running the pair on
    /// it would hand a null range to the allocator of virtual address space.
    ///
    /// # Safety
    ///
    /// `d` must describe a region this arena mapped, and it must not be reachable through `large`,
    /// `direct_cache`, or any sheet entry, which is what makes unpublishing enough to make the unmap
    /// safe.
    unsafe fn reclaim_direct(&mut self, d: &mut Direct) {
        if d.region.base.is_null() {
            return;
        }
        // [arena-reclaim-direct-1].
        unsafe { crate::region::publish(&d.region, false) };
        // SAFETY: the caller guarantees `d` is a region this arena mapped and that it is not
        // reachable through any list or sheet entry, which is what makes the unmap safe.
        unsafe { crate::region::unback(&d.region) };
    }

    /// Grant a request too large for a window run as its own region, `dedicated` ([arena-reclaim-direct-2]).
    ///
    /// ```cpp
    /// chunk
    /// dedicated(usize size) noexcept
    /// {
    ///   const auto index = bin(size);
    ///   auto *d = direct_cache[index];
    ///   if ( d ) {
    ///     direct_cache[index] = nullptr;
    ///     if ( d->capacity >= size ) {
    ///       micron::atom::store(&d->live, true, micron::atomic_release);
    ///       return { d->base, d->capacity };
    ///     }
    ///     drop_direct(*d);
    ///   }
    ///   const usize step = micron::max(__system_pagesize, micron::min(__sheet_align, (usize{ 1 } << index) / 16));
    ///   const auto padded = micron::math::arith::checked::add(size, step - 1 + __fib_diagnostic);
    ///   if ( padded.overflow ) [[unlikely]]
    ///     return {};
    ///   const usize bytes = padded.value & ~(step - 1);
    ///   if ( idle_direct ) {
    ///     d = idle_direct;
    ///     idle_direct = d->next;
    ///     *d = {};
    ///   } else
    ///     d = metadata<__fib_direct>();
    ///   if ( !d ) [[unlikely]]
    ///     return {};
    ///   d->capacity = bytes - __fib_diagnostic;
    ///   d->cache_bin = index;
    ///   d->live = true;
    ///   if ( !__fib_back(*d, this, bytes, true) || !__fib_publish(*d, true) ) [[unlikely]] {
    ///     if ( d->base ) {
    ///       __fib_publish(*d, false);
    ///       __fib_unback(*d);
    ///     }
    ///     d->next = idle_direct;
    ///     idle_direct = d;
    ///     return {};
    ///   }
    ///   d->next = large;
    ///   if ( large ) large->prev = d;
    ///   large = d;
    ///   account(mapped_bytes, mapped_bytes + bytes);
    ///   account(tier_bytes[4], tier_bytes[4] + bytes);
    ///   return { d->base, d->capacity };
    /// }
    /// ```
    ///
    /// This is the tier-4 path: a request that no rank can hold gets a region of its own, findable
    /// through the sheet directory exactly as a window is, which is why `direct_of` can walk a
    /// pointer back to it and why `release` can hand it back later.
    ///
    /// The cache step `step` rounds the request up to something both page- and sheet-friendly, and it
    /// scales with the request rather than always rounding to a whole sheet: a 2 MiB sheet rounding
    /// applied to a 64 KiB request would waste most of the mapping. `bin(size)` is the power-of-two
    /// index, so `1 << index / 16` is roughly `size / 16` - a 1/16 over-grant cap, never below one
    /// page, never above a sheet.
    ///
    /// Deviations:
    ///
    /// 1. `index` is bounds-checked before `direct_cache[index]`. For a non-zero size that check cannot
    ///    fire: [`Self::bin`] ([arena-reclaim-direct-3]) is [`usize::BITS`] minus leading zeros minus one, so it is
    ///    at most 63 and the array is [`DIRECT_CACHE_BINS`] = 64 wide ([arena-reclaim-direct-4]). It exists for
    ///    `bin(0)`, which returns `u32::MAX` by the signedness documented at [arena-reclaim-direct-5] - the
    ///    C++ would then index a 64-entry array at 4294967295, so upstream has no valid answer there at
    ///    all. The port refuses, and returns the empty chunk like every other failure here.
    /// 2. The rounding uses checked shifts and saturating division instead of `1 << index`. Upstream's
    ///    `(usize{ 1 } << index) / 16` is fine for every reachable index, and this keeps it fine if
    ///    deviation 1's bound ever widens. The results are identical over the 64 real bins, verified by
    ///    computing both forms: the step is `PAGE_SIZE` (4096) through index 16, `1 << (index - 4)` from
    ///    index 17, and capped at [`crate::config::SHEET_ALIGN`] (2097152) from index 26.
    /// 3. `bytes - FIB_DIAGNOSTIC` saturates. On this profile the constant is 0 and `bytes` is at
    ///    least one page, so it cannot underflow; the checked form is kept for profiles where it can.
    /// 4. `d.live` is an `AtomicBool`, so the two writes upstream makes plain become `store` calls.
    ///    The reuse path keeps the release ordering the header has at [arena-reclaim-direct-6]; the fresh path is
    ///    Relaxed, matching [arena-reclaim-direct-7], because nothing else can see the descriptor until `publish` at
    ///    [arena-reclaim-direct-8] makes the region findable. The ordering map is in [arena-reclaim-direct-8].
    /// 5. `*d = {}` becomes an assignment of [`ValueInitialised::value_initialised`], the impl at
    ///    [arena-reclaim-direct-9]. A `..Direct::default()` rest pattern is not available: `Direct` derives only
    ///    `Debug` ([arena-reclaim-direct-10]). A field-by-field repair of the recycled descriptor would be shorter
    ///    is wrong here, because it tends to leave the outgoing grant's `region` in place, so a later
    ///    `drop_direct` on the recycled descriptor would unmap the range the returned chunk still points
    ///    into.
    /// 6. Not a divergence, recorded because the shapes differ. Upstream tests `if ( !d )` at [arena-reclaim-direct-11]
    ///    after `metadata<__fib_direct>()`; this port matches it with a `match` on the [`Option`] that
    ///    `metadata` returns, because that function reports failure as `None` rather than as null. Both
    ///    refuse the grant. `bin(0)` is what deviation 1 is really for: a size-0 request is the one input
    ///    where upstream's own index is out of range.
    /// 7. `checked::add(size, step - 1 + FIB_DIAGNOSTIC)` is a `checked_add` chain in Rust
    ///    ([arena-reclaim-direct-12]), with the same outcome: overflow means no grant.
    pub fn dedicated(&mut self, size: usize) -> Chunk {
        // [arena-dedicated-1].
        let index = usize::try_from(Self::bin(size)).unwrap_or(usize::MAX);
        if index >= DIRECT_CACHE_BINS {
            // Deviation 1.
            debug_assert!(false, "dedicated: bin {index} is outside direct_cache");
            return Chunk::EMPTY;
        }
        if let Some(mut dp) = self.direct_cache[index].take() {
            // [arena-dedicated-2]. The bin is cleared before the capacity test, so a too-small descriptor is
            // dropped rather than left cached for a request that also cannot use it.
            // SAFETY: `direct_cache` holds descriptors this arena allocated and linked; the
            // `take()` above removed the only shared reference.
            let d = unsafe { dp.as_mut() };
            if d.capacity >= size {
                // [arena-dedicated-3]. Deviation 4: release store, as the header specifies at [arena-dedicated-3].
                d.live.store(true, Ordering::Release);
                return Chunk { ptr: d.region.base, len: d.capacity };
            }
            // [arena-dedicated-4]. Wrong size for this bin; retire it and fall through to a fresh grant.
            self.drop_direct(dp);
        }
        // [arena-dedicated-5]. Rounding step for this size class. Deviation 2.
        let scaled = 1usize.checked_shl(index as u32).unwrap_or(usize::MAX).saturating_div(16);
        let step = usize::max(PAGE_SIZE, usize::min(SHEET_ALIGN, scaled));
        // [arena-dedicated-6]. Deviation 7.
        let Some(extra) = (step - 1).checked_add(crate::config::FIB_DIAGNOSTIC) else {
            return Chunk::EMPTY;
        };
        let Some(padded) = size.checked_add(extra) else {
            return Chunk::EMPTY;
        };
        // [arena-dedicated-7]. Round up to the step.
        let bytes = padded & !(step - 1);
        // [arena-dedicated-8]. Reuse an idle descriptor if there is one, else map a fresh one.
        let mut dp = match self.idle_direct.take() {
            Some(mut old) => {
                // SAFETY: `idle_direct` is a chain of descriptors this arena allocated.
                let od = unsafe { old.as_mut() };
                self.idle_direct = od.next;
                // [arena-dedicated-9]. Deviation 5: a full overwrite, not a field-by-field repair.
                *od = Direct::value_initialised();
                old
            }
            None => match metadata::<Direct>() {
                Some(np) => np,
                None => return Chunk::EMPTY,
            },
        };
        // SAFETY: `dp` is either popped from `idle_direct` or freshly mapped by `metadata`, and in
        // both cases nothing else refers to it.
        let d = unsafe { dp.as_mut() };
        // [arena-dedicated-10]. Deviation 3, and Deviation 4's Relaxed fresh-write arm.
        d.capacity = bytes.saturating_sub(crate::config::FIB_DIAGNOSTIC);
        d.cache_bin = index;
        d.live.store(true, Ordering::Relaxed);
        // [arena-dedicated-11]. Back it, then make it findable. Either failure abandons the grant.
        let ok = crate::region::back(&mut d.region, self.owner_token(), bytes, true)
            // SAFETY: the region was just mapped by this arena and is not yet linked anywhere, so
            // publishing it only makes it findable by us.
            && unsafe { crate::region::publish(&d.region, true) };
        if !ok {
            // [arena-dedicated-12].
            // SAFETY: `d` is ours alone and `reclaim_direct` guards on a null base.
            unsafe { self.reclaim_direct(d) };
            d.next = self.idle_direct;
            self.idle_direct = Some(dp);
            return Chunk::EMPTY;
        }
        // [arena-dedicated-13]. Push onto the `large` list, keeping the backward link.
        d.next = self.large;
        if let Some(mut l) = self.large {
            // SAFETY: `large` is a chain of live published descriptors owned by this arena.
            unsafe { l.as_mut() }.prev = Some(dp);
        }
        self.large = Some(dp);
        // [arena-dedicated-14]. The header accounts the *rounded* length, not the granted capacity, which is
        // the same field `drop_direct` decrements; `region.bytes` holds exactly this value because
        // `back` stores its `bytes` argument.
        let mapped = self.mapped_bytes.load(Ordering::Relaxed);
        Self::account(&self.mapped_bytes, mapped.saturating_add(bytes));
        if let Some(tier4) = self.tier_bytes.get_mut(4) {
            let t = tier4.load(Ordering::Relaxed);
            Self::account(tier4, t.saturating_add(bytes));
        }
        // [arena-dedicated-15].
        Chunk { ptr: d.region.base, len: d.capacity }
    }

    /// Locate the run that owns address `p` inside window `w`, `run_at` ([arena-dedicated-16]).
    ///
    /// ```cpp
    /// auto *w = static_cast<__fib_window *>(r);
    /// const usize page = (reinterpret_cast<uintptr_t>(p) - reinterpret_cast<uintptr_t>(w->base)) / __fib_unit;
    /// const u16 first = micron::atom::load(&w->start[page], micron::atomic_acquire);
    /// return first ? &w->runs[first - 1] : nullptr;
    /// ```
    ///
    /// `start[page]` is the publish channel [`Self::publish_run`] fills: `at + 1` for every page in the
    /// run's span, so the *first* page of a run carries its index and interior pages carry the same marker.
    /// A zero means "no run starts here" and yields `None`. The `- 1` on read is the inverse of the `+ 1`
    /// on write; the marker is `u16` precisely so zero stays available as the empty marker.
    ///
    /// The acquire is the load half of `publish_run`'s release store. A finder that sees a non-zero marker
    /// also sees the run's `cls`, `stride` and `slots` that were written before the publish.
    ///
    /// # Deviations
    ///
    /// 1. **`static` becomes an associated function taking `&mut Window`.** Upstream is a `static` member
    ///    reached through a `__fib_region *` it casts down to a window with `static_cast`. This port cannot
    ///    copy that cast: `Window` holds its region by composition, and because neither `Window` nor `Region`
    ///    is `repr(C)` (see the Representation note on [`ArenaState`]) the compiler is free to place the
    ///    `region` field anywhere in the struct - measured on the current build it sits well past the runs
    ///    array, not at offset 0. So the caller supplies the window it already resolved, and any future
    ///    narrowing from a `lookup` result must go through `offset_of!(Window, region)` at the point of use
    ///    rather than a bare pointer cast or a hard-coded offset. It is `&mut` and not `&` because the return
    ///    is a mutable run handle: handing out `NonNull<Run>` aliasing a `&Window` would let a caller mutate
    ///    a run through a shared borrow. The same reasoning is why [`Self::release_run`] takes `&mut Window`.
    /// 2. **No bounds mask on `page`.** Upstream reads `start[page]` unchecked, and it is safe there because
    ///    `page < FIB_UNITS` for any `p` genuinely inside the window: `region.bytes <= FIB_UNITS * FIB_UNIT`,
    ///    so `(p - base) / FIB_UNIT <= FIB_UNITS - 1`. A `p` outside the window is a caller bug upstream too,
    ///    and here it surfaces as an index-out-of-bounds panic rather than silent memory corruption. The
    ///    debug assertion names that contract instead of relying on the panic's wording.
    #[must_use]
    pub fn run_at(w: &mut Window, p: *const u8) -> Option<NonNull<Run>> {
        // [arena-run-at-1]. Wrapping so a `p` below base yields a huge page that fails the bound loudly, not a panic
        // in the subtraction itself - the same choice `region::lookup` makes for its offset from the base.
        let page = (p as usize).wrapping_sub(w.region.base as usize) / FIB_UNIT;
        debug_assert!(
            page < FIB_UNITS,
            "run_at: p is not inside the window's FIB_UNITS-page span; the caller resolved the wrong region"
        );
        // [arena-run-at-2]. Acquire, pairing with publish_run's release. `start` is `[AtomicU16; FIB_UNITS]`.
        let first = w.start[page].load(Ordering::Acquire);
        // [arena-run-at-3]. A zero marker means no run starts at this page. `first - 1` is a u16 subtraction that
        // cannot underflow because the zero case already returned.
        if first == 0 { None } else { Some(NonNull::from(&mut w.runs[usize::from(first) - 1])) }
    }

    /// Read-only form of [`Self::run_at`] ([arena-run-at-4]): the same page lookup, yielding
    /// `Option<&Run>` instead of a mutable handle.
    ///
    /// Upstream has one function here, whose `__fib_run *` is usable both ways because a C++ pointer does not
    /// record whether the caller is allowed to write through it. The port cannot copy that: [`Self::run_at`]
    /// takes `&mut Window` precisely so handing out a writable run is licensed by the signature. That makes it
    /// unusable from `extent`, which is where the distinction earns its keep.
    ///
    /// `__size_of_alloc` ([arena-run-at-5]) is `const noexcept` and takes no gate; [arena-run-at-5]
    /// [arena-run-at-6] call it on an address the calling thread was never granted exclusive access to. So a
    /// query for "how big is this allocation" is a *shared* read in the design, and a Rust signature that
    /// demanded `&mut Window` would either be false advertising or would force the gate onto a path upstream
    /// deliberately leaves unlocked.
    ///
    /// # Deviations
    ///
    /// 1. **Two entry points instead of one.** The body below is the same four lines as [`Self::run_at`],
    ///    differing only in the borrow it hands back. Merging them behind a common helper would move
    ///    `run_at`'s marker arithmetic out of the span `scripts/mutate-run-at-sam.py` measures, which would
    ///    invalidate landed U7 evidence rather than merely relocating it. So the duplication is deliberate and
    ///    pinned behaviourally instead: `run_at_shared_and_run_at_agree_on_every_page` runs both over the whole
    ///    page span for several marker layouts and requires identical answers. Drift is caught, not assumed
    ///    away. If a later unit needs a third shape, that is the moment to refactor and re-sweep U7.
    /// 2. **The bounds contract is the same as `run_at`'s deviation 2**: `page < FIB_UNITS` holds for any `p`
    ///    genuinely inside the window, and a `p` outside it is a caller bug that surfaces as a panic here.
    #[must_use]
    pub fn run_at_shared(w: &Window, p: *const u8) -> Option<&Run> {
        // [arena-run-at-shared-1]. Same wrapping offset as [`Self::run_at`]: a `p` below base must yield a page that fails the
        // bound loudly rather than an overflow panic in the subtraction.
        let page = (p as usize).wrapping_sub(w.region.base as usize) / FIB_UNIT;
        debug_assert!(
            page < FIB_UNITS,
            "run_at_shared: p is not inside the window's FIB_UNITS-page span; the caller resolved the wrong region"
        );
        // [arena-run-at-shared-2]. Acquire, pairing with publish_run's release: seeing the marker means seeing the run fields
        // written before the publish. Reads only, so the shared borrow is enough.
        let first = w.start[page].load(Ordering::Acquire);
        // [arena-run-at-shared-3]. The `- 1` inverts publish_run's `+ 1`.
        if first == 0 { None } else { Some(&w.runs[usize::from(first) - 1]) }
    }

    /// The usable size of the allocation at `p` within `region`, `extent` ([arena-run-at-shared-4]).
    ///
    /// ```cpp
    /// static usize
    /// extent(__fib_region *range, const void *p) noexcept
    /// {
    ///   if ( range->direct ) {
    ///     auto *d = static_cast<__fib_direct *>(range);
    ///     return p == d->base && micron::atom::load(&d->live, micron::atomic_acquire) ? d->capacity : 0;
    ///   }
    ///   auto *r = run_at(range, p);
    ///   if ( !r ) return 0;
    ///   const int slot = r->index(p);
    ///   return slot >= 0 && r->has(slot) ? (r->cls ? r->lengths.get(slot, r->capacity) : usize(r->capacity)) : 0;
    /// }
    /// ```
    ///
    /// Zero is the answer for "not ours", and it is the only value that can be, because `__size_of_alloc`
    /// ([arena-run-at-shared-5]) turns the result into a boolean with `!= 0` for `present` ([arena-run-at-shared-5], not yet ported).
    /// Every arm therefore returns 0 rather than reporting a length it cannot vouch for: a freed direct, an
    /// unpublished page, a pointer that is not a slot start, a slot no longer live.
    ///
    /// Three separate questions are collapsed into that one number, and the order is load-bearing:
    ///
    /// - the direct arm tests *identity* (`p == d->base`), not containment. A direct allocation has exactly one
    ///   live address, its base; interior pointers are not grants and must not report a size.
    /// - the window arm locates a run, then asks whether `p` is one of its slot starts (`index`), then asks
    ///   whether that slot is still handed out (`has`). Each step needs the previous one; skipping the
    ///   liveness test would report the size of a freed slot, which is the answer `present` ([arena-run-at-shared-6]) is
    ///   supposed to give.
    /// - the length is `lengths.get(slot, capacity)` only for a classed run. A whole-grant run has `cls == 0`
    ///   (nothing in `whole` at [arena-run-at-shared-7] assigns it) and its `capacity` is the extent less the diagnostic
    ///   header, `bytes - __fib_diagnostic` ([arena-run-at-shared-8]) - the usable payload, which is what the caller of
    ///   `__size_of_alloc` wants back. With redzones off, as this profile has them,
    ///   [`crate::runs::Lengths`] is the erased form whose `get` returns its capacity argument
    ///   ([arena-run-at-shared-9], the `Enabled = false` primary template), so both arms evaluate
    ///   `r.capacity as usize` today. The branch is kept anyway, for two reasons: it mirrors upstream
    ///   line for line, and if redzones are ever enabled `__fib_lengths<true>::get` ([arena-run-at-shared-10]) reads the
    ///   per-slot table instead, which changes the classed arm only - a whole-grant run has one slot whose
    ///   length is the whole extent.
    ///
    /// # Deviations
    ///
    /// 1. **`static_cast` becomes [`window_of`] / [`direct_of`].** Upstream narrows the region pointer with a
    ///    cast that is only correct because the base subobject sits at offset 0; this port composes the region
    ///    into the object at a compiler-chosen offset, so the narrowing has to be container-of. That is the U8
    ///    work this unit is the first real consumer of.
    /// 2. **The window arm goes through [`Self::run_at_shared`], not a mutable `run_at`.** Upstream's `run_at`
    ///    returns a writable pointer and `extent` only reads through it. Reproducing that with the port's
    ///    `&mut Window` version would mean creating a mutable reference to a window the caller may not
    ///    exclusively own, which is UB the moment another thread is in the arena, and `__size_of_alloc` runs
    ///    without the gate.
    /// 3. **`has(slot)` is not reached with a negative index.** Upstream relies on C++'s `live[negative]`
    ///    never being evaluated because of the `&&`, and the port's `has` takes a `usize`, so the `i32` is
    ///    bound-checked into the type first. Same behaviour, but the rejection is explicit rather than
    ///    inherited from short-circuit evaluation, and it does not depend on `live` happening to be indexed
    ///    through a method that clamps.
    /// 4. **No clamp of the slot against [`crate::config::RUN_SLOTS`].** `index` already returns -1 for
    ///    `slot >= slots`, and `slots` is capped at `RUN_SLOTS` where it is set, so a slot number reaching
    ///    `has` is in range for as long as the metadata is sane. If it is not sane, `has` indexes
    ///    `[AtomicU8; RUN_SLOTS]` and panics, which is the port's standing policy for a violated contract -
    ///    the same choice `run_at` documents for its own page bound. Clamping instead would turn corrupt
    ///    bookkeeping into a silent "not ours", which is the one answer `__size_of_alloc` cannot distinguish
    ///    from a genuine foreign pointer.
    ///
    /// # Safety
    ///
    /// `region` must be null, or address a `Region` embedded in a live [`Window`] (with `region.direct` clear)
    /// or [`Direct`] (with it set), and no `&mut` to that object may exist for the duration of the call. That
    /// is what makes the two `&*` dereferences below sound, and it is the same contract [`window_of`] and
    /// [`direct_of`] state; it is restated here because satisfying it is the caller's job, not the narrowing
    /// helpers'. Upstream enforces the equivalent condition with `r->owner == this` at [arena-run-at-shared-11] - an identity
    /// test, not an aliasing test - so a caller that skips it inherits upstream's race rather than this port's.
    #[must_use]
    pub unsafe fn extent(region: *const Region, p: *const u8) -> usize {
        if region.is_null() {
            return 0;
        }
        // [arena-extent-1]. The same tag `lookup` callers branch on; `region` is known live by the contract.
        if unsafe { &*region }.direct {
            // Deviation 1. [arena-extent-2], container-of instead of `static_cast`.
            let d = unsafe { &*direct_of(region) };
            // [arena-extent-3]. Acquire pairs with `release`'s release-store ([arena-extent-3]) and `dedicated`'s adoption store
            // ([arena-extent-4]); the ordering map lives on the `Direct::live` field docs. The address test comes
            // first, matching upstream: `p != d.base` is the common case on a foreign pointer and needs no
            // atomic at all.
            if d.region.base.cast_const() == p && d.live.load(Ordering::Acquire) {
                d.capacity
            } else {
                0
            }
        } else {
            // Deviation 1 + 2. [arena-extent-5], narrowed then read-located.
            let Some(r) = Self::run_at_shared(unsafe { &*window_of(region) }, p) else {
                return 0;
            };
            // [arena-extent-6]. `index` already answers -1 for "not a slot start", including for a pointer below the
            // run's first slot address - see the deviation note on `Run::index` for when that is reachable.
            let Ok(slot) = usize::try_from(r.index(p)) else {
                return 0;
            };
            // Deviation 3 + 4 + [arena-extent-7]. `has` is the liveness byte, and the slot is in range because
            // `index` bounded it by `slots`; `lengths.get` ignores the slot in the erased form, so the
            // classed and unclassed arms differ only in which capacity they report.
            if r.has(slot) {
                if r.cls != 0 {
                    r.lengths.get(slot, r.capacity as usize)
                } else {
                    r.capacity as usize
                }
            } else {
                0
            }
        }
    }

    /// Forget the temporal grant `last` names, `forget_temporal` ([arena-extent-8]).
    ///
    /// ```cpp
    /// static void
    /// forget_temporal(chunk &last) noexcept
    /// {
    ///   auto *range = __fib_lookup(last.ptr);
    ///   if ( range->direct )
    ///     static_cast<__fib_direct *>(range)->temporal = false;
    ///   else
    ///     run_at(range, last.ptr)->temporal = false;
    ///   last = {};
    /// }
    /// ```
    ///
    /// The inverse of the `temporal = true` the grant path records: `launder` ([arena-extent-9])
    /// marks a fresh temporal grant live on its owning `Direct` or `Run`, and this clears the same
    /// bit when that memo entry is overwritten ([arena-extent-10]) or drained (`__adopt_worker` [arena-extent-10]
    /// `freeze` [arena-extent-11]). The flag is not decorative: [`Self::can_reclaim`] refuses to evict a run
    /// whose `temporal` is set ([arena-extent-12]), so leaving it true after the memo moves on would
    /// strand the run against reclaim forever. Clearing it is what makes the slot evictable again.
    ///
    /// `last` is taken as `&mut Chunk` because every upstream caller passes one of the
    /// [`Self::last_temporal`] array's own slots ([arena-extent-13] iterates the array, [arena-extent-13]/[arena-extent-13]
    /// index it), and the last statement `last = {}` writes the caller's entry. Upstream's `static`
    /// becomes an associated function with no `self`: the body reads only the global region
    /// directory and the run/direct it resolves to, never an [`ArenaState`] field, so taking
    /// `&mut self` would overstate what the call needs. The `chunk` member types are the port's
    /// [`Chunk`], and the empty value is [`Chunk::EMPTY`] ([arena-extent-14], [arena-extent-14], [arena-extent-14]).
    ///
    /// # Deviations
    ///
    /// 1. **Container-of narrowing instead of `static_cast`.** [arena-extent-15] and [arena-extent-15] down-cast the
    ///    `lookup` result with `static_cast`; the port goes through [`direct_of`] / [`window_of`],
    ///    which apply the real field offset (`runs.rs` composes rather than inherits, per the
    ///    [`window_of`] doc). Same target object, honest address.
    /// 2. **A null or unresolvable region clears the memo and stops.** Upstream dereferences
    ///    `range` ([arena-extent-16]) and `run_at(...)` ([arena-extent-16]) without a guard, so a pointer that resolves
    ///    null or to a window with no run at that page is undefined behaviour there. Here the empty
    ///    `*last = {}` still happens - forgetting a grant that cannot be located is the caller's
    ///    intent regardless - and only the flag write is skipped behind a `debug_assert`. This is
    ///    the same "refuse, do not corrupt" stance [`Self::extent`] takes for the identical
    ///    narrowing ([arena-extent-17], null region returns 0).
    /// 3. **`temporal` is a plain field write.** [`Run::temporal`] and [`Direct::temporal`] are
    ///    `bool`, not atomics: [arena-extent-18]/[arena-extent-18] are owner-thread stores reached under the grant lock
    ///    ([arena-extent-19], [arena-extent-19], [arena-extent-19]), and no foreign path reads them, so there is nothing to order.
    ///
    /// # Safety
    ///
    /// `last.ptr` must be null or a live allocation in a region this arena owns, and the caller must
    /// hold exclusive arena access. Those are the [`window_of`] / [`direct_of`] embedding contract
    /// plus the gate: the two `temporal` writes mutate a run/direct that other owner-path code
    /// reads, and only an exclusive holder may be doing this while the memo is being rewritten.
    /// A null `last.ptr` (an empty memo) is legal and just clears `last`.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "no production caller yet: the grant path that sets `temporal` (launder, [c9]) \
            and the drain paths ([c10], [c11]) that would call this are still ahead of U6a; \
            arena_test.rs is the only caller so far"
        )
    )]
    pub unsafe fn forget_temporal(last: &mut Chunk) {
        // An empty memo (`last.ptr` null) has no owner to clear, but `last = {}` ([arena-forget-temporal-1]) is still
        // the unconditional postcondition, so normalise it and stop. Upstream never reaches here with
        // a null `last.ptr` (every call is behind `if ( last.ptr )`, [arena-forget-temporal-2]/[arena-forget-temporal-2], or an equality
        // test, [arena-forget-temporal-3]), so this is the documented legal-input case rather than an error path.
        if last.ptr.is_null() {
            *last = Chunk::EMPTY;
            return;
        }
        // [arena-forget-temporal-4]. The directory lookup is the same one `extent` runs.
        let region = crate::region::lookup(last.ptr);
        // Deviation 2. A non-null `last.ptr` that no longer resolves to a region cannot have its
        // flag cleared, so skip the write and still forget the entry.
        if region.is_null() {
            debug_assert!(
                false,
                "forget_temporal: last.ptr did not resolve to a region; memo \
                cleared but no owner flag could be written"
            );
            *last = Chunk::EMPTY;
            return;
        }
        // [arena-forget-temporal-5]. The same `direct` tag `lookup` callers branch on.
        if unsafe { &*region }.direct {
            // Deviation 1. [arena-forget-temporal-6], container-of instead of `static_cast`.
            // SAFETY: by the contract `region` is embedded in a live `Direct` owned by this arena
            // under exclusive access, so the write does not race another owner-path reader.
            let d = unsafe { &mut *direct_of(region).cast_mut() };
            d.temporal = false;
        } else {
            // Deviation 1. [arena-forget-temporal-7], the window half of the same narrowing, then `run_at` to locate
            // the run by page within it ([arena-forget-temporal-8]).
            // SAFETY: by the contract `region` is embedded in a live `Window`; `window_of` walks
            // back to it and the `&mut` is licensed by the exclusive-access precondition above.
            let w = unsafe { &mut *window_of(region).cast_mut() };
            match Self::run_at(w, last.ptr) {
                // [arena-forget-temporal-9]. `run_at` already resolved the page and marker; this is the run that
                // carries `last.ptr`.
                Some(mut rp) => unsafe { rp.as_mut() }.temporal = false,
                // Deviation 2. No run starts on that page - upstream would dereference the null.
                None => debug_assert!(
                    false,
                    "forget_temporal: no run at last.ptr in a resolved window; memo cleared, flag \
                    left alone"
                ),
            }
        }
        // [arena-forget-temporal-10]. Whole-assignment, the C++ `last = {}`.
        *last = Chunk::EMPTY;
    }

    /// Move a run to the front of its rank's quarantine and retire the one it displaces,
    /// `quarantine_run` ([arena-forget-temporal-11]).
    ///
    /// ```cpp
    /// [[gnu::always_inline]] void
    /// quarantine_run(__fib_run &r) noexcept
    /// {
    ///   auto *previous = quarantined[r.rank];
    ///   quarantined[r.rank] = &r;
    ///   if ( previous ) release_run(*previous);
    /// }
    /// ```
    ///
    /// The quarantine holds at most one run per rank (`quarantined[__fib_rank_count]{}`, [arena-forget-temporal-12])
    /// so installing `r` necessarily displaces whatever was there, and the displaced run has now
    /// lost its only reclamation deferral - [`Self::can_reclaim`] tests `quarantined[r.rank] == &r`
    /// ([arena-forget-temporal-13]) as one of three blockers, so releasing the old head is what lets that
    /// memory go back to the tree again. Upstream releases it with the default `discard_idle = true`
    /// ([arena-forget-temporal-14]), which the port expresses by calling `Self::release_run_for` with `true`.
    ///
    /// # Resolving `release_run`'s arguments from a stored handle
    ///
    /// Upstream's `release_run(*previous)` reads `*previous.window` ([arena-forget-temporal-15]); this port's
    /// [`Self::release_run`] takes the `&mut Window` and `page` as arguments, for the reasons on its
    /// own doc ([arena-forget-temporal-16]). `Self::release_run_for` is the bridge that recovers both from a
    /// run that has no page in hand: it reads `r.window` and `nodes[r.node].start`. It was written
    /// for exactly this call site - the release-run doc names `quarantine_run` ([arena-forget-temporal-17])
    /// and vacate_slot already reaches release_run through it ([arena-forget-temporal-18]), so the shape is
    /// established, not new here.
    ///
    /// # Deviations
    ///
    /// 1. **`rank` is bounds-checked.** `quarantined` has [`RANK_COUNT`] entries and `r.rank` is a
    ///    raw `u8`; upstream indexes it unchecked ([arena-forget-temporal-19]). The port refuses an out-of-range rank
    ///    (the same way [`Self::park`] refuses one, [arena-forget-temporal-20]) rather than index past the
    ///    array: a run that cannot name a quarantine slot cannot occupy one, so the whole operation
    ///    is a no-op for it. This matches every other `quarantined` reader, which only ever looks at
    ///    an in-range rank ([arena-forget-temporal-21]).
    /// 2. **Displacing itself is refused, not released.** Upstream would call `release_run(*previous)`
    ///    even if `previous == &r` ([arena-forget-temporal-22] stores `&r` first, then [arena-forget-temporal-22] releases whatever was
    ///    read at [arena-forget-temporal-23], which equals `&r` only if `r` was already the head). That path is
    ///    unreachable from upstream's own callers, and in Rust releasing the very run this function
    ///    borrows mutably would alias the caller's `&mut Run`, so the identity case is skipped
    ///    behind a `debug_assert`. A real double-quarantine is a caller bug; this makes it inert
    ///    instead of undefined.
    /// 3. **`previous` is a raw handle, not a live borrow across the release.** The displaced run
    ///    may live in the *same* window as `r` (one window can hold several runs of a rank), so
    ///    after storing `r`'s handle this function never dereferences `r` again - exactly the
    ///    identity-handle rule the [`Self::release_run`] doc sets out ([arena-forget-temporal-24]). The release
    ///    re-borrows through the window, which keeps the caller's `&mut Run r` from aliasing the
    ///    `&mut Window` the reclaim walks.
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "no production caller yet: quarantine_run's two upstream callers are both arms \
            of release ([c12], [c13]), which is U6b; arena_test.rs is the only caller so far"
        )
    )]
    pub fn quarantine_run(&mut self, r: &mut Run) {
        // Deviation 1. Upstream subscripts `quarantined[r.rank]` ([arena-quarantine-run-1]) with no bound. The array is
        // `__fib_rank_count` long ([arena-quarantine-run-2]), 13 on this profile, while `rank` is a `u8`, so a
        // rank at or above the count is an out-of-bounds write in the C++. The port reads the bound
        // and refuses the rank instead: a overrun is not recoverable, and this sits on a free-adjacent
        // path where a panic would unwind through a destructor.
        let rank = usize::from(r.rank);
        if rank >= RANK_COUNT {
            debug_assert!(
                false,
                "quarantine_run: rank {} is outside the {RANK_COUNT}-entry quarantine",
                r.rank
            );
            return;
        }
        // [arena-quarantine-run-3]. Read the displaced head before overwriting it.
        let previous = self.quarantined[rank];
        // [arena-quarantine-run-4]. `r` becomes the new head for its rank. The `&mut Run` here is a temporary reborrow
        // consumed by the `NonNull` conversion; `r` itself is not dereferenced again (deviation 3).
        let me = NonNull::from(&mut *r);
        self.quarantined[rank] = Some(me);
        // [arena-quarantine-run-5]. Retire the run this displaced, if any.
        if let Some(mut p) = previous {
            // Deviation 2. Upstream releases the previous head unconditionally ([arena-quarantine-run-6]). That is safe
            // in the C++ because its callers reach `quarantine_run` only for a run that is not
            // already the head - [arena-quarantine-run-7] tests `quarantined[r.rank] == &r` before reclaiming - but a
            // self-displacement here would leave `quarantined[rank]` dangling at a run
            // `release_run_for` may have returned to the free pool. The port guards the case, inert
            // in release and asserted in debug.
            if p == me {
                debug_assert!(
                    false,
                    "quarantine_run: rank {rank} already quarantined this run; it is its own \
                    predecessor, so nothing is released"
                );
                return;
            }
            // SAFETY: `p` is a handle this arena stored on its own quarantine, so it names a run in
            // a tracked window this arena owns. Under the caller's exclusive access no other owner
            // path holds that run, and `r`'s borrow is not live across this call (deviation 3), so
            // the `&mut Run` cannot alias the `&mut Window` `release_run_for` reaches through.
            self.release_run_for(unsafe { p.as_mut() }, true);
        }
    }

    /// Return one allocation to the arena, `release` ([arena-quarantine-run-8]).
    ///
    /// This is the free path. Every public deallocation reaches it: `free(p)` ([arena-quarantine-run-9]), `free(chunk)`
    /// ([arena-quarantine-run-10]), the retiring `release_soon` variants ([arena-quarantine-run-10], [arena-quarantine-run-10]), the known-region fast path
    /// `__pop_known` hands back through ([arena-quarantine-run-11]), and `consume` ([arena-quarantine-run-11]). It returns `false` only
    /// when the pointer is not ours or is not a live grant; every accepted free returns `true`,
    /// including the ones that merely move a run between lists.
    ///
    /// ```cpp
    /// release(byte *p, usize claimed, bool retire, bool remote = false,
    ///         __fib_region *range = nullptr) noexcept
    /// ```
    ///
    /// # Shape
    ///
    /// Two disjoint object graphs are walked here, and the whole function is arranged around keeping
    /// them apart. A run lives inside a `Window`, and the operations that retire or reclaim it
    /// (`Self::release_run_for`, `Self::purge`) reach *through* that window to the sheet and the
    /// tree. So `r` is held as a `NonNull` handle rather than a `&mut Run`, and re-borrowed at each
    /// use, which is the same identity-handle discipline [`Self::release_run`] documents in its
    /// Shape section and `quarantine_run` relies on above. Holding both a `&mut Run` and the
    /// `&mut Window` that contains it would be an aliasing error, not a style preference.
    ///
    /// The `remote` parameter is *not* ported. Upstream uses it for exactly one thing, the
    /// `ABC_DOCTOR` block at [arena-quarantine-run-12] that suppresses tombstone recording for frees arriving
    /// from another thread, and it is discarded otherwise (`(void)remote;` at [arena-quarantine-run-13]). This profile
    /// has `DOCTOR = false` ([arena-quarantine-run-14]), so the block does not exist and the argument would be
    /// a parameter nothing can observe. `claimed` is kept because it is load-bearing even with the
    /// scrub flags off: it selects `size` versus `claimed` for `scrub` at [arena-quarantine-run-15], and `scrub` is what
    /// a doctor or sanitizer build would wipe.
    ///
    /// # Deviations
    ///
    /// 1. **`range` is a parameter, not a default argument.** Upstream takes
    ///    `__fib_region *range = nullptr` and calls `__fib_lookup` only when it is absent ([arena-quarantine-run-16]).
    ///    Rust has no default arguments; the port takes `Option<*const Region>`, which preserves the
    ///    caller's ability to skip a second lookup, and no caller can be written yet so no caller
    ///    has opinions about ergonomics.
    /// 2. **The owner test is by token identity, and `Region::owner` is an `Option`.** [arena-quarantine-run-17] compares
    ///    `range->owner != this`. The port stores the owner as [`crate::region::Owner`], a nullable
    ///    `NonNull<c_void>` ([arena-quarantine-run-18], [arena-quarantine-run-18]), because a declared-but-unbacked window
    ///    genuinely has no owner and a non-null type would need a fake address to say so. A null owner
    ///    is therefore "not mine", which is the answer [arena-quarantine-run-19] wants for a region nobody claimed.
    ///    `Self::owner_token` is the same value the back and publish paths store, and it is derived
    ///    from `&mut self` rather than from an arena address, so a bare `ArenaState` compares against
    ///    the token its windows carry. That works because `offset_of!(Arena, state) == 0`, measured and
    ///    noted on [`Arena`], which makes the state address and the enclosing arena address coincide.
    /// 3. **`verify_redzone` is not ported, because `REDZONE` is compile-time false.** [arena-quarantine-run-20]
    ///    sit inside `if constexpr ( __default_redzone )`. This profile asserts `!REDZONE` at
    ///    [arena-quarantine-run-21], so the arm is dead in C++ and the port writes no code for a branch that
    ///    cannot be taken. A future feature that turns redzones on needs `verify_redzone` ([arena-quarantine-run-22])
    ///    and `fail_state` together; neither exists yet and neither is stubbed here.
    /// 4. **The three free-time scrubs are inlined as their compile-time values.** [arena-quarantine-run-23] is the
    ///    first of the three calls, `poison_on_free(p, scrub)`, and its shape at [arena-quarantine-run-24] is
    ///    an `if constexpr` around the wipe, so a false flag makes it a no-op with no loop and no memset.
    ///    All three flags are false in this profile: `ZERO_ON_FREE` ([arena-quarantine-run-25]), `POISON_ON_FREE`
    ///    ([arena-quarantine-run-26]), `FULL_ON_FREE` ([arena-quarantine-run-26]). The port keeps the `!range->frozen` test
    ///    the length computation, because both are the observable structure of [arena-quarantine-run-27] and a build
    ///    with the flags on needs them, but writes no wipe. Same reasoning for the two stat calls at
    ///    [arena-quarantine-run-28], whose switch `COLLECT_STATS` ([arena-quarantine-run-28]) turns off, and for the
    ///    doctor block at [arena-quarantine-run-29], which `DOCTOR` ([arena-quarantine-run-29]) compiles away. The
    ///    `!range->frozen` test at [arena-quarantine-run-30] is *not* ported: with the wipes gone it is an atomic load whose
    ///    result feeds nothing, so it would be a real instruction cost on the free path for a dead value.
    ///    The later frozen reads ([arena-quarantine-run-31], [arena-quarantine-run-31], [arena-quarantine-run-31]) are separate, they do change behaviour, and they
    ///    are ported.
    /// 5. **The direct-path `cache_bin` index is bounds-checked.** [arena-quarantine-run-32] subscript
    ///    `direct_cache[d.cache_bin]` with no test, while the array is [`DIRECT_CACHE_BINS`] = 64 long
    ///    ([arena-quarantine-run-33]) and `cache_bin` is a `usize` ([arena-quarantine-run-33]). `dedicated` only ever stores
    ///    `bin(size)`, which is at most 63 for a nonzero size - [arena-quarantine-run-34] - so the C++
    ///    is safe *for its own writers*. The port refuses an out-of-range bin rather than indexing
    ///    past the array, because `cache_bin` is a plain field a corrupt or hand-built descriptor can
    ///    set to anything, and this is the same reasoning as [`Self::dedicated`]'s check at
    ///    [arena-quarantine-run-35].
    /// 6. **`128u << 20` is written in full.** [arena-quarantine-run-36] compares against `(128u << 20)`, a 32-bit
    ///    literal; the port spells the same value as a `usize` constant inline rather than trusting a
    ///    shift's type, because `size` here is a `usize` and a 128 MiB cap is a policy number worth
    ///    reading rather than folding.
    /// 7. **`park` returns `bool` in this port and the result is consumed.** Upstream's `park` at
    ///    [arena-quarantine-run-37] is `void` and cannot report anything; ours returns `false` for an out-of-range rank
    ///    ([arena-quarantine-run-38]). [arena-quarantine-run-38] ignores the outcome because upstream has none to ignore. The port tests
    ///    the rank before reaching `park` instead and releases on refusal, so the two agree on behaviour
    ///    and the `bool` is not silently discarded.
    ///
    /// # `remote` and the six gate sites
    ///
    /// Upstream opens an owner scope at each caller ([arena-quarantine-run-39], [arena-quarantine-run-39], [arena-quarantine-run-39], [arena-quarantine-run-39]) and relies on
    /// that convention inside `release`. The plan's §9(ii) recommends carrying the proof as an unused
    /// parameter. The port keeps `ArenaState::release` gate-free and takes the proof on the `Arena`
    /// wrapper instead, for the reason the module doc gives ([arena-quarantine-run-40]): the entry points
    /// are where the `(&mut ArenaState, &Owner<'_>)` pair gets exercised against a real caller, and
    /// `Arena` is the type that owns the gate. A parameter that exists only to be ignored is also the
    /// kind of thing a later contributor deletes, which would silently drop the enforcement the plan
    /// wants. When U7/U8 add `Arena::free`, that is where the token appears.
    #[must_use]
    pub fn release(
        &mut self,
        p: *mut u8,
        claimed: usize,
        retire: bool,
        range: Option<NonNull<Region>>,
    ) -> bool {
        // [arena-release-1]. A caller that already resolved the region passes it in; the fast path in
        // `__pop_known` ([arena-release-2]) exists precisely so the lookup is not repeated.
        let range = match range {
            Some(r) => r,
            None => match NonNull::new(crate::region::lookup(p).cast_mut()) {
                Some(r) => r,
                // [arena-release-3]. A pointer outside every reservation is not ours, and "not ours" is the only
                // answer `__size_of_alloc` can report, so it must not be confused with an error.
                None => return false,
            },
        };
        // SAFETY: `lookup` returns either null or a pointer into the published region directory, and
        // `NonNull::new` above excluded null. A caller passing `range` explicitly promises it names a
        // live region, the same contract [`Self::extent`] states at [arena-release-4].
        //
        // The borrow is deliberately scoped to this one expression. Everything below reaches the same
        // memory as `&mut` through `direct_of`/`window_of`, so a `&Region` kept alive across them would
        // alias the mutable reference. Upstream has no such problem because it passes the raw pointer
        // around freely; the narrowing helpers are what make the aliasing visible here.
        let direct = {
            let region = unsafe { &*range.as_ptr() };
            // Deviation 2. [arena-release-5], the ownership half. A null owner reads as unowned, hence not ours.
            if region.owner != self.owner_token() {
                return false;
            }
            region.direct
        };

        // [arena-release-6]. `r` is a handle, never a live borrow across the window surgery below
        // (shape note above); `slot` and `size` are the two facts every later arm needs.
        // [arena-release-7]. Both are handles rather than long-lived borrows: every operation below that
        // takes the window (`purge`, `quarantine_run` through `release_run_for`) also reaches the arena,
        // so a `&mut Window` alive across those calls would alias the `&mut ArenaState`. Upstream has no
        // such problem because it keeps raw pointers and a C++ reference to the same window side by side.
        let mut run: Option<NonNull<Run>> = None;
        let mut slot = 0usize;
        let size: usize;

        if direct {
            // [arena-release-8]. The narrowing helper is container-of, not a base-class cast, which is why
            // the `direct` tag has to be read off the region before it. `dp` is the same
            // address `d` reads through, kept as a handle because the three arms below each hand it to
            // `drop_direct`, which takes the descriptor by `NonNull` rather than by borrow.
            let mut dp = NonNull::new(unsafe { direct_of(range.as_ptr()) }.cast_mut())
                .expect("release: direct_of on a non-null region cannot be null");
            let d = unsafe { dp.as_mut() };
            // [arena-release-9]. A direct grant is the whole object, so `p` must be its base, and it must be
            // live: a freed-but-cached descriptor fails the `live` test, which is what stops a double
            // free of a direct from being mistaken for a second grant.
            if d.region.base != p || !d.live.load(Ordering::Acquire) {
                return false;
            }
            size = d.capacity;
        } else {
            // [arena-release-10].
            let mut vw = NonNull::new(unsafe { window_of(range.as_ptr()).cast_mut() })
                .expect("release: window_of on a non-null region cannot be null");
            let Some(rp) = Self::run_at(unsafe { vw.as_mut() }, p) else {
                return false;
            };
            // [arena-release-11]. `index` returns -1 when `p` matches no slot, and `has` is the liveness
            // byte, so these two tests together are "this is a live grant from this run".
            let i = unsafe { rp.as_ref() }.index(p);
            if i < 0 || !unsafe { rp.as_ref() }.has(i as usize) {
                return false;
            }
            slot = i as usize;
            // [arena-release-12]. A classed run reports its recorded length; a whole-grant run (`cls == 0`) is
            // exactly its capacity. `Lengths::get` returns `capacity` unconditionally in the erased
            // form ([arena-release-13]), which is the `__default_redzone == false` specialisation.
            let r = unsafe { rp.as_ref() };
            size = if r.cls != 0 {
                r.lengths.get(slot, r.capacity as usize)
            } else {
                r.capacity as usize
            };
            // Deviation 3: the [arena-release-14] redzone arm is dead in this profile.
            run = Some(rp);
        }

        // [arena-release-15]. Our hot slot names this exact pointer, so it is no longer a usable hint.
        // Whole-assignment, the C++ `hot = {}`.
        if self.hot.ptr == p {
            self.hot = HotSlot::default();
        }
        // [arena-release-16]. Deviation 4. A short claim scrubs only what the caller says it used; a full
        // oversized claim scrubs the whole object. The name is kept with a leading underscore rather than
        // deleted, because it is the argument all three free-time wipes would take and the value they
        // would take it at, and because a claim shorter than the grant is otherwise silently dropped on
        // the floor here. The `!range->frozen` guard at [arena-release-17] is deliberately not evaluated here; see
        // deviation 4, which explains why a dead load is worse on a free path than an absent one.
        let _scrub = if claimed != 0 && claimed < size { claimed } else { size };

        if direct {
            let mut dp = NonNull::new(unsafe { direct_of(range.as_ptr()) }.cast_mut())
                .expect("release: direct_of on a non-null region cannot be null");
            let d = unsafe { dp.as_mut() };
            // [arena-release-18]. The release store is what publishes the free to a foreign thread that loaded
            // `live` above; `drop_direct` deliberately does not clear this byte, so this store is the
            // only thing that makes a freed direct invisible to a later `extent` scan.
            d.live.store(false, Ordering::Release);
            // [arena-release-19]. The whole-array sentinel is the direct slot: `last_temporal` is
            // FIB_CLASSES + RANK_COUNT + 1 long ([arena-release-20]), and the last entry is the one the
            // direct path writes.
            let memo = FIB_CLASSES + RANK_COUNT;
            if d.temporal && self.last_temporal[memo].ptr == p {
                self.last_temporal[memo] = Chunk::EMPTY;
            }
            // [arena-release-21].
            d.temporal = false;
            // [arena-release-22]. `if constexpr ( __default_persistent_mode ) return true;` - false here
            // asserted off at [arena-release-23], so the port keeps the shape without the early return.
            if PERSISTENT_MODE {
                return true;
            }
            // [arena-release-24]. A retiring direct is parked aside rather than dropped, and only one is
            // held: the previous one is released now that this one takes its place.
            if retire && !d.region.frozen.load(Ordering::Relaxed) {
                // SAFETY: `prev` is a descriptor this arena parked earlier, and it is not `dp` - a run
                // cannot be retired twice without an intervening grant, which the `live` test at [arena-release-25]
                // above already refused.
                if let Some(prev) = self.retired_direct {
                    self.drop_direct(prev);
                }
                self.retired_direct = Some(dp);
                return true;
            }
            // [arena-release-26]. Frozen or enormous directs are not worth caching; the mapping goes back.
            // Deviation 6: the 128 MiB cap spelled out.
            if d.region.frozen.load(Ordering::Relaxed) || size > (128 << 20) {
                self.drop_direct(dp);
                return true;
            }
            // [arena-release-27]. Deviation 5: the bin is bounds-checked before it is used.
            let bin = d.cache_bin;
            if bin >= DIRECT_CACHE_BINS {
                debug_assert!(
                    false,
                    "release: direct descriptor at {p:p} has cache_bin {bin}, outside the \
                    {DIRECT_CACHE_BINS}-entry cache; dropping it instead of indexing past the array"
                );
                self.drop_direct(dp);
                return true;
            }
            if let Some(prev) = self.direct_cache[bin] {
                self.drop_direct(prev);
            }
            self.direct_cache[bin] = Some(dp);
            return true;
        }

        // Everything below is the window path. `run` is `Some` exactly when the [arena-release-28] arm located a
        // run, so its absence means the direct path above already returned; both the branch and the
        // `debug_assert` say so rather than silently yielding `false` from a function that promised to
        // have released something.
        let mut rp = match run {
            Some(r) => r,
            None => {
                debug_assert!(false, "release: window region reached without a located run");
                return false;
            }
        };
        // [arena-release-29]. Upstream takes the window from the *run*, not from the region it just resolved, and the
        // port follows: `Run::window` ([arena-release-30]) is the link reserve_run establishes at
        // [arena-release-31]. The two name
        // the same object - `run_at` can only return a run that lives in the window behind `range` - but
        // reading it from the run is what makes the aliasing visible: `wp` is the same memory the
        // `&mut Window` above was, so it must not be borrowed across the operations that take the window
        // themselves.
        let mut wp = unsafe { rp.as_ref() }
            .window
            .expect("release: a run located by run_at must carry its window");
        // [arena-release-32]. The node entry the run was carved from. Upstream indexes the static table
        // unguarded, and the port keeps that: `node` is a `u16` ([arena-release-33]) over the
        // [`crate::topology::NODE_COUNT`]-entry array, whose index 0 is permanently [`crate::topology::FibNode::ZERO`],
        // so every value a run can carry either names a real node or names the zero node, whose rank 0 is a
        // legitimate key. `node.rank` is also in range for the rank-indexed tables by construction: measured
        // over the whole built table, the maximum node rank is `MAX_RANK` = 12 against `RANK_COUNT` = 13
        // entries, which is what lets [arena-release-34]'s `parked_count[node.rank]` need no guard here. A `node` past
        // the end of the table is corruption no earlier check could have missed; it is clamped rather than
        // indexed, because Rust's answer to that is a panic in a free path.
        let nodes = &crate::topology::TOPOLOGY.nodes[..];
        let node_id = usize::from(unsafe { rp.as_ref() }.node);
        debug_assert!(node_id < nodes.len(), "release: run node {node_id} names no topology entry");
        let node = nodes[node_id.min(nodes.len() - 1)];
        let cls = usize::from(unsafe { rp.as_ref() }.cls);
        let temporal = unsafe { rp.as_ref() }.temporal;
        let tier = usize::from(unsafe { rp.as_ref() }.tier);

        // [arena-release-35]. Drop the temporal memo if this very pointer is what it records, and clear the
        // flag with it. The key is the class for a classed run, and the rank-offset band otherwise -
        // the same mapping [`Self::temporal_key`] produces from a size ([arena-release-36]).
        if temporal {
            // [arena-release-37]. A classed run is keyed by its class; an unclassed one by its node's rank, offset
            // past the class band. `node.rank` is `u8` bounded by MAX_RANK ([arena-release-38]), so the sum
            // is always inside `last_temporal`, whose length is FIB_CLASSES + RANK_COUNT + 1.
            let key = if cls != 0 { cls } else { FIB_CLASSES + usize::from(node.rank) };
            if key < self.last_temporal.len() && self.last_temporal[key].ptr == p {
                self.last_temporal[key] = Chunk::EMPTY;
                // SAFETY: `rp` is the run `run_at` located inside this live window, and no other
                // borrow of it is held: the reads above bound out at `r`, and every later write
                // re-borrows through `rp`.
                unsafe { rp.as_mut() }.temporal = false;
            }
        }

        // [arena-release-39]. Clearing the liveness byte returns whether the window went empty, which is the trim
        // trigger: an empty window has no reason to keep its backing.
        // SAFETY: as above; `set` takes `&self` and only bumps the window's atomic counter, and `wp`
        // names the same live window `run_at` resolved through.
        if unsafe { rp.as_ref() }.set(slot, false, unsafe { wp.as_ref() }) {
            // [arena-release-40]. `purge(w)` uses upstream's default `recycle = true` ([arena-release-40]).
            unsafe { self.purge(wp.as_mut(), true) };
            return true;
        }

        // [arena-release-41]. One fewer live object. `--r->used` on a count that is already 0 is an upstream
        // double-free symptom, not something this function can distinguish from a legitimate release.
        let r = unsafe { rp.as_mut() };
        r.used = r.used.wrapping_sub(1);

        if r.cls != 0 {
            // [arena-release-42]. A classed run recycles slot by slot.
            // [arena-release-43]. Not retiring means the slot is genuinely free, so it joins the vacant bitmap.
            // Upstream writes `r->vacant_bits[slot / 64]` unguarded ([arena-release-44]), which is safe because
            // `index` at [arena-release-45] already refused any `slot >= r.slots`, and a run whose slot count
            // exceeded the fixed `live: [AtomicU8; RUN_SLOTS]` array ([arena-release-46]) could not have been
            // granted in the first place - `has` would read past it. The explicit bound is therefore a
            // restatement of an existing invariant, not a new policy: it says out loud what makes [arena-release-47]
            // safe, and it matches how `vacate_slot` writes the same word.
            if !retire && !PERSISTENT_MODE && slot < crate::config::RUN_SLOTS {
                r.vacant_bits[slot / 64] |= 1u64 << (slot % 64);
            }
            // [arena-release-48]. Retiring (or persistent mode, which never frees) marks the slot dead
            // counts it; the run is not reusable until every slot has reached that state.
            if retire || PERSISTENT_MODE {
                if slot < crate::config::RUN_SLOTS {
                    r.dead[slot / 64] |= 1u64 << (slot % 64);
                }
                r.retired = r.retired.wrapping_add(1);
            }
            // [arena-release-49]. Every slot retired: the run cannot serve anything, so it goes on the
            // quarantine, which defers its reclaim until `can_reclaim` lets the mapping go.
            if r.retired == r.slots
                && !PERSISTENT_MODE
                && !unsafe { wp.as_ref() }.region.frozen.load(Ordering::Relaxed)
            {
                // SAFETY: `rp` names the run in this window, and the borrow ends here; `quarantine_run`
                // takes `&mut Run` and does not reach this window again except through
                // `release_run_for`, which re-borrows it deliberately. That re-borrow and the aliasing
                // reason for it are release_run_for's own concern, set out on its doc at [arena-release-50].
                self.quarantine_run(unsafe { rp.as_mut() });
                return true;
            }
            let r = unsafe { rp.as_mut() };
            let frozen = unsafe { wp.as_ref() }.region.frozen.load(Ordering::Relaxed);
            // [arena-release-51]. An idle run whose class is already represented elsewhere is redundant
            // a frozen window cannot be reclaimed anyway, so both cases release the run now.
            if r.used == 0
                && (frozen
                    || (r.retired == 0
                        && cls < FIB_CLASSES
                        && self.vacant[cls].is_some_and(|v| v != rp)))
            {
                // [arena-release-52]. `release_run(*r)` again means upstream's default `discard_idle = true`.
                self.release_run_for(r, true);
                return true;
            }
            // [arena-release-53]. Fully idle and unretired, so this run is the one that represents its class.
            if r.used == 0 && r.retired == 0 && cls < FIB_CLASSES {
                self.vacant[cls] = Some(rp);
            }
            // [arena-release-54]. Still has work, or has retired slots keeping it out of the vacant set, and is not
            // yet reachable by a grant: put it back on its rank list.
            let r = unsafe { rp.as_mut() };
            if !r.listed
                && !frozen
                && usize::from(r.used) + usize::from(r.retired) < usize::from(r.slots)
            {
                self.list_run(r);
            }
            return true;
        }

        // [arena-release-55]. Persistent mode keeps whole-grant runs forever; off here, and the shape is kept for
        // the same reason `scrub` is.
        if PERSISTENT_MODE {
            return true;
        }
        let r = unsafe { rp.as_mut() };
        let w = unsafe { wp.as_ref() };
        let frozen = w.region.frozen.load(Ordering::Relaxed);
        // [arena-release-56]. An unclassed run is a whole-grant run: one slot, and the whole thing is
        // either parked for reuse or released to the tree. Two of the five conjuncts are compile-time
        // values here, `PER_CLASS_FREE_CACHE` ([arena-release-57]) being `!PERSISTENT_MODE` and `LAUNDER`
        // ([arena-release-58]) being false; the other three, the retire argument, the window's frozen
        // flag and `r->tier`, are the runtime part of the test.
        if !retire
            && !frozen
            && crate::config::PER_CLASS_FREE_CACHE
            && !crate::config::LAUNDER
            && tier <= 3
        {
            // [arena-release-59]. The parked list is keyed by the *node's* rank here, which is what the C++
            // writes (`parked_count[node.rank]`), while `park` below indexes by the run's own `rank`
            // field ([arena-release-60]). The two are the same value for every run `reserve_run` grants, because it
            // copies the node's rank onto the run ([arena-release-61]); the test
            // `release_uses_node_rank_and_run_rank_agree` pins that they cannot diverge in practice,
            // which is why both spellings are kept rather than one being "corrected" into the other.
            // The node rank is a `u8` bounded by MAX_RANK against a `parked_count` of RANK_COUNT
            // entries, so the index is in range by construction and needs no guard.
            if self.parked_count[usize::from(node.rank)] as usize == PARKED_LIMIT {
                self.release_run_for(r, true);
                return true;
            }
            // [arena-release-62]. Deviation 7: upstream's `park` is `void` and cannot fail; ours returns `false` for
            // an out-of-range rank, which `node.rank`'s bound excludes. Releasing instead is the
            // conservative answer and keeps the bool from being silently dropped.
            if !self.park(r) {
                debug_assert!(false, "release: park refused a run whose node rank is in range");
                let r = unsafe { rp.as_mut() };
                self.release_run_for(r, true);
            }
            return true;
        }
        // [arena-release-63]. The tombstone policy: an explicit retire request always quarantines, and so does a
        // large or huge run whose tier flag is on ([arena-release-64], both true). Only the
        // huge half of that can fire on this profile. Measured: a tier-3 whole grant reaching here with
        // `retire` false is taken by the [arena-release-65] park branch and never sees this line, while
        // `retire` true the first clause already decides it - so `tier == 3 && TOMBSTONE_LARGE` is
        // dead on arrival whenever `PER_CLASS_FREE_CACHE` holds, which it does here by derivation from
        // `!PERSISTENT_MODE` ([arena-release-66]). Upstream has the same dead clause for the same reason;
        // it is kept rather than simplified away because it is what [arena-release-67] says, and because turning
        // `PER_CLASS_FREE_CACHE` off makes it live again. The tier-4 half is not dead: `tier <= 3` at
        // [arena-release-68] excludes huge runs, and the probe confirms a tier-4 whole grant is quarantined without
        // any retire request.
        let quarantine = retire
            || (tier == 3 && crate::config::TOMBSTONE_LARGE)
            || (tier == 4 && crate::config::TOMBSTONE_HUGE);
        // [arena-release-69].
        if quarantine && !frozen {
            self.quarantine_run(r);
            return true;
        }
        // [arena-release-70]. Nothing else to do with it: back to the tree.
        self.release_run_for(r, true);
        true
    }

    /// Try to cache the hot slot on a free of `p`, `__hot_pop` ([arena-release-71]).
    ///
    /// ```cpp
    /// if constexpr ( hot_enabled ) {
    ///   if ( p == hot.ptr && !hot.available ) {
    ///     auto &r = *hot.run;
    ///     if ( r.temporal ) return false;
    ///     if ( !r.cls ) {
    ///       hot.ptr = nullptr;
    ///       return cache_whole(r);
    ///     }
    ///     if ( r.set(hot.slot, false) )
    ///       purge(*r.window);
    ///     else
    ///       hot.available = true;
    ///     return true;
    ///   }
    /// }
    /// return false;
    /// ```
    ///
    /// The hot slot is one deep and holds the last slot `take_slot` handed out, so a slot freed in the
    /// usual short window between an allocation and its free returns to the run without walking the
    /// magazine arrays at all. `!hot.available` is the *outstanding* flag: [`Self::take_slot`] sets all
    /// four members with `available` false ([arena-release-72]) when it hands a slot out, and this is the
    /// only place that flag comes back true ([arena-release-73]).
    ///
    /// Upstream opens no owner scope here, unlike [`Self::push`] ([arena-release-74]): the only caller is
    /// `consume` ([arena-release-75]), which runs on the owner path already. Hence no `Arena`-level
    /// wrapper, and the `&Owner` proof stays at the public entry points that do take the gate.
    ///
    /// # Deviations
    ///
    /// 1. **`hot.run` is an `Option<NonNull<Run>>`, so the implicit C++ dereference at [arena-release-76] becomes a
    ///    match arm.** A `hot.ptr` that equals `p` with no run recorded is representable in Rust and
    ///    nonsensical; `spill_hot` ([arena-release-77]) makes the same choice for the same shape - assert
    ///    in debug, return `false` in release, rather than dereference a null.
    /// 2. **A run with no window is refused instead of panicking.** Upstream's `r.set(hot.slot, false)`
    ///    ([arena-release-78]) reaches `window->live_objects` unconditionally ([arena-release-78])
    ///    `purge(*r.window)` ([arena-release-79]) dereferences the same field. `Run::set` takes the window as an
    ///    argument here precisely so that coupling is visible ([arena-release-80]), so the missing-window case
    ///    is an arm with an assert. `cache_slot` ([arena-release-81]) treats it as impossible for the same
    ///    reason.
    /// 3. **`slot` is widened from `u32` to `usize` for `Run::set`.** Upstream's `hot.slot` is
    ///    `unsigned` ([arena-release-82]) and `set` takes an `unsigned` ([arena-release-82]); this port's
    ///    `set` takes `usize` (see [`Self::cache_slot`]'s `slot: usize` parameter at [arena-release-83]). The
    ///    widening here goes through `usize::try_from(..).unwrap_or(usize::MAX)`, the identical form
    ///    [`Self::hint_pop`] ([arena-release-84]) and [`Self::pop_known`] ([arena-release-84]) use when they hand
    ///    `cache_slot` an `i32` slot, so an out-of-range `u32` lands on deviation 2's bound test instead of
    ///    truncating.
    #[must_use]
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "first production caller is U9's consume (`[c14]`), not ported yet"
        )
    )]
    fn hot_pop(&mut self, p: *mut u8) -> bool {
        // [arena-hot-pop-1]. `if constexpr`: the conjunction is constant, so no branch survives into the binary.
        if const { HOT_ENABLED } {
            // [arena-hot-pop-2]. Both halves are needed: `p == hot.ptr` alone is true for a slot that is still
            // outstanding, and returning it then would double-cache it.
            if p == self.hot.ptr && !self.hot.available {
                // Deviation 1, [arena-hot-pop-3].
                let Some(mut run_ptr) = self.hot.run else {
                    debug_assert!(false, "hot_pop: hot.ptr matched but hot.run is null");
                    return false;
                };
                // SAFETY: `hot.run` names the run `take_slot` last granted from ([arena-hot-pop-4]), which
                // is live for as long as `hot` holds it: `evict` clears `hot` when it classifies that
                // run's window ([arena-hot-pop-5]), so a purged window cannot leave `hot` pointing
                // at freed storage. The `&mut Run` cannot alias `&mut self` for the standing reason in
                // this module: run storage is mapped separately from `ArenaState`.
                let r = unsafe { run_ptr.as_mut() };
                // [arena-hot-pop-6]. A temporal run belongs to the launder path; caching it would hand a live
                // object back to the free machinery.
                if r.temporal {
                    return false;
                }
                if r.cls == 0 {
                    // [arena-hot-pop-7]. A whole grant is slot 0, so caching it parks the whole run. The
                    // pointer is dropped first: upstream clears `hot.ptr` and nothing else, which leaves
                    // `run` and `slot` stale but unread, because every reader is gated on `available`
                    // (see the HotSlot note at [arena-hot-pop-8]).
                    self.hot.ptr = core::ptr::null_mut();
                    // [arena-hot-pop-9]. Deviation-free: `cache_whole` already returns false for a rank outside
                    // `parked` ([arena-hot-pop-10]) rather than indexing it, which is where upstream's
                    // `parked_count[rank]` read ([arena-hot-pop-11]) would run past the array end.
                    return self.cache_whole(r);
                }
                // [arena-hot-pop-12]. `set` reports whether the window became empty; an emptied trimmed
                // window is given back, otherwise the slot is simply marked free.
                let slot = usize::try_from(self.hot.slot).unwrap_or(usize::MAX); // Deviation 3.
                // Deviation 2. `hot.slot` is a `u32` from a run of at most `RUN_SLOTS` slots
                // ([arena-hot-pop-13]), so the bound is a corruption guard against a slot written by a
                // non-`take_slot` path; `set` indexes `live[slot]` unguarded, exactly as upstream does
                // ([arena-hot-pop-14]).
                let Some(mut wp) = r.window else {
                    // Deviation 2.
                    debug_assert!(false, "hot_pop: classed run at rank {} has no window", r.rank);
                    return false;
                };
                if slot >= crate::config::RUN_SLOTS {
                    debug_assert!(false, "hot_pop: hot.slot {slot} is outside the run's slots");
                    return false;
                }
                // SAFETY: `wp` is `r.window`, the live tracked window this run was granted from. Shared
                // borrow only, because `set` writes just the `live_objects` counter. `r` is the receiver:
                // `Run::set` is a method on the run that takes the window as an argument ([arena-hot-pop-15])
                // which is the coupling deviation 2 above is about.
                let became_empty = { r.set(slot, false, unsafe { wp.as_ref() }) };
                if became_empty {
                    // [arena-hot-pop-16]. Recycle, matching upstream's default for `purge` ([arena-hot-pop-16]); the
                    // `recycle` argument is explicit here because our `purge` has no default (see the
                    // convention note above [`Self::purge`] at [arena-hot-pop-17]).
                    // SAFETY: `wp` is a live window linked in `windows`; `purge` unmaps it, discharging
                    // its own contract rather than assuming it.
                    unsafe { self.purge(wp.as_mut(), true) };
                } else {
                    // [arena-hot-pop-18]. The slot is free and the window is still mapped, so the hot record becomes
                    // reusable rather than being dropped.
                    self.hot.available = true;
                }
                // [arena-hot-pop-19]. True means "the free is accounted for", which is why the caller in `consume`
                // ([arena-hot-pop-20]) returns without consulting the hint table or `release`.
                return true;
            }
        }
        // [arena-hot-pop-21]. Either `hot_enabled` is off or `p` is not the hot pointer; the caller falls through
        // `hint_pop`.
        false
    }

    /// Try the hint table on a free of `p`, `__hint_pop` ([arena-hot-pop-22]).
    ///
    /// ```cpp
    /// if constexpr ( hot_enabled ) {
    ///   const auto page = reinterpret_cast<uintptr_t>(p) / __fib_unit;
    ///   const auto &hint = hints[hint_index(page)];
    ///   if ( hint.tag == page + 1 ) {
    ///     auto &r = *hint.run;
    ///     if ( r.temporal ) return false;
    ///     if ( !r.cls ) return r.address == p && r.used && cache_whole(r);
    ///     const int slot = r.index(p);
    ///     if ( slot >= 0 && r.has(slot) ) return cache_slot(p, r, unsigned(slot));
    ///   }
    /// }
    /// return false;
    /// ```
    ///
    /// The hint table is a 256-entry direct-mapped cache from page to run ([arena-hot-pop-23]
    /// [arena-hot-pop-24]), stamped `page + 1` so tag 0 means empty ([arena-hot-pop-24]), written by
    /// [`remember_hint`] ([arena-hot-pop-25]). It lets a free skip the region lookup entirely, at the
    /// cost of a possible stale hit - which is why every arm re-tests the run rather than trusting the
    /// tag.
    ///
    /// # Deviations
    ///
    /// 1. **`hint.run` is an `Option<NonNull<Run>>`, so [arena-hot-pop-26]'s dereference becomes a match arm.** A
    ///    tag can only be set by `remember_hint`, which always stores `Some`, so a tagged-but-runless hint
    ///    means corruption. Asserted, not dereferenced.
    /// 2. **`slot` is bounds-checked before `has`.** Upstream passes the `int` straight to `r.has(slot)`
    ///    ([arena-hot-pop-27]), which indexes `live[slot]` ([arena-hot-pop-27]). [`crate::runs::Run::index`] already
    ///    returns -1 for anything past `slots` and for a `p` that matches no slot ([arena-hot-pop-28]), so the
    ///    negative test does most of the work; the bound is against a corrupted `stride`/`reciprocal`
    ///    pair, and it is cheap next to the `has` load it guards.
    #[must_use]
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "first production caller is U9's consume (`[c15]`), not ported yet"
        )
    )]
    fn hint_pop(&mut self, p: *mut u8) -> bool {
        if const { HOT_ENABLED } {
            // [arena-hint-pop-1]. A bare address division, never a dereference, so any `p` is arithmetically legal
            // here - the same property that lets `remember_hint` be tested on computed addresses.
            let page = (p as usize) / FIB_UNIT;
            // [arena-hint-pop-2]. A read of a slot that may name a run this arena no longer owns, which is what the
            // tag test below exists to catch.
            let hint = self.hints.peek(hint_index(page) as usize);
            // [arena-hint-pop-3]. `page + 1`, not `page`: tag 0 is the empty state.
            if hint.tag == page + 1 {
                // Deviation 1, [arena-hint-pop-4].
                let Some(mut hp) = hint.run else {
                    debug_assert!(false, "hint_pop: hint tag set at page {page} with no run");
                    return false;
                };
                // SAFETY: `hp` is a run this arena passed to `remember_hint`. Staleness is the real
                // hazard and the tag cannot detect a run whose *storage* was unmapped, because
                // `evict` clears the whole hint table on a whole-window eviction ([arena-hint-pop-5]
                // whose port is [arena-hint-pop-6]) and `purge` clears it outright ([arena-hint-pop-6]).
                // So every hint cleared by unmapping is cleared before the pages go.
                let r = unsafe { hp.as_mut() };
                // [arena-hint-pop-7].
                if r.temporal {
                    return false;
                }
                if r.cls == 0 {
                    // [arena-hint-pop-8]. Three conditions and a short-circuit order, all load-bearing: the address
                    // must match because a whole grant occupies the run's base and the tag is not a
                    // per-slot identity; `used` must be set because a hint survives after the run's only
                    // grant was already cached, and caching it twice would park it twice.
                    // `cache_whole` takes `&mut Run`, so `r` cannot be a shared borrow here; upstream's
                    // `r.address == p && r.used && cache_whole(r)` has no such distinction.
                    let matched = r.address == p && r.used != 0;
                    return matched && self.cache_whole(r);
                }
                // [arena-hint-pop-9].
                let slot = r.index(p);
                if slot >= 0 {
                    let s = usize::try_from(slot).unwrap_or(usize::MAX);
                    // Deviation 2.
                    if s < crate::config::RUN_SLOTS && r.has(s) {
                        // [arena-hint-pop-10]. The run is named by a hint, not by the caller's borrow, so `hp` is
                        // re-derived for `cache_slot`'s `&mut Run`.
                        return self.cache_slot(p, unsafe { hp.as_mut() }, s);
                    }
                }
            }
        }
        // [arena-hint-pop-11]. Not in the table, stale, temporal, or not a live slot: `consume` falls through
        // `pop_known` ([arena-hint-pop-12]).
        false
    }

    /// Free a pointer whose region is already resolved, `__pop_known` ([arena-hint-pop-13]).
    ///
    /// ```cpp
    /// if constexpr ( hot_enabled ) {
    ///   if ( !range->direct && !range->frozen ) {
    ///     auto *r = run_at(range, p);
    ///     if ( r && !r->cls && r->address == p && r->used && !r->temporal ) {
    ///       remember_hint(p, r);
    ///       if ( cache_whole(*r) ) return true;
    ///     }
    ///     if ( r && r->cls && !r->temporal ) {
    ///       const int slot = r->index(p);
    ///       if ( slot < 0 || !r->has(slot) ) return false;
    ///       remember_hint(p, r);
    ///       return cache_slot(p, *r, unsigned(slot));
    ///     }
    ///   }
    /// }
    /// return release(p, size, false, false, range);
    /// ```
    ///
    /// The point of the function is the fast path: a free that already knows its region skips the
    /// `__fib_lookup` inside `release` ([arena-hint-pop-14]), which is the only reason `release`'s `range`
    /// parameter exists. The two arms cache the slot or park the run and remember the hint for next time.
    ///
    /// # Deviations
    ///
    /// 1. **No `Arena` wrapper takes the gate, because upstream opens no owner scope in this body**
    ///    ([arena-hint-pop-15] declares none). Its only call site, inside `consume` at
    ///    [arena-hint-pop-16], gates on the stored field `range->owner == this` rather than on a scope
    ///    and `consume` itself is scope-free. Of its two callers, `drain_remote` ([arena-hint-pop-17]) does take
    ///    the owner and `sync_remote` ([arena-hint-pop-18]) does not, so an `Owner` parameter here could
    ///    not be satisfied on every path that reaches the function.
    ///    Passing the `Owner` proof down would therefore be a parameter with nothing to prove, which is
    ///    the reason `release` itself stays gate-free (see the note above it at [arena-hint-pop-19]) rather
    ///    than this function gaining one.
    /// 2. **`frozen` is an `AtomicBool` here, so the test is a load.** Upstream reads `range->frozen`
    ///    directly ([arena-hint-pop-20]); [arena-hint-pop-20] made it atomic for the borrow-free sharing this port needs.
    ///    `release` reads it the same way, with `Relaxed`, whose justification lives there.
    /// 3. **`release` is called without the `remote` argument.** Upstream writes
    ///    `release(p, size, false, false, range)` ([arena-hint-pop-21]). The fourth `false` is `remote`, which
    ///    `release` discards with `(void)remote` ([arena-hint-pop-22]), and our `release` has no such
    ///    parameter (see the U8a note at [`Arena::pop`]). The `range` is forwarded as `Some`, which is the
    ///    whole purpose of this function.
    /// 4. **A missing run falls through to `release` instead of dereferencing null.** Upstream's guards
    ///    all test `r &&`, so no arm dereferences a null `run_at` result; the fall-through at [arena-hint-pop-23] is
    ///    upstream's own behaviour for `r == nullptr`, and it is kept verbatim.
    /// 5. **No region-level `run_at` overload is landed.** Upstream's `run_at(range, p)` ([arena-hint-pop-24])
    ///    is a `static_cast` to window plus the same page index this port already has as `run_at(w, p)` at
    ///    [`Self::run_at`] ([arena-hint-pop-25]), so the two lines are composed here rather than landing as a
    ///    second overload that would add no ledger name.
    /// 6. **A null window yields false, not a panic.** the null-map at [`window_of`] ([arena-hint-pop-26])
    ///    and `range` is a `NonNull`, so this arm is unreachable; `release` uses `expect` at the same
    ///    composition ([arena-hint-pop-27]) and this does not, because a fast path that cannot find its run
    ///    should fall back rather than abort a free. `release` is still reached in release builds through
    ///    deviation 4's arm for the genuinely-resolvable cases.
    /// 7. **`unsafe fn`, with the contract stated below.** `clippy::not_unsafe_ptr_arg_deref` denies a
    ///    public *safe* function that dereferences a raw pointer argument, and this body dereferences both
    ///    `p` (through `run_at`'s page arithmetic and the `live[]` bytes) and `range`. [`Self::release`]
    ///    escapes the lint only because its dereferences sit behind an is-null test on `p`; there is no
    ///    such test here, because upstream's whole point in `__pop_known` is to skip the checks a cold free
    ///    needs. Marking it `unsafe` is the honest resolution rather than an `#[allow]`: the caller asserts
    ///    that `p` points at a live grant belonging to the region `range` names, which is exactly what
    ///    `consume` knows at [arena-hint-pop-28] and what `release` re-derives from the directory.
    /// # Safety
    ///
    /// `p` must be dereferenceable and must point into a live grant belonging to the region `range` names,
    /// and `range` must name a region published in the global directory. `size` is advisory - it reaches
    /// [`Self::release`] as upstream's `size` argument, and a wrong value cannot make the free unsound,
    /// only shorten a cached length - but `p` and `range` being inconsistent is undefined behaviour,
    /// because the hint write and both `run_at` calls index from `p` inside `range`'s window.
    #[must_use]
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "first production caller is U9's consume (`[c16]`), not ported yet"
        )
    )]
    pub unsafe fn pop_known(&mut self, p: *mut u8, size: usize, range: NonNull<Region>) -> bool {
        if const { HOT_ENABLED } {
            // SAFETY: `range` names a live region published in the directory, the contract `release`
            // states for its `range` parameter ([arena-pop-known-1]). Read-only here: two flags.
            let region = unsafe { &*range.as_ptr() };
            // [arena-pop-known-2]. Direct regions have no runs to cache, and a frozen window is one eviction has
            // already claimed, so neither is worth a hint write.
            if !region.direct && !region.frozen.load(Ordering::Relaxed) {
                // Deviation 5. The region-level `run_at` ([arena-pop-known-3]) is a cast plus the same page
                // index this port already has at [arena-pop-known-4], so it is composed at the callsite the
                // way `release` ([arena-pop-known-5]) and `forget_temporal` ([arena-pop-known-5]) do rather than
                // landing as a second overload.
                // SAFETY: `range` is not `direct` (tested above), which is `window_of`'s stated contract
                // ([arena-pop-known-6]), and it is live per the note on `region` above.
                let mut wp = match NonNull::new(unsafe { window_of(range.as_ptr()).cast_mut() }) {
                    Some(w) => w,
                    // Deviation 6.
                    None => return false,
                };
                let mut rp = match Self::run_at(unsafe { wp.as_mut() }, p) {
                    Some(r) => r,
                    // Deviation 4: [arena-pop-known-7], no run means no fast path, so fall through.
                    None => return self.release(p, size, false, Some(range)),
                };
                // [arena-pop-known-8]. A whole grant: cache the run and record the hint first, because
                // `cache_whole` can park it and a parked run is exactly what a future free wants to find
                // without a lookup.
                {
                    // SAFETY: `rp` is a run inside the window `wp` resolves to, live because the window
                    // is live and `run_at` read a published `start[]` marker for it.
                    let r = unsafe { rp.as_ref() };
                    if r.cls == 0 && r.address == p && r.used != 0 && !r.temporal {
                        // [arena-pop-known-9]. `remember_hint` takes `NonNull<Run>`; `rp` already is one.
                        // SAFETY: `hints` is this arena's own table and `rp` names a live run, which is
                        // the contract `remember_hint` states at [arena-pop-known-10].
                        unsafe { remember_hint(&mut self.hints, p, rp) };
                        // [arena-pop-known-11]. Only a successful cache is a completed free; if the run is
                        // not parkable ([arena-pop-known-12]), the free still has to reach release.
                        // `cache_whole` needs `&mut Run`, so `r` is re-derived rather than borrowed on
                        // both sides of the call.
                        if self.cache_whole(unsafe { &mut *rp.as_ptr() }) {
                            return true;
                        }
                    }
                }
                // [arena-pop-known-13]. A classed run: the slot must be live, and a dead or out-of-range slot
                // is refused *outright* rather than falling through to `release` ([arena-pop-known-14]), because a
                // run that has a slot at this offset is definitely the owner of `p` and definitely does
                // not consider this one live.
                // SAFETY: same `rp` and same reasoning as the shared borrow above.
                let r = unsafe { rp.as_mut() };
                if r.cls != 0 && !r.temporal {
                    let slot = r.index(p);
                    if slot < 0 {
                        return false;
                    }
                    let s = usize::try_from(slot).unwrap_or(usize::MAX);
                    // Deviation 2. `has` indexes `live[]` unguarded ([arena-pop-known-15]); `RUN_SLOTS` ([arena-pop-known-15]) is the
                    // bound `index` already implies but which a corrupted `stride` could break.
                    if s >= crate::config::RUN_SLOTS || !r.has(s) {
                        return false;
                    }
                    // [arena-pop-known-16], then [arena-pop-known-16].
                    // SAFETY: as above for `remember_hint`.
                    unsafe { remember_hint(&mut self.hints, p, rp) };
                    return self.cache_slot(p, r, s);
                }
            }
        }
        // [arena-pop-known-17]. The tail: retire false, and the resolved range handed down so `release` does not
        // repeat the lookup.
        self.release(p, size, false, Some(range))
    }

    /// The block base a pointer came from, `__containing_block` ([arena-pop-known-18]).
    ///
    /// ```cpp
    /// if ( !range ) return nullptr;
    /// if ( range->direct ) {
    ///   auto *d = static_cast<__fib_direct *>(range);
    ///   return micron::atom::load(&d->live, micron::atomic_acquire) ? d->base : nullptr;
    /// }
    /// auto *r = run_at(range, p);
    /// if ( !r ) return nullptr;
    /// usize d = uintptr_t(p) - uintptr_t(r->address);
    /// unsigned slot = 0;
    /// if ( r->cls ) {
    ///   if ( d >= usize(r->stride) * r->slots ) return nullptr;
    ///   slot = d / r->stride;
    ///   d -= usize(slot) * r->stride;
    /// }
    /// return d < r->capacity && r->has(slot) ? p - d : nullptr;
    /// ```
    ///
    /// This is the only one of the five that is `static` upstream ([arena-pop-known-19]), so it is an associated
    /// function here: it touches no arena state at all, only the region, the run and the slot liveness
    /// bytes. Nothing calls it in the shipped profile yet - upstream's callers are the doctor walk and
    /// the diagnostic size query, both unported - which is what the visibility below is for.
    ///
    /// # Deviations
    ///
    /// 1. **`pub(crate)`, not `pub`.** Upstream declares it under `public:` ([arena-pop-known-20] is the last
    ///    label before it). It stays crate-visible so `arena_test.rs` can reach it while it has no public
    ///    caller; promoting it is a one-word change when `size_of_alloc` lands. The ledger counts
    ///    `fn containing_block(` regardless of visibility, so this does not hide the port.
    /// 2. **`range` is an `Option<NonNull<Region>>`.** Upstream's first line tests the raw pointer for
    ///    null ([arena-pop-known-21]); the type carries that instead.
    /// 3. **Read-only, hence [`Self::run_at_shared`].** Upstream's `static` gives it no `this`, and every
    ///    field it reads (`address`, `cls`, `stride`, `slots`, `capacity`, `has`) is readable without
    ///    mutation. `run_at` returns `NonNull<Run>` and so requires `&mut Window` for aliasing reasons
    ///    (see deviation 1 on it, above its signature at [arena-pop-known-22]), which is unnecessary here.
    /// 4. **`d` is computed with wrapping subtraction.** Upstream's `usize` difference wraps on a `p`
    ///    below `r->address` ([arena-pop-known-23]) and the later tests reject the huge value; a plain Rust `-` would
    ///    panic on the same input in a debug build. This is the identical choice and stated reason as
    ///    [`crate::runs::Run::index`] ([arena-pop-known-24]), which can also see such a pointer.
    /// 6. **The return is `p.wrapping_sub(d)`** - `*mut u8` in, `*mut u8` out, so no cast pair is needed
    ///    around it. Upstream writes `p - d` on a `byte *` ([arena-pop-known-25]), which wraps on a `p` below its own
    ///    block base; the bound tests above make that unreachable through the ported surface, but a plain
    ///    Rust `-` would panic on it. `wrapping_sub` is this port's established form for exactly this
    ///    pointer difference: [`Self::run_at`] computes its page offset with it ([arena-pop-known-26]), as does
    ///    [`Self::run_at_shared`] ([arena-pop-known-27]) and evict's window-membership test
    ///    ([arena-pop-known-28]).
    #[must_use]
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "upstream callers are the doctor walk and size_of_alloc, both unported"
        )
    )]
    pub(crate) fn containing_block(range: Option<NonNull<Region>>, p: *mut u8) -> *mut u8 {
        let Some(rp) = range else {
            // [arena-containing-block-1].
            return core::ptr::null_mut();
        };
        // SAFETY: `range` names a live region published in the directory, the contract `release` states
        // for the same parameter ([arena-containing-block-2]). Deviation 3: a shared borrow, because everything
        // below reads - two flags on the region, then run fields and liveness bytes.
        let region = unsafe { &*rp.as_ptr() };
        if region.direct {
            // [arena-containing-block-3]. Deviation-free: container-of instead of `static_cast`, as elsewhere
            // ([arena-containing-block-4]), and `base` is the region's own field so no second cast is needed.
            // SAFETY: `direct_of` requires a `direct` region, which the test above just established
            // ([arena-containing-block-5]).
            let d = unsafe { &*direct_of(region as *const Region).cast::<Direct>() };
            // [arena-containing-block-6]. Acquire, pairing with the release store `release` performs at [arena-containing-block-6]
            // (and the one `whole` performs at [arena-containing-block-7]). A freed-but-cached descriptor reads not-live
            // which is what stops a stale pointer from being reported as a block.
            return if d.live.load(Ordering::Acquire) {
                d.region.base
            } else {
                core::ptr::null_mut()
            };
        }
        // [arena-containing-block-8]. The same composition as `pop_known`; `region` is not `direct` per the branch above.
        // SAFETY: `window_of`'s contract is a null region or one embedded in a live `Window`
        // ([arena-containing-block-9]), established by that branch and the range contract.
        let w = unsafe { &*window_of(region as *const Region).cast::<Window>() };
        let Some(r) = Self::run_at_shared(w, p) else {
            // [arena-containing-block-10].
            return core::ptr::null_mut();
        };
        // Deviation 4, [arena-containing-block-11].
        let mut d = (p as usize).wrapping_sub(r.address as usize);
        let mut slot = 0usize;
        if r.cls != 0 {
            // [arena-containing-block-12]. A classed run: the offset must lie inside the stride array, then it
            // decomposes into a slot index plus the residual distance from that slot's address.
            if d >= usize::from(r.stride) * usize::from(r.slots) {
                return core::ptr::null_mut();
            }
            slot = d / usize::from(r.stride);
            d -= slot * usize::from(r.stride);
        }
        // [arena-containing-block-13]. `d` is now the distance from `p` back to the block it belongs to, and the grant is
        // only real if that distance is inside the block's capacity and the slot is live. For a whole
        // grant `slot` stayed 0 and `d` is the offset from the run's base.
        // Deviation 5. `slot` indexes `live[]` unguarded in `has` ([arena-containing-block-14]). Upstream relies on
        // the division above, which cannot exceed `slots - 1` given the bound at [arena-containing-block-15]
        // `Run::index` states the same coincidence for `stride == 0` ([arena-containing-block-16]): a whole run
        // reaches slot 0 only for `d == 0`. The bound is asserted rather than trusted.
        debug_assert!(
            slot < crate::config::RUN_SLOTS,
            "containing_block: slot {slot} is outside the run's live array"
        );
        if slot < crate::config::RUN_SLOTS
            && d < usize::try_from(r.capacity).unwrap_or(usize::MAX)
            && r.has(slot)
        {
            // [arena-containing-block-17]. Walking back from `p` to the block base. Same provenance reasoning as
            // `window_of` ([arena-containing-block-18]): an address inside the same object, so `cast` arithmetic
            // rather than a `usize` round trip. Deviation 6: `wrapping_sub`, not `sub`.
            p.wrapping_sub(d)
        } else {
            core::ptr::null_mut()
        }
    }

    /// Release the retained spare mapping, `drop_spare` ([arena-containing-block-19]).
    ///
    /// Upstream's guard is `if ( spare.base )` ([arena-containing-block-20]) - a raw-pointer null test, not a length test - and the
    /// body unbacks then resets the whole region, so a spare window's pages go back to the reservation exactly
    /// once. The reset to `{}` is what makes the `spare.base.is_null()` test in [`Self::discard_window`] and the
    /// adoption arm in [`Self::prepare_window`] agree about whether a spare exists; leaving `bytes` set with a
    /// null base, or the reverse, would desynchronise those two callers.
    ///
    /// Two upstream callers: the destructor via `__release_spare` ([arena-containing-block-21], [arena-containing-block-21]) and the gate-release path
    /// ([arena-containing-block-22]). This is the whole body; the `if constexpr (hot_enabled)` wrapper at [arena-containing-block-22] belongs
    /// `__release_spare`, not here.
    pub fn drop_spare(&mut self) {
        if !self.spare.base.is_null() {
            // SAFETY: `discard_window` un-publishes the region before handing it to `spare` ([arena-drop-spare-1] runs ahead of
            // the [arena-drop-spare-2] test), and no window can have adopted it while it sat in `spare`, so it is unpublished
            // and unreferenced here - which is [`crate::region::unback`]'s precondition.
            unsafe { crate::region::unback(&self.spare) };
            self.spare = Region::new();
        }
    }

    /// The arena address `region::back` stores as `Region::owner`, which is `this` at [arena-drop-spare-3].
    ///
    /// `region::Owner` is still `NonNull<c_void>` ([arena-drop-spare-4]), a placeholder the comment there says
    /// "phase 4 repoints at the real type". Nothing in this tree dereferences it: the only reads are identity
    /// comparisons against the arena ([arena-drop-spare-5], [arena-drop-spare-5], [arena-drop-spare-5], [arena-drop-spare-5], [arena-drop-spare-5], [arena-drop-spare-5]), which is
    /// exactly what an untyped address supports and what a `&mut ArenaState` inside `Region` would not, since
    /// `Region` is embedded in `Window` and `Window` is reached *from* the arena. Repointing the alias is a
    /// lane-crossing API change, so it is raised rather than done here.
    ///
    /// `offset_of!(Arena, state) == 0`, measured, so the state address and the enclosing arena's address
    /// coincide and either form round-trips through an identity comparison.
    #[must_use]
    fn owner_token(&mut self) -> Option<crate::region::Owner> {
        NonNull::new(core::ptr::from_mut(self).cast())
    }

    /// The `&self` form of [`Self::owner_token`], for the const-query block ([arena-owner-token-1]).
    ///
    /// These four functions are upstream `const noexcept`: they resolve a pointer, compare the region's
    /// owner against `this`, and read, mutating nothing. `region::Owner` is `NonNull<c_void>` and every
    /// site here is an *identity* comparison ([arena-owner-token-2] documents why the alias is untyped), so a
    /// `&self` address round-trips exactly as the `&mut self` one does: `offset_of!(Arena, state) == 0`,
    /// measured, means the state and the enclosing arena share an address, which is the same fact
    /// [`Self::owner_token`] rests on. Keeping these `&self` is what lets a foreign thread run `present`
    /// against a shared arena, which is the §9.6 concurrent-read contract U9 exists to satisfy.
    #[must_use]
    fn const_owner(&self) -> Option<crate::region::Owner> {
        // A reference is never null, so `NonNull::from` cannot fail here; `Some` keeps the shape the
        // `Option<Owner>` field compares against without inventing a nullable pointer from `&self`.
        Some(NonNull::from(self).cast())
    }

    /// The extent this arena gave `p`, or 0 if `p` is not this arena's. `__size_of_alloc` ([arena-const-owner-1]).
    ///
    /// ```cpp
    /// usize __size_of_alloc(addr_t *p) const noexcept
    /// { auto *r = __fib_lookup(p); return r && r->owner == this ? extent(r, p) : 0; }
    /// ```
    ///
    /// Three arms collapse to two outcomes. `lookup` null (pointer outside every reservation), a region
    /// whose owner is not `this` (ours was freed and re-handed to another arena, or never ours), and one
    /// that is ours but yields `extent == 0` (a live region whose slot is not currently a whole run this
    /// arena tracks) all report 0, so the caller cannot tell "not mine" from "mine but empty". That is
    /// upstream's contract, not a loss: `present` below is exactly `!= 0`, and Deviation note in
    /// [`Self::release`] ([arena-const-owner-2]) states the same "not ours" is the only answer this shape can
    /// give. The owner test reuses `const_owner` against the same `Region::owner` that `back` and
    /// publish wrote, so a pointer this arena allocated reads back nonzero and one it did not reads 0.
    #[must_use]
    // Clippy's `not_unsafe_ptr_arg_deref` sees `p` flow into `unsafe { Self::extent(..) }` and flags the
    // safe signature. It is a false positive *for this body*, and the distinction is deliberate rather than
    // convenient: unlike [`Self::pop_known`] (whose note at [arena-const-owner-3] marks it `unsafe` because it
    // genuinely dereferences `p`'s run structure while skipping the checks), nothing here reads memory at
    // `p`. `region::lookup` derives an index from the address; `extent` compares `p` against a base and
    // computes `(p - base) / FIB_UNIT` and `p - address`, all address arithmetic. A garbage `p` can only
    // produce a wrong answer, never a fault, and `arena_test.rs` proves it by passing null and
    // `usize::MAX / 2` and getting 0. Marking these four `unsafe` would push a contract on callers that the
    // code does not need and would contradict the `&self` foreign-thread shape U9 exists to provide
    // (§9.6), since a thread auditing a pointer must be able to ask without already having proved it live.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn size_of_alloc(&self, p: *const u8) -> usize {
        // [arena-size-of-alloc-1]. `lookup` returns null outside every reservation; the NonNull guard is the
        // `r &&` half, and the owner test is `r->owner == this`.
        let region = crate::region::lookup(p);
        if region.is_null() {
            return 0;
        }
        // SAFETY: `lookup` returns null or a pointer into the published region directory, and the
        // null arm above excluded null. This is a read-only identity test, the same borrow discipline
        // [`Self::release`] documents at [arena-size-of-alloc-2]: the `&Region` is scoped to the comparison so
        // it cannot alias a later mutable reach through `extent` (which takes the raw pointer).
        let owned = unsafe { &*region }.owner == self.const_owner();
        // [arena-size-of-alloc-3]. Only ours reaches `extent`; `extent` re-tests direct/window and may itself return 0
        // for a region that is ours but holds no whole run at `p`.
        // SAFETY: `extent` requires a live region, and that is exactly what the two tests above
        // establish - `lookup` returned non-null (a published region) and its owner is this arena, so
        // the region is backed and reachable. The borrow of `region` was scoped to the comparison
        // above, so no `&Region` is live across this call, matching the discipline `release` documents
        // at [arena-size-of-alloc-4].
        if owned { unsafe { Self::extent(region, p) } } else { 0 }
    }

    /// The shared-arena view of [`Self::size_of_alloc`]; identical here. `__shared_size_of_alloc`
    /// ([arena-size-of-alloc-5]).
    ///
    /// Upstream keeps them separate because in a shared-arena build the shared variant would take the
    /// gate; at this profile the body is literally `return __size_of_alloc(p);`, so this is a forwarding
    /// wrapper preserved for the shape the later unit expects, not a second implementation to drift.
    #[must_use]
    pub fn shared_size_of_alloc(&self, p: *const u8) -> usize {
        // [arena-shared-size-of-alloc-1].
        self.size_of_alloc(p)
    }

    /// Whether `p` is a live block of *this* arena. `present` ([arena-shared-size-of-alloc-2]).
    ///
    /// `__size_of_alloc(p) != 0`, so it inherits that function's "not mine" == "empty" collapse. The name
    /// is the public one malloc.hpp uses; there is no null special case because `lookup(null)` is null.
    #[must_use]
    pub fn present(&self, p: *const u8) -> bool {
        // [arena-present-1].
        self.size_of_alloc(p) != 0
    }

    /// `is_valid_block` ([arena-present-2]): upstream is `return present(p);`, kept as its own name because
    /// malloc.hpp calls this one, not `present`.
    #[must_use]
    pub fn is_valid_block(&self, p: *const u8) -> bool {
        // [arena-is-valid-block-1].
        self.present(p)
    }

    /// Whether `p` resolves to a region owned by this arena, regardless of whether it is a live run.
    /// `has_provenance` ([arena-is-valid-block-2]).
    ///
    /// Weaker than [`Self::present`]: it stops at the owner test and never calls `extent`, so a pointer
    /// inside one of this arena's regions but not on a whole-run boundary still reports provenance. That
    /// distinction is the point (a caller auditing provenance must not miss interior pointers), and it is
    /// why this is *not* `present(p)` - the two differ exactly on the `extent == 0` arm of `size_of_alloc`.
    #[must_use]
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn has_provenance(&self, p: *const u8) -> bool {
        // [arena-has-provenance-1]: lookup, then owner identity, and nothing else.
        let region = crate::region::lookup(p);
        !region.is_null()
            // SAFETY: `lookup` returns null or a published-region pointer; null excluded above.
            && unsafe { &*region }.owner == self.const_owner()
    }

    /// Total mapped bytes, `total_usage` ([arena-has-provenance-2]).
    ///
    /// A single acquire load of `mapped_bytes`; every write to it is paired with `account()`, a release
    /// store ([arena-has-provenance-3]), so acquire is the correct pairing for a foreign-thread read. Returns the
    /// committed footprint, not the reservation - the distinction `mapped_bytes` vs the VA size already
    /// makes in the struct.
    #[must_use]
    pub fn total_usage(&self) -> usize {
        // [arena-total-usage-1].
        self.mapped_bytes.load(Ordering::Acquire)
    }

    /// Bytes charged to one size class, `total_usage_of_class<Sz>` ([arena-total-usage-2]).
    ///
    /// Upstream takes the class as a template parameter and linear-searches `classes[]{ precise, small,
    /// medium, large, huge }` for a match, returning `tier_bytes + i` on the matched *position*. Rust has
    /// no value-template, so `sz` is a runtime argument and the search is the same five-element scan. The
    /// positional coupling is the subtle part and it is *not* the same as `runs::tier`'s boundaries. The
    /// table is positional (precise=0, small=1, medium=2, large=3, huge=4); `tier()` alternates
    /// (`<=small ?0 :<medium ?1 :<=large ?2 :<=huge ?3 :4`), and the two agree only on `precise` and
    /// `medium`: `tier(512)` is 0 not 1 (its first arm is `<=`), `tier(32768)` is 2 not 3, and
    /// `tier(262144)` is 3 not 4. So a class value can be a table position that is not its own tier. The
    /// divergence is upstream's, and the [arena-total-usage-3] field note records the same split from the
    /// other side. A caller wanting the tier a *run* is charged to must use `runs::tier`, not this.
    #[must_use]
    pub fn total_usage_of_class(&self, sz: usize) -> usize {
        // [arena-total-usage-of-class-1]. The order is load-bearing: index i selects tier_bytes[i], so the slot this reads for
        // `small` is tier_bytes[1] even though `runs::tier(512)` is 0. That mismatch is upstream's own.
        const CLASSES: [usize; 5] =
            [CLASS_PRECISE, CLASS_SMALL, CLASS_MEDIUM, CLASS_LARGE, CLASS_HUGE];
        // [arena-total-usage-of-class-2]: first exact match wins; a class appearing twice (it cannot, all distinct
        // powers of two) would take the lowest index, same as upstream's early return.
        CLASSES
            .iter()
            .position(|&c| c == sz)
            // [arena-total-usage-of-class-3].
            .map(|i| self.tier_bytes[i].load(Ordering::Acquire))
            .unwrap_or(0)
    }

    /// Free pages held against the worker budget, in bytes. `__available_buffer` ([arena-total-usage-of-class-4]).
    ///
    /// `free_pages * __fib_unit`, acquire for the same release-pairing reason as [`Self::total_usage`].
    /// The multiply cannot overflow in range: `free_pages` is bounded by the reservation, and a value
    /// large enough to overflow `usize` here would mean a reservation larger than address space.
    #[must_use]
    pub fn available_buffer(&self) -> usize {
        // [arena-available-buffer-1]. `free_pages` is the page count; the caller works in bytes, hence FIB_UNIT.
        self.free_pages.load(Ordering::Acquire) * FIB_UNIT
    }
}

// ------------------------------------------------------------- Region narrowing (`static_cast` replacements)

/// Narrow a `lookup` result to the enclosing window, replacing `static_cast<__fib_window *>(r)` ([arena-available-buffer-2]
/// [arena-available-buffer-3], [arena-available-buffer-3], [arena-available-buffer-3]). Container-of, not a pointer cast.
///
/// Upstream needs no arithmetic here: `__fib_window` *inherits* `__fib_region` ([arena-available-buffer-4]), and the
/// base subobject of a single-inheritance class sits at offset 0, so a `__fib_window *` and its `__fib_region`
/// address are the same number. This port composes instead (`Window { region, .. }`, [arena-available-buffer-5]) and gives
/// `Window` no `#[repr(C)]`, so the field lands wherever the compiler chooses - and it chose *not* 0. The
/// 40-byte `region` sits after the 143 KB `runs` array even though it is the first declared field. That is why
/// [`ArenaState::run_at`] takes a `&mut Window` rather than a region pointer, and why every unit that starts
/// from `lookup` has to come through here.
///
/// The offset is deliberately computed, never inlined as a literal. It is a property of the current `runs.rs`:
/// adding a field, reordering, or growing `Run` moves it, and a hard-coded figure would then silently name the
/// wrong address rather than fail. `offset_of!` is evaluated at compile time against the real layout, so it
/// cannot go stale. The current value is printed by the `narrowing_offset_is_not_zero_and_is_measured_not_assumed`
/// test rather than quoted here, because prose has no way to notice the layout moving under it.
///
/// Null maps to null, so a caller that already tested `lookup`'s result can pass it straight through and one
/// that forgot gets a null window it must test again, not a wild address. Upstream would dereference null at
/// [arena-available-buffer-6] in the same situation; the port prefers the total function.
///
/// # Safety
///
/// `region` must be null, or point at a `Region` embedded in a live `Window` with no `&mut Window` aliasing it.
/// In practice it comes from [`crate::region::lookup`], and [`crate::region::publish`] ([arena-available-buffer-7]) stores
/// `region as *const Region` ([arena-available-buffer-8]) - the *inner* field address, not the outer object - so an embedded region
/// is exactly what `lookup` returns and walking back to the base is the operation the data demands.
///
/// `unsafe fn` rather than a safe one that trusts its input, because the embedding precondition cannot be
/// checked and the body has to read a field to assert on it. Same reasoning as [`remember_hint`] ([arena-available-buffer-9])
/// which is also marked for a precondition it cannot prove and keeps the marker instead of trading it for a
/// runtime check.
///
/// The returned pointer's mutability is the caller's problem, and the rule is: derive `*mut Window` from it only
/// while holding the arena gate, since [`crate::gate::Owner`] is the port's proof of exclusive arena access and
/// is what makes the shared borrow implied by `region` not conflict with a write. The C++ has the same
/// requirement, carried by `__fib_gate::owner access{ __gate }` at each call site rather than by the type.
///
/// The `!region.direct` assertion is the embedding contract checked as far as it can be. It is not a type test.
/// A region that is not embedded in a `Window` may still have a readable byte where `direct` lives by luck, and
/// one that is embedded but not live is UB to read at all, so the assert catches the mistake that actually
/// happens (a caller that forgot the `direct` branch) and cannot promise anything about a caller that fabricated
/// a pointer.
#[must_use]
pub unsafe fn window_of(region: *const Region) -> *const Window {
    if region.is_null() {
        return core::ptr::null();
    }
    // SAFETY: by the contract, a non-null `region` addresses a `Region` embedded in a live `Window`, so the
    // storage behind `direct` is inside a readable object.
    debug_assert!(
        !unsafe { &*region }.direct,
        "window_of: region.direct is set, so this is a Direct not a Window"
    );
    // Pointer arithmetic, deliberately not a `usize` round trip. Walking back to the enclosing object has to
    // carry the provenance of the allocation the region lives in: `(region as usize) - off` as a `*const Window`
    // survives on exposed-provenance rules, because the address was exposed by the `as usize`, but it is rejected
    // outright under strict provenance (`-Zmiri-strict-provenance`) and is not what Stacked Borrows models
    // cleanly. `cast::<u8>().wrapping_sub()` keeps provenance on every rule set: it moves within the same
    // allocation, so the result inherits it, and both methods are safe, which is why no `unsafe` block is needed
    // despite the enclosing `unsafe fn`. Wrapping so a contract violation yields an address for the caller's own
    // checks to reject rather than panicking here.
    region.cast::<u8>().wrapping_sub(offset_of!(Window, region)).cast()
}

/// Narrow a `lookup` result to the enclosing direct allocation, replacing `static_cast<__fib_direct *>`
/// ([arena-window-of-1], [arena-window-of-1], [arena-window-of-1], [arena-window-of-1], [arena-window-of-1], [arena-window-of-1], [arena-window-of-1], [arena-window-of-1], [arena-window-of-1]). The mirror of
/// [`window_of`]: same reasons, same null-maps-to-null behaviour, same limits.
///
/// Unlike `Window`, `Direct` is small enough that the compiler placed `region` among its other scalar fields
/// rather than last, so the offset is a fraction of the object instead of nearly all of it. Both figures come
/// from the same measuring test as [`window_of`]'s.
///
/// # Safety
///
/// `region` must be null, or point at a `Region` embedded in a live `Direct` with `region.direct` true.
#[must_use]
pub unsafe fn direct_of(region: *const Region) -> *const Direct {
    if region.is_null() {
        return core::ptr::null();
    }
    // SAFETY: by the contract, a non-null `region` addresses a `Region` embedded in a live `Direct`.
    debug_assert!(
        unsafe { &*region }.direct,
        "direct_of: region.direct is clear, so this is a Window not a Direct"
    );
    // As in [`window_of`]: provenance-preserving pointer arithmetic, not an address round trip.
    region.cast::<u8>().wrapping_sub(offset_of!(Direct, region)).cast()
}

impl ArenaState {
    /// One snapshot-drain pass over the inbox and the overflow ring: dequeue, then release every
    /// block back to this arena. Returns the number of payloads dequeued.
    ///
    /// This is the owner side of the cross-thread free path. It resolves each pointer through
    /// [`Self::release`] on the owner thread, which re-checks liveness and the region's owner; a
    /// refused release is counted as dequeued (the slot was consumed) but changes no arena state.
    fn drain_remote_pass(&mut self) -> u32 {
        // One stack batch is enough for both 64-slot rings, so the drain allocates nothing and
        // never needs the allocator recursively.
        let mut batch = [Payload { ptr: core::ptr::null_mut(), size: 0 }; 128];
        let mut n = 0usize;
        // SAFETY: this is the owner thread and the only consumer of both queues; the closure does
        // not re-enter either queue.
        unsafe {
            let _ = self.inbox.drain_snapshot(|p, s| {
                if n < batch.len() {
                    batch[n] = Payload { ptr: p, size: s };
                    n += 1;
                }
            });
            let _ = self.overflow.drain_snapshot(|p, s| {
                if n < batch.len() {
                    batch[n] = Payload { ptr: p, size: s };
                    n += 1;
                }
            });
        }
        let mut dequeued = 0u32;
        for payload in &batch[..n] {
            let claimed = payload.size;
            let _accepted = self.release(payload.ptr, claimed, false, None);
            self.pending.fetch_sub(1, Ordering::Release);
            dequeued += 1;
        }
        dequeued
    }

    /// Drain every block queued for this arena by foreign threads, returning the number dequeued.
    ///
    /// Passes repeat until both the inbox and the overflow ring are empty. Because the handle that
    /// produced them borrows the arena, no producer can be live while this runs on the owner.
    pub fn drain_remote(&mut self) -> u32 {
        let mut total = 0u32;
        loop {
            let n = self.drain_remote_pass();
            total += n;
            if n == 0 {
                break;
            }
        }
        total
    }
}

impl Default for ArenaState {
    fn default() -> Self {
        Self::new()
    }
}

// ------------------------------------------------------------------------------------------------- Arena

/// The arena: its state, and the gate that serialises access to it.
///
/// `class __arena` ([arena-default-6]) plus `__fib_gate __gate` ([arena-default-6]). The C++ opens an owner scope
/// `__fib_gate::owner access{ __gate };` (twelve sites: [arena-default-7], [arena-default-7], [arena-default-7], [arena-default-7], [arena-default-7], [arena-default-7]
/// [arena-default-8], [arena-default-8], [arena-default-8], [arena-default-8], [arena-default-8], [arena-default-8]); the port calls [`Gate::acquire`] ([arena-default-8])
/// passes the resulting [`crate::gate::Owner`] beside `&mut state`. [arena-default-9] states the intent this
/// honours: "Upstream constructs one per arena and the port keeps that, so gate state stays arena-local instead
/// of becoming a process-wide lock on the allocation path."
///
/// `Arena` has no methods in U1, and that is not an omission to fill in. The entry points (`allocate` [arena-default-10]
/// `release` [arena-default-11], `push` [arena-default-11], `pop` [arena-default-11]/[arena-default-11], `boot` [arena-default-11]) arrive with their own
/// sub-units, and each is where the `(&mut ArenaState, &Owner<'_>)` pair gets exercised against a real caller.
/// Deciding signatures now, with zero call sites, is how the previous draft ended up with types nothing could
/// instantiate.
///
/// # The deleted special members, and where they actually matter
///
/// [arena-default-12] delete the copy constructor, copy assignment, move constructor and move assignment. Rust
/// reproduces all four by structure rather than by declaration: `Gate` holds atomics and is neither `Copy` nor
/// `Clone`, and `ArenaState` holds atomics plus `SpinLock`, so neither type derives them either. Two of the
/// four have a consequence U1 has to respect now:
///
/// - Copy is what would duplicate the window list and double-free it. Structurally impossible here.
/// - Move is what would invalidate [`ArenaState::inventory`], because windows track against a pointer into that
///   field ([arena-default-13]). Also structurally impossible without an explicit `impl`, which must not be written.
///
/// # Drop order: why the destructor must live on `Arena`, not `ArenaState`
///
/// Rust drops fields in declaration order, so `state` would drop before `gate` if this type had a derived
/// drop. For a *user-defined* `Drop for Arena` that order never comes into play, because the impl's body runs
/// before any field is dropped. Field order is therefore not a correctness requirement here, and the claim that
/// it lets a token "cover the state" is false as a borrowck statement: the `Owner` borrows `arena.gate`
/// immutably and `arena.state` mutably, which is allowed for field-disjoint borrows whatever the declaration
/// order is. What does matter is *where the destructor lives*:
///
/// The C++ destructor ([arena-default-14]) needs the gate. It calls `__release_spare()` at [arena-default-14], whose body is
/// `if constexpr ( hot_enabled ) { __fib_gate::owner access{ __gate }; drop_spare(); }` ([arena-default-15]). So U7
/// wrote `impl Drop for Arena`, which reaches both `self.gate` and `self.state`, and it must **not** push
/// the logic onto `ArenaState`, which has no path to the gate and therefore could not open the owner scope
/// `drop_spare` requires. Flagged now because "move the destructor to the type that owns the data" is exactly
/// the natural-looking refactor that breaks it.
///
/// # `Send`/`Sync`
///
/// Neither is implemented, and neither should be. The `NonNull` fields make the type `!Send` structurally,
/// which is the type system enforcing the one-arena-per-thread rule that the gate exists to police at runtime.
/// The cross-thread free path crosses threads through [`RemoteFree`] instead, a borrowed handle that can
/// reach only the inbox, overflow ring and pending counter (D3).
#[repr(C)]
pub struct Arena {
    /// [arena-default-16].
    pub state: ArenaState,
    /// [arena-default-17].
    pub gate: Gate,
}

/// A `Send + Sync` handle that lets another thread hand a freed block to an arena's inbox.
///
/// Created by [`Arena::remote_free_handle`]. The handle reaches only the cross-thread fields of
/// [`ArenaState`] (`inbox`, `overflow`, `pending`) and the read-only owner test; it never touches
/// owner-gated state. The borrow lifetime `'a` ties it to the arena, so the arena cannot be
/// mutated or dropped while the handle exists, which is what makes the `Send + Sync` impls sound.
///
/// This is the D3 contract for row 10: `Arena`, `ArenaState` and `Heap` stay single-owner
/// (`!Send + !Sync`); only this handle and the queue it reaches cross a thread boundary.
#[derive(Debug)]
pub struct RemoteFree<'a> {
    state: &'a ArenaState,
}

// SAFETY: `RemoteFree` only calls `ArenaState::present` (a read-only owner/region query over
// global region metadata) and `push`/`reserved` on the two queues plus `pending`'s atomic ops.
// None of those fields is owner-gated, and `'a` prevents the owner from mutating or dropping the
// arena while the handle is alive.
unsafe impl Send for RemoteFree<'_> {}
// SAFETY: as above. `&RemoteFree` permits only `free`, `pending` and `owns`, all of which either
// perform atomic-only queue pushes or take read-only region/owner tests.
unsafe impl Sync for RemoteFree<'_> {}

impl<'a> RemoteFree<'a> {
    /// Whether `p` is a live block of this handle's arena.
    #[must_use]
    pub fn owns(&self, p: *const u8) -> bool {
        self.state.present(p)
    }

    /// Offer a freed block to the owning arena.
    ///
    /// Returns `true` when the block was queued (in the inbox, or in the overflow ring if the inbox
    /// is full) and `false` when it was refused: null, not a live block of this arena, or more than
    /// 128 blocks already outstanding. `size` may be the grant extent or
    /// [`REMOTE_TOMBSTONE_SIZE`] when the caller does not know it; the owner's release derives the
    /// real extent from the arena's metadata either way.
    pub fn free(&self, p: *mut u8, size: usize) -> bool {
        if p.is_null() || !self.state.present(p) {
            return false;
        }
        let claimed = if size == REMOTE_TOMBSTONE_SIZE { 0 } else { size };
        let queued = self.state.inbox.push(p, claimed) || self.state.overflow.push(p, claimed);
        if queued {
            self.state.pending.fetch_add(1, Ordering::Release);
        }
        queued
    }

    /// Number of blocks queued by foreign threads and not yet drained, readable from any thread.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.state.pending.load(Ordering::Acquire)
    }
}

impl Arena {
    /// `__arena() = default` ([arena-default-18]): every member at its `{}` initialiser, gate uncontended.
    ///
    /// Maps and allocates nothing, which is the point: [arena-default-19] is `= default` and the C++ constructor likewise
    /// touches no kernel. Window provisioning starts only at `boot()` ([arena-default-20], U7) and `prepare_window`
    /// ([arena-default-21], U2).
    #[must_use]
    pub fn new() -> Self {
        Arena { state: ArenaState::new(), gate: Gate::new() }
    }

    // ------------------------------------------------------------------------------------ U7a: alloc entry
    //
    // `allocate` ([arena-new-7]), `boot` ([arena-new-7]) and `__release_spare` ([arena-new-7]) are the three U7
    // bodies whose every callee has landed, so they go on `Arena` rather than `ArenaState`: all three acquire
    // the owner ([arena-new-8], [arena-new-8]), and the module's shape decision 1 ([arena-new-8]) puts the (&mut ArenaState
    // &Owner<'_>)` pair on the type that owns the gate. `__arena` ([arena-new-9]) needs no body: upstream's is `=
    // default`. The three remaining U7 bodies are held back because their callees are later units -
    // `__adopt_worker` ([arena-new-10]) calls `__maybe_drain` ([arena-new-10], U8), `__release_worker_cache`
    // ([arena-new-11]) calls `sync_remote` ([arena-new-11], U12), and `~__arena` ([arena-new-11]) calls
    // `__remote_drain` ([arena-new-12], U12). None is declared as a stub, because declaring one would mean
    // inventing a signature ahead of the unit that has to satisfy it.

    /// Provision the arena on first use, `boot` ([arena-new-13]).
    ///
    /// ```cpp
    /// bool
    /// boot() noexcept
    /// {
    ///   __fib_gate::owner access{ __gate };
    ///   if ( provisioned ) return true;
    ///   while ( window_count < initial_windows )
    ///     if ( !prepare_window(__fib_units) ) return false;
    ///   for ( ; hint_class < __fib_classes; ++hint_class ) {
    ///     while ( hint_filled < __fib_class_demand[hint_class] ) {
    ///       auto *run = new_small(hint_class);
    ///       if ( !run ) return false;
    ///       hint_filled += micron::min(__fib_class_demand[hint_class] - hint_filled, usize(run->slots));
    ///     }
    ///     hint_filled = 0;
    ///   }
    ///   provisioned = true;
    ///   return true;
    /// }
    /// ```
    ///
    /// Idempotent by the [arena-new-14] early return, which is what lets [`Self::allocate`] call it on every request.
    /// The plan's §4(i) table lists [arena-new-15] as a genuine *nesting* site: reached from `allocate` ([arena-new-15])
    /// from `push` → `allocate` ([arena-new-16]/[arena-new-16] → [arena-new-16]), by which point a token is already held, and from
    /// `resize` → `push` → `allocate` at depth 3. Re-entry is upstream's behaviour and this port reproduces it
    /// ([arena-new-17]), so the acquisition here is free on those paths and is the first acquisition on none of
    /// them: an already-set flag yields a non-outer token whose drop stores nothing.
    ///
    /// On this profile the second loop ([arena-new-18]) runs zero rounds, and the reason is derived rather than
    /// assumed: `initial_windows` is 1 ([arena-new-19], `BYTES_PER_WORKER` is 0 at [arena-new-19])
    /// PROVISIONED is const-asserted false ([arena-new-20] is BYTES_PER_WORKER != 0 ||
    /// const_any_nonzero(&CLASS_DEMAND), asserted at [arena-new-21]), which can only hold if every
    /// [`crate::config::CLASS_DEMAND`] entry is zero. So `hint_filled < 0` is false at entry for all 129
    /// classes, `hint_filled` is never incremented, and the loop's only other effect is to leave
    /// `hint_class` at 129 rather than its [arena-new-22] initial 1.
    ///
    /// # Deviations
    ///
    /// 1. The demand loop is written as the `const`-inert form it is on this profile: the outer loop is kept
    ///    (its bound is what makes `hint_class`'s post-condition true in every profile) but the body's two
    ///    arithmetic reads of `CLASS_DEMAND[hint_class]` are hoisted into one local, because a port that
    ///    indexes a `usize` array with a `u32` loop counter needs a cast on every round and this one needs it
    ///    twice for the same value.
    /// 2. `run->slots` is read through the `NonNull<Run>` that [`ArenaState::new_small`] returns rather than
    ///    unwrapping it first, so the [arena-new-23] null check and the field read share one match arm. Upstream's
    ///    `usize(run->slots)` widens a `u16` ([arena-new-24]), which `usize::from` states instead of implying.
    #[must_use]
    pub fn boot(&mut self) -> bool {
        // [arena-boot-1]. Held for the whole body, which is what upstream's scope means: every `prepare_window`
        // `new_small` below runs with the owner token alive.
        let _access = self.gate.acquire();
        // [arena-boot-2]. The field is the memo, not the loop bounds: a second call after a *failed* first call
        // re-enters the loops, which is upstream's behaviour and the correct one.
        if self.state.provisioned {
            return true;
        }
        // [arena-boot-3]. `__fib_units` is the whole usable window, so this asks for maximal windows
        // `minimum_rank` 0 is the default argument ([arena-boot-4]), not a value chosen here.
        while self.state.window_count < INITIAL_WINDOWS {
            if !self.state.prepare_window(FIB_UNITS, 0) {
                return false;
            }
        }
        // [arena-boot-5]. Deviation 1: inert here because `CLASS_DEMAND` is all zeros, but the bound is the
        // profile-independent behaviour, so it is written out rather than commented away.
        while (self.state.hint_class as usize) < FIB_CLASSES {
            let demand = crate::config::CLASS_DEMAND[self.state.hint_class as usize];
            while self.state.hint_filled < demand {
                // [arena-boot-6]. A class the demand table names always has a capacity (`new_small` refuses
                // class 0, [arena-boot-7], and `hint_class` starts at 1 at [arena-boot-7]), so None here is the
                // provisioning failure the caller has to see, not a misuse.
                let Some(run) = self.state.new_small(self.state.hint_class as u8) else {
                    return false;
                };
                // [arena-boot-8]. Deviation 2: one match arm covers the null test and the `u16` read.
                // SAFETY: `new_small` returned it live, so the run is published and dereferenceable.
                let slots = usize::from(unsafe { run.as_ref() }.slots);
                self.state.hint_filled += (demand - self.state.hint_filled).min(slots);
            }
            // [arena-boot-9]. Reset per class, so a run that overshot one class's demand does not credit the next.
            self.state.hint_filled = 0;
            self.state.hint_class += 1;
        }
        // [arena-boot-10].
        self.state.provisioned = true;
        true
    }

    /// Allocate `n` bytes, `allocate` ([arena-boot-11]).
    ///
    /// ```cpp
    /// chunk
    /// allocate(usize n) noexcept
    /// {
    ///   if ( !n ) return {};
    ///   if ( check_constraint(n) ) return {};
    ///   if ( check_oom() ) abort_state();
    ///   if ( !provisioned && !boot() ) [[unlikely]]
    ///     return {};
    ///   if ( standby && !(++cadence & 31) ) prepare_window(8);
    ///   chunk c;
    ///   if ( n < __fib_unit )
    ///     c = small(__fib_classes_by_size.entries[(n - 1) / 32].cls, n);
    ///   else if ( n <= __fib_direct_limit - __fib_diagnostic )
    ///     c = whole(__fib_ranks.entries[(n + __fib_diagnostic + __fib_unit - 1) / __fib_unit], n);
    ///   else
    ///     c = dedicated(n);
    ///   ...
    ///   return c;
    /// }
    /// ```
    ///
    /// The three-arm dispatch is the whole function on this profile. Everything after the grant ([arena-boot-12])
    /// is a harden/doctor/stats hook whose switch is off: `SANITIZE` ([arena-boot-13])
    /// `ZERO_ON_ALLOC` ([arena-boot-14])
    /// `REDZONE` ([arena-boot-15])
    /// `FIB_DIAGNOSTIC != 0` ([arena-boot-16], which is 0 because `DOCTOR` is false at [arena-boot-16])
    /// `COLLECT_STATS` ([arena-boot-17]), and `ABC_DOCTOR` ([arena-boot-17] asserts `!DOCTOR`). Each is
    /// const-asserted off
    /// ([arena-boot-18], [arena-boot-18], [arena-boot-18], [arena-boot-18], [arena-boot-18]), so the body cannot drift out of agreement with them
    /// silently: a profile that turns one on fails to build against this port rather than skipping the step.
    ///
    /// Upstream declares this under the class's default `private:` (`public:` starts at [arena-boot-19]), reached only
    /// through `push` ([arena-boot-20]) and `launder` ([arena-boot-20]). `pub` here for the same reason every other landed body
    /// is: the module is externally visible ([arena-boot-21]), so `pub` also keeps the unused-code lint from
    /// firing on a body whose production callers are still unwritten. See the lane doc's note on visibility.
    ///
    /// # Deviations
    ///
    /// 1. `check_constraint` ([arena-boot-22]) is inlined rather than ported as a helper, because half of
    ///    it is inert: the `__alloc_limit` arm is inside `if constexpr ( __is_constrained )` ([arena-boot-23])
    ///    `__is_constrained` is false on this profile ([arena-boot-24]), with no other reader anywhere in
    ///    the tree (`grep -rn "__is_constrained" src/` gives the three profile declarations plus [arena-boot-25]). What
    ///    survives is the unconditional half-address-space reject at [arena-boot-26]. It is kept for fidelity with [arena-boot-26]
    ///    rather than because the body below needs it: the rank arm is unreachable for such an `n`, since
    ///    [arena-boot-27]'s own bound caps it at `FIB_DIRECT_LIMIT` = 262144 and a larger `n` goes to `dedicated`, which
    ///    refuses it on its bin index ([arena-boot-28]) - measured empty for `usize::MAX`, `(MAX>>1)+1`, `MAX`
    ///    and `1<<40`. What the guard *does* uniquely decide is whether a fresh arena pays for `boot`, and that
    ///    is the only observable difference between the two orderings ([arena-boot-29] runs after [arena-boot-29], not before).
    /// 2. `check_oom`/`abort_state` ([arena-boot-30]) are dropped to a const-asserted no-op: `check_oom`'s entire body is
    ///    inside `if constexpr ( __default_oom_enable )` ([arena-boot-31], returning `false` at [arena-boot-31] otherwise)
    ///    and `OOM_ENABLE` is false ([arena-boot-32], asserted [arena-boot-32]). `abort_state` ([arena-boot-32])
    ///    would terminate the process, so a port that silently invented a Rust equivalent for that would be
    ///    making a policy decision upstream never delegated; with the caller dead there is nothing to decide.
    /// 3. The rank-arm index is `div_ceil` rather than the expanded `+ __fib_unit - 1` sum, matching what
    ///    [`ArenaState::temporal_key`] already does for the identical expression ([arena-boot-33]). The value is
    ///    the same on every input including the `FIB_DIAGNOSTIC != 0` case, and clippy flags the open form.
    /// 4. `prepare_window(8)` at [arena-boot-34] takes the explicit `minimum_rank` 0 this port's signature requires
    ///    ([arena-boot-35]; upstream defaults it at [arena-boot-35]). The `8` is the page count and is not a
    ///    rank, which is easy to transpose; the arm is also the reason `standby` is tested before the increment,
    ///    so `cadence` only advances when a standby exists, exactly as the C++ short-circuit orders it.
    #[must_use]
    pub fn allocate(&mut self, n: usize) -> Chunk {
        // [arena-allocate-1]. A zero request is not an error, it is an empty chunk.
        if n == 0 {
            return Chunk::EMPTY;
        }
        // [arena-allocate-2] via [arena-allocate-2]. Deviation 1.
        if n > (usize::MAX >> 1) {
            return Chunk::EMPTY;
        }
        // [arena-allocate-3]. Deviation 2: inert while `OOM_ENABLE` is false.
        if const { crate::config::OOM_ENABLE } {
            unreachable!("check_oom is dead on this profile; [c17] asserts !OOM_ENABLE");
        }
        // [arena-allocate-4]. The `&&` order matters for the same reason it does upstream: `boot` is not called
        // once provisioning is done, so the steady-state cost of this line is one bool load.
        if !self.state.provisioned && !self.boot() {
            return Chunk::EMPTY;
        }
        // [arena-allocate-5]. Deviation 4. `& 31` means every 32nd request with a standby alive asks for a small spare
        // window; the result is discarded upstream too, so `let _ =` records that rather than hiding it.
        if self.state.standby.is_some() {
            self.state.cadence = self.state.cadence.wrapping_add(1);
            if self.state.cadence & 31 == 0 {
                let _ = self.state.prepare_window(8, 0);
            }
        }
        // [arena-allocate-6]. The three tiers are disjoint and exhaustive, which is what makes the returned chunk
        // always come from exactly one grant path.
        if n < FIB_UNIT {
            // [arena-allocate-7]. `(n - 1) / 32` is in range because `n >= 1` (tested at [arena-allocate-7]) and `n < FIB_UNIT` = 4096
            // bound it to 0..=127, and `CLASS_TABLE_ENTRIES` is 128 ([arena-allocate-8]).
            let cls = crate::runs::CLASSES_BY_SIZE[(n - 1) / 32].cls;
            self.state.small(cls, n)
        } else if n <= crate::config::FIB_DIRECT_LIMIT - crate::config::FIB_DIAGNOSTIC {
            // [arena-allocate-9]. Deviation 3. The same guard that bounds the tier also bounds the index, at 64 against a
            // 512-entry table, which is [arena-allocate-10]'s finding about this site and [arena-allocate-10]'s note
            // about the identical expression in `temporal_key`. No clamp, because there is nothing to clamp.
            let rank =
                crate::topology::RANKS[(n + crate::config::FIB_DIAGNOSTIC).div_ceil(FIB_UNIT)];
            self.state.whole(rank, n)
        } else {
            // [arena-allocate-11].
            self.state.dedicated(n)
        }
        // [arena-allocate-12]. Deviation-in-profile: every remaining step is a harden/doctor/stats hook asserted off
        // above, so `c` is returned as granted. `!c.ptr` at [arena-allocate-13] only guards those hooks - redzone and header
        // writes, neither of which this profile enables - so it cannot change the result, and the empty chunk a
        // failed grant produced propagates out unchanged rather than being replaced by a second empty.
    }

    /// Create the cross-thread free handle for this arena. See [`RemoteFree`].
    #[must_use]
    pub fn remote_free_handle(&self) -> RemoteFree<'_> {
        RemoteFree { state: &self.state }
    }

    /// Drain every block foreign threads queued in this arena's inbox or overflow ring.
    ///
    /// Opens the owner scope because each drained block goes back through [`ArenaState::release`].
    /// Returns the number of payloads dequeued.
    pub fn reclaim_remote(&mut self) -> u32 {
        let _access = self.gate.acquire();
        self.state.drain_remote()
    }

    /// Release the retained spare mapping under the owner gate, `__release_spare` ([arena-allocate-14]).
    ///
    /// ```cpp
    /// void
    /// __release_spare() noexcept
    /// {
    ///   if constexpr ( hot_enabled ) {
    ///     __fib_gate::owner access{ __gate };
    ///     drop_spare();
    ///   }
    /// }
    /// ```
    ///
    /// Two things distinguish this from [`ArenaState::drop_spare`], and both are the whole reason it is a
    /// separate body: it opens the owner scope ([arena-allocate-15]), and it is compiled out entirely when the hot path is
    /// off. The name keeps the `release`/`drop` split upstream has, because collapsing the two would move the
    /// gate onto `ArenaState`, which has no path to it - the trap [arena-allocate-16] warns about for the
    /// destructor, and it applies here too.
    ///
    /// Upstream's callers are the destructor ([arena-allocate-17]) and the gate-release path ([arena-allocate-17], inside
    /// `__release_worker_cache`). The destructor is ported now, so the first caller is live: `Arena::teardown`,
    /// reached from `impl Drop for Arena`. Only `__release_worker_cache` is unported, because `sync_remote` is U12.
    pub fn release_spare(&mut self) {
        // [arena-release-spare-1]. `HOT_ENABLED` is asserted true ([arena-release-spare-1]), so this arm is live and the const test is
        // the faithful spelling of upstream's `if constexpr` rather than a runtime branch.
        if const { HOT_ENABLED } {
            let _access = self.gate.acquire();
            // [arena-release-spare-2]. [arena-release-spare-2]'s `if ( last.ptr )` filter belongs to `__adopt_worker`, not here.
            self.state.drop_spare();
        }
    }

    /// Allocate from the reuse queues first, `push` ([arena-release-spare-3]).
    ///
    /// ```cpp
    /// __fib_gate::owner access{ __gate };
    /// if constexpr ( __default_launder ) return launder(n);
    /// if constexpr ( hot_enabled ) {
    ///   if ( n && n < __fib_unit ) {
    ///     if ( hot.available ) {
    ///       auto &r = *hot.run;
    ///       // a request over capacity wraps past the reuse limit
    ///       if ( usize(r.capacity) - n <= n / 2 + 31 ) {
    ///         hot.available = false;
    ///         r.set(hot.slot, true);
    ///         return { hot.ptr, r.capacity };
    ///       }
    ///       spill_hot();
    ///     }
    ///     const auto [cls, magazine] = __fib_classes_by_size.entries[(n - 1) / 32];
    ///     auto &cache = recent[magazine];
    ///     if ( !cache.empty() ) {
    ///       const auto entry = cache.take();
    ///       entry.run->set(entry.slot, true);
    ///       hot = { entry.ptr, entry.run, entry.slot, false };
    ///       return { entry.ptr, entry.run->capacity };
    ///     }
    ///     if ( auto *r = active[cls] ) return take_slot(r);
    ///   } else if ( n >= __fib_unit && n <= __fib_direct_limit ) {
    ///     const auto rank = __fib_ranks.entries[(n + __fib_unit - 1) / __fib_unit];
    ///     if ( auto *r = parked[rank] ) return take_parked(*r, rank);
    ///   }
    /// }
    /// return allocate(n);
    /// ```
    ///
    /// This is the allocation side's counterpart to [`Self::pop`]: `pop` fills the caches by returning
    /// slots and parking runs, `push` empties them by handing the same storage straight back. It is the
    /// fourth tier of lookup, between the hot slot and a fresh grant: reuse (this function), then
    /// [`Self::allocate`] ([arena-release-spare-4]), which is where a miss ends up.
    ///
    /// # Deviations
    ///
    /// 1. **`if constexpr ( __default_launder )` is an empty branch, not a call.** `LAUNDER` is
    ///    `false` on this profile and the const assertion at [arena-release-spare-5] pins it, so the arm cannot
    ///    be taken. Unlike the `if const { !HOT_ENABLED }` guards (convention note at [arena-release-spare-6])
    ///    the launder body cannot be left un-transcribed as a fall-through, because falling through
    ///    *changes behaviour*: upstream never reaches [arena-release-spare-7] when laundering. So the branch is kept and its
    ///    body is a debug assertion rather than a call. `launder` ([arena-release-spare-8]) is unported
    ///    it is one of the four `sync_remote` callers, which is why it is deferred to U12 with the rest of
    ///    them - and upstream's body ends in `check_oom`/`abort_state` ([arena-release-spare-9]), which calls
    ///    `sys_exit` for the whole process. A no-op stub would be a silent stub, and inventing an abort
    ///    would make a policy decision the port was never given, so the arm is left empty. The two U12
    ///    deferrals are recorded in the lane doc.
    /// 2. **The owner scope covers the queue path, not `allocate`.** Upstream opens it first ([arena-release-spare-10]) so
    ///    the whole body including the `allocate` tail runs inside it. Rust cannot: `Owner<'g>` borrows
    ///    `self.gate`, so holding one across `self.allocate()` would need `&mut self` while the gate is
    ///    borrowed - the restriction the module's shape note describes ([arena-release-spare-11]) applies
    ///    `&mut ArenaState`, not to a `&mut Arena` method that reaches the gate field again. The token
    ///    therefore drops at the end of the queue block and `allocate` acquires its own. Re-entry is inert:
    ///    [arena-release-spare-12] returns with `outer = false` without touching `active`
    ///    [arena-release-spare-13] then stores nothing, so `allocate`'s `boot` call ([arena-release-spare-13]) stays a
    ///    no-op exactly as upstream's is.
    ///
    ///    Deviation 2 has one real consequence, not a cosmetic one. The scope's release point moves
    ///    earlier: for a thread with no outer owner, which is every caller upstream has because `allocate`
    ///    ([arena-release-spare-14]) opens no scope and `push` is itself the outermost owner-bearing entry, upstream clears
    ///    `active` after `allocate` returns and this port clears it before. Releasing early is the safe
    ///    direction, and it is worth naming because the alternative was to drop the scope altogether, which
    ///    would lose the property the gate exists for. While the token is held no foreign thread can enter,
    ///    so the queue mutations below (a `take_slot` unlink from `windows`, the `live[]` stores, the
    ///    `parked` removal) are never observed mid-write. Narrowing keeps that guarantee for the part of the
    ///    body that needs it and gives up only the duration. For a thread that already held an outer owner
    ///    both scopes are inert and the behaviour is identical to upstream.
    /// 3. **`take_slot` is called with an explicit 0.** Upstream writes `take_slot(r)` ([arena-release-spare-15]) and gets
    ///    `requested = 0` from its default argument ([arena-release-spare-16]). Our `take_slot` has no default because the
    ///    value feeds `Lengths::get` ([arena-release-spare-17]), so the default is written out at the callsite.
    /// 4. **A run with no window is refused in the two arms that reach `set`.** `Run::set` takes the
    ///    window as an argument ([arena-release-spare-18]) to make `window->live_objects` visible, which means a
    ///    missing window has nowhere to go; the assert-and-grant-anyway shape is `take_slot`'s
    ///    ([arena-release-spare-19]) and it is reused here. The slot still comes back because the
    ///    magazine entry was already removed - dropping the grant would leak it.
    /// 5. **`capacity` is read through `usize::try_from`.** Upstream's is a `u32` returned as a `usize`
    ///    ([arena-release-spare-20], [arena-release-spare-20]); the same form `take_slot` uses at [arena-release-spare-20].
    /// 6. **`entry.slot` is narrowed from `usize` to the `u32` `HotSlot` holds.** `CachedSlot.slot` is a
    ///    `usize` ([arena-release-spare-21]) and `HotSlot.slot` is a `u32` ([arena-release-spare-21]), which is
    ///    take_slot's identical `slot as u32` at [arena-release-spare-22]. A magazine entry came from a run
    ///    at most `RUN_SLOTS` slots, so the value always fits.
    /// 7. **The rank arm's index is written as `div_ceil`.** Upstream spells
    ///    `__fib_ranks.entries[(n + __fib_unit - 1) / __fib_unit]` at [arena-release-spare-23]. `clippy::manual_div_ceil`
    ///    fires on that transcription and the gate runs `-D warnings`, so the port writes
    ///    `n.div_ceil(FIB_UNIT)`. That is exactly the same arithmetic: `(n + u - 1) / u` is the definition
    ///    of division-ceiling, the identity holds for every `n` including 0, and the sum cannot overflow
    ///    because the tier bound caps `n` at `FIB_DIRECT_LIMIT`. Note the operand: it is `div_ceil(n, u)`,
    ///    not `div_ceil(n + u - 1, u)`, which would add one to every exact multiple of the unit. `allocate`
    ///    went the same route for the same lint ([arena-release-spare-24], where the operand carries the diagnostic
    ///    term); the lane records the precedent at [arena-release-spare-25]. What is
    ///    *not* unified is the diagnostic term itself: `allocate` adds `FIB_DIAGNOSTIC` ([arena-release-spare-26]) and `push`
    ///    does not ([arena-release-spare-27]), and that difference stays visible in the code.
    /// 8. **The two tier bounds are written as one `contains` test.** Upstream has
    ///    `n >= __fib_unit && n <= __fib_direct_limit` at [arena-release-spare-28]; `clippy::manual_range_contains` fires
    ///    under the gate's `-D warnings`, so the port writes
    ///    `(FIB_UNIT..=FIB_DIRECT_LIMIT).contains(&n)`. Same predicate, same inclusive bounds, and the
    ///    keeps the `crate::config::` qualification every other code site in this module uses for it
    ///    ([arena-release-spare-29], [arena-release-spare-29]).
    #[must_use]
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "first production caller is U9's path into the queue surface, not ported yet"
        )
    )]
    pub fn push(&mut self, n: usize) -> Chunk {
        if const { crate::config::LAUNDER } {
            // Deviation 1. `LAUNDER` is const-false ([arena-push-1]), so this arm compiles away in every
            // build; the assertion guards a profile that changes the pin, and `launder` is deferred to
            // U12 rather than stubbed.
            debug_assert!(
                false,
                "push: launder(n) is unported and LAUNDER is pinned false ([c18])"
            );
        }
        if const { HOT_ENABLED } {
            // [arena-push-2]. Deviation 2: the token covers the queue path; `allocate` below takes its own.
            let _access = self.gate.acquire();
            if n != 0 && n < FIB_UNIT {
                // [arena-push-3]. The small tier: hot slot, then this capacity's magazine, then the
                // active run for the class.
                if self.state.hot.available {
                    // [arena-push-4]. An available hot slot is one `hot_pop` just freed ([arena-push-4]), so the
                    // same block can be handed straight back if the new request nearly fills it. The
                    // arithmetic is upstream's, kept wrapping: a request over capacity is meant to wrap
                    // past the limit rather than saturate, which is what the [arena-push-5] comment says.
                    let reuse = match self.state.hot.run {
                        Some(hp) => {
                            // SAFETY: `hot.run` names the live run that granted this slot; the
                            // `evict`-clears-`hot` invariant is stated on [`Self::hot_pop`]'s
                            // deviation 1. Read-only: one `u32` field.
                            let cap = usize::try_from(unsafe { hp.as_ref() }.capacity)
                                .unwrap_or(usize::MAX);
                            cap.wrapping_sub(n) <= n / 2 + 31
                        }
                        None => {
                            // Cannot happen through the ported surface: every writer of
                            // `available = true` also holds a run. Asserted rather than dereferenced.
                            debug_assert!(false, "push: hot.available set with no hot run");
                            false
                        }
                    };
                    if reuse {
                        // [arena-push-6]. Claim it: from here the slot is outstanding again.
                        self.state.hot.available = false;
                        let slot = usize::try_from(self.state.hot.slot).unwrap_or(usize::MAX);
                        // Deviation 6's inverse.
                        let mut grant = Chunk::EMPTY;
                        if let Some(mut hp) = self.state.hot.run {
                            if slot < crate::config::RUN_SLOTS {
                                // SAFETY: as above. `set` takes `&self` and writes only the
                                // `live_objects` counter, so the shared window borrow is sound.
                                let r = unsafe { hp.as_mut() };
                                if let Some(wp) = r.window {
                                    let _ = r.set(slot, true, unsafe { wp.as_ref() });
                                } else {
                                    // Deviation 4.
                                    debug_assert!(
                                        false,
                                        "push: hot run at rank {} has no window",
                                        r.rank
                                    );
                                }
                                // [arena-push-7]. The block's full capacity, not the shortened request, which is
                                // what makes this a reuse rather than a fresh grant.
                                grant = Chunk {
                                    ptr: self.state.hot.ptr,
                                    len: usize::try_from(r.capacity).unwrap_or(usize::MAX), // Deviation 5.
                                };
                            } else {
                                debug_assert!(
                                    false,
                                    "push: hot.slot {slot} is outside the run's slots"
                                );
                            }
                        }
                        return grant;
                    }
                    // [arena-push-8]. The hot block is too big for this request, so its owner loses it to its
                    // own magazine and the request takes the cache path below.
                    self.state.spill_hot();
                }
                // [arena-push-9]. Same index bound as allocate's [arena-push-9] (see [arena-push-9]): `n` is in
                // `1..FIB_UNIT`, so `(n - 1) / 32` is `0..=127` against 128 entries ([arena-push-10]).
                let entry_meta = crate::runs::CLASSES_BY_SIZE[(n - 1) / 32];
                let cls = entry_meta.cls;
                let mag = usize::from(entry_meta.magazine);
                // [arena-push-11]. A cached slot of this capacity needs no run selection at all; the
                // `magazine` half of the table entry exists for exactly this line.
                if mag < self.state.recent.len() && !self.state.recent[mag].empty() {
                    let cached = self.state.recent[mag].take();
                    // SAFETY: a magazine only ever holds runs that were live when they were stored
                    // (`store_slot` at [arena-push-12]), and an entry whose window is purged does not
                    // survive the purge, which is `spill_hot`'s and `cache_slot`'s contract.
                    let mut rp = cached.run;
                    if let Some(wp) = unsafe { rp.as_ref() }.window {
                        // [arena-push-13]. Mark the slot live again before handing it out.
                        // SAFETY: same; `set` takes `&self`.
                        let _ =
                            unsafe { rp.as_mut() }.set(cached.slot, true, unsafe { wp.as_ref() });
                    } else {
                        // Deviation 4.
                        debug_assert!(
                            false,
                            "push: cached slot's run at rank {} has no window",
                            unsafe { rp.as_ref() }.rank
                        );
                    }
                    // [arena-push-14]. Adopted as the new hot slot, not available, exactly as `take_slot` records
                    // it at [arena-push-15].
                    self.state.hot = HotSlot {
                        ptr: cached.ptr,
                        run: Some(rp),
                        slot: cached.slot as u32, // Deviation 6.
                        available: false,
                    };
                    // [arena-push-16]. The run's capacity, which is the block size; `take_slot` would have
                    // consulted `lengths` for a shortened grant but this path returns the whole block.
                    return Chunk {
                        ptr: cached.ptr,
                        len: usize::try_from(unsafe { rp.as_ref() }.capacity).unwrap_or(usize::MAX), // Deviation 5.
                    };
                }
                // [arena-push-17]. Deviation 3. The `if let` is the faithful form of `if ( auto *r = active[cls] )`;
                // the `Option` is why the port has no null test to write.
                if let Some(mut ap) = self.state.active[usize::from(cls)] {
                    // SAFETY: `active[cls]` names a live run or is `None`; `unlink_run` clears the link
                    // when the run dies ([arena-push-18]).
                    return self.state.take_slot(unsafe { ap.as_mut() }, 0);
                }
            } else if (FIB_UNIT..=crate::config::FIB_DIRECT_LIMIT).contains(&n) {
                // [arena-push-19]. The whole tier, from the parked list for the rank. Deviation 8 covers the
                // combined bound; deviation 7 covers the index below.
                // Deviation 7. Upstream indexes `__fib_ranks` by `(n + unit - 1) / unit` here ([arena-push-20])
                // by `(n + diagnostic + unit - 1) / unit` in `allocate` ([arena-push-21]); the first is spelled
                // `n.div_ceil(FIB_UNIT)` below because clippy rewrites it. The difference between the two
                // sites is the diagnostic band, which is 0 unless `DOCTOR` ([arena-push-22])
                // `allocate`'s comment at [arena-push-23] records why no clamp is needed: the same
                // [arena-push-24] finding applies, and the table has `FIB_UNITS + 1` entries
                // ([arena-push-25]) against an index capped at `FIB_UNITS` by the tier bound.
                let ri = usize::from(crate::topology::RANKS[n.div_ceil(FIB_UNIT)]);
                if ri < RANK_COUNT {
                    if let Some(mut pp) = self.state.parked[ri] {
                        // [arena-push-26]. Same read `whole` makes at [arena-push-26]; `take_parked` pops the head
                        // it was given, so the value read here is what keeps the pop consistent.
                        // SAFETY: `park` only links live runs into `parked` ([arena-push-27]).
                        return self.state.take_parked(unsafe { pp.as_mut() }, ri);
                    }
                } else {
                    debug_assert!(
                        false,
                        "push: rank {ri} for {n} bytes is outside the {RANK_COUNT}-entry parked table"
                    );
                }
            }
            // [arena-push-28]. A queue miss with the scope still open. `_access` drops at the end of this
            // block, before the tail below, which is deviation 2's ordering.
        }
        // [arena-push-29]. Upstream's tail runs inside [arena-push-29]'s scope; here the scope has closed and `allocate`
        // opens its own (deviation 2).
        self.allocate(n)
    }

    /// Return a block to the arena, `pop` ([arena-push-30]).
    ///
    /// ```cpp
    /// bool
    /// pop(byte *p) noexcept
    /// {
    ///   __fib_gate::owner access{ __gate };
    ///   return !p || release(p, 0, false);
    /// }
    ///
    /// bool
    /// pop(chunk c) noexcept
    /// {
    ///   __fib_gate::owner access{ __gate };
    ///   return !c.ptr || release(c.ptr, c.len, false);
    /// }
    ///
    /// bool
    /// pop(byte *p, usize n) noexcept
    /// {
    ///   return pop({ p, n });
    /// }
    /// ```
    ///
    /// This is one of the two places the port's gate proof becomes a real value rather than a document. The
    /// module doc ([arena-push-31]) has `Arena` own the gate and its methods take `(&mut ArenaState, &Owner<'_>)`;
    /// [`ArenaState::release`] is deliberately gate-free, and its deviation note ([arena-push-32]) says
    /// the token appears when U8 adds the free entry points. It appears here: `_access` is acquired before any
    /// field is touched and held until `release` returns, which is the same scope the C++ opens at [arena-push-33]
    /// [arena-push-34]. The token is re-entrant ([arena-push-34]), so a caller already holding the gate nests rather
    /// than deadlocks. The plan's §9 chain table records `resize` reaching `pop` at [arena-push-35] and [arena-push-35] that
    /// way, and `Owner::new` is where the re-entry test happens.
    ///
    /// # Deviations
    ///
    /// 1. The three C++ overloads collapse into one Rust function, because they differ only in the pointer and
    ///    length pair they hand `release`: `pop(byte*)` passes `0` for the length ([arena-push-36]), `pop(chunk)` passes
    ///    `c.len` ([arena-push-37]), and `pop(byte*, usize)` builds the chunk and forwards ([arena-push-37]). A single
    ///    `claimed` parameter expresses all three, so callers that have a chunk pass `c.ptr, c.len` and callers
    ///    that have a bare pointer pass `p, 0`. This is the name-collapse the lane ledger already describes
    ///    ([arena-push-38]).
    /// 2. `!p ||` becomes the early return `if p.is_null() { return true; }`, keeping upstream's short-circuit:
    ///    a null pointer is reported as a successful no-op, `release` is not called, and the gate stays held
    ///    only for the duration of the null test.
    /// 3. `#[must_use]` is added where upstream has no `[[nodiscard]]`. Upstream can drop the result silently; a
    ///    Rust caller that ignores a `bool` free-acceptance answer would usually be wrong, and the lint is the
    ///    only place the port can express "the caller has to look at this". [`ArenaState::release`] already
    ///    carries it for the same reason.
    #[must_use]
    pub fn pop(&mut self, p: *mut u8, claimed: usize) -> bool {
        // [arena-pop-1], [arena-pop-1]. The owner scope is opened before the null test, so both upstream arms are inside it.
        let _access = self.gate.acquire();
        // Deviation 2. [arena-pop-2]/[arena-pop-2]: `!p || ...`, null is success without a release call.
        if p.is_null() {
            return true;
        }
        // [arena-pop-3]/[arena-pop-3]. `retire` is false, `range` is none, so `release` resolves the region itself ([arena-pop-3]).
        self.state.release(p, claimed, false, None)
    }

    /// Return a block to the arena and retire it, `ts_pop` ([arena-pop-4]).
    ///
    /// ```cpp
    /// bool
    /// ts_pop(byte *p) noexcept
    /// {
    ///   __fib_gate::owner access{ __gate };
    ///   return p && release(p, 0, true);
    /// }
    ///
    /// bool
    /// ts_pop(chunk c) noexcept
    /// {
    ///   __fib_gate::owner access{ __gate };
    ///   return c.ptr && release(c.ptr, c.len, true);
    /// }
    ///
    /// bool
    /// ts_pop(byte *p, usize n) noexcept
    /// {
    ///   return ts_pop({ p, n });
    /// }
    /// ```
    ///
    /// The `ts_` prefix is upstream's thread-safe spelling, and it marks the difference in the *third* argument
    /// rather than in any locking: `pop` passes `retire = false` ([arena-pop-5], [arena-pop-5]) and `ts_pop` passes
    /// `retire = true` ([arena-pop-6], [arena-pop-6]), which is the flag [`ArenaState::release`] threads through to the
    /// window accounting at [arena-pop-7]. Both take the same owner scope, because ownership of the gate is not what
    /// distinguishes them.
    ///
    /// # Deviations
    ///
    /// 1. Same overload collapse as [`Self::pop`]'s deviation 1.
    /// 2. `p &&` becomes the early return `if p.is_null() { return false; }`. Note the polarity flip against
    ///    `pop`: a null pointer is a *failure* for `ts_pop` ([arena-pop-8]) and a success for `pop` ([arena-pop-8]), and the
    ///    two must not be made to agree.
    /// 3. `#[must_use]` for the reason [`Self::pop`]'s deviation 3 gives.
    #[must_use]
    pub fn ts_pop(&mut self, p: *mut u8, claimed: usize) -> bool {
        // [arena-ts-pop-1], [arena-ts-pop-1].
        let _access = self.gate.acquire();
        // Deviation 2. [arena-ts-pop-2]/[arena-ts-pop-2]: `p && ...`, null is refused without a release call.
        if p.is_null() {
            return false;
        }
        self.state.release(p, claimed, true, None)
    }

    /// Grow or shrink an existing block in place where possible, `resize` ([arena-ts-pop-3]).
    ///
    /// ```cpp
    ///   byte *
    ///   resize(byte *p, usize n, usize keep = ~usize{}) noexcept
    ///   {
    ///     __fib_gate::owner access{ __gate };
    ///     if ( !p ) return push(n).ptr;
    ///     auto old = __size_of_alloc(reinterpret_cast<addr_t *>(p));
    ///     if ( !old ) return nullptr;
    ///     if ( !n ) {
    ///       pop(p);
    ///       return nullptr;
    ///     }
    ///     if ( n <= old && !(__default_redzone && __fib_lookup(p)->frozen) ) {
    ///       if constexpr ( __default_redzone ) {
    ///         auto *range = __fib_lookup(p);
    ///         if ( !range->direct )
    ///           if ( auto *r = run_at(range, p); r && r->cls ) {
    ///             if ( !verify_redzone(p, old) ) {
    ///               fail_state();
    ///               return nullptr;
    ///             }
    ///             r->lengths.put(unsigned(r->index(p)), n);
    ///             if ( r->temporal && last_temporal[r->cls].ptr == p ) last_temporal[r->cls].len = n;
    ///             write_redzone(p, n);
    ///           }
    ///       }
    ///       ABC_DOCTOR(doctor::record_realloc(p, n);) return p;
    ///     }
    ///     auto fresh = push(n);
    ///     if ( !fresh.ptr ) [[unlikely]]
    ///       return nullptr;
    ///     micron::memcpy(fresh.ptr, p, micron::min(keep, old, n));
    ///     pop(p);
    ///     return fresh.ptr;
    ///   }
    /// ```
    ///
    /// `resize` is the only site in the header that reaches `push` twice and `pop` twice, which is why the
    /// plan records it as the gate's triple-nesting case (§4(i), §9.5), and the reason U9's `size_of_alloc`
    /// had to land first: [arena-ts-pop-4] is the `old` this function is built on, and nothing else in the body can
    /// answer "how big is this".
    ///
    /// Returns the block to use for the new length: `p` itself when the request fits the existing extent,
    /// a fresh grant after `min(keep, old, n)` bytes were copied, or null when `p` is not this arena's
    /// ([arena-ts-pop-5]), when the fresh grant failed ([arena-ts-pop-5]), or when `n == 0` freed `p` ([arena-ts-pop-5]). On the two
    /// null returns from [arena-ts-pop-6]/[arena-ts-pop-6] the caller's block is untouched; only the `n == 0` arm frees.
    ///
    /// # Deviations
    ///
    /// 1. **No default argument.** Upstream writes `keep = ~usize{}` ([arena-ts-pop-7]). This port states defaults at
    ///    the callsite, the standing choice for `take_slot` ([arena-ts-pop-8], deviation 3)
    ///    `prepare_window` ([arena-ts-pop-9], deviation 4), so a caller wanting the default passes
    ///    `usize::MAX`. Nothing is lost by spelling it out here: `resize`'s one caller in the whole header is
    ///    [arena-ts-pop-10], and it passes `preserve_bytes` explicitly, so upstream's default is not exercised
    ///    by any code in this tree.
    /// 2. **`pop(p)` at [arena-ts-pop-11] and [arena-ts-pop-11] becomes `release(p, 0, false, None)`.** `pop(byte *)` is a
    ///    forwarder: [arena-ts-pop-12] passes length 0 with `retire` false, and its own body is the gate scope plus
    ///    `!p || release(...)`. Calling `ArenaState::release` directly is the same work minus a second token,
    ///    which is what makes the outer scope below possible; deviation 5 explains why that is forced rather
    ///    than merely shorter. The discarded `bool` matches upstream, which also drops it ([arena-ts-pop-13], [arena-ts-pop-13]).
    /// 3. **`is_valid_block(p)` is not re-tested; `old != 0` is the validity gate the body relies on.** The
    ///    shrink arm cannot read anything at `p` on this profile: [arena-ts-pop-14]'s second conjunct is
    ///    `__default_redzone && __fib_lookup(p)->frozen`, and const-false `__default_redzone` short-circuits
    ///    before the dereference, so no `frozen` load and no `run_at` ([arena-ts-pop-15]) is reached. The one place that
    ///    does read through `p` is the copy at [arena-ts-pop-16], and it is covered by [arena-ts-pop-16]: `size_of_alloc` reports
    ///    nonzero only when `lookup` resolved a region, that region's owner is this arena ([arena-ts-pop-17])
    ///    and `extent` found a *live* slot ([arena-ts-pop-18]), returning the grant's own length. That is
    ///    strictly stronger than `is_valid_block` ([arena-ts-pop-19]), which is literally `present(p)`, i.e.
    ///    `size_of_alloc(p) != 0` ([arena-ts-pop-20], [arena-ts-pop-20]). So the check is not skipped, it is implied by a value the
    ///    body already needs - and that implication is what keeps this a safe function rather than an
    ///    `unsafe fn`: no pointer a caller can pass reaches a read without first passing the extent test. A
    ///    second owner check written after `old != 0` could not fail, and an assertion that cannot fail is not
    ///    a check.
    /// 4. **The `if constexpr ( __default_redzone )` body is not transcribed.** `REDZONE` is `false` on this
    ///    profile and [arena-ts-pop-21] asserts it, so the arm cannot be taken. The guard is kept and its body
    ///    is an unreachable!, the shape used for `OOM_ENABLE` ([arena-ts-pop-22]) and LAUNDER
    ///    ([arena-ts-pop-23]); the choice between those two bodies is not arbitrary. Unlike `LAUNDER`, dropping
    ///    this one cannot change behaviour, because everything after it in the arm is `return p` ([arena-ts-pop-24]), so
    ///    a fall-through and an abort would both reach `p`.
    ///
    ///    `verify_redzone`, `write_redzone` and `fail_state` are `harden.hpp` ([arena-ts-pop-25], [arena-ts-pop-25]) and no `harden`
    ///    module exists in this crate - it is a separate lane, so this is a scope boundary and not an
    ///    oversight. Stating it this way also names the real blocker for a redzone-enabled build: the arm
    ///    writes a per-slot length at [arena-ts-pop-26], and the port models only the erased instantiation
    ///    [`crate::runs::Lengths`] is a unit struct whose `put` is a no-op ([arena-ts-pop-27]). The enabled form is
    ///    deliberately absent, and [arena-ts-pop-28] says why: upstream erases the member through the
    ///    empty-base optimisation, so a 256-entry array per run would be dead storage here. Enabling redzones
    ///    therefore needs that type first, and this arm after it; writing the arm against the no-op `put`
    ///    would compile and silently discard every shortened length.
    /// 5. **The owner scope does not cover the calls to `push`.** Upstream opens it at [arena-ts-pop-29] and holds it
    ///    across `push` ([arena-ts-pop-30], [arena-ts-pop-30]) and `pop` ([arena-ts-pop-30], [arena-ts-pop-30]). Rust can hold it across `release`
    ///    ([arena-ts-pop-31]), because that is an `ArenaState` method and `state`/`gate` are disjoint fields of the one
    ///    `&mut Arena` - exactly the case shape decision 1 exists for ([arena-ts-pop-32]) - but not across
    ///    `Arena::push` ([arena-ts-pop-33]), which takes `&mut self` and so re-borrows `gate`. This is `push`
    ///    deviation 2 ([arena-ts-pop-34]) met from the other side: there the scope narrowed so `allocate` could
    ///    take its own token, here it narrows so `push` can.
    ///
    ///    The consequence is one window, not a general hole: between `push` returning `fresh` and the
    ///    `release` of `p`, no token is held. Each end of that window is individually consistent, because
    ///    push's mutations are committed before its own token drops ([arena-ts-pop-35]) and release's begin
    ///    after the next one is taken, so a foreign `Exclusive` handed off in the window sees an arena whose
    ///    metadata is mid-nothing, and sees `p` still live, which is the pre-resize state. What is *not*
    ///    atomic is the pair (grant new, free old): a borrow can be granted between them, which upstream's
    ///    scope would refuse. Recording the difference rather than hiding it is the point; closing it needs
    ///    `ArenaState::push(&mut ArenaState, &Owner<'_>)`, i.e. moving U8's body to the state type, which is
    ///    a U8 API change and not this unit's to make.
    /// 6. **`micron::min(keep, old, n)` becomes `keep.min(old).min(n)`.** Two binary mins, same result for
    ///    every input including 0 and `usize::MAX`.
    /// 7. **`[[unlikely]]` on the failed-grant test ([arena-ts-pop-36]) is dropped.** It is a branch-weight hint
    ///    `cold`/`likely` markers are not carried into this port; the plan's §7 codegen note is the standing
    ///    reference for that choice.
    #[must_use]
    // Same lint, and the opposite verdict on the same evidence as `size_of_alloc`'s allow ([arena-ts-pop-37]).
    // There the body reads nothing at `p`; here it does, so the lint is not a false positive about *reading*
    // the pointer - it is a false positive about the *caller* having to prove anything. `copy_nonoverlapping`
    // runs only past `old != 0`, and deviation 3 shows that test is the port's own liveness proof: a pointer
    // that is not this arena's, is dead, or is outside every reservation returns 0 and reaches the early
    // return instead. Marking the function `unsafe` would put a contract on callers that the code already
    // checks, and the safe signature is what lets the malloc layer resize a pointer it did not allocate
    // without an `unsafe` block, which is [arena-ts-pop-38]'s shape.
    #[allow(clippy::not_unsafe_ptr_arg_deref)]
    pub fn resize(&mut self, p: *mut u8, n: usize, keep: usize) -> *mut u8 {
        // [arena-resize-1]. A null pointer is not an error, it is a plain allocation, and `push` owns its scope, so
        // nothing is held here that would make that call a nested acquisition.
        if p.is_null() {
            return self.push(n).ptr;
        }
        // Deviation 5. Destructuring is what makes the borrow work: `state` stays mutable while `gate` is
        // borrowed by the token, which is the disjoint-field case [arena-resize-2] describes. Holding the token
        // to a `_`-prefixed binding keeps it alive to the end of this block, per [arena-resize-3]'s scope.
        let Arena { state, gate } = self;
        let _access = gate.acquire();
        // [arena-resize-4]. The `reinterpret_cast<addr_t *>` is a no-op here: `size_of_alloc` takes `*const u8`
        // only ever does address arithmetic with it.
        let old = state.size_of_alloc(p);
        // [arena-resize-5]. Not ours, or ours but with no extent: refused, and `p` left alone.
        if old == 0 {
            return core::ptr::null_mut();
        }
        // [arena-resize-6]. Free, report null. Deviation 2's `release` call, with the `bool` dropped as [arena-resize-6]
        // drops it. `p` is known ours by the `old != 0` test above, so `release` cannot report a refusal here
        // for any reason this function could act on.
        if n == 0 {
            let _accepted = state.release(p, 0, false, None);
            return core::ptr::null_mut();
        }
        // [arena-resize-7]. Upstream's second conjunct is `!(__default_redzone && frozen)`. `REDZONE` is const-false
        // ([arena-resize-8], asserted at [arena-resize-8]), so the conjunction is `false` and the negation is `true` for
        // every `frozen` value, which is why no `frozen` load appears in this port: the shrink arm runs for a
        // frozen block exactly as it does for an unfrozen one, which is upstream's behaviour when redzones
        // are off. The same const-folding drops [arena-resize-9]'s `!range->direct` test along with the whole arm.
        if n <= old {
            // Deviation 4. [arena-resize-10], inert on this profile.
            if const { crate::config::REDZONE } {
                unreachable!(
                    "resize: redzone rewrite is dead on this profile; [c19] asserts !REDZONE"
                );
            }
            // [arena-resize-11], minus the ABC_DOCTOR call ([arena-resize-11] asserts `!DOCTOR`). The in-place arm is
            // the whole point of the function: the pointer and the contents are unchanged, and the caller
            // now has `n` usable bytes of an `old`-byte block.
            return p;
        }
        // Deviation 5's release point: the token drops here because the calls below re-borrow `self`, which
        // is the one part of this body the plan's §4(iv) note could not be honoured literally.
        drop(_access);
        // [arena-resize-12].
        let fresh = self.push(n);
        // [arena-resize-13]. Out of memory: `p` is untouched and still owned by the caller.
        if fresh.ptr.is_null() {
            return core::ptr::null_mut();
        }
        // Deviation 6.
        let bytes = keep.min(old).min(n);
        // The precondition of the copy below is `bytes <= n` (which holds by the `min` with `n`) and that the
        // grant `push` returned is at least `n` bytes long. Asserting it here rather than arguing it in a
        // comment is deliberate: it is the one assumption in this function that a later change to `push`
        // could break silently, and `push` reports a *capacity* rather than the request ([arena-resize-14]
        // [arena-resize-15]), so a grant shorter than `n` would turn the copy below into an out-of-bounds
        // write. Debug-only, matching how the other bounds contracts in this module are stated.
        debug_assert!(
            fresh.len >= n,
            "resize: push returned len {} for a request of {} bytes; the copy would write past the grant",
            fresh.len,
            n
        );
        // SAFETY: three facts, each established above. `bytes <= old` and `p` is the base of a live
        // allocation of `old` bytes, because `old != 0` came from `size_of_alloc`, which resolves `p` through
        // `extent` ([arena-resize-16]) and so reports the grant's own length. `bytes <= fresh.len` by the
        // assertion immediately above together with `bytes <= n`. Neither region is empty in a way that
        // matters: `bytes == 0` is allowed by `copy_nonoverlapping` and yields a no-op, which is the
        // `keep == 0` case. Reads and writes are on two distinct live grants, and `push` cannot have handed
        // back `p` itself, because `p` was never returned to any cache - it is still outstanding until the
        // `release` below - so the regions cannot overlap and `copy_nonoverlapping`'s non-aliasing
        // requirement holds.
        unsafe { core::ptr::copy_nonoverlapping(p, fresh.ptr, bytes) };
        // [arena-resize-17]. Deviation 2: the outer scope is gone, so the forwarder is used and takes its own
        // token. The old block's result is dropped as upstream drops it.
        let _accepted = self.pop(p, 0);
        fresh.ptr
    }
}

impl Default for Arena {
    fn default() -> Self {
        Self::new()
    }
}

impl core::fmt::Debug for Arena {
    /// Manual, so `gate` prints through `Gate`'s own impl ([arena-default-22], which reports lock state rather than
    /// raw field addresses) instead of being dumped structurally alongside a 143-entry and a 25-entry array.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Arena").field("state", &self.state).field("gate", &self.gate).finish()
    }
}

// -------------------------------------------------------------------------------------------- layout guards
//
// `const` assertions rather than `#[test]`s, so a profile that breaks them does not build at all - the rule
// [arena-fmt-1] already applies to upstream's `static_asserts`. Everything asserted here is derivable from
// this crate's own source or from the vendored header. Two categories are deliberately absent: sizes that
// could not be measured from this tree (see [`Chunk`]), and identities between our own definitions, which
// cannot fail and so prove nothing about upstream (`RANK_COUNT == MAX_RANK as usize + 1` is exactly that, since
// [arena-fmt-2] *defines* `RANK_COUNT` as that expression; the upstream fact is
// `__fib_rank_count = __fib_topology.max_rank + 1` at [arena-fmt-3], and what is checkable here is the
// resulting count).

const _: () = {
    // [arena-fmt-4] run_hint: `{uintptr_t tag; __fib_run *run;}` = two 8-byte scalars, alignment 8.
    // Offsets, not just the total: a field that silently changed width would keep size 16 (e.g. two u32s)
    // while breaking every `reinterpret_cast` in `remember_hint`.
    assert!(size_of::<RunHint>() == 16);
    assert!(align_of::<RunHint>() == 8);
    assert!(offset_of!(RunHint, tag) == 0);
    assert!(offset_of!(RunHint, run) == 8);

    // [arena-fmt-5] the whole table is 4096 bytes at alignment 64. Written as a literal on purpose: an earlier
    // version of this line read `size_of::<HintTable>() == HINT_COUNT * size_of::<RunHint>()`, which is
    // true by construction because `HintTable`'s single field *is* `[RunHint; HINT_COUNT]` (see the
    // `hints` member above). That assertion could
    // not fail, so it was not a check. `HINT_COUNT == 256` is pinned separately from the upstream default
    // `FIBMALLOC_RUN_HINT_COUNT 256u` ([arena-fmt-6]).
    assert!(size_of::<HintTable>() == 4096, "256 entries of 16 bytes");
    assert!(align_of::<HintTable>() == 64);
    assert!(HINT_COUNT == 256, "[c20]");
    // If the `alignas` ever moves onto the element, size_of::<RunHint> becomes 64 and this fails at 16384 -
    // the specific mistake the wrapper exists to prevent. Both halves are pinned, as the field doc claims.
    assert!(size_of::<[RunHint; HINT_COUNT]>() == 4096, "stride stays 16, not 64");

    // [arena-fmt-7] last_slot: ptr 8 + run 8 + unsigned 4 + bool 1 = 21, padded to alignment 8 = 24. An earlier
    // version of this file asserted 32 from bad arithmetic (8+8+4+4 = 24, not 32) and was caught by measuring
    // the struct rather than reasoning about it. Offsets are the real check here: `size_of::<u32>() == 4` was
    // the previous form and it asserts a property of the language, not of this struct, so it could not fail.
    assert!(size_of::<HotSlot>() == 24);
    assert!(align_of::<HotSlot>() == 8);
    assert!(offset_of!(HotSlot, ptr) == 0);
    assert!(offset_of!(HotSlot, run) == 8);
    assert!(
        offset_of!(HotSlot, slot) == 16,
        "`unsigned`, so it must follow the two 8-byte members"
    );
    assert!(offset_of!(HotSlot, available) == 20, "`bool` after the u32, not the other way round");

    // [arena-fmt-8]: the two index spaces are different sizes, so both are asserted and a single-array
    // "simplification" cannot pass. 129 is `__fib_classes` ([arena-fmt-9]); 13 is this profile's
    // `__fib_rank_count`, which is what actually came out of [arena-fmt-10]. The byte widths are literals
    // so they also pin the pointer size (8), which an `8 * FIB_CLASSES` right-hand side would not.
    assert!(FIB_CLASSES == 129);
    assert!(RANK_COUNT == 13, "this profile only; see [c21]");
    assert!(size_of::<[Option<NonNull<Run>>; FIB_CLASSES]>() == 1032, "129 * 8");
    assert!(size_of::<[Option<NonNull<Window>>; RANK_COUNT]>() == 104, "13 * 8");

    // [arena-fmt-11] direct_cache: 64 bins of one pointer each. The literal 512 is the point - it catches the
    // declaration and the initialiser disagreeing *and* a 32-bit target where `usize::BITS` would drop the
    // width to 256 while the C++ `sizeof(usize) * 8` dropped to 32 bins in lockstep.
    assert!(size_of::<[Option<NonNull<Direct>>; DIRECT_CACHE_BINS]>() == 512, "64 * 8");
    assert!(DIRECT_CACHE_BINS == 64, "8 bytes per pointer on riscv64, 8 bins per byte");

    // [arena-fmt-12]: 143 entries, and `temporal_key`'s top arm is index 142 = FIB_CLASSES + RANK_COUNT.
    assert!(LAST_TEMPORAL_LEN == 143);
    assert!(FIB_CLASSES == 129 && RANK_COUNT == 13, "143 = 129 + 13 + 1");
    // `__chunk<byte>` is `alignas(16)` over `T *` + `usize`, measured on x86_64 and aarch64 ([arena-fmt-13])
    // so size and alignment are pinned by micron rather than by our repr happening to land on 16.
    assert!(size_of::<Chunk>() == 16);
    assert!(align_of::<Chunk>() == 16);
    // `sizeof(__chunk<byte>[143]) == 2288`, the exact figure from the C++ probe. Stated as a measured number
    // rather than `16 * 143` so a stride change shows up as a literal mismatch. Note what this does *not* do:
    // mutation-tested by dropping `align(16)` from `Chunk`, the array stays 2288 bytes (two 8-byte fields pack
    // the same at alignment 8 as at 16), so this size assertion alone would NOT catch that mistake. The line
    // above, `align_of::<Chunk>() == 16`, is the only thing in this file that does. Recording which assertion
    // carries which risk is the point: an earlier draft claimed the size pinned the alignment and was wrong.
    assert!(size_of::<[Chunk; LAST_TEMPORAL_LEN]>() == 2288, "probes-sam/chunk-layout-sam.cpp");
    assert!(offset_of!(Chunk, ptr) == 0);
    assert!(offset_of!(Chunk, len) == 8);

    // [arena-fmt-14] tier_bytes: five slots, because `__fib_tier` ([arena-fmt-14]) has five arms. The arms alternate
    // `<` and `<=` and name *sizes* rather than classes, so the class ordering is asserted as the input that
    // makes them increasing, and the tier *labels* are deliberately not asserted - see the field note.
    assert!(CLASS_SMALL < CLASS_MEDIUM);
    assert!(CLASS_MEDIUM < CLASS_LARGE);
    assert!(CLASS_LARGE < CLASS_HUGE);
    // 5 * 8, as a literal: `5 * size_of::<usize>()` would restate the array-size law and could not fail.
    assert!(size_of::<[AtomicUsize; 5]>() == 40, "[c22] tier_bytes[5] on a 64-bit target");

    // [arena-fmt-15] and friends, re-derived at this profile rather than trusted from config.rs. The *literal* 9 is the
    // check; the earlier form here compared WINDOW_LIMIT against its own defining expression ([arena-fmt-16]
    // `INITIAL_WINDOWS + 8 + if HOT_ENABLED {...}`), which is true by construction on every profile and so
    // could never fail. `TRIM_THRESHOLD` is a separate definition of that same expression, so this line is
    // retained as a divergence detector between the two definitions, not as a value check. Cited by name rather
    // than by line: inserting code above it moves the line number, and a number that describes a line this lane
    // is actively editing is exactly what the drift gate exists to catch.
    assert!(WINDOW_LIMIT == 9, "1 + 8 + 0 at BYTES_PER_WORKER=0 and RETAIN_BUDGET=0");
    assert!(TRIM_THRESHOLD == 9);
    assert!(TRIM_THRESHOLD == WINDOW_LIMIT, "two independent definitions of one expression");
    assert!(RETAIN_BUDGET == 0);
    assert!(HOT_ENABLED);
    assert!(!SUBTREE_RECLAIM, "the subtree arm of several arena bodies is dead at this profile");
    // No `!RUN_BATCH` assertion here, deliberately. [arena-fmt-17] declares
    // `__fib_magazine<__fib_run_batch> recent[...]`, i.e. the batch form is a *supported* profile selected by a
    // template argument, not an illegal one, and [arena-fmt-18] builds the whole workspace
    // `--all-features`. A `const { assert!(!RUN_BATCH) }` here therefore made the feature gate fail to compile
    // rather than fail a test, which is a worse report: it blocked `cargo check --all-features` outright. What
    // is profile-independent is the array *width* (CLASS_MAGAZINES, not FIB_CLASSES), and that is asserted below
    // on its own terms; the element type is whatever `runs::Magazine` resolves to, which is the point of the alias.
    assert!(!PERSISTENT_MODE, "[c23]; gates PER_CLASS_FREE_CACHE and the freeze behaviour");
    // [arena-fmt-19] takes the *false* arm here, so the arena starts at the bottom of the growth ladder. Asserted as a
    // pair (the flag, then the derived value) so a change to either is caught at build time.
    assert!(!PROVISIONED, "[c24]: BYTES_PER_WORKER = 0 and CLASS_DEMAND all-zero");
    assert!(
        NEXT_LAYOUT_INITIAL == 0,
        "not 3 - this build climbs the ladder instead of starting at the top"
    );

    // [arena-fmt-20]: hint_index's divisor and mask. 2 MiB / 4 KiB = 512 pages per window, so the mix spans
    // exactly one window per quotient; a wrong `SHEET_ALIGN` would collapse every window into slot 0. The mask
    // needs a power of two, which [arena-fmt-21] already asserts; restated because `hint_index` is here.
    assert!(SHEET_ALIGN / FIB_UNIT == 512);
    assert!(HINT_COUNT.is_power_of_two());

    // [arena-fmt-22]: the inbox is 64 slots at 64 bytes each, plus two singly-padded counters = 4224 measured. The
    // literal is the check: `MpscFreeQueue::<64>::CAPACITY == 64` could not fail, because `CAPACITY` is
    // defined as the const generic `N` ([arena-fmt-23]) and the generic argument here is the literal 64. What
    // is worth pinning is that the 64-byte slot padding survived, i.e. the size, not the alias.
    assert!(size_of::<MpscFreeQueue<64>>() == 4224, "64 slots * 64 + two padded counters");
    assert!(size_of::<MpscFreeQueue<64>>() > size_of::<[usize; 64]>(), "counters are padded apart");

    // `Arena` is a fixed object of a sane size. Deliberately a range rather than an equality: the embedded
    // non-`repr(C)` types (`Region`, `Run`, `Window`, `Magazine`) may change width with a `runs.rs` edit, so an
    // equality here would gate on a layout this module does not own. The bounds are not vacuous: measured, the
    // state is 42_944 bytes and the arena 43_008, so the upper bound catches the 25-vs-129 magazine mistake
    // (which would add ~120 KB) while staying above the true figure.
    assert!(size_of::<Arena>() > 4096, "must contain the hint table");
    assert!(
        size_of::<Arena>() < 1 << 20,
        "an arena above 1 MiB means a magazine or table was mis-sized"
    );
};

#[cfg(test)]
#[path = "arena_test.rs"]
mod arena_test;

/// Hand every mapping back: `~__arena()`'s body, on a method instead of only in the destructor.
///
/// The split from `Drop` exists for testability, not style. A destructor cannot be observed - after `drop(a)`
/// there is no `a` left to query - so a scenario test could only assert about the *process*, which makes the
/// claim "the arena gave its memory back" unfalsifiable at exactly the altitude the promise lives at. On a
/// method the same test asserts the ledger reached zero and every list is empty, then runs a second pass to
/// show a later `Drop` on the same arena is inert. `Drop` below is the one-line caller.
///
/// Upstream declares the destructor defaulted as a *class* (`__arena() = default;` next to the deleted copy
/// and move ctors) and relies on members destructing in declaration order, with the list walks done by
/// hand in `~__arena()`: drain remote, then discard the live windows, release the spare, drop the dedicated
/// ranges, unback-and-unmap the standby, then unmap the idle descriptor lists. The same order is reproduced
/// here, and the order is a dependency rather than a stylistic choice, because `discard_window` does not
/// free the descriptor it retires: it pushes the window onto `idle_window` (`recycle` aside, which needs a
/// null `spare`). So the live-list walks have to run first to populate the idle lists, and only then can the
/// idle lists free the descriptors. Reversing the two loops leaks every window descriptor.
///
/// Two differences from upstream, both deliberate, both checked rather than assumed:
///
/// - **Remote drain first.** The first statement of `~__arena()` is `while ( __remote_drain() ) {}`;
///   teardown calls `reclaim_remote()`, which drains the inbox and overflow ring and releases every
///   queued block before any window is discarded. The debug assertions after the drain pin that both
///   queues are consumed and `pending` is zero, so a dropped arena cannot silently leak a foreign block
///   into a freed range.
/// - **Descriptors are unmapped, not freed through the allocator.** `region::map` is anonymous `mmap`, and
///   the metadata mappings deliberately sit outside the VA reservation, so `region::unmap` (which guards
///   null and zero) is the matching release. Passing `size_of::<Window>()` matches upstream's
///   `__fib_unmap(w, sizeof(*w))`.
///
/// # Soundness
///
/// `Drop::drop` receives `&mut Arena`, so both fields are reachable mutably and `self.state` needs no
/// interior mutability; the gate is taken for `release_spare` exactly as upstream's
/// `__fib_gate::owner access{ __gate }` does, and `Gate::acquire` takes `&self`, so it is callable here.
/// A destructor must not panic in normal use, and none of the calls below panic on well-formed state:
/// `discard_window`, `drop_direct` and `release_spare` are all plain list surgery plus syscalls, and the
/// `debug_assert!`s inside them check invariants this path establishes itself. The assert above is a
/// debug-only guard on a state no ported code can produce.
///
/// Dropping does not make previously handed-out pointers dangle by accident: the contract stays what the
/// facade documents, that every pointer must be freed before the arena is dropped. What changes is that a
/// caller who *does* keep that contract now gets the memory back instead of a permanent leak, which is the
/// promise row 9 and UC-09 record.
impl Arena {
    /// Release every window, dedicated range, spare, standby, and idle descriptor this arena owns.
    pub fn teardown(&mut self) {
        // `~__arena()` opens with `while ( __remote_drain() ) {}`. Draining here returns every
        // queued foreign block to the arena before its windows are discarded, so teardown never
        // leaks a block that was handed over from another thread.
        let _ = self.reclaim_remote();
        // Both queues must be fully consumed after the drain. This keeps the counters as the
        // observable signal even when a test pushed directly into a queue without `pending`.
        debug_assert_eq!(
            self.state.pending.load(Ordering::Relaxed),
            0,
            "Arena::drop: a foreign free is still pending after __remote_drain"
        );
        debug_assert_eq!(
            self.state.inbox.reserved(),
            // SAFETY: `consumed` reads the plain `head` field, which only the single consumer may touch.
            // Teardown runs on the owner thread - `Arena` is `!Send` and `Drop::drop` hands us `&mut self`,
            // which is the same obligation every other consumer-role call in this file states - so this is
            // that consumer, and the read is the documented cross-check from `mpsc::reserved`.
            unsafe { self.state.inbox.consumed() },
            "Arena::drop: the inbox still holds an undrained foreign free after __remote_drain"
        );
        debug_assert_eq!(
            self.state.overflow.reserved(),
            // SAFETY: as for the inbox read above: owner thread, sole consumer.
            unsafe { self.state.overflow.consumed() },
            "Arena::drop: the overflow ring still holds an undrained foreign free after __remote_drain"
        );

        // [arena-default-14] `while ( windows ) discard_window(*windows);`. `discard_window` writes the head
        // itself (its `None => self.windows = w.next` arm), so re-reading `self.state.windows` each round is
        // both faithful and terminating; the loop is written as `while let` rather than `while` + unwrap to
        // avoid a `Debug` bound on `Window`.
        while let Some(mut w) = self.state.windows {
            // SAFETY: `w` is the head of this arena's own `windows` list, so it is a live window this arena
            // linked, and this is the owner thread (we hold `&mut Arena`). `recycle` is false because a
            // dropping arena must not retain backing: `spare` is released by `release_spare` below.
            unsafe { self.state.discard_window(w.as_mut(), false) };
        }

        // [arena-default-15] `__release_spare()`, which is the gate-owning call and is already ported.
        self.release_spare();

        // `while ( large ) drop_direct(*large);`. Same head-self-updating argument as above.
        while let Some(d) = self.state.large {
            // SAFETY: `d` is a live `Direct` on this arena's own `large` list, per `drop_direct`'s
            // precondition, and we are the owner.
            self.state.drop_direct(d);
        }

        // `if ( standby ) { __fib_unback(*standby); __fib_unmap(standby, sizeof(*standby)); }`. Standby is
        // the half-prepared window: it never reached `windows`, so `discard_window` above could not have
        // touched it, which is why upstream has to handle it separately here.
        if let Some(s) = self.state.standby.take() {
            // SAFETY: a standby is not published and not reachable from `windows`, the rank lists, or the
            // sheet directory - `prepare_window` only links a window after a successful `publish`, and the
            // failure arm routes the descriptor to `idle_window` and clears `standby` instead. `unback`'s
            // precondition (unpublished, unreferenced) therefore holds.
            unsafe { crate::region::unback(&s.as_ref().region) };
            // The descriptor came from `region::map(size_of::<Window>(), ..)`, which is outside the
            // reservation and exclusively ours; `unback` released the *backing*, not this mapping. `unmap`
            // is a safe fn and guards null and zero itself.
            crate::region::unmap(s.as_ptr().cast(), size_of::<Window>());
        }

        // `while ( idle_window ) { .. unmap .. }` and the `idle_direct` twin. These descriptors are *not*
        // published regions - they are metadata mappings only - so there is no `unback` step, matching
        // upstream, which calls plain `__fib_unmap` for both loops.
        while let Some(w) = self.state.idle_window.take() {
            // SAFETY: `w` is a descriptor this arena mapped and parked on its own idle list, reachable only
            // through that list, and the head is taken before its successor is read, so no freed pointer is
            // dereferenced afterwards.
            let (next, ptr) = unsafe { (w.as_ref().next, w.as_ptr().cast()) };
            self.state.idle_window = next;
            // `size_of::<Window>()` matches the `region::map` that produced it, as upstream's
            // `__fib_unmap(w, sizeof(*w))` does.
            crate::region::unmap(ptr, size_of::<Window>());
        }
        while let Some(d) = self.state.idle_direct.take() {
            // SAFETY: as for `idle_window`, for a `Direct` descriptor and its own mapping size.
            let (next, ptr) = unsafe { (d.as_ref().next, d.as_ptr().cast()) };
            self.state.idle_direct = next;
            crate::region::unmap(ptr, size_of::<Direct>());
        }
    }

    /// Take a grant through the queue and return the *whole committed span* zeroed.
    ///
    /// This is the core altitude of upstream's zeroed allocator, which zeroes the grant it received rather
    /// than the size it asked for. The distinction is the reason the work happens here and not at a caller:
    /// a caller above the arena knows the request and nothing else, so it can only zero the request, while
    /// `push` commits a span of at least that many bytes and usually more. Zeroing the request therefore
    /// leaves the rounded-up tail of every grant holding an earlier tenant's bytes, so the promise "you
    /// received zeroed memory" holds only for a prefix rather than for the block the allocator handed over.
    /// Row 5 was scored half on exactly that split, and no amount of zeroing above this line closes it.
    ///
    /// Two deviations from upstream, both deliberate, both argued at their sites below: the sentinel arm is
    /// not ported, and the zeroing here is unconditional rather than the profile hook `allocate` carries.
    #[must_use]
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "the first production caller is the facade's zeroed paths, landed next"
        )
    )]
    pub fn push_zeroed(&mut self, n: usize) -> Chunk {
        // Upstream's zeroed allocator takes its grant from the current thread's arena through
        // `__worker_alloc`, which is that arena's `push` ([arena-push-zeroed-1]), and then zeroes the chunk
        // length rather than the requested size: `micron::bzero(mem.ptr, mem.len)` ([arena-push-zeroed-2]).
        let c = self.push(n);
        // A grant with no pointer answers as the empty chunk, and so does a zero request, because `push(0)`
        // falls through to `allocate(0)`, which answers the empty chunk for `!n` ([arena-push-zeroed-3]). Upstream
        // answers both cases with a null pointer instead ([arena-push-zeroed-4] and [arena-push-zeroed-4]); the caller
        // above converts this one.
        //
        // The sentinel arm is deliberately not ported. Upstream tests the grant against `__is_sentinel`
        // before it zeroes ([arena-push-zeroed-5]): the all-ones pointer is what a failed micron book
        // allocation yields, no path in this port produces it, and `push` reports exhaustion as a null
        // pointer, which is the test made here. Same reasoning the batch family records for `balloc_in`.
        if c.ptr.is_null() {
            return Chunk::EMPTY;
        }
        // SAFETY: a non-null `c.ptr` is the start of a live grant this arena just committed, and `c.len` is
        // that grant's length, which `push` guarantees to be at least the request. Writing `c.len` bytes at
        // `c.ptr` therefore stays inside the grant, and it cannot reach another grant because the extent is
        // the arena's own committed span rather than a caller's estimate of it. Upstream's own grant-zeroing
        // hook works from the same pair, `zero_on_alloc(c.ptr, c.len)`.
        //
        // Deviation: that hook ([arena-push-zeroed-6]) is defined at [arena-push-zeroed-6] and compiled away while
        // `__default_zero_on_alloc` is false, so it is inert on this profile. Here the zeroing is the point
        // of the call rather than a build-time default, so a caller asking for a zeroed grant gets one on
        // every profile. Expressed as a `&mut [u8]` fill, not a raw write, so the type carries the non-null
        // obligation: rustc says a null base is an invalid argument to `write_bytes` even at length zero, yet
        // the interpreter declines that case when the address is computed at runtime, which left the guard
        // above untested. Measured 2026-12-24: with the raw form a removed guard passes miri, with this form
        // it aborts. The written extent is unchanged, so this is checker visibility, not a behavior fix.
        unsafe { core::slice::from_raw_parts_mut(c.ptr, c.len) }.fill(0);
        c
    }
}

/// Teardown on scope exit, so the promise holds for a caller who does not opt in to `teardown`.
///
/// Deliberately empty apart from the call: the ordering reasoning, the two deviations from upstream, and the
/// soundness argument all live on [`Arena::teardown`], and duplicating them here is how one of the two drifts.
impl Drop for Arena {
    fn drop(&mut self) {
        self.teardown();
    }
}
