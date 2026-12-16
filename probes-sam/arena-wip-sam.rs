//! The per-thread arena: port of `abc::__arena`, `fibmalloc-upstream-sam/src/arena.hpp:23-1565`.
//!
//! One arena per worker thread. It owns the window list, the per-rank and per-class run lists, the direct
//! (large) allocation lists, the cross-thread inbox, and the page-to-run hint table. It is the only structure
//! in the crate that can hand out window-backed memory, and the only one that decides when backing is
//! reclaimed.
//!
//! # Scope of this file today: sub-unit U1
//!
//! U1 is the *shape* pass and nothing more. It ports `arena.hpp:23-95` - the class head, the nested types,
//! the member declarations, the two hint functions and the `metadata<T>` helper - plus the derived constants.
//! It ports **no** operation from `:98` onward: `unlink_run`/`list_run`/`can_reclaim` and the rest of the run
//! lists are U3, `prepare_window` and friends are U2, `allocate` and `~__arena` are U7.
//!
//! Deliberately, nothing here maps or allocates. U1's value is that the layout and the two shape decisions
//! below get settled and type-checked before any logic exists; if U1 could allocate, an early failure would be
//! ambiguous between "the layout is wrong" and "the mapping is wrong", and U1 is the one sub-unit where those
//! can be separated.
//!
//! ## Every line reference below was re-read from the header at authoring time
//!
//! Not from the plan's tables and not from memory. An earlier draft of this file cited `__arena_meta`,
//! `arena.hpp:846`, and a `run_list_type` array; none of those exist in the vendored header, which declares
//! `class __arena` at `:23` with members at `:26`-`:87` and holds the gate as a plain member at `:859`. Wrong
//! coordinates are worse than missing ones because they read like verification, so the rule for every later
//! sub-unit in this lane is: open the header, land on the line, then write the citation.
//!
//! ## Shape decision 1: `Arena` holds a `Gate`, it does not inherit one
//!
//! `arena.hpp:859` declares `__fib_gate __gate;` inside `public:` (`:858`), and the accessors construct a
//! scoped owner from it directly: `__fib_gate::owner access{ __gate };` (`:893`, `:904`, `:915`, `:938`,
//! `:957`, `:1070`, `:1093`, `:1100`, `:1113`, `:1120`, ...). There is no base class - `class __arena` at
//! `:23` has no inheritance clause - so the Rust port keeps the same containment:
//!
//! ```ignore
//! pub struct Arena {
//!     /// arena.hpp:26-87
//!     state: ArenaState,
//!     /// arena.hpp:859
//!     gate: Gate,
//! }
//! ```
//!
//! with methods taking `(&mut self.state, &Owner<'_>)`, where `Owner<'g>` (`gate.rs:312`) is the RAII owner
//! token the C++ `__fib_gate::owner` becomes. The token's lifetime parameter is the borrow of `arena.gate`,
//! which is disjoint from `&mut arena.state`, so the C++ pattern of holding a scope while recursing into
//! fields ports without a borrow conflict. The field order (state, then gate) is what makes a token able to
//! cover the state; it is *not* C++ field order, which is documented per field below.
//!
//! ## Shape decision 2: two counters are atomics, and that is a documented deviation
//!
//! `free_pages` (`:38`) and `mapped_bytes` (`:38`) are plain `usize` in the C++ and are read by foreign
//! threads via `total_usage` (`:1163-1166`), `total_usage_of_class` (`:1170-1176`) and `__available_buffer`
//! (`:1179-1182`). Upstream pairs each write with `account()`, which is a release store (`:107-110`). In Rust
//! those three are `AtomicUsize`: a plain read concurrent with a plain write is a data race here regardless of
//! how the value is used afterwards. `tier_bytes` (`:38`) is a foreign read too (`:1174`), so all five entries
//! are `AtomicUsize`; `window_count` is owner-only and stays plain.
//!
//! This is the H4 class of bug caught before it happened. See §3 of `docs-sam/fibmalloc-arena-plan-sam.md` for
//! the fourteen `account()` call sites and the load-order decision (`Relaxed` read, `Release` store, not
//! `fetch_add`), which U2 implements.

use core::mem::size_of;
use core::num::NonZeroUsize;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::config::{
    BYTES_PER_WORKER, CLASS_DEMAND, CLASS_LARGE, CLASS_MEDIUM, CLASS_SMALL, FIB_CLASSES, FIB_DIRECT_LIMIT,
    FIB_DIAGNOSTIC, FIB_UNIT, FIB_UNITS, HINT_COUNT, HOT_ENABLED, INITIAL_WINDOWS, PAGE_SIZE, PROVISIONED,
    RETAIN_BUDGET, RUN_BATCH, SHEET_ALIGN, SHEET_ALIGN_LOG2, SUBTREE_RECLAIM, WINDOW_LIMIT,
};
use crate::gate::Gate;
use crate::mpsc::MpscFreeQueue;
use crate::region::Region;
use crate::runs::{Deferred, Direct, Magazine, Run, Window, tier};
use crate::topology::{MAX_RANK, RANK_COUNT};

// ------------------------------------------------------------------------------------- arena.hpp:21, 31, 45

/// `__remote_tombstone_size` (`:21`): `~usize{}`, the sentinel a cross-thread free uses for "size unknown".
pub const REMOTE_TOMBSTONE_SIZE: usize = usize::MAX;

/// `parked_limit` (`:31`): per-rank cap on how many runs may sit in the parked list.
const PARKED_LIMIT: usize = 256;

/// `idle_poll_interval` (`:45`): how often the owner polls remote state while draining an inbox.
const IDLE_POLL_INTERVAL: usize = 8;

// ------------------------------------------------------------------------------------ arena.hpp:30, 39-40

