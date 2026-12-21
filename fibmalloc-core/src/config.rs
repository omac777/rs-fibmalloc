//! Compile-time riscv64 configuration profile.
//!
//! Upstream fibmalloc selects a profile in `src/config.hpp`: an explicit `ABCMALLOC_CONFIG_HEADER`,
//! else `__ABC_AMD64`, else `__ABC_EMBED`, else `config_amd64.hpp`. The `#else` arm means
//! `config_amd64.hpp` is the *generic default*, not an x86-specific one: it is the same file arm64
//! picks up, and it contains no x86-only constants. So this module is a riscv64 profile written for
//! RV, carrying over only the tuning values that are genuinely portable.
//!
//! The one place the architecture does show up is memory ordering, and that is a correctness
//! difference rather than a tuning one. See the module comment in [`crate::topology`] and the RVWMA
//! note in `docs-sam/fibmalloc-rust-port-design-sam.md`.

/// OS page size on the Milk-V Titan (UltraRISC UR-DP1000), measured on the board.
///
/// Upstream derives this from `sysconf(_SC_PAGESIZE)` (`__system_pagesize`). Fixing it as a `const`
/// is deliberate: `__fib_units` and every array size downstream depend on it, and the whole tree
/// topology is built at compile time from it. A runtime query would push all of that to lazy init.
/// Revisit if this port ever targets a board with 16 KiB or 64 KiB pages.
pub const PAGE_SIZE: usize = 4096;

/// Fibonacci allocation unit, in bytes (`fib_tree.hpp:15`). Equal to the page size on this profile.
pub const FIB_UNIT: usize = PAGE_SIZE;

/// Log2 of the window alignment, `config_fib.hpp:11-13`: 21 for a 64-bit target, 16 for 32-bit.
pub const SHEET_ALIGN_LOG2: u32 = if cfg!(target_pointer_width = "64") { 21 } else { 16 };

/// Window size in bytes, `config_fib.hpp:17`. 2 MiB on 64-bit, 64 KiB on 32-bit.
pub const SHEET_ALIGN: usize = 1usize << SHEET_ALIGN_LOG2;

/// Guard page inserted per window, `config_fib.hpp:40`.
///
/// Upstream gates this on `FIBMALLOC_GUARD_PAGES`, which defaults to
/// `__default_insert_guard_pages` (`config_amd64.hpp:177-180`, true unless overridden). Kept on: it is
/// what turns an out-of-bounds write into a fault instead of corruption of a neighbouring window.
pub const FIB_GUARD: usize = if GUARD_PAGES { PAGE_SIZE } else { 0 };

/// Whether windows are separated by an unmapped guard page.
pub const GUARD_PAGES: bool = true;

/// Units usable per window, `fib_tree.hpp:17`.
///
/// `(SHEET_ALIGN - FIB_GUARD) / FIB_UNIT` = `(2097152 - 4096) / 4096` = **511**. The 4096 bytes
/// surrendered to the guard is what keeps this below the 512 stated at `fib_tree.hpp:19`, and that
/// 512 bound is load-bearing twice over: it keeps `count <= 1023` inside a `u16` node id, and it keeps
/// no run above 128 slots, which is what sizes the per-run `live` array.
pub const FIB_UNITS: usize = (SHEET_ALIGN - FIB_GUARD) / FIB_UNIT;

/// Node id capacity: indices `0..=1022`, where 0 is the reserved nil sentinel.
///
/// The array must stay this long even though only `2*FIB_UNITS - root_count` = 1017 ids are ever
/// assigned. `fib_tree.hpp:271` reads `state[node.sibling]`, and `sibling` can be nil, so index 0 must
/// exist and read as "empty"; and `release` indexes up to 1022. Shrinking this to the live node count
/// turns a working sentinel into an out-of-bounds access.
pub const NODE_COUNT: usize = 2 * FIB_UNITS + 1;

/// Nil/sentinel node id, `fib_tree.hpp:18`. Every real id is in `1..=count`.
pub const FIB_NIL: u16 = 0;

/// Upper bound on rank, asserted at `fib_tree.hpp:63` and reached by the default topology.
pub const MAX_RANK_LIMIT: u8 = 12;

/// Request byte sizes for the four window shapes, `fib_tree.hpp:116`.
pub const LAYOUT_REQUEST_BYTES: [usize; 4] = [65536, 262144, 1048576, SHEET_ALIGN];

/// Virtual-address reservation handed to the window directory, `__va_reservation_size`
/// (`config_fib.hpp:29` <- `MICRON_ABC_VA_RESERVE_SIZE`, `:23` for 64-bit).
///
/// 256 GiB of *reserved* address space, not committed memory: the whole point of the reservation is that it is
/// `PROT_NONE` until a window carves a piece of it. Sized so `VA_FREE_GRANULES` comes out to a round 131072
/// sheet slots (`config_fib.hpp:34`), which is the length of the direct-mapped region directory.
pub const VA_RESERVATION_SIZE: usize = 256 << 30;

/// `__sheet_align_mask` (`config_fib.hpp:18`), the rounding mask for sheet-granule arithmetic.
pub const SHEET_ALIGN_MASK: usize = SHEET_ALIGN - 1;

/// `__va_free_granules` (`config_fib.hpp:34`): one directory slot per reservable sheet.
pub const VA_FREE_GRANULES: usize = VA_RESERVATION_SIZE / SHEET_ALIGN;

/// `__va_free_cap` (`config_fib.hpp:35`): the ceiling on simultaneously tracked free runs.
///
/// Upstream clamps this to 1024 only on 32-bit, where 1024 slots of run bookkeeping is a meaningful fraction
/// of the address space a process can hold; on 64-bit the cap is simply one run per granule. Releases beyond
/// the cap are dropped, which leaks address space back to the bump pointer rather than reusing it.
pub const VA_FREE_CAP: usize =
    if size_of::<usize>() == 4 && VA_FREE_GRANULES > 1024 { 1024 } else { VA_FREE_GRANULES };

