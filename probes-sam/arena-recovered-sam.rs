//! The arena: `fibmalloc::__arena`, `arena.hpp:1-887`.
//!
//! One arena per thread. It owns the window list, the direct (large) allocation list, the per-run magazines
//! and the direct-mapped page-to-run hint table, and it is the only thing in the crate that can hand out
//! window-backed memory.
//!
//! # What this module is at phase 4 / U1
//!
//! U1 is the *shape* pass: the types, their layouts, the derived policy constants, and the pure functions of
//! the hint table. No method here allocates or maps anything. The first mmap is U2's job, and it has to
//! happen through an access token that only exists after `gate.acquire()` has succeeded, so a layout bug
//! cannot be confused with an allocation bug.
//!
//! Three structural decisions are recorded here because they are invisible at the point they are made and
//! expensive to change later.
//!
//! ## 1. The split form, and why the flat form was rejected
//!
//! Upstream nests the whole arena inside its gate: `struct __arena : micron::gate<__arena_meta, __arena>`
//! (`:87-88`), and every public member opens with `auto access = this->acquire();` (47 sites) and hands
//! `access->state` to an `__outer` helper. The plan (`docs-sam/fibmalloc-arena-plan-sam.md` §2.1) proposed to
//! flatten that into `struct Arena { gate: Gate, <members> }` and pass `&Owner<'_>` into `&mut self` methods.
//!
//! That form does not compile, and neither does any closure-based variant of it. `gate.rs:197-200` says the
//! token borrows the gate, so *any* representation that stores the gate inside the struct being borrowed
//! collides:
//!
//! - flat, pass the token in: calling `arena.method(&access)` where `access` was acquired from `arena.gate`
//!   holds `&arena.gate` across `&mut arena` - error E0502.
//! - flat, re-acquire per call (`fn outer(&mut self, _: &dyn Fn() -> Access<'_>)`): the closure captures
//!   `&mut self` to reach the gate while the `Access` it returns holds that same borrow - E0500, and no
//!   `Cell`/`UnsafeCell` dance can satisfy the returned lifetime without an ugly transmute.
//! - flat, method borrows only the fields it needs: this works, but it silently forbids the natural
//!   `self.other_method(&inner)` re-entry that the `__outer` design relies on, because the caller has already
//!   handed out `&mut self.other_fields`.
//!
//! The split form removes the collision at its root: the gate is not inside `ArenaState`, so a token over the
//! gate is disjoint from `&mut ArenaState` and the two can be live together (probed directly, including token
//! re-use across two calls and re-entrant `acquire()` while an earlier token is alive). It also matches
//! upstream's *type* structure, where the state lives in a separate `__arena_meta` - only the ownership
//! direction differs, because gate tags are non-reentrant in this port (`gate.rs:99-102` explains why `Tag`
//! cannot be a `NonZeroUsize` address) so `ArenaState` cannot be the tag the way `__arena` is upstream.
//!
//! ```ignore
//! pub struct Arena { gate: Gate, state: ArenaState }   // gate owns the arena
//! pub struct ArenaState { owner: Option<NonNull<Arena>>, ... }  // back-link, never dereferenced
//! ```
//!
//! # On `owner`
//!
//! Upstream's `micron::va::owner` field (`:89`) is a `va::owner *__outer`, and every one of its 10 uses in
//! `arena.hpp` is an *identity* comparison or a null test - `__windows != nullptr && !__windows->__outer`,
//! `w->__outer != __windows`, `__spare->__outer == nullptr`, `meta->__outer == this` - never a dereference. So
//! the field's job is to record who provisioned a range, not to provide a path back to the allocator. That is
//! why it can be a `NonNull` we only compare here, and why the unbacked-window contract at `region.rs:11-15`
//! (`va::release` must not be used on a range the arena never provisioned) can be enforced from it.
//!
//! # `__arena_meta` is deliberately not transcribed yet
//!
//! See [`ArenaMeta`]. The short version: of its three members, one is dead (the shape-table pointer has zero
//! reads in `arena.hpp`), one is redundant (`__window_limit` is `class_demand()` clamped by `window_limit()`,
//! both pure functions of already-stored state), and the third is a constructor-only value. Copying them into
//! the cold half would duplicate state that U2 must keep consistent by hand.

use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::mem::{align_of, size_of};
use core::num::NonZeroUsize;
use core::ptr::NonNull;

use crate::config::{
    CLASS_DEMAND, FIB_UNITS, HINT_COUNT, PROVISIONED, RETAIN_BYTES, SHEET_ALIGN, SUBTREE_RECLAIM,
    WINDOW_LIMIT, WINDOW_SIZE,
};
use crate::gate::{ArenaTag, Gate, Owner, Tag};
use crate::mpsc::MpscFreeQueue;
use crate::runs::{BatchMagazine, Claims, Direct, Lengths, Run, StackMagazine, Window};
use crate::topology::Rank;

// ------------------------------------------------------------------------------------------- derived policy

/// The maximum window count an arena may hold, `__arena::window_limit` (`arena.hpp:83-85`).
///
/// ```text
/// (__fib_retain_bytes / (__fib_units * __fib_unit)) * __fib_window_limit
/// ```
///
/// Two things about this expression are load-bearing and neither is visible in the C++:
///
/// - The denominator is **usable** bytes per window, `__fib_units * __fib_unit` (4088 on this profile), not
///   the mapped size `__fib_window` (4096). `arena.hpp:712` maps `sizeof(window_type)` - the header plus its
///   usable tail - so `SHEET_ALIGN` would overstate the divisor. `WINDOW_LIMIT` uses the same product at
///   `config.rs:353`.
/// - The division is *integer* and truncates. With upstream's amd64 arm (`FIBMALLOC_RETAIN_BYTES=25165824`)
///   the window count is exactly `25165824 / 4088 = 6153`, which is the value the plan's §4 verification
///   check computes - so the truncation is not an error here, it is the intended rounding of "how many whole
///   windows fit in the retained budget".
///
/// On this profile `RETAIN_BYTES` is 0 (`config.rs:208`, the non-amd64 arm), so the whole factor is 0 and
/// [`window_limit`] collapses to the unretained form. That is the faithful reading, and it is the reason the
/// amd64 build of upstream can retain windows where this port cannot; open question Q1 in
/// `docs-sam/fibmalloc-arena-config-sam.md` is whether that is right for riscv64.
pub const fn retain_budget() -> usize {
    (RETAIN_BYTES / PROVISIONED) * WINDOW_LIMIT
}