/// `next_layout`'s initial value (`:30`): `__fib_provisioned ? 3u : 0u`.
///
/// The two arms index `__fib_layouts` (`fib_tree.hpp:116`, four entries sized 65536, 262144, 1048576,
/// `__fib_window_bytes`). Provisioned arenas start at index 3, the largest, because the first window is
/// expected to be a whole sheet; non-provisioned arenas start at 0 and walk the ladder up from the smallest
/// layout. `prepare_window` advances it (`:200`: `if ( next_layout < 3 ) ++next_layout;`) and searches up for
/// the first layout whose `max_rank` satisfies the request (`:147`).
///
/// `usize` because it indexes an array here, where the C++ uses `unsigned`.
const NEXT_LAYOUT_INITIAL: usize = if PROVISIONED { 3 } else { 0 };

/// `retain_budget` (`:40`) is `__fib_retain_bytes`, and `initial_windows` (`:39`) and `window_limit` (`:83`)
/// live in `config.rs` as `RETAIN_BUDGET`, `INITIAL_WINDOWS`, and `WINDOW_LIMIT`. They are re-exported rather
/// than recomputed here so there is one definition of each.
pub use crate::config::{RETAIN_BUDGET as ARENA_RETAIN_BUDGET, WINDOW_LIMIT as ARENA_WINDOW_LIMIT};

/// `window_limit` (`:83`) expanded at this profile, spelled out so the terms are checkable:
/// `INITIAL_WINDOWS + 8 + (HOT_ENABLED ? RETAIN_BUDGET / (FIB_UNITS * FIB_UNIT) : 0)`.
///
/// With `BYTES_PER_WORKER = 0` (`config.rs:199`) `INITIAL_WINDOWS` is 1, and with `RETAIN_BUDGET = 0`
/// (`config.rs:208`, the non-amd64 arm) the retention term is 0, so the limit is `1 + 8 = 9`. The eight are
/// headroom for the spare, the next window, and the growth ladder, and they are *not* conditioned on
/// `hot_enabled`. A profile that turned retention on would get 21, since
/// `RETAIN_BUDGET / (FIB_UNITS * FIB_UNIT)` is `25165824 / 2093056 = 12`.
const _: () = assert!(WINDOW_LIMIT == INITIAL_WINDOWS + 8 + if HOT_ENABLED { RETAIN_BUDGET / (FIB_UNITS * FIB_UNIT) } else { 0 });

/// `prepare_window` (`:149`) trims a window once `window_count >= initial_windows + 8`, i.e. once the arena is
/// at its limit. Deriving the threshold from `INITIAL_WINDOWS` rather than `WINDOW_LIMIT` keeps the C++
/// arithmetic intact: they agree only because `WINDOW_LIMIT` has that same `+ 8`, and they would part company
/// the moment retention is switched on.
const TRIM_THRESHOLD: usize = INITIAL_WINDOWS + 8;

// ---------------------------------------------------------------------------------------- arena.hpp:55-76

/// One hint-table entry, `run_hint` (`:55-58`).
///
/// Two fields and nothing else:
///
/// ```cpp
/// struct run_hint {
///   uintptr_t tag{};      // zero marks an empty hint
///   __fib_run *run{};
/// };
/// ```
///
/// # Why `tag` is not a pointer
///
/// The only writer is `remember_hint` (`:72-76`), which stores
///
/// ```cpp
/// const auto page = reinterpret_cast<uintptr_t>(p) / __fib_unit;
/// hints[hint_index(page)] = { page + 1, r };
/// ```
///
/// so the tag is the *page index of the allocation request*, plus one. The `+ 1` is what makes zero usable as
/// the empty marker (`:56`), and `run_at` (`:666-672`, U6) decodes it by comparing a candidate's page against
/// `tag - 1`. `Run` has no `tag` field, which is the proof that this value is computed rather than stored - a
/// draft of this file assumed otherwise and was wrong.
///
/// # Why this is `#[derive(Clone, Copy)]` with plain fields
///
/// The table is only ever reached from inside an owner scope (`:75`, `:1014`, and the U6 lookup path), so
/// `&mut` is the concurrency proof and no atomic is needed. Making the entry `Copy` lets `forget_run` clear a
/// slot by assignment the way `hints[...] = {}` does in C++.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct RunHint {
    /// `:56`. `page + 1` for a live hint, 0 for an empty slot.
    pub tag: usize,
    /// `:57`. `None` is the C++ null.
    pub run: Option<NonNull<Run>>,
}

impl RunHint {
    /// `{}` on both members (`:56-57`): the empty entry, which is also what a whole zeroed table is made of.
    pub const EMPTY: RunHint = RunHint { tag: 0, run: None };

    /// Whether this slot names no run. The C++ tests `tag` (`:1014`'s `if ( !h.tag )` shape in `__hint_pop`).
    pub fn is_empty(&self) -> bool {
        self.tag == 0
    }
}

/// The hint table: `hints[hint_count]` (`:61`).
///
/// `hint_count` (`:60`) is `__fib_hint_count`, which is `HINT_COUNT` = 256 in `config.rs:214`. The three sites
/// that touch the table are `remember_hint` (`:75`, U1), `__hint_pop` (`:1014`, U8) and `forget_run`/the
/// release path (U6); `store_hint` does not exist in this header.
///
/// # `alignas(64)` applies to the array, not to each element
///
/// ```cpp
/// alignas(64) run_hint hints[hint_count]{};
/// ```
///
/// An `alignas` on an array declarator raises the *array's* alignment and leaves the element size alone, so the
/// stride is `sizeof(run_hint)` = 16 and the table is 4096 bytes. Encoding this as
/// `#[repr(C, align(64))] RunHint` instead would give each *element* 64-byte alignment and inflate the table
/// to 16384 bytes, a 4x layout error that would pass a size test written against the wrong assumption. The
/// alignment therefore goes on a wrapper that holds the array, and the wrapper is what `Arena` embeds.
#[repr(C, align(64))]
#[derive(Debug)]
pub struct HintTable {
    /// Indexed only through [`Arena::hint_index`], never by pointer arithmetic.
    hints: [RunHint; HINT_COUNT],
}