/// Precise-class boundary, `__class_precise` (`config_amd64.hpp:43` shift, `:50` value). Named because
/// `total_usage_of_class` searches it (`arena.hpp:1173`); it is *not* a `runs::tier` boundary - the tier
/// function has no precise slot, which `arena.rs:855`-`:860` records, so the two orderings differ.
pub const CLASS_PRECISE: usize = 1 << 8;

/// Largest allocation the class system recognises, `__class_huge` (`config_amd64.hpp:54`, shift `:47`).
/// Shared by all three config profiles (amd64, embed, enterprise all use shift 18).
pub const CLASS_HUGE: usize = 1 << 18;

/// Header offset ahead of the user pointer, `__hdr_offset` (`metadata.hpp:53`).
///
/// Upstream derives this as `sizeof(micron::simd::i256)`, which is a type that cannot exist on riscv64 (the
/// build dies at `simd/types.hpp:14`, "no SIMD type backend matched"). The value 32 is nevertheless settled
/// rather than guessed: the upstream `static_assert` passes for x86_64 (`__m256i`) and aarch64
/// (`int32x4x2_t`), both 32 bytes. See docs-sam/fibmalloc-micron-dependency-sam.md section 6.
pub const HDR_OFFSET: usize = 32;

/// Redzone width when redzones are enabled, `__default_redzone_size` (`config_amd64.hpp:236`).
/// Off by default, so `HEAD` collapses to `DIAGNOSTIC` in the shipped profile.
pub const REDZONE_SIZE: usize = 16;

/// `__fib_max_run` (`fib_runs.hpp:14`): the largest block a single window can serve, in bytes.
///
/// Written as a literal rather than `TOPOLOGY.sizes[TOPOLOGY.max_rank] * FIB_UNIT`, because `config` sits below
/// `topology` in the dependency order and cannot name its tables. The equality is checked in the other direction
/// instead: `sizes_is_the_shifted_fibonacci_sequence` in `topology_test` asserts
/// `FIB_MAX_RUN == sizes[max_rank] * FIB_UNIT`, so if the Fibonacci table ever stops agreeing with this literal,
/// that test fails rather than the two silently disagreeing.
pub const FIB_MAX_RUN: usize = 377 * FIB_UNIT;

/// `__fib_direct_limit` (`fib_runs.hpp:15`): allocations at or above this bypass the buddy tree and get their
/// own window. `min(FIB_MAX_RUN, CLASS_HUGE)`, which on this profile resolves to `CLASS_HUGE`: the tree could
/// in principle serve up to 1.5 MiB, but nothing that large reaches it through the class system.
pub const FIB_DIRECT_LIMIT: usize = if FIB_MAX_RUN < CLASS_HUGE { FIB_MAX_RUN } else { CLASS_HUGE };

/// `__fib_diagnostic` (`fib_runs.hpp:16`): header space reserved for the doctor. Doctor is off by default
/// (`config_fib.hpp:108-112`), so this is 0 in the shipped profile. Doctor is also one of the twelve switches of
/// [`HOT_ENABLED`] and the arena reads it nowhere else (`arena.hpp` mentions it only at `:79`).
pub const FIB_DIAGNOSTIC: usize = if DOCTOR { HDR_OFFSET } else { 0 };

/// `__fib_rz` (`fib_runs.hpp:17`): redzone, off by default (`config_amd64.hpp:228-232`).
pub const FIB_RZ: usize = if REDZONE { REDZONE_SIZE } else { 0 };

/// `__fib_head` (`fib_runs.hpp:18`): bytes of header preceding the user pointer on every run.
pub const FIB_HEAD: usize = FIB_DIAGNOSTIC + FIB_RZ;

/// Doctor build switch, `__fib_doctor` (`config_fib.hpp:108-112`): on only with `ABCMALLOC_DOCTOR_HELP`.
/// Sizes [`FIB_DIAGNOSTIC`] (`fib_runs.hpp:16`) and is the first term of [`HOT_ENABLED`] (`arena.hpp:79`).
pub const DOCTOR: bool = false;

/// Redzone build switch, `__default_redzone` (`config_amd64.hpp:228-232`): on only with `MICRON_ABC_REDZONE`.
/// Besides sizing [`FIB_RZ`], it is a term of [`HOT_ENABLED`] (`arena.hpp:80`) and is read three more times in
/// `arena.hpp` (`:734`, `:844`, `:1195-1196`).
pub const REDZONE: bool = false;

/// Batched run magazines, `__fib_run_batch` (`config_fib.hpp:84` from `FIBMALLOC_RUN_BATCH`, defaulting to 0 at
/// `:56-58`). Off selects `__fib_magazine<false>`, a 48-deep LIFO stack of cached slots; on selects the
/// single-word batch form. Upstream's switch is a preprocessor define, so the Rust equivalent is a cargo feature
/// rather than a runtime option, and this constant simply reads it. See `runs::Magazine`.
pub const RUN_BATCH: bool = cfg!(feature = "run-batch");

/// Thread safety, `__default_multithread_safe` (`config_amd64.hpp:83-89`). The upstream switch is false only when
/// the build is freestanding *and* `MICRON_ABC_MT` is undefined, and `config_amd64.hpp:24` defines `MICRON_ABC_MT`
/// unconditionally, so the arm cannot fire in a hosted build. `fibmalloc-core` is a `no_std` *library* but it
/// targets a hosted Linux process and links libc for mmap, so this is true. It is not a cargo feature the way
/// `RUN_BATCH` is: `RUN_BATCH` changes struct layouts, whereas this only gates whether the spin loops and fences
/// in `__fib_gate` are compiled at all, and turning it off would hand out unsynchronised arenas to a process that
/// can have several threads. A const assertion below pins the consequence that matters.
pub const MULTITHREAD_SAFE: bool = true;

/// Small/medium/large/huge class boundaries, `__class_small` .. `__class_huge` (`config_amd64.hpp:44-54`).
/// All three upstream profiles use the same shifts (9/12/15/18), so these carry over to riscv64 unchanged.
/// `__fib_tier` (`fib_runs.hpp:317`) is the only consumer that reads all four.
pub const CLASS_SMALL: usize = 1 << 9;
/// Second boundary; see [`CLASS_SMALL`].
pub const CLASS_MEDIUM: usize = 1 << 12;
/// Third boundary; see [`CLASS_SMALL`].
pub const CLASS_LARGE: usize = 1 << 15;