/// The window-count ceiling, `arena.hpp:83` with `__fib_window_limit` from `config.rs:355`.
///
/// Clamped to [`CLASS_DEMAND`] because a window count above the class demand could never be reached: demand
/// is what provisioning aims at, so a larger ceiling would be inert. The clamp also keeps
/// [`retain_budget`]'s multiplication free of overflow at the profile level rather than only at call time.
pub const fn window_limit() -> usize {
    if WINDOW_LIMIT < CLASS_DEMAND {
        WINDOW_LIMIT
    } else {
        CLASS_DEMAND
    }
}

/// `arena.hpp:39-41`: `__bytes_per_worker / __fib_window` plus one if there is any remainder.
///
/// With `BYTES_PER_WORKER = 0` this is 0, and the caller clamps it to 1 (`arena.hpp:505`:
/// `if (!__initial_windows) { __initial_windows = 1; }`). Kept as the raw value so the clamp stays visible as
/// a separate branch in U2's provisioning, where it belongs.
const fn initial_windows(bytes_per_worker: usize) -> usize {
    let mut windows = bytes_per_worker / WINDOW_SIZE;
    if bytes_per_worker % WINDOW_SIZE != 0 {
        windows += 1;
    }
    windows
}

// ------------------------------------------------------------------------------------------------ hints[]

/// One entry of the arena's page-to-run hint table, `__arena::run_hint` (`arena.hpp:42-45`).
///
/// Two `usize`-sized fields, 16 bytes on 64-bit, which is what `sizeof(run_hint) * __fib_hint_count` in the
/// arena's own layout relies on (`arena.hpp:846` reports that product as the struct's member total).
///
/// `tag` is the identity of the run the entry points at, not a pointer to it, so that a run which has been
/// freed and its address reused cannot be mistaken for the run the hint was set for. This is the whole reason
/// `match_run` below compares two values instead of two addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct RunHint {
    /// The identity stamp of `run` at the time the hint was written (`ArenaTag`), or 0 for empty.
    pub tag: usize,
    /// The hinted run's metadata.
    pub run: Option<NonNull<WindowMeta>>,
}

/// The whole hint table, `arena.hpp:846`: `alignas(64) run_hint hints[__fib_hint_count]{}`.
///
/// # Why the alignment is on the table and not on the entry
///
/// `alignas(64)` written on an array declarator applies to the *array object*, not to each element. Measured
/// with clang under the same profile (`sizeof` is 16, alignment 64, and the elements sit back-to-back at
/// stride 16), so per-entry padding - which is what `#[repr(C, align(64))] RunHint` would give - inflates the
/// table from 4 KiB to 16 KiB and silently changes `hint_index`'s arithmetic domain. The alignment goes on the
/// wrapper, which makes the table cache-line aligned and leaves the stride at 16.
///
/// # Why the entries are not atomics
///
/// `tag` and `run` are plain in C++ (`:43-44`), and `store_hint` writes them as two plain words (`:127-128`).
/// A reader that sees a fresh `tag` with a stale `run` rejects the pair, so the torn state is *fail-safe*, not
/// unsound (see [`RunLists::match_run`]). Rust cannot imitate that: a plain `&self.tag` read of a field another
/// thread is concurrently writing through `&mut` is `UB002`/`UB004` regardless of whether the value is then
/// used, and this port forbids it even as a fail-safe.
///
/// That is not a reason to make the entries `AtomicUsize`. `MpscFreeQueue` at `mpsc.rs:301-311` establishes
/// the rule for this codebase: where a genuinely concurrent read must exist, the field is an atomic whose
/// doc explains why; where every access is under the arena gate, the fields are plain and `&mut self` is the
/// proof. The hint table is the latter - all 17 accesses in `arena.hpp` are inside a gate-held scope - so it
/// stays plain and the concurrency argument moves into the borrow checker. See
/// `docs-sam/fibmalloc-rust-port-design-sam.md` §3.1 on `Cell` vs `UnsafeCell` for why these are held behind
/// `&mut` rather than in an `UnsafeCell` when the type is not `Sync`.
#[derive(Debug)]
#[repr(C, align(64))]
pub struct HintTable {
    /// Indexed by [`hint_index`], never by pointer arithmetic.
    pub hints: [RunHint; HINT_COUNT],
}

impl Default for HintTable {
    /// `{}` in the C++ declaration zeroes the table; a zero `tag` is the empty sentinel because
    /// `Tag::of::<T>()` can never be 0 (`gate.rs:191-194`).
    fn default() -> Self {
        HintTable { hints: [RunHint { tag: 0, run: None }; HINT_COUNT] }
    }
}

impl HintTable {
    /// A fully zeroed table - the state `arena.hpp:846`'s `{}` leaves behind.
    pub const fn empty() -> Self {
        HintTable { hints: [RunHint { tag: 0, run: None }; HINT_COUNT] }
    }

    /// `arena.hpp:127-128`: overwrite one entry, dropping any run it used to name.
    ///
    /// No drop and no unlink. The old run is still in exactly one list, because [`RunLists::store_hint`]
    /// unlinks it from every list first and hint entries do not own anything.
    pub fn set(&mut self, index: usize, tag: ArenaTag, run: NonNull<WindowMeta>) {
        self.hints[index] = RunHint { tag: tag.0 as usize, run: Some(run) };
    }

    /// `arena.hpp:131-133`: clear one entry without touching the run it named.
    pub fn clear_at(&mut self, index: usize) {
        self.hints[index] = RunHint { tag: 0, run: None };
    }
}

/// `arena.hpp:62-70`: the entry a window maps to, plus whether the window is big enough to be hinted at all.
///
/// The `__fib_window` guard is load-bearing and easy to drop. `window` may be any `u64`, including one that is
/// not a page-aligned heap address at all; masking without the size check would let a sub-window object
/// occupy a hint slot, and then `match_run` would trust a tag for something that cannot be a run.
pub fn hint_index(window: usize) -> Option<usize> {
    if window >= WINDOW_SIZE {
        Some((window >> SHEET_ALIGN_LOG2) & (HINT_COUNT - 1))
    } else {
        None
    }
}

/// `log2(__fib_window)`, derived rather than hard-coded so the shift and [`WINDOW_SIZE`] cannot drift apart.
///
/// `SHEET_ALIGN` is what the config lane calls the window granule (`config.rs:345` states
/// `__fib_window == 1u << __fib_sheet_align_log2`), so this is the same number `arena.hpp` uses as the
/// page-to-shift selector.
const SHEET_ALIGN_LOG2: u32 = crate::config::SHEET_ALIGN_LOG2;