impl HintTable {
    /// `hints[hint_count]{}` (`:61`): every slot empty.
    ///
    /// `const` because the array repeat expression only needs `RunHint::EMPTY` to be const, which keeps this
    /// usable in `Arena::new` without a `Default` round-trip.
    pub const fn new() -> Self {
        HintTable { hints: [RunHint::EMPTY; HINT_COUNT] }
    }

    /// Read one slot. `__hint_pop` (`:1014`, U8) is the reader that decides whether to try the run.
    pub fn at(&self, index: usize) -> RunHint {
        self.hints[index]
    }

    /// `:75`: overwrite one slot. The old run, if any, is not touched - hints do not own what they name.
    pub fn set(&mut self, index: usize, tag: usize, run: NonNull<Run>) {
        self.hints[index] = RunHint { tag, run: Some(run) };
    }

    /// `hints[...] = {}` (`:412`, `:1233`, U3/U10): make one slot empty again.
    pub fn forget(&mut self, index: usize) {
        self.hints[index] = RunHint::EMPTY;
    }
}

impl Default for HintTable {
    fn default() -> Self {
        Self::new()
    }
}

/// `hint_index` (`:63-69`): which slot a page maps to.
///
/// ```cpp
/// // mix in the window address since provisioned runs often start at the same offset
/// const auto window = page / (__sheet_align / __fib_unit);
/// return (page ^ (window * 0x9e3779b9u)) & (hint_count - 1);
/// ```
///
/// Three things in two lines, each of which a "simplification" would break:
///
/// - The input is a **page index** (`p / __fib_unit`, see `:74`), not a byte address. Passing an address here
///   would shift the mix by twelve bits and cluster the table completely differently.
/// - The xor factor is the golden ratio scaled to 32 bits. `0x9e3779b9u` is `unsigned` in C++, so the
///   multiply wraps in 32 bits *before* widening to `uintptr_t` for the xor. The `.unsigned_arg()` below is
///   what preserves that wrap; writing `window * 0x9e3779b9usize` would multiply in 64 bits and produce
///   different slots for every window above the fourth. The C++ comment says why the mix exists at all:
///   provisioned windows are sheet-aligned, so without it their first runs collide in one slot.
/// - `& (hint_count - 1)` assumes a power of two. `config.rs` asserts that for `HINT_COUNT`; the mask is
///   written from the constant rather than as `% HINT_COUNT` so the power-of-two dependency stays visible.
///
/// `u32` return because that is what the C++ function returns (`:63`) and what indexes the array.
pub const fn hint_index(page: usize) -> u32 {
    let window = page / (SHEET_ALIGN / FIB_UNIT);
    // `0x9e3779b9u` is a 32-bit multiply in the C++; see the note above.
    let mix = window.wrapping_mul(0x9e37_79b9).unsigned_arg();
    (page ^ mix) & (HINT_COUNT - 1)
}

/// Widening helper for [`hint_index`]: keep the 32-bit multiply, then zero-extend like the C++ does at the xor.
///
/// Inherent to `usize` so the const context works (a trait method would need `where Self: Sized` gymnastics and
/// buys nothing); the name is what documents the intent.
trait UnsignedArg {
    fn unsigned_arg(self) -> usize;
}
impl UnsignedArg for usize {
    const fn unsigned_arg(self) -> usize {
        (self as u32) as usize
    }
}

/// `remember_hint` (`:71-76`): record that allocation `p` came from run `r`.
///
/// ```cpp
/// const auto page = reinterpret_cast<uintptr_t>(p) / __fib_unit;
/// hints[hint_index(page)] = { page + 1, r };
/// ```
///
/// Note what is *not* here: no capacity, no class, no window pointer, and no check that the slot was free. The
/// tag carries only the page, so the lookup side (`run_at`, `:666-672`, U6) has to confirm the run by other
/// means - it compares the decoded page against the candidate run's address range. That is the whole reason a
/// stale hint is merely slow rather than wrong, and why `forget_run` (`:404`, U3) clearing a slot is safe to do
/// eagerly: a cleared slot costs a fallback walk, a wrong one costs a corrupted free.
///
/// `p` must be a live allocation inside `r`; a null `p` would index from page 0 and poison a real slot.
pub fn remember_hint(hints: &mut HintTable, p: *const u8, r: NonNull<Run>) {
    let page = (p as usize) / FIB_UNIT;
    hints.set(hint_index(page) as usize, page + 1, r);
}

// ---------------------------------------------------------------------------------------- arena.hpp:89-95