/// `__fib_classes` (`config_fib.hpp:86`): the number of size classes, one per 32-byte step up to a page.
pub const FIB_CLASSES: usize = 129;

/// Slot count in a run's liveness array. Upstream writes the literal `128` at four places in
/// `fib_runs.hpp` (`:77`, `:116`, `:134`, and `slots` clamping in `arena.hpp:447`) rather than naming
/// `__fib_classes`; the two agree at 128 and this port names the constant once so the coupling is visible.
pub const RUN_SLOTS: usize = 128;

/// Entries in the size-to-class table, `fib_runs.hpp:24`. The table is indexed by `(n - 1) / 32` for requests
/// below one page, so 128 buckets cover 1..=4096 bytes exactly; `FIB_CLASSES` is 129 because class 0 is the
/// unused sentinel, which is why the two numbers differ by one rather than being equal.
pub const CLASS_TABLE_ENTRIES: usize = 128;

/// Cached-slot depth for the non-batching magazine, `__fib_magazine<false>::depth` (`fib_runs.hpp:188`).
pub const MAGAZINE_DEPTH: usize = 48;

// ---------------------------------------------------------------------------
// Arena lane (`arena.rs`, sub-units U1 and U3): the five provisioning values of `config_fib.hpp:42-94`, the twelve
// switches `hot_enabled` conjoins at `arena.hpp:79-82`, and `__fib_subtree_reclaim`, which the arena branches on
// separately at `arena.hpp:283`.
//
// Two headers are in play and they are not interchangeable. The `__fib_*` names below come from `config_fib.hpp`,
// which `config.hpp:37` includes unconditionally after the target profile. The `__default_*` switches come from
// `config_amd64.hpp`, which `config.hpp:29-35` selects both for `__ABC_AMD64` and for the generic `#else` arm, so
// it is the profile this port follows. Every `FIBMALLOC_*` and `MICRON_ABC_*` macro is taken at its `#ifndef`
// default because this build passes no `-D` for any of them: the values below are upstream's defaults read off
// the header, not choices made here.
//
// Where an upstream formula divides by `__fib_units * __fib_unit` it is ported as `FIB_UNITS * FIB_UNIT`, not as
// `SHEET_ALIGN`. The two differ by one guard page (`fib_tree.hpp:17` subtracts `__fib_guard` before dividing), and
// they give the same quotient at every budget this profile actually ships, so the wrong one would pass every test
// here. See WINDOW_LIMIT.
// ---------------------------------------------------------------------------

/// `__fib_bytes_per_worker` (`config_fib.hpp:81` from `FIBMALLOC_BYTES_PER_WORKER`, defaulting to 0 at
/// `config_fib.hpp:46-48`): bytes of mapped capacity each worker pre-provisions at startup. Zero means no budget,
/// which is what makes `initial_windows` (`arena.hpp:39`) collapse to 1 and leaves the arena on the grow-on-demand
/// window ladder instead of starting at a full window.
pub const BYTES_PER_WORKER: usize = 0;

/// `__fib_retain_bytes` (`config_fib.hpp:82` from `FIBMALLOC_RETAIN_BYTES_PER_WORKER`, `config_fib.hpp:49-55`):
/// how much extra full-window backing a hot worker may keep past its high-water mark instead of trimming it. The
/// upstream arms are 24 MiB under `__micron_arch_amd64` (`:50-51`) and 0 for every other architecture (`:52-54`);
/// this port takes the 0 arm, which makes `retain_budget` (`arena.hpp:40`) zero and collapses `window_limit`
/// (`arena.hpp:83`) to the unretained form. Whether the non-amd64 arm is right for riscv64 is an arena decision,
/// not a fact, so it is written up as open question Q1 in docs-sam/fibmalloc-arena-config-sam.md rather than
/// silently resolved.
pub const RETAIN_BYTES: usize = 0;

/// `__fib_hint_count` (`config_fib.hpp:83` from `FIBMALLOC_RUN_HINT_COUNT`, defaulting to `256u` at
/// `config_fib.hpp:62-64`): entries in the arena's direct-mapped page-to-run hint table (`arena.hpp:60-61`).
/// `hint_index` masks with `hint_count - 1` (`arena.hpp:68`), so the value must stay a positive power of two;
/// upstream asserts exactly that at `config_fib.hpp:68-69` and the const block below reproduces the assert.
pub const HINT_COUNT: usize = 256;

/// `__fib_class_demand` (`config_fib.hpp:87` from `FIBMALLOC_CLASS_DEMAND`, `config_fib.hpp:70-74`): slots to
/// pre-provision per size class, indexed by granted bytes / 32, `README.md:214` (upstream). The default is
/// the empty brace initialiser `{ }`, which value-initialises all `__fib_classes` elements to zero; the Rust form
/// of that same default is an explicit zeroed array, one element per class (`FIB_CLASSES` = 129).
pub const CLASS_DEMAND: [usize; FIB_CLASSES] = [0; FIB_CLASSES];

/// `__fib_provisioned` (`config_fib.hpp:89-94`): whether this build pre-provisions anything, which upstream
/// computes as a `constexpr` lambda over the two inputs immediately above, returning true if the byte budget is
/// nonzero or any class demand is nonzero. The three arena sites that branch on it are `next_layout`, which starts
/// at 3 instead of 0 (`arena.hpp:30`), the reclaim exclusion for a provisioned class (`arena.hpp:235-236`), and
/// the fill loop that drives `hint_filled` toward the class demand (`arena.hpp:943`, `:946`).
pub const PROVISIONED: bool = BYTES_PER_WORKER != 0 || const_any_nonzero(&CLASS_DEMAND);

/// Worker provisioning arithmetic behind [`PROVISIONED`]: the `for` loop of `config_fib.hpp:91-93`, spelled as a
/// `const fn` because `Iterator::any` is not usable in a const context here.
const fn const_any_nonzero(values: &[usize]) -> bool {
    let mut index = 0;
    while index < values.len() {
        if values[index] != 0 {
            return true;
        }
        index += 1;
    }
    false
}