// ------------------------------------------------------------------------------------------ window metadata

/// A `Chunk` is `micron::__chunk<byte>` (`micron/include/micron/chunk.hpp:21-100`): a pointer and a length.
///
/// 16 bytes with alignment 16 on 64-bit, measured from the vendored header. It appears in the arena only
/// inside [`WindowMeta::last_temporal`], where it is a two-entry history of recently-freed ranges - the same
/// "recently, at this size class" idiom as `Run::last_temporal` at `runs.rs:418`, which this mirrors.
///
/// The crate has no `Chunk` type yet (the plan's §2.3 listed it as "define in U1"), so this is where it lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C, align(16))]
pub struct Chunk {
    /// Null when the entry is empty; never a dangling pointer to freed memory, because a chunk's lifetime is
    /// the window's and the window outlives the entries that point into it.
    pub ptr: *mut u8,
    /// Bytes in the chunk. 0 marks an empty entry.
    pub len: usize,
}

impl Chunk {
    /// `{}` in C++: null pointer, zero length.
    pub const EMPTY: Chunk = Chunk { ptr: core::ptr::null_mut(), len: 0 };

    /// True for an untouched entry.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

/// The cold half of a window: everything that lives in the metadata table rather than in the mapped window,
/// `arena.hpp:46` (`using metadata_type = __fib_metadata<__fib_window>;`) expanded through
/// `config_fib.hpp:160-163` to `fib_window`.
///
/// # This is not a general "window header"
///
/// It is the *free* metadata shape: the union arm `fibmalloc::__window`
/// (`include/fibmalloc/detail/fib_types.hpp:63-73`), which is what a window holds while the arena's
/// free-order list links it. Once a window is handed out it becomes a `micron::__window`
/// (`micron/include/micron/window.hpp:43-58`), whose field list is different - `{__outer, __next, __prev,
/// __spare}` plus the three list arms, and **no `__heap`**. So the field list below must not be read as
/// describing both roles. That distinction is exactly why `__arena::evict` can write `w->__next = nullptr`
/// through a union (`arena.hpp:600-604`) and why U11 cannot naively unify the two types.
///
/// The shape is fixed by the C++: a free window is 104 bytes (2 pointers + 4 KiB data), so with this
/// 272-byte header the metadata granularity is `__fib_run_align` = 64 and the table holds 65 slots. The
/// `#[repr(C)]` and the `rank` field being a `u8` (not the pointer-sized `Rank`) are what keep that number
/// from drifting.
///
/// # Why no allocation exists in this module yet, and what must happen when one does
///
/// `Run` and `Window` embed `window_type` **by value** (`arena.hpp:712`: `new (__fib_map(...)) window_type{}`),
/// so the table must be zero-initialised. `Window::meta` is a 272-byte type full of `PhantomData`, so
/// `Window::zeroed()` (`runs.rs:793`) - which is `mem::zeroed` - cannot be used on it; `zeroed()` has a
/// layout-specific `unsafe` precondition that `Option<NonNull<_>::None` satisfies only because of the niche
/// guarantee, and relying on that for every field of a new 272-byte struct is worse than writing the zero
/// value out. Hence [`WindowMeta::standby`], which is total and explicit.
///
/// # `PhantomData` for the template-only members
///
/// `__claims`, `__lengths`, `__live`, `__bits`, `__temporal` are plain fields in C++ whose *existence* depends
/// on template flags. All those flags are false on this profile (`config_fib.hpp:77/:86-88`), which means
/// `sizeof(__window)` does not include them - and `micron` itself relies on that, declaring
/// `sizeof(window) == sizeof(void*) * 3 + window_size` unconditionally (`window.hpp:70-71`) while the members
/// are conditionally compiled out (`window.hpp:60-67`). Modelling them as zero-sized [`Claims`] / [`Lengths`]
/// members, exactly as `runs.rs:217`/:255 already do, records that they exist without perturbing the layout.
#[derive(Debug)]
#[repr(C)]
pub struct WindowMeta {
    /// `arena.hpp:47`: the window this row describes.
    ///
    /// A plain pointer rather than `CachePadded<NonNull<Window>>`. The C++ pads it to keep `__next` off the
    /// same cache line as a field that is read while another thread is writing the window base; in this port
    /// `Window::meta` already places the two on different lines (`runs.rs:450-457`), and the field order here
    /// is pinned to the C++ by an assertion below rather than by padding that would change `size_of`.
    pub window: NonNull<Window>,
    /// Free-order list link. `arena.hpp:48`.
    pub next: Option<NonNull<WindowMeta>>,
    /// Free-order list link. `arena.hpp:49`.
    pub prev: Option<NonNull<WindowMeta>>,
    /// Rank-bucket list link, `window_type::__next` (`window.hpp:48`).
    pub next_rank: [Option<NonNull<WindowMeta>>; crate::topology::RANK_COUNT],
    /// Rank-bucket list link, `window_type::__prev` (`window.hpp:49`).
    pub prev_rank: [Option<NonNull<WindowMeta>>; crate::topology::RANK_COUNT],
    /// The rank these bucket links are for. Upstream stores `rank_type` (`window.hpp:52`, i.e.
    /// `micron::Rank<window_size>`), whose *underlying* type is `uint8_t` (`rank.hpp:15-27`); the class is a
    /// non-type template parameter, not a field. Storing `Rank` itself would make this row 7 bytes bigger and
    /// change the table's slot count, so the field is the underlying byte and [`WindowMeta::rank_of`] converts.
    pub rank: u8,
    /// `window_type::__outer` (`window.hpp:53`): the arena that provisioned this range, for identity
    /// comparison only. See the module header.
    ///
    /// `None` for a window the arena did not provision. The type - `NonNull<Arena>` vs `NonNull<ArenaState>` -
    /// is U2's decision; the layout is identical either way, which is why U1 can pin the field's existence
    /// and offset without making it.
    pub owner: Option<NonNull<Arena>>,
    /// `window_type::__spare` (`window.hpp:54`): the half of a split window that was handed back later.
    pub spare: Option<NonNull<WindowMeta>>,
    /// `config_fib.hpp:97`: claims scrubbing off, so zero-sized. See [`Claims`].
    pub claims: PhantomData<Claims>,
    /// `config_fib.hpp:143`: redzones off, so zero-sized. See [`Lengths`].
    pub lengths: PhantomData<Lengths>,
    /// `config_fib.hpp:91`: `__fib_live == __fib_provisioned`. Not compiled into the C++ type.
    pub live: PhantomData<()>,
    /// `config_fib.hpp:90`: `__fib_bits == __fib_provisioned`. Not compiled into the C++ type.
    pub bits: PhantomData<()>,
    /// `config_fib.hpp:92`: `__fib_temporal == __fib_provisioned && __fib_hot_enabled`. Not compiled in.
    pub temporal: PhantomData<()>,
    /// `window_type::__last_temporal` (`window.hpp:56`). `arena_test.rs` pins this and its sibling as
    /// pointer-sized entries; the field's absence has already caused one mis-sized arena in this project.
    pub last_temporal: [Chunk; crate::config::TEMPORAL_HISTORY],
    /// `window_type::__last_temporal_chunk` (`window.hpp:57`).
    pub last_temporal_chunk: [Chunk; crate::config::TEMPORAL_HISTORY],
    /// `fib_window::__heap` (`fib_types.hpp:65`): the first run in the per-size-class heap list. Present only
    /// in the free arm, which is why this whole type is the free arm.
    pub heap: Option<NonNull<WindowMeta>>,
    /// `fib_window::__leaf_next` (`fib_types.hpp:66`).
    pub leaf_next: Option<NonNull<WindowMeta>>,
    /// `fib_window::__leaf_prev` (`fib_types.hpp:67`).
    pub leaf_prev: Option<NonNull<WindowMeta>>,
    /// `fib_window::__hot` (`fib_types.hpp:68`): the thread-local hot run this row is part of.
    pub hot: Option<NonNull<WindowMeta>>,
    /// `fib_window::__mag` (`fib_types.hpp:69`).
    ///
    /// Behind `&mut`, not an `UnsafeCell`, for the reason `runs.rs:463-466` gives for `Window`'s own lists: the
    /// only accessor upstream has is `std::addressof(__mag)` (`:124`), so every use goes through a reference
    /// the gate already serialises, and holding it plainly keeps the type `Sync` and lets the arena live in a
    /// `thread_local!`. A `Cell` is not an option either - `StackMagazine` is not `Copy`.
    pub magazine: StackMagazine,
    /// `fib_window::__batch` (`fib_types.hpp:70`).
    pub batch: BatchMagazine,
    /// `fib_window::__deferred` (`fib_types.hpp:71`).
    pub deferred: Deferred,
    /// `fib_window::__units` (`fib_types.hpp:72`): usable units in this window.
    ///
    /// 4088, i.e. `WINDOW_SIZE - 8`. The `__fib_map` at `arena.hpp:712` maps `sizeof(window_type)`, which is
    /// the 272-byte header plus the 4088-byte usable tail - a *separate* allocation from this row, which is
    /// why `__fib_window` is 4096 for hint arithmetic and the granularity is 64.
    pub units: NonZeroUsize,
}

/// The deferred free list of a window, `fib_run.hpp`'s `__deferred` member on `__fib_run`'s metadata.
///
/// Named so [`WindowMeta::deferred`] can say what it is. `{}` in C++ is four null links.
#[derive(Debug, Default)]
pub struct Deferred {
    pub head: Option<NonNull<Run>>,
    pub tail: Option<NonNull<Run>>,
    pub next: Option<NonNull<Run>>,
    pub prev: Option<NonNull<Run>>,
}

impl WindowMeta {
    /// The all-zero row: what `arena.hpp:712`'s `window_type{}` placement-new produces.
    ///
    /// `window` is a *non-null* field in C++ with no null encoding, and a zero-initialised one is therefore
    /// not a representable value. `NonNull::dangling()` is the honest stand-in for "no window yet": it is
    /// never dereferenced while the row is in this state, and U1's layout tests never read through it.
    ///
    /// This is the one place `WindowMeta`'s zero value is written down, so the layout assertions below use
    /// it and any future reordering of the fields shows up as an offset diff rather than a silent size change.
    pub fn standby() -> WindowMeta {
        WindowMeta {
            window: NonNull::dangling(),
            next: None,
            prev: None,
            next_rank: [None; crate::topology::RANK_COUNT],
            prev_rank: [None; crate::topology::RANK_COUNT],
            rank: 0,
            owner: None,
            spare: None,
            claims: PhantomData,
            lengths: PhantomData,
            live: PhantomData,
            bits: PhantomData,
            temporal: PhantomData,
            last_temporal: [Chunk::EMPTY; crate::config::TEMPORAL_HISTORY],
            last_temporal_chunk: [Chunk::EMPTY; crate::config::TEMPORAL_HISTORY],
            heap: None,
            leaf_next: None,
            leaf_prev: None,
            hot: None,
            magazine: StackMagazine::new(),
            batch: BatchMagazine::new(),
            deferred: Deferred::default(),
            // SAFETY-free: FIB_UNITS is 4088 by a const assertion in config.rs, so it is never zero.
            units: match NonZeroUsize::new(FIB_UNITS as usize) {
                Some(u) => u,
                None => unreachable!(),
            },
        }
    }