/// `metadata<T>` (`:89-95`): allocate and value-initialise one `T` outside the window machinery.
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
/// Four facts this pins down, all of which an earlier draft of this file got wrong:
///
/// - **It is one function, not a class.** There is no `__fib_metadata` template in `arena.hpp`, no slot list,
///   no `usable_windows()`, no `granularity()`. Two instantiations exist in the whole header:
///   `metadata<__fib_window>()` at `:144` and `metadata<__fib_direct>()` at `:642`. A draft invented all of
///   that, including the `__fib_metadata` type that `docs-sam/fibmalloc-arena-lane-sam.md` also cites; see
///   that doc's correction note.
/// - **The allocation is `__fib_map`, a raw anonymous mmap** (`fib_region.hpp:26-31`), not `va::carve`. The
///   plan's §2.2 says `va::carve` for this line; that is wrong in the direction that matters, because carving
///   a `Window` costs `size_of::<Window>()` = 2 MiB of reservation *plus* the commit pass, and `Window` is
///   about 2 MiB on its own (see the size assertions below). The point of `metadata<T>` is to get one object
///   back without entering the window allocator at all.
/// - **The result is `T{}`, not `memset`-zeroed.** Value-initialisation runs the default constructors, which
///   for these two types means "every member takes its `{}` initialiser". `__fib_window::tree` (`:287`) is
///   `__fib_tree{}`, whose `heads` (`fib_tree.hpp:153`) are `FIB_NIL`, not 0, and whose `state` (`:158`) is
///   `inactive` (= 0, so that one *is* zero). A `mem::zeroed()` would set `heads` to 0 and produce a tree whose
///   free-list heads point at node 0. Hence the constructors below, not a zeroed buffer.
/// - **The return type is `Option<NonNull<T>>`, not `Option<&'static mut T>`.** The C++ hands back a raw
///   pointer the arena stores in `__fib_window *standby` (`:26`) / `__fib_direct *d` (`:642`), and the caller
///   must be able to write through it across a borrow boundary. Handing out a `&'static mut` would make two
///   callers able to hold simultaneous `&mut` to the same object once the arena caches the pointer, which is
///   instant UB. `NonNull` keeps the aliasing discipline in the arena, where the gate is what enforces it.
///
/// # Why the body is not written yet
///
/// `T{}` needs placement construction into a mapping, and the two things required for that are not available
/// to this lane in U1:
///
/// 1. `__fib_map`/`__fib_unmap` are ported as **private** `region::map`/`region::unmap` (`region.rs:180`,
///    `region.rs:202`). `region.rs` is not this lane's file. The fix is a one-word visibility change
///    (`pub(crate)`), which is exactly the kind of cross-lane edit this lane must not make unilaterally.
/// 2. The ownership half of a mapped object needs the `Owner` alias `region.rs:60` to stop being
///    `NonNull<c_void>`, whose own doc (`region.rs:55-56`) says "phase 4 repoints the alias at the real type".
///    `__fib_region::owner` is `__arena *` (`fib_region.hpp:17`) and the C++ assigns `this` to it at
///    `arena.hpp:719`, so `Arena`'s definition is what makes that alias meaningful - they are mutually
///    dependent, and the order of resolution belongs to the coordinator, not to U1.
///
/// So U1 declares the API, pins the types, and leaves the body for U2 to fill in the same commit that makes
/// `region::map` reachable. That keeps U1 compiling and keeps the two open questions visible in one place
/// instead of buried in a partially-correct implementation.
///
/// # Safety contract (to be enforced by the body, stated now so U2 cannot miss it)
///
/// The returned pointer, when non-null, is a live, exclusively-owned mapping of exactly `size_of::<T>()`
/// bytes, RW, not inside the VA reservation, and freed only by `__fib_unmap` with the same size. Callers must
/// not pass it to `va::release`.
#[allow(unused_variables, clippy::needless_pass_by_value)] // body lands with U2; see the note above
pub fn metadata<T>(_marker: core::marker::PhantomData<T>) -> Option<NonNull<T>> {
    // TODO(phase4-u2-metadata): implement `arena.hpp:91-95` as
    //     let p = crate::region::map(size_of::<T>(), PROT_READ | PROT_WRITE);   // fib_region.hpp:26-31
    //     (!p.is_null()).then(|| { ptr::write(p.cast::<T>(), T::new()); NonNull::new_unchecked(p.cast::<T>()) })
    // requires: `region::map`/`unmap` visible to this module, and `T: ValueInitialised` (see below) so the
    // `T{}` semantics are the constructors and not `mem::zeroed`. Do NOT substitute va::carve; see the doc.
    None
}

/// The bound [`metadata`] needs: "value-initialisable to the C++ `{}` state, without `Default`".
///
/// A plain `Default` bound would be tempting and wrong. `Window`'s `Default` (`runs.rs:526`) forwards to
/// `Window::new`, which is fine, but deriving `Default` on a type with raw-pointer members silently accepts
/// whatever `Default` happens to mean for them, and this bound exists precisely to force the question "does
/// every member match its `{}` initialiser?" to be answered per type. `arena.hpp:144`/`:642` are the only two
/// instantiations, so exactly two impls should ever exist.
///
/// # Not blanket-implemented for `Window` and `Direct` yet
///
/// `Window::new()` (`runs.rs:524`) is the C++ `__fib_window{}` (`fib_runs.hpp:284-294`) and matches field by
/// field, including `tree: FibTree::new()` giving `heads = FIB_NIL`. `Direct::new()` is *not*: `runs.rs:562`
/// sets `live: AtomicBool::new(true)` where the C++ `__fib_direct` declares `bool live{}`
/// (`fib_runs.hpp:313`), i.e. false. `runs.rs:541-546` documents the divergence and gives the reason (it is
/// the published-liveness flag that keeps `free` from double-releasing, so `true` at birth matches the C++
/// *adoption* point, not its constructor). Consequence for U2: at `arena.hpp:642`, `metadata<__fib_direct>()`
/// must set `live = false` immediately after constructing, to match `__fib_direct{}`, and then the `:647`
/// publication flips it - otherwise an arena that fails between `:642` and `:647` reports a live object that
/// was never handed out. Writing the impls without that line would bake the bug into the type.
pub trait ValueInitialised: Sized {
    /// The `T{}` state.
    fn value_initialised() -> Self;
}

// --------------------------------------------------------------------------------------- arena.hpp:48-53

/// `last_slot` (`:48-53`), the member `hot` (`:53`).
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
/// The single-slot fast path: the last slot handed out from the last run, so a repeat allocation of the same
/// class can return `ptr` without touching a list. `available` is the validity bit; the C++ does not encode
/// "empty" as a null `ptr` even though `ptr{}` is null, because `slot` and `run` also have to be ignored
/// together, so all four are gated by the one bool. Mirrored here as `Option<NonNull<...>>` plus the flag
/// rather than trying to make nullability carry the whole state.
///
/// Named `HotSlot` rather than `LastSlot` because the member is `hot` and every reader in the port searches
/// for that word; the C++ name is the type, the Rust name is the concept the field holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct HotSlot {
    /// `:49`. Null when `available` is false.
    pub ptr: *mut u8,
    /// `:50`.
    pub run: Option<NonNull<Run>>,
    /// `:51`. `unsigned` in the C++; `u32` keeps that width exactly.
    pub slot: u32,
    /// `:52`.
    pub available: bool,
}

// -------------------------------------------------------------------------------------------------- sizes