/// Stats collection, `__default_collect_stats` (`config_amd64.hpp:204-208`): true only when `MICRON_ABC_STATS` is
/// defined. It is not: the only occurrence of that macro under upstream `src/` is the `#if defined` at `:204` itself,
/// unlike the switches above that the profile `#define`s for itself, so the `#else` arm at `:206-207` is what
/// compiles. Turns on the per-class counters the reporting API reads, which means every allocation touches shared
/// stats, so `arena.hpp:79` rules the hot path out whenever it is on.
pub const COLLECT_STATS: bool = false;

/// Per-class free caches, `__default_per_class_free_cache` (`config_amd64.hpp:96`): upstream derives it rather
/// than setting it, namely `__default_persistent_mode ? false : true`, because a cached slot would let another
/// allocation reuse a persistent address (`config_amd64.hpp:95`). With persistent mode off it is on. It is written
/// here as the same derivation so flipping [`PERSISTENT_MODE`] moves it the way `config_amd64.hpp:189-190` requires
/// instead of leaving two switches that contradict each other; `!PERSISTENT_MODE` is that conditional reduced.
/// Backs `recent[]` (`arena.hpp:78`).
pub const PER_CLASS_FREE_CACHE: bool = !PERSISTENT_MODE;

/// Persistent mode, `__default_persistent_mode` (`config_amd64.hpp:36-40`): true only with `MICRON_ABC_PERSISTENT`.
/// Upstream's own warning at `config_amd64.hpp:35` is the reason it is incompatible with the hot path: persistent
/// allocations keep their addresses even after free, so no grant can be recycled through a cache or a last slot.
pub const PERSISTENT_MODE: bool = false;

/// Laundering, `__default_launder` (`config_amd64.hpp:78-79`): "allow repeated grants at the same address". Off.
/// It is one of three switches `config_amd64.hpp:185-190` cross-checks against persistent mode.
pub const LAUNDER: bool = false;

/// Zero-fill grants on allocation, `__default_zero_on_alloc` (`config_amd64.hpp:192-195`, defaulting to false via
/// `MICRON_ABC_ZERO_ON_ALLOC` at `:193`). A hot grant must not be scrubbed, because the point of the path is to
/// hand back a slot whose state was already written by the previous occupant's release path.
pub const ZERO_ON_ALLOC: bool = false;

/// Zero-fill on release, `__default_zero_on_free` (`config_amd64.hpp:196-199`, defaulting to false via
/// `MICRON_ABC_ZERO_ON_FREE` at `:197`): wipe freed bytes so a stale read sees zeros. Layout-impacting, not merely
/// behavioural: it is one of the three terms of the `__fib_claims` template argument at `fib_runs.hpp:97`, and the
/// true specialisation (`fib_runs.hpp:76-77`) adds `usize sizes[128]` to `__fib_deferred`. See [`FULL_ON_FREE`] for
/// how this port handles that, and harden.hpp's exclusivity assert below.
pub const ZERO_ON_FREE: bool = false;

/// Poison-fill on release, `__default_poison_on_free` (`config_amd64.hpp:220-223`, defaulting to false via
/// `MICRON_ABC_POISON_ON_FREE` at `:221`), "fill released bytes to expose stale reads" (`config_amd64.hpp:224`) with
/// `__default_poison_byte` = 0x7B (`config_amd64.hpp:226`). Layout-impacting through `__fib_claims` like
/// [`ZERO_ON_FREE`].
pub const POISON_ON_FREE: bool = false;

/// Sweep the whole run on every release, `__default_full_on_free` (`config_amd64.hpp:200`): false. It is the
/// alternative to counting frees between sweeps (`config_amd64.hpp:98-99`, `__default_tombstone_sweep_interval`
/// `= 64` at `:100`), and doing it per free is what the hot path cannot afford.
///
/// The one switch of the twelve whose port is a known compromise. `__default_full_on_free` is a term of
/// `__fib_claims<__default_zero_on_free || __default_poison_on_free || __default_full_on_free>` (`fib_runs.hpp:97`),
/// the member `__fib_deferred::claimed` (`fib_runs.hpp:92-98`), and the true specialisation carries
/// `usize sizes[128]` (`fib_runs.hpp:76-77`). So it changes a struct layout, which by this module's rule wants a
/// cargo feature rather than a const. It is a const anyway because that is what the tree already does for the
/// structurally identical case: [`REDZONE`] below is `pub const false` while `__default_redzone` is the template
/// argument of `__fib_lengths` (`fib_runs.hpp:143`), whose true specialisation carries `u16 requested[128]`
/// (`fib_runs.hpp:115-116`, 256 bytes). `runs::Lengths` and `runs::Claims` likewise model the erased instantiation,
/// with the enabled form documented in comments rather than compiled (`runs.rs`, the `Lengths` and `Claims` types).
/// Turning any of the three on is therefore a change to `runs::Claims` as well as to this const, and Q3 in
/// docs-sam/fibmalloc-arena-config-sam.md asks whether to promote `REDZONE` and these three to features together.
pub const FULL_ON_FREE: bool = false;

/// Heap sanitising, `__default_sanitize` (`config_amd64.hpp:201`): false, so
/// `__default_sanitize_with_on_alloc` (`config_amd64.hpp:202`) never applies.
pub const SANITIZE: bool = false;

/// OOM sampling, `__default_oom_enable` (`config_amd64.hpp:158`): false, "samples system memory periodically". The
/// rest of the OOM knobs live at `config_amd64.hpp:159-162` and are inert while this is off.
pub const OOM_ENABLE: bool = false;

/// Subtree reclaim, `__fib_subtree_reclaim` (`config_fib.hpp:85` from `FIBMALLOC_SUBTREE_RECLAIM`, defaulting to 0
/// at `config_fib.hpp:59-61`, asserted 0-or-1 at `:67`). Not one of [`HOT_ENABLED`]'s twelve, but the arena reads it
/// directly: `arena.hpp:283` is `if constexpr ( __fib_subtree_reclaim )` guarding `reclaim_subtree(*w, rank)`, the
/// fallback inside `reclaim_for` for when a whole window cannot be reclaimed because a live or protected run is in
/// the way, `README.md:231` (upstream) as `FIBMALLOC_SUBTREE_RECLAIM`; off keeps `reclaim_for` whole-window.
/// A const rather than a cargo feature because, unlike [`FULL_ON_FREE`], it selects no specialisation and sizes no
/// struct member: it only discards one branch, so nothing downstream changes layout if it is flipped.
pub const SUBTREE_RECLAIM: bool = false;