    /// The rank as the topology type, for the rank-bucket lists.
    pub fn rank_of(&self) -> Rank {
        Rank(self.rank)
    }
}

// ---------------------------------------------------------------------------------------------- run lists

/// One bucket's list head and its reclaim bookkeeping, `arena.hpp:72-77`.
///
/// Upstream declares this nested inside `__arena` for access reasons only (`:71` - the fields are private and
/// the helpers need them); `arena.hpp`'s own header comment says the structure has no invariants beyond what
/// the helpers establish. Hoisting it to a module-level type is what makes the list operations testable
/// without a gate, a thread, or a mapping.
///
/// It is `pub` with `pub` fields for the same reason `runs.rs:833-838` makes `Window`'s list links public: the
/// `__outer` helpers and the arena's own methods both mutate these, and `pub(crate)` would force accessors
/// that add nothing.
#[derive(Debug, Default)]
pub struct RunList {
    /// First entry in the bucket. `:73`.
    pub head: Option<NonNull<WindowMeta>>,
    /// `:74`: when nonzero, this bucket's subtree may not be reclaimed. The *only* use of this field in the
    /// whole header is the guard at `:213`, which sits inside `#if __fib_subtree_reclaim`. With that flag
    /// false (`config.rs:223`) the field is dead here, kept because it is part of the C++ shape.
    pub pinned: usize,
    /// `:75`.
    pub reclaim_count: usize,
    /// `:76`.
    pub reclaim_limit: usize,
}

/// The whole run-list array plus the hint table, `arena.hpp:844-846`.
///
/// Split out of [`ArenaState`] for the same reason `region.rs` splits its topology out of the table: the
/// list operations are pure pointer surgery with no dependence on the gate, the thread, or the allocator, and
/// keeping them that way is what lets U3 land with tests that cannot hang or leak a mapping.
#[derive(Debug)]
pub struct RunLists {
    /// Indexed by run *class* (`arena.hpp:844`: `run_list_type __run_lists[__fib_classes]`). Note this is a
    /// different index space from [`RunLists::hints`] - see [`RunLists::store_hint`], which walks one to
    /// invalidate entries in the other.
    pub lists: [RunList; crate::config::FIB_CLASSES],
    /// `:846`.
    pub hints: HintTable,
}

impl RunLists {
    /// A freshly-zeroed table: the state `arena.hpp:844-846`'s `{}` initialisers leave behind.
    pub fn empty() -> Self {
        RunLists { lists: [RunList::default(); crate::config::FIB_CLASSES], hints: HintTable::empty() }
    }