/// `chunk` (`:25`) is `micron::__chunk<byte>`, the pointer/length pair that `allocate` returns (`:829`,
/// `:861`). micron is **not vendored here** (`find` for `chunk.hpp` under the upstream tree returns nothing,
/// and `arena.hpp:25` is only a `using`), so its size and alignment cannot be measured from this tree.
///
/// Two options, and the second is the honest one:
///   1. guess `(pointer, usize)` = 16/8; or
///   2. port the arena's own use of the type and let the size be a downstream fact.
///
/// The arena only ever *passes* chunks around, plus two sentinel fields at `:21`/`:1365` that do not depend on
/// the layout, so nothing in U1 needs the size. `Chunk` is therefore left as an opaque re-export target with a
/// TODO rather than a struct with invented fields; U6, which reads `last_temporal[]`, is where the real
/// definition has to come from reading micron. This is a gap, recorded as one, not a verified 16.
///
/// TODO(phase4-u6-chunk): define `Chunk` from micron's `__chunk<byte>` once the header is available, then make
/// `last_temporal` below `Option<Chunk>` with a `chunk_valid()` accessor matching `arena.hpp:1365`.
#[allow(dead_code)]
type ChunkPlaceholder = ();

/// The element type of `last_temporal[]` (`:37`), pending the `Chunk` decision above.
type TemporalEntry = ChunkPlaceholder;

// --------------------------------------------------------------------------------------- arena.hpp:24-87

/// The arena's state: every member of `__arena` except the gate.
///
/// `arena.hpp:26`-`:87`, field for field, in declaration order. Upstream keeps all of this private (`class`
/// at `:23`, with `public:` only at `:858` and `:1480`) and lets the `__fib_gate::owner` scope be the access
/// mechanism; the Rust equivalent is this type being private to the crate with the gate handing out tokens, so
/// the fields are `pub` only within `pub(crate)` visibility - the same trade `runs.rs:833-838` made for
/// `Window`'s list links, for the same reason: accessors over raw links add noise without adding safety.
///
/// Two fields differ from the C++ *type* rather than from its meaning, and both are called out inline:
/// `ranks`/`parked`/`quarantined`/`idle_window`/`active`/`vacant` all name `__fib_window *`/`__fib_run *` in
/// the header while the port stores `NonNull<Window>`/`NonNull<Run>`, because `runs.rs` already committed to
/// that mapping (`runs.rs:460`, `runs.rs:292`) and the plan's §2.2 restates it. The conversions are U2's job;
/// U1's job is to make the field set and count exactly right so nothing later has to be re-plumbed.
#[derive(Debug)]
pub struct ArenaState {
    /// `:26` `__fib_window *windows{}, *standby{}`: the window list head, and the half-prepared window.
    ///
    /// `standby` is non-null only between the two halves of `prepare_window` (`:138`-`:203`), and `:165`/`:202`
    /// clear it, so it is a transient slot, not an owned resource. Dropping an arena with a standby window is
    /// the leak `:873-876` guards against by unbacking and unmapping it.
    pub windows: Option<NonNull<Window>>,
    pub standby: Option<NonNull<Window>>,

    /// `:27` `__fib_window *ranks[__fib_rank_count]{}`: per-rank window list heads.
    ///
    /// Indexed by rank bit position, and only ranks actually present have a head - `:130` clears the
    /// `rank_mask` bit when a head goes null. `RANK_COUNT` (13) is `topology.rs:218`; `MAX_RANK` bounds the
    /// valid index, and a lookup by rank above `MAX_RANK` is what `topology_test.rs:256` warns walks off the
    /// end of a 13-entry array.
    pub ranks: [Option<NonNull<Window>>; RANK_COUNT],

    /// `:28` `usize inventory[__fib_rank_count]{}`: free-node count per rank.
    ///
    /// `tree::Inventory` *is* `[usize; RANK_COUNT]` (`tree.rs:41`), which is why the plan's §2.2 maps this line
    /// to that alias rather than to a fresh array. Written and read by `w.tree.track(inventory)` (`:194`) and
    /// `untrack` (`:371`), i.e. the tree holds a pointer into this field, so the field must never move once a
    /// window tracks against it. That is a pinning requirement on the enclosing `Arena` and it is why
    /// `Arena` is handed out as `NonNull` rather than by value.
    pub inventory: crate::tree::Inventory,

    /// `:29` `unsigned rank_mask{}`: which `ranks[]` entries are non-empty.
    ///
    /// `u32` because the C++ is `unsigned`, not because 32 bits are needed - only 13 are ever used. A draft of
    /// this file used `u16` on the theory that `FibTree::mask()` returns `u16` (`tree.rs:111`); those are two
    /// different masks (the tree's own free-list mask vs. the arena's populated-rank mask) and conflating them
    /// would let one overwrite the other's high bits. `sync_ranks` (`:113-133`, U2) is the only writer.
    pub rank_mask: u32,

    /// `:30` `unsigned next_layout{ __fib_provisioned ? 3u : 0u }`: the growth-ladder cursor.
    ///
    /// See [`NEXT_LAYOUT_INITIAL`]. `usize` here to index `topology::LAYOUTS` without a cast in the hot path.
    pub next_layout: usize,

    /// `:32` `unsigned parked_count[__fib_rank_count]{}`: entries in each rank's parked list, capped by
    /// [`PARKED_LIMIT`]. `u32` matching `unsigned`.
    pub parked_count: [u32; RANK_COUNT],

    /// `:33` `__fib_run *active[__fib_classes]{}`: per-class list of runs with free slots.
    pub active: [Option<NonNull<Run>>; FIB_CLASSES],
    /// `:33` `*vacant[__fib_classes]{}`: per-class list of fully-free runs, the reclaim candidates.
    pub vacant: [Option<NonNull<Run>>; FIB_CLASSES],
    /// `:33` `*parked[__fib_rank_count]{}`: per-rank list of runs held back from reclaim.
    ///
    /// Note the index space changes here: `active`/`vacant` are per *class* (129), `parked` per *rank* (13).
    /// A draft of this file merged them into one array and got both sizes wrong.
    pub parked: [Option<NonNull<Run>>; RANK_COUNT],
    /// `:33` `*quarantined[__fib_rank_count]{}`: per-rank list of runs awaiting epoch expiry.
    pub quarantined: [Option<NonNull<Run>>; RANK_COUNT],