/// Tombstone large runs, `__tombstone_large` (`config_amd64.hpp:173`): true. Together with
/// [`TOMBSTONE_HUGE`] this is the only pair of the five `__tombstone_*` tiers the arena ever reads -
/// `arena.hpp:815` is the single consumer across the whole `src/` tree, so unlike the twelve
/// `hot_enabled` switches these select no specialisation and change no layout. A quarantined run is
/// one whose memory is held back from reuse rather than returned to the tree, which is how a freed
/// large block stops being immediately reallocated at the same address.
pub const TOMBSTONE_LARGE: bool = true;

/// Tombstone huge runs, `__tombstone_huge` (`config_amd64.hpp:174`): true, the same tier test as
/// [`TOMBSTONE_LARGE`] one rank higher. `__tombstone_precise`, `__tombstone_small` and
/// `__tombstone_medium` are false at `:170-:172` and are not ported, because no `arena.rs` site
/// branches on them; the derived `__default_tombstone` (`:175-:176`) is likewise unread outside the
/// config headers.
pub const TOMBSTONE_HUGE: bool = true;

/// The single source of truth for `__arena`'s `hot_enabled` (`arena.hpp:79-82`): whether the arena may use the
/// fast reuse paths at all. Upstream conjoins exactly twelve switches, in this order: `!__fib_doctor`,
/// `!__default_collect_stats`, `__default_per_class_free_cache`, `!__default_persistent_mode`, `!__default_launder`,
/// `!__default_redzone`, `!__default_zero_on_alloc`, `!__default_zero_on_free`, `!__default_poison_on_free`,
/// `!__default_full_on_free`, `!__default_sanitize`, `!__default_oom_enable`. Ten of the twelve are added here;
/// `DOCTOR` and `REDZONE` already existed.
///
/// This is spelled once as a named const rather than inline at each use because `arena.hpp` reads it in 22 places
/// (`:83`, `:151`, `:156`, `:197`, `:312`, `:388`, `:393`, `:406`, `:455`, `:512`, `:520`, `:544`, `:589`, `:892`,
/// `:917`, `:959`, `:991`, `:1012`, `:1029`, `:1235`, `:1384`, `:1484`; counted with `grep -c hot_enabled` = 23
/// including the declaration), so twelve terms repeated at each site could
/// drift from each other. It gates `window_limit` (`arena.hpp:83`) and therefore the whole retention and spill
/// policy, so a wrong value silently changes how many windows the arena keeps rather than failing loudly.
/// `hot_enabled_is_the_twelve_switch_conjunction` pins the ordering and the polarities against the upstream text.
pub const HOT_ENABLED: bool = !DOCTOR
    && !COLLECT_STATS
    && PER_CLASS_FREE_CACHE
    && !PERSISTENT_MODE
    && !LAUNDER
    && !REDZONE
    && !ZERO_ON_ALLOC
    && !ZERO_ON_FREE
    && !POISON_ON_FREE
    && !FULL_ON_FREE
    && !SANITIZE
    && !OOM_ENABLE;

/// `initial_windows` (`arena.hpp:39`): the window count an arena starts with. Upstream writes
/// `__fib_bytes_per_worker ? 1 + (__fib_bytes_per_worker - 1) / (__fib_units * __fib_unit) : 1`. The divisor is
/// `__fib_units * __fib_unit`, which is *not* `__sheet_align`: `fib_tree.hpp:17` defines
/// `__fib_units = (__fib_window_bytes - __fib_guard) / __fib_unit`, so the product is the window less its guard,
/// `SHEET_ALIGN - FIB_GUARD` = 511 * 4096 = 2093056, one guard page short of `SHEET_ALIGN` = 2097152. Written as
/// `FIB_UNITS * FIB_UNIT` here so the transcription is term for term against the C++ rather than an approximation
/// that happens to agree at the shipped zero budget. With no byte budget this is 1.
pub const INITIAL_WINDOWS: usize =
    if BYTES_PER_WORKER != 0 { 1 + (BYTES_PER_WORKER - 1) / (FIB_UNITS * FIB_UNIT) } else { 1 };

/// `retain_budget` (`arena.hpp:40`): the name the arena uses for [`RETAIN_BYTES`] inside itself.
pub const RETAIN_BUDGET: usize = RETAIN_BYTES;

/// `window_limit` (`arena.hpp:83`): the ceiling on windows one arena may hold. Upstream writes
/// `initial_windows + 8 + (hot_enabled ? retain_budget / (__fib_units * __fib_unit) : 0)`. The eight are the head
/// room for the spare, the next window and the growth ladder, and they are not conditioned on `hot_enabled`.
/// The divisor is `FIB_UNITS * FIB_UNIT` (2093056), the usable span of a window, not `SHEET_ALIGN` (2097152) which
/// counts the guard page; see [`INITIAL_WINDOWS`] for the derivation from `fib_tree.hpp:17`. The two quotients
/// coincide at the shipped zero budget and also at the amd64 24 MiB arm (both give 12), which is why a wrong
/// denominator would not have failed anything here; they are not identically equal, first parting company at 511
/// MiB, so `window_limit_denominator_is_the_usable_span` pins the divisor and the arithmetic separately rather than
/// trusting the coincidence.
pub const WINDOW_LIMIT: usize =
    INITIAL_WINDOWS + 8 + if HOT_ENABLED { RETAIN_BUDGET / (FIB_UNITS * FIB_UNIT) } else { 0 };

// Upstream's static_asserts on the reservation, config_fib.hpp:30-32, as compile-time checks. These are facts
// about constants, so a const block is both cheaper and stronger than a test: a profile that breaks them does
// not build.
const _: () =
    assert!(VA_RESERVATION_SIZE >= SHEET_ALIGN, "reservation must be at least one sheet granule");