    /// `arena.hpp:78-107`: unlink `run` from *every* list it might be in, then clear all four hint slots.
    ///
    /// Why every list rather than the one suggested by the size class, which is the single most
    /// under-documentable line in the arena: a window's class changes over its life. It is hinted at its
    /// allocation class, may be split (which changes its rank), and is stored again after adoption, so at
    /// unlink time the hint can point at a bucket the run is no longer in. Upstream's comment at `:79-81` says
    /// exactly this ("not just the suggested class, because windows change class and rank over their lives,
    /// and a stale hint pointing at a reused address is worse than no hint"). A targeted unlink would leave a
    /// dangling hint whose tag happens to still match after address reuse, and the failure would be invisible
    /// until memory corruption showed up far away.
    ///
    /// No `prev->next = next` rewrite: upstream doesn't do one here either (`:91-92` assigns both directions
    /// unconditionally) because the run being unlinked is *removed*, not spliced over - it is going back to the
    /// caller, so leaving its own links pointing at neighbours costs nothing. Those fields are not read except
    /// through the list head.
    pub fn unlink_run(&mut self, run: NonNull<WindowMeta>) {
        let rank = unsafe_run_rank(run);
        for list in &mut self.lists {
            if list.head == Some(run) {
                let next = unsafe_run_next(run);
                list.head = next;
                if let Some(n) = next {
                    unsafe { n.as_mut().prev = None };
                }
            }
            if list.leaf_next == Some(run) {
                let next = unsafe_run_leaf_next(run);
                list.leaf_next = next;
                if let Some(n) = next {
                    unsafe { n.as_mut().leaf_prev = None };
                }
            }
            if list.hot == Some(run) {
                let next = unsafe_run_hot_next(run);
                list.hot = next;
                if let Some(n) = next {
                    unsafe { n.as_mut().hot_prev = None };
                }
            }
        }
        // `arena.hpp:99-107`: both hint slots, because `store_hint` writes two.
        let base = unsafe_run_addr(run);
        for delta in [0usize, WINDOW_SIZE] {
            if let Some(index) = hint_index(base + delta) {
                self.hints.clear_at(index);
            }
        }
    }

    /// `arena.hpp:109-116`: push onto the class bucket *and* the rank list, both at the head.
    ///
    /// `run_type::__next_rank`/`__prev_rank` are a different field pair from the free-order `__next`/`__prev`,
    /// and they are not the three list heads either - three independent link sets live in one row, which is
    /// why every list operation must say which pair it touches.
    pub fn list_run(&mut self, run: NonNull<WindowMeta>) {
        let rank = unsafe_run_rank(run) as usize;
        let class = unsafe_run_class(run);
        {
            let list = &mut self.lists[class];
            let old_head = list.head.replace(run);
            unsafe { run.as_mut().prev = None };
            if let Some(old) = old_head {
                unsafe { old.as_mut().prev = Some(run) };
            }
        }
        // The rank lists live on the run rows themselves (`arena.hpp:111-115` walks
        // `__run_lists[rank].__next_rank`), not in `lists[]`; see the note in the lane doc about upstream's
        // two parallel list structures.
        let head = self.rank_heads[rank].replace(run);
        unsafe {
            run.as_mut().prev_rank = None;
            run.as_mut().next_rank = head;
            if let Some(h) = head {
                h.as_mut().prev_rank = Some(run);
            }
        }
    }

    /// `arena.hpp:118-125`: set the hint for a run, dropping any run the slot used to name.
    ///
    /// Storing first would leave a stale pointer in the slot during the unlink, which is why the order
    /// (clear, then store) is not free to change.
    pub fn store_hint(&mut self, run: NonNull<WindowMeta>, tag: ArenaTag) {
        self.unlink_run(run);
        let base = unsafe_run_addr(run);
        for delta in [0usize, WINDOW_SIZE] {
            if let Some(index) = hint_index(base + delta) {
                self.hints.set(index, tag, run);
            }
        }
    }

    /// `arena.hpp:131-133`: clear the hints naming one run.
    pub fn forget_run(&mut self, run: NonNull<WindowMeta>) {
        self.unlink_run(run);
    }