    /// `:34` `__fib_direct *large{}, *idle_direct{}, *retired_direct{}, *direct_cache[...]{} `.
    ///
    /// Four lists, not two. `large` is the live direct list, `idle_direct` the reusable-after-unmap set,
    /// `retired_direct` the awaiting-reclaim set, and `direct_cache` a per-bin stack of recently freed
    /// large blocks. The destructor unlinks `idle_direct` but *not* `retired_direct` (`:877`-`:882`), which is
    /// a real leak on teardown that U7 reproduces or fixes deliberately.
    pub large: Option<NonNull<Direct>>,
    pub idle_direct: Option<NonNull<Direct>>,
    pub retired_direct: Option<NonNull<Direct>>,
    /// `sizeof(usize) * 8` bins = 64 on riscv64, i.e. one per power-of-two size class.
    pub direct_cache: [Option<NonNull<Direct>>; usize::BITS as usize],

    /// `:35` `__fib_window *idle_window{}`: windows whose backing failed, kept for retry (`:161-162`,
    /// `:186`-`:187`), and reused before mapping a new one (`:139`-`:142`).
    pub idle_window: Option<NonNull<Window>>,

    /// `:36` `__fib_region spare{}`: one held-back range for the next window, so a `mprotect`-able region is
    /// already in hand. A **value**, not a pointer: the C++ writes it whole (`:157`), tests `spare.base`
    /// (`:100`, `:156`), and clears it with `spare = {}` (`:102`, `:158`).
    pub spare: Region,

    /// `:37` `chunk last_temporal[__fib_classes + __fib_rank_count + 1]{}` = 143 entries.
    ///
    /// The index is `temporal_key(class, rank)` (`:688-694`, U6), whose maximum arm is
    /// `__fib_classes + rank` giving `129 + 13 = 142`, so 143 is exactly sized with no slack. Element type
    /// pending the `Chunk` decision above; see [`ChunkPlaceholder`].
    pub last_temporal: [TemporalEntry; FIB_CLASSES + RANK_COUNT + 1],

    /// `:38` `usize window_count{}, free_pages{}, mapped_bytes{}, tier_bytes[5]{}`.
    ///
    /// Split by access pattern, per the module header: `window_count` is owner-only (`:149`, `:196`, `:394`)
    /// and stays a plain `usize`. `free_pages` and `mapped_bytes` are written with `account()` (`:199`, `:201`,
    /// `:335`, `:373`, `:395`, `:424`, `:612`, `:660`) and read by foreign threads (`:1165`, `:1174`, `:1181`),
    /// so they are `AtomicUsize`. `tier_bytes[5]` likewise (`:428`, `:453`, `:585`, `:613`, `:661`, `:1330`).
    pub window_count: usize,
    pub free_pages: AtomicUsize,
    pub mapped_bytes: AtomicUsize,
    /// Five tiers, from `__fib_tier` (`fib_runs.hpp:318-321`): small, medium, large, huge, direct.
    ///
    /// Index by `tier()` (`runs.rs:110`) which returns `u8` in 0..=4; a `[0; 5]` length written as a literal
    /// would silently accept an out-of-range tier, so the bound is asserted below rather than assumed.
    pub tier_bytes: [AtomicUsize; 5],

    /// `:41` `usize retained_bytes{}`: backing currently held against the worker budget.
    ///
    /// Plain `usize`: all three sites (`:152`, `:198`, `:394`, plus the read at `:918`) are under an owner
    /// gate, so nothing outside the owner thread can see it. A draft of this file made it atomic "to match the
    /// neighbours"; the neighbours are atomic because they are *read* cross-thread, which this is not.
    pub retained_bytes: usize,

    /// `:42` `bool provisioned{}, populate_write{ true }, temporal_used{}`.
    ///
    /// Note the mixed initialisers: `populate_write` starts **true**, the other two false. `populate_write`
    /// latches to false permanently when `madvise(MADV_POPULATE_WRITE)` returns something other than success or
    /// ENOMEM (`:178`), i.e. the kernel does not support it, so the arena stops trying on every later window.
    /// Getting its polarity wrong turns the bulk-populate fast path off (slow) or leaves it on forever
    /// (repeated failing syscalls on the allocation path).
    pub provisioned: bool,
    pub populate_write: bool,
    pub temporal_used: bool,

    /// `:43-44` `unsigned hint_class{ 1 }, hint_filled{}`.
    ///
    /// Boot-only state (`:942`-`:948`, U7). `u32`/`usize` per their C++ types, with the `1` kept as the initial
    /// rather than 0 - it seeds a round-robin over classes so the first hint does not always land in bucket 0.
    pub hint_class: u32,
    pub hint_filled: usize,

    /// `:46` `unsigned cadence{}, remote_polls{ 1 }`: polling bookkeeping, U12.
    ///
    /// `remote_polls` starts at **1**, not 0, and is used as a divisor-ish backoff counter, so a 0 init would
    /// be a division by zero on the first poll.
    pub cadence: u32,
    pub remote_polls: u32,

    /// `:48-53` `last_slot hot{}`; see [`HotSlot`].
    pub hot: HotSlot,

    /// `:61` `alignas(64) run_hint hints[hint_count]{}`; see [`HintTable`].
    ///
    /// Kept as a wrapper field so the 64-byte alignment lands on the table; see the note on
    /// [`HintTable`] for why the per-element encoding is wrong.
    pub hints: HintTable,

    /// `:78` `__fib_magazine<__fib_run_batch> recent[__fib_classes_by_size.count]{}`: per-capacity run caches.
    ///
    /// The length is `runs::CLASS_MAGAZINES` (`runs.rs:102`, computed from the class table at `runs.rs:143-148`
    /// as last-entry magazine index + 1), **not** `FIB_CLASSES` - a draft used 129 and inflated this one field
    /// from 25 entries to 129. The element type is `runs::Magazine`, the cargo-feature-resolved alias
    /// (`runs.rs:626-630`), because stack form (~1160 B) and batch form (24 B) are 48x apart and a runtime enum
    /// would force both to the larger size, which is the mistake `runs.rs:620-625` records.
    pub recent: [Magazine; crate::runs::CLASS_MAGAZINES],