const _: () = assert!(
    VA_RESERVATION_SIZE & SHEET_ALIGN_MASK == 0,
    "reservation must be a whole multiple of the granule"
);
// The head layout collapses only because both diagnostic switches are off; flipping either must change FIB_HEAD
// rather than be quietly ignored, and these asserts document which profile is actually shipped.
const _: () = assert!(!DOCTOR, "doctor is off in the shipped riscv64 profile");
const _: () = assert!(!REDZONE, "redzones are off in the shipped riscv64 profile");
// Why FIB_DIRECT_LIMIT is a min() at all: the tree's own maximum run is larger than the class cap, so the
// class system is what decides, and the limit must still leave room for a whole window above it.
const _: () =
    assert!(FIB_MAX_RUN > CLASS_HUGE, "max run exceeds the class cap, so min() picks the cap");
const _: () =
    assert!(FIB_DIRECT_LIMIT < SHEET_ALIGN, "a direct run is smaller than a whole window");

const _: () =
    assert!(FIB_UNITS <= 512, "fib_tree.hpp:19: 512 bounds node ids and per-run slot arrays");
const _: () =
    assert!(SHEET_ALIGN > FIB_GUARD, "fib_tree.hpp:19: the guard must not consume the window");
const _: () =
    assert!(PAGE_SIZE == 4096, "the topology was derived for 4 KiB pages; re-derive if not");
// `expedited` in `__fib_gate` is `__default_multithread_safe && membarrier(...) == 0`, so with threading off the
// gate degenerates to nothing and every fence in it would be dead code. Asserting the pairing keeps the gate's
// implementation honest about which arm it is writing for.
const _: () =
    assert!(MULTITHREAD_SAFE, "arena hands out per-thread state; threading cannot be off");
// config_fib.hpp:68-69 on the hint table: `hint_index` masks with `hint_count - 1` (arena.hpp:68), so a value that
// is not a positive power of two silently aliases half the table rather than failing.
const _: () = assert!(HINT_COUNT > 0, "config_fib.hpp:68: the hint table cannot be empty");
const _: () = assert!(
    HINT_COUNT & (HINT_COUNT - 1) == 0,
    "config_fib.hpp:69: hint count must be a power of two"
);
// config_fib.hpp:65's assert (that the retain macro fits a usize) has no Rust analogue and is not ported: the
// constant is already a `usize`, so the range check upstream needs against a preprocessor token is unfalsifiable
// here. The same goes for `FIBMALLOC_RUN_BATCH == 0 || == 1` at :66, which is a bool in Rust by construction. The
// one at :67 on `FIBMALLOC_SUBTREE_RECLAIM` is different in kind: `__fib_subtree_reclaim` (`config_fib.hpp:85`) is
// not one of hot_enabled's twelve, but it *is* read by the arena at `arena.hpp:283`, so it is a real gap in this
// table rather than an unportable assert. It is written up as open question Q2 instead of being invented here.
// fib_runs.hpp:52-59, the shape check on the demand table. The whole array is zero in the default profile, so both
// arms hold trivially; they are asserted so that a profile which fills the table cannot index past `FIB_CLASSES`
// and cannot provision class 0, which is the unused sentinel (see CLASS_TABLE_ENTRIES).
const _: () =
    assert!(CLASS_DEMAND.len() == FIB_CLASSES, "config_fib.hpp:87: one demand entry per class");
const _: () =
    assert!(CLASS_DEMAND[0] == 0, "fib_runs.hpp:54: class 0 is the sentinel, it has no slots");
// config_amd64.hpp:185 and :189, the two persistent-mode incompatibilities that bear on the arena. (:187's
// third term, __default_self_cleanup, is not one of hot_enabled's twelve and is not ported here.) Upstream derives
// PER_CLASS_FREE_CACHE from PERSISTENT_MODE instead of asserting against it, so this port carries the derivation
// and these two asserts can only fire if that derivation is edited away.
const _: () = assert!(
    !(PERSISTENT_MODE && LAUNDER),
    "config_amd64.hpp:185: persistent mode cannot launder addresses"
);
const _: () = assert!(
    !(PERSISTENT_MODE && PER_CLASS_FREE_CACHE),
    "config_amd64.hpp:189: persistent mode requires the per-class free cache off"
);
// The shipped profile is the plain cached one, which is what makes hot_enabled true. Each of the twelve is pinned
// individually below so a flip names itself in the build error rather than only showing up as HOT_ENABLED == false.
const _: () = assert!(!COLLECT_STATS, "collect_stats is off in the shipped riscv64 profile");
const _: () =
    assert!(PER_CLASS_FREE_CACHE, "the per-class free cache is on in the shipped riscv64 profile");
const _: () = assert!(!PERSISTENT_MODE, "persistent mode is off in the shipped riscv64 profile");
const _: () = assert!(!LAUNDER, "laundering is off in the shipped riscv64 profile");
const _: () = assert!(!ZERO_ON_ALLOC, "zero-on-alloc is off in the shipped riscv64 profile");
const _: () = assert!(!ZERO_ON_FREE, "zero-on-free is off in the shipped riscv64 profile");
const _: () = assert!(!POISON_ON_FREE, "poison-on-free is off in the shipped riscv64 profile");
const _: () = assert!(!FULL_ON_FREE, "full-on-free is off in the shipped riscv64 profile");
const _: () = assert!(!SANITIZE, "sanitising is off in the shipped riscv64 profile");
const _: () = assert!(!OOM_ENABLE, "oom sampling is off in the shipped riscv64 profile");
// config_fib.hpp:67 constrains FIBMALLOC_SUBTREE_RECLAIM to 0 or 1, which a Rust bool carries by construction, so
// the assert has no analogue. Pinned at its default the way the twelve are, so flipping it is a deliberate edit.
const _: () = assert!(!SUBTREE_RECLAIM, "subtree reclaim is off in the shipped riscv64 profile");
const _: () = assert!(HOT_ENABLED, "the shipped profile takes the hot arena path");
// harden.hpp:253 and :257, the two exclusivity rules among the sanitising switches. The first is
// `!(__default_zero_on_alloc and __default_sanitize)`: zero fills with 0x00 where sanitize fills with
// __default_sanitize_with_on_alloc, so upstream tells the builder to pick one. The second is
// `(zero_on_free + full_on_free + poison_on_free) <= 1`, which matters here because all three are terms of the same
// `__fib_claims` template argument (`fib_runs.hpp:97`) and turning on two of them would not compose.
const _: () = assert!(
    !(ZERO_ON_ALLOC && SANITIZE),
    "harden.hpp:253: zero-on-alloc and sanitize both fill, pick one"
);
const _: () = assert!(
    (ZERO_ON_FREE as u32) + (FULL_ON_FREE as u32) + (POISON_ON_FREE as u32) <= 1,
    "harden.hpp:257: zero/full/poison-on-free are mutually exclusive"
);
// Defaults, not assertions of intent: BYTES_PER_WORKER is 0 upstream (config_fib.hpp:46-48), so the arena starts
// unaugmented, and PROVISIONED follows from that plus the empty demand table.
const _: () =
    assert!(BYTES_PER_WORKER == 0, "config_fib.hpp:47: no byte budget in the default profile");