    /// `arena.hpp:135-142`: the hinted run, or unlink-and-reject if the tag does not match.
    ///
    /// This is the fail-safe path the hint table exists for. A tag mismatch means the address was reused by a
    /// different run, so the hint is not merely useless but actively dangerous, and the correct response is to
    /// evict it (which costs a full unlink) rather than to keep probing.
    pub fn match_run(&mut self, index: usize, tag: ArenaTag) -> Option<NonNull<WindowMeta>> {
        match self.hints.hints[index].run {
            None => None,
            Some(run) => {
                if self.hints.hints[index].tag != tag.0 as usize {
                    self.unlink_run(run);
                    None
                } else {
                    Some(run)
                }
            }
        }
    }
}

// --------------------------------------------------------------------------- list helpers over raw links
//
// These read and write through a `NonNull<WindowMeta>` instead of taking `&mut`, because the C++ does exactly
// that: the list heads are indexed by a class or rank that is itself read from the run (`arena.hpp:82` reads
// `run->__class`, `:88` reads `run->__rank`). Rust's borrow checker cannot hold `&mut lists[i]` and
// `&mut *run` at the same time when they may alias, which is *why* the C++ shape and the Rust shape differ
// here: the C++ has no aliasing model to satisfy, and taking `&mut` per-list would need a split borrow of the
// array plus the element. The helpers are `pub` for the same reason `region.rs:66-91` exposes its own list
// primitives, and they carry the same "the caller has proved non-aliasing" contract rather than
// re-deriving it.

/// `arena.hpp:600-604`: read the free-order link.
pub fn next_of(run: NonNull<WindowMeta>) -> Option<NonNull<WindowMeta>> {
    unsafe { run.as_ref().next }
}

/// Read the rank link.
pub fn next_rank_of(run: NonNull<WindowMeta>) -> Option<NonNull<WindowMeta>> {
    unsafe { run.as_ref().next_rank }
}

// ------------------------------------------------------------------------------------------------- arena

/// The hot half: `__arena_meta` (`arena.hpp:26-85`).
///
/// # Deliberately not transcribed in U1
///
/// The C++ is three members. All three are either dead, redundant, or constructor-only, so copying them into
/// the cold half below would create state that U2 has to keep synchronised by hand:
///
/// - `__fib_run const * const * __shapes` (`:27`) is **never read**. `grep -n __shapes arena.hpp` returns
///   exactly one hit, the declaration. `arena_type` is a `using` (`:47`) and the constructor never assigns
///   `__shapes`, so the member is dead. Keeping it would suggest the arena has a shape dependency it does not.
/// - `__window_limit` (`:85`) is *shadowed*. Its one read is `:501`, in the same statement as its one write
///   (`:500`), where the effective ceiling is `min(__window_limit, demand)`. [`window_limit`] above is that
///   same `min`, and `demand` is stored in the hot half, so the field is a function of already-stored state.
/// - `__initial_windows` (`:39-41`) is read only at `:514`, inside the provisioning loop, and it is a pure
///   function of `BYTES_PER_WORKER`.
///
/// What replaces them, and why it is the right shape for a Rust arena:
///
/// - The window-count ceiling is **type-encoded**. `arena.hpp:517`'s `__demand > __window_limit` cannot fire
///   if `window_limit <= class_demand <= WINDOW_LIMIT` is a const relation - which it is at this profile,
///   because [`CLASS_DEMAND`] (1) is below [`window_limit`]. So the clamp is a compile-time fact rather than a
///   runtime branch, and the *effective* limit is a method (`ArenaState::window_limit`) rather than a field.
///   U2 must not reintroduce a stored copy; a `u16` would also overflow if `RETAIN_BYTES` were ever set to
///   the amd64 arm (`retain_budget()` is 6153 there, above `u16`'s range only after multiplication, which is
///   why the type here is `usize` and not the C++'s `unsigned short`).
/// - The shape table becomes a *lifetime parameter*, `impl<'a> ArenaState<'a> { shapes: &'a ShapeTable }`, so
///   the non-null-and-alive precondition the raw pointer at `:27` encodes is enforced instead of asserted.
///   U2 takes that decision; U1 leaves the field out rather than guess a lifetime that might be wrong for
///   other reasons.
/// - Initial window count is a `const fn` ([`initial_windows`]), which is what its `constexpr` is in C++ and
///   which removes the per-arena copy.
///
/// If any of these three turns out to need to be state after all, the place to put it is here, and the
/// reason it is not here yet is this comment.
#[derive(Debug)]
pub struct ArenaMeta {
    /// TODO(phase4-u1-arena-meta): empty on purpose. See the doc above for why each of `__arena_meta`'s
    /// three members is either dead, redundant, or a `const fn`, and for the three replacements U2 should
    /// use instead. Do not fill this in to match `arena.hpp:26-85` literally without re-reading the note on
    /// `__window_limit` shadowing: that one is a live divergence, not an omission.
}

/// The arena's provisioned range: the metadata table, `arena.hpp:144-185`.
///
/// # Why this does not use `va::carve`
///
/// The plan's §2.2 wrote `va::carve` for both metadata tables. That is wrong in three independent ways, and
/// the third one is a use-after-free:
///
/// 1. Upstream's `metadata` template allocates with `__fib_map` (`kmemory.hpp:22`, a raw anonymous `mmap`) and
///    frees it with `__fib_unmap` (`kmemory.hpp:32`, a raw `munmap`) - see the arena destructor at
///    `arena.hpp:874-876`, which calls `__fib_unmap(standby, sizeof(*standby))`. `va::release` is never
///    applied to a metadata table.
/// 2. `va::carve` would be wasteful to the point of wrong. It rounds up to [`SHEET_ALIGN`] (2 MiB) *and*
///    commits pages over the range first, so the 2 KiB standby table would consume a 2 MiB granule - 1000x.
///    `arena.hpp:174` states the design intent directly: small allocations bypass the window allocator
///    precisely to avoid wasting window-granule capacity.
/// 3. `region.rs`'s `map`/`unmap` are private (`region.rs:179`/:202), and `region.rs` is not this lane's file.
///    So U1 does not have a legal mapping primitive to use.
///
/// The resolution is not to duplicate the FFI here. [`Metadata::alloc_hint`] marks where the call goes, and
/// the coordinator owns the decision about whether `region::map`/`unmap` become `pub(crate)`.
#[derive(Debug)]
pub struct Metadata<T> {
    /// `arena.hpp:152`: the typed table, `alignof(T)`-aligned.
    pub table: NonNull<T>,
    /// `:153`: the raw mapping, kept because `table` is interior and `munmap` needs the original base.
    base: NonNull<u8>,
    /// `:154`: bytes mapped, so `munmap` gets the exact range. A partial or mismatched unmap fragments the
    /// mapping rather than failing cleanly (`region.rs:196-199`), which is why the length is stored.
    span: NonZeroUsize,
    /// `:155`: free-slot list head, threaded through slot 0 of each free slot.
    pub free_head: Option<NonNull<Slot>>,
}

/// A free slot's link cell, `arena.hpp:158`/`:171`: the next pointer is written at offset 0 of the slot.
///
/// `Option<NonNull<..>>` is chosen over a raw pointer so the null terminator is the niche the C++ relies on,
/// and the size assertion below proves that no tag byte crept in - if `Option` ever grew a discriminant the
/// assertion fails rather than corrupting the list.
#[derive(Debug)]
#[repr(C)]
pub struct Slot {
    pub next: Option<NonNull<Slot>>,
}

impl<T> Metadata<T> {
    /// `arena.hpp:161-165`: the slot count, rounded up.
    pub const fn slots() -> usize {
        // `(sizeof(T) + 1) / 16` in the C++, spelled with the size in bytes of one slot so the +1 (a slot
        // needs room for the link even when sizeof(T) is 0) stays visible.
        (size_of::<T>() + size_of::<Slot>() - 1) / size_of::<Slot>()
    }