    /// `:84` `__mpsc_free_queue<64> inbox{}`: the cross-thread free inbox.
    ///
    /// **`MpscFreeQueue<64>`.** The 64 is written at the use site in `arena.hpp:84` and is not a config
    /// constant, so it is a literal here with this comment attached. It is also a *hard* requirement, not a
    /// tuning choice: `mpsc.rs:276` asserts `N == 64` because the free-list word is one u64 of 64 bits, so a
    /// different capacity needs `MpscFreeQueueBig`, and there is no 4096 variant. A draft used
    /// `MpscFreeQueue<{ something larger }>`, which would not compile.
    pub inbox: MpscFreeQueue<64>,

    /// `:85` `micron::atomic_token<usize> pending{ 0 }`: deferred-free bookkeeping, foreign-visible.
    pub pending: AtomicUsize,

    /// `:86` `micron::atomic_flag overflow_lock{}`: guards `overflow_head`/`overflow_tail`, and pairs with
    /// `free_guard<>` at `:1359`, `:1431`, `:1457`. `sync::SpinLock` is the ported form (`sync.rs:29`); the
    /// lane's own `gate.rs` deliberately does *not* re-export a lock type, so it is reached directly.
    pub overflow_lock: crate::sync::SpinLock,

    /// `:87` `__fib_deferred *overflow_head{}, *overflow_tail{}`: the overflow deferred list, lock-protected.
    pub overflow_head: Option<NonNull<Deferred>>,
    pub overflow_tail: Option<NonNull<Deferred>>,
}

impl ArenaState {
    /// The `{}` initialisers of `arena.hpp:26`-`:87`, i.e. what `__arena() = default` (`:860`) produces.
    ///
    /// `= default` on the C++ constructor means value-initialisation, and every member at `:26`-`:87` has a
    /// brace-or-equal initialiser, so the result is fully determined and can be written as a `const fn`. That
    /// matters for the thread-local bootstrap in U7: a `const` constructor keeps the arena in `.bss`-like
    /// shape and avoids running allocation code at first touch, which is what makes a self-free (`:87`'s
    /// deferred list) possible.
    ///
    /// Three non-zero initialisers are the ones a reader would otherwise "simplify" into uniformity:
    /// `populate_write` is true (`:42`), `remote_polls` is 1 (`:46`), `hint_class` is 1 (`:43`).
    #[must_use]
    pub const fn new() -> Self {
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
            direct_cache: [None; usize::BITS as usize],
            idle_window: None,
            spare: Region::new(),
            last_temporal: [(); FIB_CLASSES + RANK_COUNT + 1],
            window_count: 0,
            free_pages: AtomicUsize::new(0),
            mapped_bytes: AtomicUsize::new(0),
            tier_bytes: [const { AtomicUsize::new(0) }; 5],
            retained_bytes: 0,
            provisioned: false,
            // `:42` - starts true, unlike its neighbours.
            populate_write: true,
            temporal_used: false,
            // `:43` - starts at 1, not 0.
            hint_class: 1,
            hint_filled: 0,
            cadence: 0,
            // `:46` - starts at 1; a 0 init breaks the first poll's arithmetic.
            remote_polls: 1,
            hot: HotSlot::default(),
            hints: HintTable::new(),
            recent: [Magazine::new(); crate::runs::CLASS_MAGAZINES],
            inbox: MpscFreeQueue::new(),
            pending: AtomicUsize::new(0),
            overflow_lock: crate::sync::SpinLock::new(),
            overflow_head: None,
            overflow_tail: None,
        }
    }

    /// `:39`/`:83` as a value, for the tests and for `prepare_window`'s trim comparison.
    pub const fn window_limit() -> usize {
        WINDOW_LIMIT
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
/// `arena.hpp:23` (`class __arena`) plus `:859` (`__fib_gate __gate;`). The C++ reaches the state through
/// `__fib_gate::owner access{ __gate };` scoped blocks; the port keeps that exactly, with [`Gate::acquire`]
/// (`gate.rs:215`) producing the [`crate::gate::Owner`] token and methods taking `&mut ArenaState` alongside
/// it. `gate.rs:117` states the intent directly: "Upstream constructs one per arena and the port keeps that, so
/// gate state stays arena-local instead of becoming a process-wide lock on the allocation path."
///
/// `Arena` has no methods in U1. The entry points (`allocate` `:825`, `release` `:716`, `pop`/`push`, `boot`
/// `:936`) arrive with their sub-units, and each one is where the `&mut self.state` + `&Owner<'_>` pair either
/// works or does not. Deciding the method signatures now, with no callers, is how the bad draft of this file
/// produced types that could not be instantiated.
///
/// # Drop ordering, settled before U7 needs it
///
/// Rust drops fields in declaration order, so `state` is gone before `gate`. That is the right direction and it
/// is load-bearing for a reason the C++ does not have to care about: the C++ destructor (`:866`-`:887`) runs
/// while `__gate` is still alive, and it *needs* the gate - `__release_spare()` (`:871`) calls
/// `__release_spare` (`:890-896`), whose body is wrapped in `{ if constexpr ( hot_enabled ) { __fib_gate::owner
/// access{ __gate }; ... } }`. In Rust, `Drop for Arena` runs before any field is dropped, so the same
/// sequence works *only because* `state` and `gate` are both still live when the impl's body starts. U7 must
/// therefore implement the destructor as `impl Drop for Arena`, taking its own token from `self.gate`, and must
/// **not** push the logic onto `ArenaState`, which by then can no longer reach the gate. Flagged now because
/// "move the destructor to the type that owns the data" is the natural-looking refactor that breaks it.
///
/// # `Send`/`Sync` are not derived and must not be
///
/// `AtomicUsize` is `Sync`, and the `NonNull` fields are `!Send`, which is what keeps the arena pinned to one
/// thread by the type system. `Region`'s `owner` (`region.rs:69`) is the one field that could plausibly be
/// made to point across threads; it is an identity comparison (`:719`, `:1134`, `:1159`) and stays so.
#[repr(C)]
pub struct Arena {
    /// `arena.hpp:26`-`:87`.
    pub state: ArenaState,
    /// `arena.hpp:859`. Last, so field drop order matches the reasoning above.
    pub gate: Gate,
}

impl Arena {
    /// `__arena() = default` (`:860`): zeroed state, fresh gate. Allocates and maps nothing.
    #[must_use]
    pub const fn new() -> Self {
        Arena { state: ArenaState::new(), gate: Gate::new() }
    }

    /// The deleted special members at `:861`-`:864` (`__arena(const __arena &) = delete`, and the move pair)
    /// are Rust's structural no-op: `Arena` holds `NonNull` and `Gate`, neither of which is `Copy`, and a
    /// second owner of a window list would double-free it. Named here so the absence is understood as a
    /// translation rather than an oversight.
    ///
    /// A `thread_local!` arena needs `Arena: 'static`, which holds because the lifetime parameter U2 may add
    /// for the shape table (`docs-sam/fibmalloc-arena-lane-sam.md` §3.4) is still open; if it lands, that
    /// decision moves to U2 with this comment.
}

impl Default for Arena {
    fn default() -> Self {
        Self::new()
    }
}

impl core::fmt::Debug for Arena {
    /// Manual, so `gate` prints through `Gate`'s own impl (`gate.rs:242`, which deliberately shows lock state
    /// and not raw field addresses) instead of being dumped structurally next to 143-element arrays.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Arena").field("state", &self.state).field("gate", &self.gate).finish()
    }
}