const _: () = assert!(
    !PROVISIONED,
    "config_fib.hpp:89-94: nothing is provisioned with a zero budget and no demand"
);
const _: () =
    assert!(INITIAL_WINDOWS == 1, "arena.hpp:39: with no budget an arena starts at one window");
// window_limit collapses to initial_windows + 8 precisely because RETAIN_BYTES is 0, which is the amd64-only-arm
// consequence documented on RETAIN_BYTES and raised as open question Q1.
const _: () = assert!(
    WINDOW_LIMIT == INITIAL_WINDOWS + 8,
    "arena.hpp:83: no retention, so the limit is just the headroom"
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_count_is_511_on_this_profile() {
        // Pinned because every table size downstream is expressed in terms of FIB_UNITS. If a page
        // size or guard change moves this, the topology assertions in `topology` will not catch it
        // early enough to be diagnosable.
        assert_eq!(FIB_UNITS, 511, "measured against upstream default 64-bit profile");
        assert_eq!(NODE_COUNT, 1023);
        assert_eq!(SHEET_ALIGN, 2 * 1024 * 1024);
    }

    #[test]
    fn va_reservation_granules_are_the_directory_length() {
        // __va_free_granules is the length of the direct-mapped region directory, so it is a size that later
        // code will index arrays with. 131072 x 8 bytes = 1 MiB of directory, which is the reason the
        // reservation is 256 GiB rather than some larger round number.
        assert_eq!(VA_RESERVATION_SIZE, 256 << 30);
        assert_eq!(VA_FREE_GRANULES, 131_072);
        // config_fib.hpp:31-32 static_asserts both of these; the const forms below reproduce them.
        // The two upstream static_asserts (config_fib.hpp:30/31) are const blocks below, not runtime asserts,
        // because they are facts about constants and belong where a build cannot violate them.
        assert_eq!(
            VA_RESERVATION_SIZE & SHEET_ALIGN_MASK,
            0,
            "reservation must be a whole number of granules"
        );
        assert_eq!(VA_RESERVATION_SIZE / SHEET_ALIGN * SHEET_ALIGN, VA_RESERVATION_SIZE);
    }

    #[test]
    fn head_is_zero_in_the_shipped_profile() {
        // Doctor and redzones are both off by default, so the header offset upstream reserves ahead of the user
        // pointer collapses to nothing here. The switches are pinned rather than trusted: if either is flipped,
        // every run's user address moves and the ABI layer has to know about it.
        // DOCTOR/REDZONE are false by profile choice, asserted in const blocks below so a build that flips a
        // switch fails to compile rather than failing a test.
        assert_eq!(FIB_DIAGNOSTIC, 0);
        assert_eq!(FIB_RZ, 0);
        assert_eq!(FIB_HEAD, 0);
        // But the gated values must still be the widths upstream uses, so turning a switch on does nothing
        // except change that one constant.
        assert_eq!(HDR_OFFSET, 32);
        assert_eq!(REDZONE_SIZE, 16);
    }

    #[test]
    fn direct_limit_is_the_smaller_of_max_run_and_class_huge() {
        // __fib_direct_limit = min(__fib_max_run, __class_huge) (fib_runs.hpp:15). The class cap wins here:
        // the largest buddy block (377 pages, 1.5 MiB) is six times bigger than __class_huge, so the ceiling
        // that actually routes an allocation to a dedicated window is 256 KiB, not the tree's own maximum.
        assert_eq!(CLASS_HUGE, 262_144);
        assert_eq!(FIB_MAX_RUN, 377 * 4096, "largest buddy block, 377 pages");
        assert_eq!(FIB_DIRECT_LIMIT, 262_144, "min(377 pages, 256 KiB) picks the class cap");
        assert_eq!(FIB_DIRECT_LIMIT, FIB_MAX_RUN.min(CLASS_HUGE));
    }

    #[test]
    fn guard_page_cost_is_one_page() {
        assert_eq!(FIB_GUARD, PAGE_SIZE);
        // 511 usable, not 512: the difference is the guard, and it is the reason nil can be 0.
        assert_eq!(SHEET_ALIGN / FIB_UNIT, FIB_UNITS + 1);
    }

    #[test]
    fn hot_enabled_is_the_twelve_switch_conjunction() {
        // Transcribed term by term from arena.hpp:79-82, in upstream's order, so that the const is checked against
        // the C++ text rather than against itself. Upstream's line 79 is
        //   !__fib_doctor && !__default_collect_stats && __default_per_class_free_cache
        // :80 is  && !__default_persistent_mode && !__default_launder && !__default_redzone && !__default_zero_on_alloc
        // :81 is  && !__default_zero_on_free && !__default_poison_on_free && !__default_full_on_free
        // :82 is  && !__default_sanitize && !__default_oom_enable
        // which is twelve terms, eleven of them negated. Only __default_per_class_free_cache is taken positively.
        let upstream = !DOCTOR
            && !COLLECT_STATS
            && PER_CLASS_FREE_CACHE
            && !PERSISTENT_MODE
            && !LAUNDER
            && !REDZONE
            && !ZERO_ON_ALLOC
            && !ZERO_ON_FREE
            && !POISON_ON_FREE
            && !FULL_ON_FREE
            && !SANITIZE
            && !OOM_ENABLE;
        assert_eq!(HOT_ENABLED, upstream, "the named const must be exactly arena.hpp:79-82");
        // The term count and the polarities are checked over an array rather than asserted as a value. Every one of
        // these is a const, so `assert!(HOT_ENABLED)` would be asserting a constant, and the const block further
        // up is the stronger place for that. What belongs in a test is the shape of the expression: twelve terms,
        // eleven negated, because a term silently dropped from the const would leave the value true and no
        // value-level assertion can catch that.
        let terms = [
            DOCTOR,
            COLLECT_STATS,
            PER_CLASS_FREE_CACHE,
            PERSISTENT_MODE,
            LAUNDER,
            REDZONE,
            ZERO_ON_ALLOC,
            ZERO_ON_FREE,
            POISON_ON_FREE,
            FULL_ON_FREE,
            SANITIZE,
            OOM_ENABLE,
        ];
        assert_eq!(terms.len(), 12, "arena.hpp:79-82 conjoins twelve switches");
        let positive: Vec<bool> = terms.iter().copied().filter(|enabled| *enabled).collect();
        assert_eq!(positive.len(), 1, "arena.hpp:79-82 negates eleven of its twelve terms");
        assert_eq!(
            positive[0], PER_CLASS_FREE_CACHE,
            "__default_per_class_free_cache is the only term at arena.hpp:79 taken positively"
        );
        // Consequence of the other eleven being false: the conjunction can only ever equal the one positive term.
        // That relates the two instead of restating a constant; whether either is true at all is pinned by a const
        // block, so a build that flips a switch fails to compile rather than failing here.
        assert_eq!(HOT_ENABLED, PER_CLASS_FREE_CACHE);
    }

    #[test]
    fn provisioning_is_off_in_the_default_profile() {
        // config_fib.hpp:89-94 reduces to false only because both inputs are at their defaults, so the test pins
        // the inputs as well as the result: a nonzero budget or a single positive demand entry flips it.
        assert_eq!(BYTES_PER_WORKER, 0);
        assert!(
            CLASS_DEMAND.iter().all(|&count| count == 0),
            "the default FIBMALLOC_CLASS_DEMAND is empty"
        );
        // Recomputed independently of the const so the test checks the rule at config_fib.hpp:90-93 rather than
        // restating a constant: `!lambda` is evaluated here, and `assert!(!PROVISIONED)` would only repeat what the
        // const block already pins at compile time.
        let lambda = BYTES_PER_WORKER != 0 || CLASS_DEMAND.iter().any(|&count| count != 0);
        assert!(!lambda, "neither input is set in the default profile");
        assert_eq!(
            PROVISIONED, lambda,
            "config_fib.hpp:89-94 is a disjunction over the two inputs"
        );
        // next_layout would start at 3 rather than 0 if provisioning were on (arena.hpp:30).
        assert_eq!(INITIAL_WINDOWS, 1, "arena.hpp:39 with a zero budget");
    }

    #[test]
    fn retention_budget_collapses_the_window_limit() {
        // arena.hpp:83. RETAIN_BYTES is 0 because upstream's 24 MiB arm is gated on __micron_arch_amd64
        // (config_fib.hpp:50-54), so the hot_enabled term of window_limit contributes nothing here. If Q1 in
        // docs-sam/fibmalloc-arena-config-sam.md lands a nonzero budget, this test is the one that fails and the
        // answer is to update it to the rounded window count, not to delete it.
        assert_eq!(RETAIN_BUDGET, RETAIN_BYTES);
        assert_eq!(RETAIN_BUDGET, 0);
        assert_eq!(WINDOW_LIMIT, INITIAL_WINDOWS + 8);
        assert_eq!(WINDOW_LIMIT, 9);
        assert_eq!(HINT_COUNT, 256);
        assert_eq!(HINT_COUNT & (HINT_COUNT - 1), 0, "arena.hpp:68 masks with hint_count - 1");
        assert_eq!(CLASS_DEMAND.len(), FIB_CLASSES);
    }

    #[test]
    fn window_limit_denominator_is_the_usable_span() {
        // arena.hpp:83 and arena.hpp:39 both divide by __fib_units * __fib_unit, which fib_tree.hpp:17 makes the
        // window *less* its guard. Asserting the divisor directly is the point: the two candidate denominators give
        // the same quotient at retain_budget 0 and also at the amd64 default of 24 MiB, so no value-based test in
        // this profile can distinguish them, and a transcription that used SHEET_ALIGN would pass everything.
        assert_eq!(
            FIB_UNITS * FIB_UNIT,
            SHEET_ALIGN - FIB_GUARD,
            "fib_tree.hpp:17: the guard is the difference"
        );
        assert_eq!(FIB_UNITS * FIB_UNIT, 2_093_056);
        assert_eq!(SHEET_ALIGN, 2_097_152);
        assert_ne!(
            FIB_UNITS * FIB_UNIT,
            SHEET_ALIGN,
            "guard pages on means a window's usable span is one page short of the alignment"
        );
        // Where the two denominators part company, so the choice is observable if RETAIN_BYTES ever moves off zero:
        // 511 MiB is the first whole-megabyte budget whose quotient differs.
        let below_one_window = FIB_UNITS * FIB_UNIT - 1;
        assert_eq!(below_one_window / SHEET_ALIGN, below_one_window / (FIB_UNITS * FIB_UNIT));
        assert_ne!(
            (511 << 20) / SHEET_ALIGN,
            (511 << 20) / (FIB_UNITS * FIB_UNIT),
            "the denominators are genuinely different numbers, not a re-spelling of each other"
        );
        // And the shipped budget is in the region where they agree, which is the reason this is a transcription
        // fix and not a behaviour change: WINDOW_LIMIT is unchanged by it.
        assert_eq!(RETAIN_BUDGET / SHEET_ALIGN, RETAIN_BUDGET / (FIB_UNITS * FIB_UNIT));
    }
}