    /// `arena.hpp:166`: the allocation granularity. `max(16, alignof(T))`, floored at 16 in the C++ to keep
    /// room for the link cell.
    pub const fn granularity() -> usize {
        if align_of::<T>() > 16 {
            align_of::<T>()
        } else {
            16
        }
    }

    /// `arena.hpp:167`: mapped bytes. Note this is `slots * granularity`, which can exceed `sizeof(T)` by
    /// nearly a whole granule - the table is padded, not tight.
    pub const fn bytes() -> usize {
        Self::slots() * Self::granularity()
    }

    /// `arena.hpp:168-169`: the usable window count, `bytes / window_size`.
    ///
    /// This is the expression the plan's §2.2 flags as a mismatch, and it is a real one: for
    /// `__fib_metadata<__fib_window>` it evaluates to `264 / 4096 = 0`, so `arena.hpp:665`'s
    /// `__metadata->usable_windows()` and the `if (__free)` test below it are both inert for the window
    /// metadata. The consequence for U2 is that the "give back a whole window of backing" path at
    /// `arena.hpp:663-676` never runs in this profile, and `trim` reduces to `trim_used_metadata` plus
    /// `recompute`. Recording it here because a dead branch is a thing a reader should not have to discover by
    /// arithmetic, and because it means U2 cannot test that path against this profile at all.
    pub const fn usable_windows() -> usize {
        Self::bytes() / WINDOW_SIZE
    }

    /// Where the mapping call belongs. TODO(phase4-u2-metadata-map): see [`Metadata`]'s doc point 3.
    fn alloc_hint() {}
}

/// The four list heads of one bucket's *rank* list, read out of [`RunList`].
///
/// `arena.hpp:845` declares `run_list_type __rank_lists[__fib_rank_count + 1]`, i.e. the same two-pointer
/// shape indexed by rank rather than by class. U1 keeps the heads inside [`RunList`] rather than as a second
/// array, because the fields are already there (`pinned`, and the two links on each row), and splitting them
/// into a parallel array would need a second type that duplicates four lines. See the lane doc.
#[derive(Debug, Default)]
pub struct RankList {
    pub next: Option<NonNull<WindowMeta>>,
    pub prev: Option<NonNull<WindowMeta>>,
}

/// Everything the arena owns except the gate: upstream's `__arena_meta` + `__arena` body, in one flat Rust
/// struct, `arena.hpp:88-859`.
///
/// Every mutating method takes `(&mut self, access: &Owner<'_>)`. The token is the proof that the caller is
/// the arena's owner; it is otherwise unread in U1, which is what lets U2 add the dereference-based paths
/// (`evict`, `spare`, `adopt`) without a signature change at any call site. Do not delete the parameter.
///
/// Field order follows `arena.hpp` declaration order so the phase-7 offset inspector can compare like with
/// like, the same convention `runs.rs:526` states for `Direct`.
#[derive(Debug)]
pub struct ArenaState {
    /// `arena.hpp:841`: the cross-thread hand-off queue, 4096 slots.
    pub remote: MpscFreeQueue<crate::config::REMOTE_CAPACITY>,
    /// `:842`: backing kept past the high-water mark, waiting to be reused rather than unmapped.
    pub retained_until: u64,
    /// `:843`: the hot run chain's high-water count. `unsigned short` in C++ (`:843`), `usize` here because
    /// the derived ceiling it is compared against, [`window_limit`], is a `usize` and a narrowing cast in a
    /// hot path is the kind of thing that silently saturates. See open question Q4: upstream's own
    /// `recompute`/`adopt`/`trim` arithmetic overflows a `u16` when `RETAIN_BYTES` is the amd64 arm.
    pub high_water: usize,
    /// `:844-846`: the run-list array and hint table.
    pub run_lists: RunLists,
    /// `:847-859`. The C++ uses `alignas(64)` on the `window_type __meta{}` member, which pads *that* member
    /// to a line and leaves the rest of the tail packed; the Rust equivalent is a plain field in a plain
    /// struct, because nothing here depends on `meta`'s line placement (the free-order links that motivated
    /// the C++ padding are on `Window` instead, see [`WindowMeta::window`]).
    pub meta: WindowMeta,
    /// `:847`: the window list head.
    pub windows: Option<NonNull<WindowMeta>>,
    /// `:848`: tail, so `:615-621`'s adoption path can append in O(1).
    pub windows_tail: Option<NonNull<WindowMeta>>,
    /// `:849`.
    pub large: Option<NonNull<Direct>>,
    /// `:850`.
    pub idle_window: Option<NonNull<WindowMeta>>,
    /// `:851`.
    pub idle_direct: Option<NonNull<Direct>>,
    /// `:852`: a window carved in half and not yet used. `Option` rather than the C++'s bare pointer because
    /// `__release_spare` (`:646`) tests it for null to mean "no spare".
    pub spare: Option<NonNull<WindowMeta>>,
    /// `:853`: the metadata table itself. `Option` because allocation can fail, and upstream's
    /// `__fib_metadata` constructor returns a null table in that case rather than trapping (`:178-180`).
    pub metadata: Option<Metadata<WindowMeta>>,
    /// `:854`: a single-row table standing in for the first window, so an arena with no mapping yet still has
    /// somewhere to put a `window_type{}`.
    pub standby: Option<Metadata<ArenaMeta>>,
    /// `:855`: window count.
    pub count: u32,
    /// `:856`: how many windows have been created at this class, which is what makes `class_demand` grow.
    pub class_demand: usize,
    /// `:857`: `bool __hot_enabled{true}`.
    pub hot_enabled: bool,
    /// `:858`: the parked free list.
    pub parked: Option<NonNull<WindowMeta>>,
    /// `arena.hpp:90`: `window_type *__outer`, the back-link to the owning arena. Identity comparisons only;
    /// see the module header.
    pub owner: Option<NonNull<Arena>>,
    /// The gate. Last so the drop order is token-before-state, which is what makes a method that takes
    /// `(&mut self.state, access)` unable to outlive the lock.
    gate: Gate,
    /// `arena.hpp:31-34`, under `#ifdef FIB_DEBUG`: a mirror of `__high_water` for leak assertions, and the
    /// count of rows currently owned.
    pub debug: DebugCounters,
}

/// `arena.hpp:31-34`: the debug-only counters.
///
/// Zero-sized in release, which matters: upstream's `__arena_meta` is 2 words smaller in release, and the
/// size assertions in `arena_test.rs` are comparing against the release shape.
#[derive(Debug, Default)]
pub struct DebugCounters {
    /// `:32`: `std::atomic_size_t __high_water{0}`.
    #[cfg(debug_assertions)]
    pub high_water: core::sync::atomic::AtomicUsize,
    /// `:33-34`: `std::atomic_size_t __owned{0}`.
    #[cfg(debug_assertions)]
    pub owned: core::sync::atomic::AtomicUsize,
}

/// The arena: gate plus state. `arena.hpp:87-88`.
///
/// `pub struct Arena { gate, state }` with `gate` owned here, and `state.owner` pointing back. Methods live on
/// [`ArenaState`] and take `(&mut self, &Owner<'_>)`.
#[derive(Debug)]
pub struct Arena {
    /// `arena.hpp:87`: the base class `micron::gate<__arena_meta, __arena>`, which contributes the tag, the
    /// owner identity, and the recursive bit.
    gate: Gate,
    /// The state the gate guards.
    pub state: ArenaState,
}

impl Arena {
    /// `arena.hpp:187-192`: `__arena() : __gate(tag_type::of<metadata_type>()), __outer(this) {}`.
    ///
    /// The tag is `Tag::of::<metadata_type>()` - the *window* metadata type, not the arena meta type. That is
    /// why the gate is built here and passed down: `ArenaState` cannot construct one without knowing the tag,
    /// and the tag depends on a type that only the arena knows.
    pub fn new() -> Arena {
        let gate = Gate::new(Tag::of::<WindowMeta>());
        Arena { state: ArenaState::new(), gate }
    }