// -------------------------------------------------------------------------------------------- layout guards

// These are the assertions U1 exists to produce. They are `const` rather than `#[test]` so a profile that
// breaks them does not build, which is the same rule `config.rs:370` applies to upstream's static_asserts.
const _: () = {
    // `:61`: the table is 256 * 16 = 4096 bytes, and its alignment is the array's, not the element's. If
    // `RunHint` ever grows a field or the alignment moves onto the element, this fails loudly at 16384.
    assert!(size_of::<RunHint>() == 16, "run_hint is {ptr}+{usize}: 16 bytes on 64-bit");
    assert!(size_of::<HintTable>() == HINT_COUNT * size_of::<RunHint>());
    assert!(core::mem::align_of::<HintTable>() == 64, "alignas(64) belongs to the array (`:61`)");
    assert!(core::mem::align_of::<RunHint>() == 8, "the element must stay at natural alignment");

    // `:48-53`: last_slot is {ptr, run, unsigned, bool}. With `unsigned` = 4 and the pointers at 8, C++
    // layout gives 8+8+4+(pad 4 to align nothing further)=32.
    assert!(size_of::<HotSlot>() == 32, "hot must be the C++ last_slot size or `:47` offsets drift");

    // `:33`: the class-indexed arrays are 129, the rank-indexed ones 13. Asserting both directions is what
    // catches the draft's mistake of using one length for all four.
    assert!(FIB_CLASSES == 129);
    assert!(RANK_COUNT == MAX_RANK as usize + 1);
    assert!(size_of::<[Option<NonNull<Run>>; FIB_CLASSES]>() == 8 * FIB_CLASSES);
    assert!(size_of::<[Option<NonNull<Run>>; RANK_COUNT]>() == 8 * RANK_COUNT);

    // `:37`: 129 + 13 + 1 = 143 entries, and `temporal_key`'s top arm is exactly 142.
    assert!(FIB_CLASSES + RANK_COUNT + 1 == 143);

    // `:84`: capacity 64 is what mpsc.rs:276 requires, not a preference.
    assert!(MpscFreeQueue::<64>::CAPACITY == 64);

    // `:34`: `direct_cache` is `sizeof(usize) * 8` bins.
    assert!(usize::BITS as usize == size_of::<usize>() * 8);

    // The tier array is indexed by `tier()`, whose arms come from `__fib_tier` (fib_runs.hpp:318-321).
    assert!(CLASS_SMALL < CLASS_MEDIUM && CLASS_MEDIUM < CLASS_LARGE);

    // `sizeof(__fib_direct) == __fib_region + 72` (fib_runs.hpp inspect assertion, `:335`), against
    // `size_of::<Region>()` = 48 (`region.rs:585`), i.e. 120 for the C++ `bool live`. Our `Direct` carries
    // `AtomicBool` for `live`, which `gate.rs` proves is size- and align-identical to `bool`, so the
    // comparison is exact. Re-checked here rather than copied: the arithmetic is 48 + 16 + 8 + 4 + 2 + 16 + 24
    // = 118, rounded to alignment 8 = 120. If this ever fails, the first thing to suspect is a field added to
    // `Deferred`, not `Direct`.
    assert!(size_of::<Direct>() == size_of::<Region>() + 72, "fib_runs.hpp:335");

    // `WINDOW_LIMIT` and friends must agree with their expansions at this profile.
    assert!(WINDOW_LIMIT == 9, "1 + 8 + 0 at BYTES_PER_WORKER=0, RETAIN_BYTES=0");
    assert!(RETAIN_BUDGET == 0);
    assert!(!SUBTREE_RECLAIM, "the subtree reclaim arm of many arena bodies is dead at this profile");
    assert!(HOT_ENABLED);
    assert!(!RUN_BATCH, "Magazine is StackMagazine here; runs.rs:620-630");

    // The whole point of U1: `Arena` is a fixed-size object, so the `Arena`-typed thread-local bootstrap in
    // U7 can be const-initialised. No assertion on a *specific* number, because that number is a
    // consequence, not a requirement; what is required is that the value is finite, nonzero, and reported, so
    // arena_test.rs can pin it after the fact.
    assert!(size_of::<Arena>() > size_of::<HintTable>() + size_of::<Region>());
};