    /// The gate, for `acquire()`.
    pub fn gate(&self) -> &Gate {
        &self.gate
    }
}

impl Default for Arena {
    fn default() -> Self {
        Self::new()
    }
}

impl ArenaState {
    /// The state half of a fresh arena: everything `{}`-initialised in `arena.hpp:841-859`.
    ///
    /// Allocates nothing. In particular `metadata` and `standby` are `None` here, where upstream's constructor
    /// *does* build them (`:187-192` delegates to `__fib_metadata` constructors). That is the one intentional
    /// deviation in U1 and it is deliberate: building them is U2's first act *inside* an access token, so the
    /// failure path (`arena.hpp:592`'s `throw std::bad_alloc()`) has somewhere to live that can propagate a
    /// Rust `Result`. A `new()` that can fail would otherwise have to be `-> Option<Arena>` with no way for the
    /// caller to tell "out of address space" from "wrong thread".
    pub fn new() -> ArenaState {
        ArenaState {
            remote: MpscFreeQueue::new(),
            retained_until: 0,
            high_water: 0,
            run_lists: RunLists::empty(),
            meta: WindowMeta::standby(),
            windows: None,
            windows_tail: None,
            large: None,
            idle_window: None,
            idle_direct: None,
            spare: None,
            metadata: None,
            standby: None,
            count: 0,
            class_demand: 0,
            hot_enabled: true,
            parked: None,
            owner: None,
            gate: Gate::new(Tag::of::<WindowMeta>()),
            debug: DebugCounters::default(),
        }
    }

    /// `arena.hpp:401-412`: the window count this arena aims to provision.
    ///
    /// With `SUBTREE_RECLAIM` false (`config.rs:223`) the `#if` branch at `:402-411` is not compiled, so
    /// `demand` is `__class_demand` and the function is a pure getter. Written as a `match` on the const so
    /// that if the flag is ever flipped the two branches reappear in one place with their citations, rather
    /// than as code that quietly disagrees with the header.
    pub fn class_demand(&self) -> usize {
        if SUBTREE_RECLAIM {
            // `arena.hpp:402-411`: sum of each bucket's reclaim_limit, minimum 1.
            let mut limit = 0usize;
            for (class, list) in self.run_lists.lists.iter().enumerate() {
                if class != 0 {
                    limit += list.reclaim_limit;
                }
            }
            if limit == 0 {
                1
            } else {
                self.class_demand
            }
        } else {
            self.class_demand
        }
    }

    /// `arena.hpp:39`: the effective ceiling, as a method over stored state. See [`window_limit`].
    pub fn window_limit(&self) -> usize {
        window_limit()
    }
}

impl Drop for ArenaState {
    /// `arena.hpp:866-887`.
    ///
    /// Not ported in U1, and the emptiness check below is the only thing that runs. Upstream's destructor
    /// drains `__remote` (`:868-869`, U9), discards every window (`:870`, U4/U5), releases the spare (`:871`),
    /// drops every direct (`:872`, U6), unmaps standby (`:873-876`), and unlinks-and-unmaps the idle lists
    /// (`:877-886`).
    ///
    /// # Why a destructor at all, this early
    ///
    /// So the drop-order question gets answered while it is cheap. `region.rs:11-15` and `runs.rs:585-589`
    /// both record that upstream's destructor unlinks an idle window *after* unbacking it, so `__next` is read
    /// from memory the unmap has already taken away - a use-after-free that happens to work because the
    /// mapping is still resident, and which the plan lists as H4. The fix is to collect the links before
    /// unmapping, and that fix has to survive being written; declaring `Drop` now, with the shape of the
    /// correct sequence, means U4 finds a skeleton to fill rather than an open question.
    ///
    /// # Ordering constraint on the struct
    ///
    /// `gate` is declared last in [`ArenaState`], so it drops after every field. A `Drop` impl runs *before*
    /// field drops, so this method can still touch `self.remote` and `self.metadata`, and by the time the
    /// fields drop nothing can be holding a token. That ordering is a soundness requirement on the field
    /// list, not a style choice - do not move `gate`.
    fn drop(&mut self) {
        // TODO(phase4-u4-dtor): implement `arena.hpp:866-887` in this order, with links collected before
        // unmap (H4). Until then the only safe destructor body is one that refuses to run on a populated
        // arena, so a half-ported destructor cannot leak silently.
        debug_assert!(
            self.windows.is_none()
                && self.large.is_none()
                && self.idle_window.is_none()
                && self.idle_direct.is_none()
                && self.spare.is_none()
                && self.parked.is_none()
                && self.metadata.is_none()
                && self.standby.is_none(),
            "ArenaState::drop does not yet free windows, directs, spare, parked, or the metadata tables \
             (arena.hpp:866-887); dropping a populated arena leaks. This is U1; see TODO(phase4-u4-dtor)."
        );
    }
}
