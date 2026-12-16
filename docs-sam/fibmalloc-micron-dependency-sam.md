# fibmalloc → micron: what a Rust port deletes, and what it must replace

Analysis lane `fib-deps`. Read-only source study: no C++ build, no Rust build, no edits under
`fibmalloc-upstream-sam/` or the micron tree.

| | |
|---|---|
| Subject | fibmalloc `a7d1b67` (MIT, header-only C++23), vendored at `fibmalloc-upstream-sam/` |
| Dependency | micron (Boost 1.0, header-only), read from `~/.jcode/scratch/fib-src-sam/micron-sam/` |
| Target board | Milk-V Titan, UltraRISC UR-DP1000, riscv64, RVWMA, 62.7 GiB, kernel 7.3.8-300.0.riscv64.omni.fc45 |
| Paths | fibmalloc paths are relative to `fibmalloc-upstream-sam/src/`; micron paths to `micron-sam/src/` |

## Method, and one correction to the handover

Direct includes came from a line-anchored `#include` scanner with an inverse index
(`direct-sam.tsv`). Live versus dead was decided by textual guard tracking that treats
`FIBMALLOC_LEGACY_SHEETS` and `ABCMALLOC_DOCTOR_HELP` as undefined (`guardcount-sam.py`). Every
`micron::` reference site was collected and partitioned live/dead (`symlive-sam.json` → 623 sites,
430 live / 193 dead). Each live symbol was then attributed to its declaring header by matching
declaration forms inside the 36 direct headers (`attrib-sam.py` → `attrib-sam.json`). Numbers that
the code depends on (sizes, alignments, constants) came from `clang++ -fsyntax-only` probes with
`static_assert`, not from reading; see §5.

**Correction.** The handover gave a transitive closure of 231 headers. Recomputed with correct
quote-vs-angle include resolution and `realpath` deduplication, the closure of all 36 direct roots is
**225 headers / 83,731 lines**; the closure of the 31 live roots is **220 headers / 82,581 lines**.
The earlier figure double-counted files reachable through both `"x.hpp"` and `<micron/x.hpp>` spelling.
225/220 supersede 231 throughout.

## 1. Per-header table: the 36 direct `<micron/...>` includes

Verdict key: **LB** load-bearing (a live path needs the facility); **NARROW** live use exists but only
for one or two symbols out of the whole header; **IN** incidental (included, nothing live uses it);
**DEAD** no live includer at all.

| # | micron header | lines | included by (all → **live**) | facility supplied | verdict | Rust replacement |
|---|---|---|---|---|---|---|
| 1 | `atomic/atomic.hpp` | 1046 | mpsc_free, stats, tapi, va_reserve, sheet_header†, doctor† → mpsc_free, stats, tapi, va_reserve | `atomic_token<T>` (`:58`): `get/store/swap/exchange/fetch_add/sub_fetch/compare_exchange_{weak,strong}`; `memory_order` enum + `memory_order_*` constants (`:38-43`) | **LB** — 17 live `atomic_token` declarations; 78 live sites spelled `memory_order_*` (the other 45 order sites use `atomic_*` from `atomic/intrin.hpp`; 123 order sites total) | `std::sync::atomic::{AtomicUsize,AtomicU64,AtomicU32,AtomicI32,AtomicPtr}` + `std::sync::atomic::Ordering` (1:1) |
| 2 | `atomic/flag.hpp` | 66 | external, fib_gate, tapi, va_reserve, doctor† → external, fib_gate, tapi, va_reserve | `atomic_flag` (`:22`, wraps `atomic_token<bool>`): `test_and_set` / `clear` / `ttas` | **LB** — 7 live declarations: arena.hpp:86, external.hpp:31, fib_gate.hpp:19, fib_region.hpp:46, tapi.hpp:46, va_reserve.hpp:39, :50 | `std::sync::atomic::AtomicBool::swap(true, Acquire)` / `.store(false, Release)`; TTAS = `compare_exchange_weak` loop |
| 3 | `atomic/intrin.hpp` | 385 | arena, fib_gate, fib_region, fib_runs, mpsc_free, sheet_header†, tapi → arena, fib_gate, fib_region, fib_runs, mpsc_free, tapi | `atom::{load,store,compare_exchange,fence,thread_fence,signal_fence}` over `__atomic_*` builtins; raw i32 orders `atomic_relaxed…seq_cst` (`:13-17`) | **LB** — exactly 44 live `micron::atom::` call sites (guard-tracked: arena 12, fib_gate 12, fib_region 5, fib_runs 4, mpsc_free 4, tapi 7): 23 `load`, 17 `store`, 2 `thread_fence`, 1 `signal_fence`, 1 `compare_exchange` | `Ordering::*` on atomic **types**; `std::sync::atomic::fence` for `thread_fence`; `signal_fence` → `core::sync::atomic::fence(SeqCst)` or `asm!("", options(nomem))` (§4.3 item 2) |
| 4 | `bits.hpp` | 882 | arena, cache_list†, fib_runs, fib_tree, free_list† → arena, fib_runs, fib_tree | bit ops: `popcount` (`:390`), `countr_zero` (`:470`), `bit_width` (`:506`), `log2_floor` (`:515`), masks, deposit/extract | **LB** (partial) — live: `countr_zero` ×9 (arena.hpp:116,320,356,510,1408; fib_runs.hpp:256; fib_tree.hpp:172,233,246), `popcount` ×3 (fib_runs.hpp:266,278; fib_tree.hpp:122), `log2_floor` ×1 (arena.hpp:600). `bit_width`/`log2_ceil` are dead-only | `u64::trailing_zeros`, `u64::count_ones`, `u64::ilog2` (≥1.67), `usize::BITS - x.leading_zeros()` — all **core**, zero-cost |
| 5 | `bits/__ar.hpp` | 576 | doctor† only → **none** | `ar::frame_pointer()`, `return_address<L>`, per-arch SP/PC/TP asm | **DEAD** — its only use (doctor.hpp:429) is inside `ABCMALLOC_DOCTOR_HELP` | nothing: deleted |
| 6 | `bits/__backoff.hpp` | 197 | mpsc_free, atomic.hpp → mpsc_free, plus transitively every `atomic/flag.hpp` user | `__spin_backoff` (`:26`), `__pause_backoff` (`:33`), saturating exponential pause burst | **LB (narrow)** — only live use is mpsc_free.hpp:116 (`__spin_backoff`); the `__pause_backoff` instance at flag.hpp:45 is inside the uncalled `ttas()` | `std::hint::spin_loop()` in a doubling counter, or `crossbeam_utils::Backoff::{spin_loop,yield_now}`. The escalation ports cleanly; the hint grants no ordering here and costs ~3.5 ns/call (§6 trap 5) |
| 7 | `bits/__pause.hpp` | 20 | doctor†, fib_gate, mpsc_free, tapi → fib_gate, mpsc_free, tapi, **plus external.hpp transitively** (`external.hpp:7` → `atomic/flag.hpp` → `atomic.hpp:10` → `__backoff.hpp:9` → here) | `__cpu_pause()` (`:12-20`): x86 `pause` (:15) / ARM `yield` (:17-18), **both with a `"memory"` clobber**; **no `#else`** (`:14-19`) so the body is empty on riscv64 | **LB (degenerate)** — live calls at fib_gate.hpp:44, :78, mpsc_free.hpp:143, external.hpp:40. `__pause_backoff` at flag.hpp:45 is inside `ttas()`, which has **0 callers** in `src/` or `tests/`, so that path is dead surface. | `std::hint::spin_loop()` — but see §6 trap 5: it emits a real `pause` that **costs ~3.5 ns per call here while granting no ordering**, so it is *not* "better than the C++" (the C++ at least had the clobber). Needs an explicit `fence rw,rw` or `SeqCst` atomic where the spin feeds a load. |
| 8 | `bits/__profile.hpp` | 42 | config_amd64, config_embed, config_enterprise → all three live | tuning knobs behind `MICRON_PROFILE_TINY` | **IN** — `grep -rn MICRON_PROFILE_TINY` over the repo: 0 hits, so the file expands to nothing | nothing: the include line is deleted |
| 9 | `bits/__thread_exit_hook.hpp` | 142 | tapi → tapi | global `micron::__thread_exit_hook` function-pointer slot + futex park helper | **LB** — tapi.hpp:149-152 CAS-installs `__release_tls_arena` | `libc::pthread_key_create` + `pthread_setspecific`, or a `thread_local` dtor guard. **No `std` hook exists** (§4.3 item 3) |
| 10 | `errno.hpp` | 889 | __sys, arena → both live | micron's own errno table `error::*`, errno location, `E*` macros | **NARROW** — only 2 of ~887 lines' worth of symbols are live: `error::out_of_memory` (arena.hpp:175), `error::no_process` (tapi.hpp:74) | `std::io::Error::last_os_error()`, `libc::ENOMEM`/`libc::ESRCH`, or plain `if let Err(e)` |
| 11 | `except.hpp` | 156 | __abc, __sys, book†, malloc → __abc, __sys, malloc | `micron::exc<T>()` + `except::critical_error` + 12 `memory_error_abc_*` codes | **LB** — 20 live `exc<…>` sites (__abc.hpp:45,50,61,66,78,80,89,97; malloc.hpp:114,129,135,168,184,215,245,253,285,347,640,709) | `exc` is `noreturn` (`__exceptions.hpp:136-147`) and branches on `__use_exceptions` (`defs.hpp:49-53`): **throw** in the hosted build, `write(2,msg)`+`abort(code)` under `-ffreestanding`. Neither behaviour needs Rust exceptions (§4.3 item 4) |
| 12 | `exit.hpp` | 371 | harden → harden | `sys_exit` (`:32`, `SYS_exit`), `sys_group_exit` (`:39`, `SYS_exit_group`), `abort()` (`:77` → `sys_group_exit(6)`), `abort(int)` (`:85` → `sys_group_exit(ret)`), own atexit registry | **NARROW, and see trap 7** — one live call: `micron::sys_exit(__MICRON_ABCMALLOC_CRITICAL_EXIT)` at harden.hpp:22, where that macro is **11** in all three profiles (config_amd64.hpp:152, config_embed.hpp:160, config_enterprise.hpp:117) | `libc::_exit(code)`/`libc::syscall(libc::SYS_exit_group, code)` — `std::process::exit` is exit_group **plus** Rust static `Drop`, so it is not the same call |
| 13 | `linux/sys/signal.hpp` | 422 | doctor† only → **none** | `posix::sigaction_t`, `siginfo_t`, `SIGBUS`/`SIGSEGV`, `sigemptyset`, `sa_siginfo`/`sa_nodefer` | **DEAD** — all 11 `posix::sig*` symbols are in doctor.hpp under `ABCMALLOC_DOCTOR_HELP` | nothing: deleted |
| 14 | `linux/sys/sysinfo.hpp` | 150 | oom → oom | `struct resources { total_memory; free_memory; … }` (`:103`) read from `/proc/meminfo` | **LB (cold)** — oom.hpp:37, but inside `if constexpr (__default_oom_enable)` which is **false** in all three shipped profiles (config_amd64.hpp:158, config_embed.hpp:167, config_enterprise.hpp:124) | `std::fs::read_to_string("/proc/meminfo")` + parse, or `libc::sysconf(_SC_PHYS_PAGES)`; only needed if OOM sampling is re-enabled |
| 15 | `linux/sys/system.hpp` | 272 | fib_gate → fib_gate | `posix::membarrier` (`:220`), `getrandom`, `uname`, `personality`, `setns` | **LB (one symbol)** — fib_gate.hpp:21 (`register_expedited`, `1<<4`) and :74 (`private_expedited`, `1<<3`); `getrandom` is included but never called | `libc::syscall(libc::SYS_membarrier, cmd, flags, cpu)`. `SYS_membarrier = 283` for riscv64 (libc `…/gnu/b64/riscv64/mod.rs:794`). `libc::MEMBARRIER_*` may need hand constants |
| 16 | `math/arith.hpp` | 327 | arena, fib_region, harden → all live | `checked::{add,sub,mul}` → `checked_result{value,overflow}` (`:51`,`:69`), `saturating`, `widen` | **LB** — `checked::add` ×3 (arena.hpp:633, fib_region.hpp:122, harden.hpp:96), `checked::mul` ×1 (harden.hpp:83) | `usize::checked_add` / `checked_mul` → `Option<usize>` — **core** |
| 17 | `mem.hpp` | 8 | cache_list†, free_list† → **none** | one-line re-export of `memory/actions.hpp` | **DEAD** | nothing |
| 18 | `memory/actions.hpp` | 273 | book†, fib_tree → fib_tree | `min`/`max` (`:208`,`:215`), `exchange`, `launder`, `unreachable`, `alloca` macros | **LB (narrow)** — 12 live `min` and 3 live `max` sites: arena.hpp:169,364,438,446,632,946,1214; fib_region.hpp:54; fib_runs.hpp:14; fib_tree.hpp:110; malloc.hpp:493,516 (all `consteval`/constexpr layout maths plus a few runtime clamps). `exchange`/`move`/`abort` sites are all in book.hpp (dead) | `std::cmp::min`/`max` (core::cmp) — note the C++ is variadic → fold into `.min().min()` chains |
| 19 | `memory/addr.hpp` | 178 | book†, metadata, printing → metadata, printing | `ptr_cast<P>(p)` (`:31`), `voidify(p)` (`:18`) | **LB** — 11 live `ptr_cast` (__sys.hpp:63, malloc.hpp:54,83,112,451,469,501,564,566, metadata.hpp:58,64), 3 live `voidify` (printing.hpp:36,37,43) | `p as *mut T` / `.cast::<T>()` / `NonNull::new_unchecked`; `p.cast::<c_void>()` — **core**, but see provenance audit §4.3 |
| 20 | `memory/allocation/kmemory.hpp` | 68 | __abc, __sys, book†, config_amd64, config_embed, config_enterprise, doctor†, malloc_forward → __abc, __sys, config_amd64, config_embed, config_enterprise, malloc_forward | `page_size` (`:17`), `large_page_size` (`:18`), `alloc_auto_sz`, `alignas(16) __chunk<T>{ptr,len}` (`:22`) with `zero()/invalid()/failed_allocation()`, plus `kmapping.hpp` (`map_normal`, `map_large`) | **LB** — 30 live `__chunk` sites (__abc.hpp:40,72,87; arena.hpp; malloc.hpp; malloc_forward.hpp; tapi.hpp:231; alias `using chunk = micron::__chunk<byte>` at arena.hpp:25); 5 live `page_size` (config_amd64.hpp:33, config_embed.hpp:31, config_enterprise.hpp:30, external.hpp:74, oom.hpp) | `(NonNull<u8>, usize)` or `#[repr(C,align(16))] struct Chunk`; `page_size` → `libc::sysconf(_SC_PAGESIZE)` (§4.2: micron's is a *compile-time* constant) |
| 21 | `memory/cache.hpp` | 39 | mpsc_free → mpsc_free | `cache_line_size()` (`:15-25`) — all three arch branches `return 64` | **LB (narrow)** — mpsc_free.hpp:49, drives `alignas(__cache_line)` on the Vyukov cells | `#[repr(align(64))]`. The "arch dispatch" is theatre: no branch ever returned anything but 64 |
| 22 | `memory/cmemory.hpp` | 118 | cache_list†, free_list†, harden → harden | umbrella pulling `cmemory/*.hpp` + arch-dispatched SIMD memcpy/memset | **LB** — live in harden.hpp (included from arena.hpp:7): `memset` ×5 (harden.hpp:129,147,165,180,182), `bzero` ×3 (:138,:156, malloc.hpp:220), plus `zero` at malloc.hpp:603 | `<*mut u8>::write_bytes(val, n)` / `slice::fill` — **core**. Note all sites sit in `if constexpr (__default_sanitize/__default_redzone/…)` which are **false** by default (config_amd64.hpp:196-231), so in the shipped default build this whole family is discarded |
| 23 | `memory/cmemory/memcpy.hpp` | 472 | fib_tree (guarded, `#if ABC_FIB_SIMD` at fib_tree.hpp:9), doctor† → **none by default** | length-ladder `memcpy` (`:95`) with `__rep_movsb`/NT-store tiers under x86 macros, arm64 tier, `#else` scalar tier (`:26-40`) | **LB only with SIMD on** — the single live call, fib_tree.hpp:227, is inside `#if ABC_FIB_SIMD`; `ABC_FIB_SIMD` is 0 unless `__micron_x86_sse2`/`__micron_arm_neon` (config_fib.hpp:121-124), so on riscv64 it is 0 and the `#else` loop at fib_tree.hpp:228 is used | `core::ptr::copy_nonoverlapping` (compiler emits a libc-quality memcpy). On riscv64 you delete the ladder, not port it |
| 24 | `memory/cmemory/memset.hpp` | 2214 | doctor† only → none *directly* | 2214 lines of memset/`bzero`/`zero` ladders; `zero(F*, cnt)` at `:1135` | **DEAD as a direct root, live in the closure** — reached via `memory/cmemory.hpp` (harden.hpp). §6 trap 1 | `ptr::write_bytes(0, n)` |
| 25 | `memory/mman.hpp` | 201 | external, va_reserve → both live | raw syscall wrappers `mmap` (`:22`), `munmap` (`:34`), `mprotect` (`:40`), `madvise` (`:52`), `msync`, `mlock`, `memfd_create`, `mmap_failed()` (`:158`) | **LB** — 5 `mmap` (external.hpp:76, va_reserve.hpp:63,81,187, fib_region.hpp), 4 `munmap` (va_reserve.hpp:70,72, fib_region.hpp:35, __sys.hpp:63), 2 `madvise` (arena.hpp:172, __sys.hpp:53), 2 `mprotect`, 5 `mmap_failed` | `libc::{mmap,munmap,mprotect,madvise}`; `p == libc::MAP_FAILED` |
| 26 | `memory/mmap_bits.hpp` | 145 | va_reserve → va_reserve | Linux ABI constants `prot_*` (`:13-16`), `map_*` (`:24-35`), `madv_*` (`:80`,`:99`) | **LB** — 32 live constant uses | `libc::PROT_{NONE,READ,WRITE}`, `MAP_{PRIVATE,ANONYMOUS,FIXED}`, `MADV_DONTNEED`(4), `MADV_POPULATE_WRITE`(23) — all present for riscv64 in libc 0.2.191 |
| 27 | `memory/placement_new.hpp` | 31 | arena, book†, fib_region → arena, fib_region | global templated placement `operator new(size, P*)` | **LB** — 4 live sites: arena.hpp:94, arena.hpp:142, tapi.hpp:189, tapi.hpp:208. (`fib_region.hpp:29` is aggregate assignment, not placement new — corrected against source) | `MaybeUninit<T>` + `ptr::write` / `NonNull::new_unchecked` — **core**; no shim |
| 28 | `memory/pointers/sentinel.hpp` | 81 | metadata.hpp, but inside `#if defined(FIBMALLOC_LEGACY_SHEETS)` (metadata.hpp:26-28) → **none** | `sentinel_pointer` tagged pointer | **DEAD** — `using ret_flag = micron::sentinel_pointer;` is at metadata.hpp:33, also in the dead block | nothing |
| 29 | `mutex/locks.hpp` | 231 | tapi → tapi | umbrella: `mutex.hpp`, `atomic/flag.hpp`, `sync/yield.hpp`, then `auto_lock, guard_lock, queue_lock, recursive_lock, spin_lock, unique_lock, clh_lock` (`:217-225`) | **IN** — no live symbol originates here; the only lock fibmalloc uses (`free_guard`) arrives via fib_gate.hpp/va_reserve.hpp's *own* direct include of `guard_lock.hpp`. tapi.hpp:30 gets it transitively. §6 trap 3 | nothing: delete the include; `free_guard` becomes a local `AtomicBool` guard |
| 30 | `mutex/locks/guard_lock.hpp` | 167 | fib_gate, va_reserve → both live | `free_guard<Aq,Rl>` RAII TTAS guard over `atomic_flag` (`:40`) | **LB** — 9 live sites: arena.hpp:1359,1431,1457; fib_gate.hpp:64; fib_region.hpp:86; tapi.hpp:140; va_reserve.hpp:59,105,192 | ~10-line `struct Guard<'a>(&'a AtomicBool)` with `swap(true,Acquire)` spin + `store(false,Release)` drop; or `std::sync::Mutex`/`MutexGuard` |
| 31 | `numerics.hpp` | 1840 | external → external | micron's own `numeric_limits<T>` (`:69`) + `min/max` (`:75`,`:81`) | **NARROW** — live: `numeric_limits<uintptr_t>::max()` (external.hpp:56), `numeric_limits<usize>::max()` (config_amd64.hpp:69, config_embed.hpp:72, config_enterprise.hpp:65), `numeric_limits` in harden.hpp:73; other ~1,835 lines unreferenced | `usize::MAX`, `u32::MAX` — **core::num**, zero-cost |
| 32 | `simd/types.hpp` | 15 | cache_list†, free_list†, harden, metadata → harden, metadata | dispatch to `simd/arch/types_{amd64,arm64,arm32,wasm}.hpp`; **`#error` if none match** (`:13-15`) | **LB, and the #1 riscv64 blocker** — used live for exactly one constant: `__hdr_offset = sizeof(micron::simd::i256)` at metadata.hpp:53; harden.hpp:11 includes it but never touches a SIMD type | **no portable equivalent**: `i256` does not exist as a portable Rust type. Replace with `const HDR_OFFSET: usize = 32;` + a layout assertion (§4.3 item 1) |
| 33 | `syscall.hpp` | 32 | doctor†, printing → printing | dispatch to inline-asm syscall wrappers + `SYS_*` codes for wasm32/amd64/arm32/x86/arm64 (`:13-31`). **No riscv64 arm, no `#else`** | **LB, blocker #2** — printing.hpp:36,37,43 (`SYS_write`) and tapi.hpp:64 (`SYS_gettid`), :72,:81 (`SYS_getpid`), :74 (`SYS_tgkill`) | `libc::syscall(SYS_write, …)`, `libc::gettid()`, `libc::getpid()`, `libc::syscall(SYS_tgkill, pid, tid, 0)` — **libc** (riscv64 numbers verified present) |
| 34 | `type_traits.hpp` | 1839 | __abc, __sys, cache_list†, free_list†, malloc-c, malloc, malloc_forward, printing → __abc, __sys, malloc-c, malloc, malloc_forward, printing | `is_integral_v` (`:1633`), `is_trivial_v` (`:1668`), `make_unsigned_t` (`:1011`), `same_as` (concepts) | **NARROW** — live: `is_integral_v` ×3, `same_as` ×7, `is_trivial_v` ×2, `make_unsigned_t` ×1; ~1,826 lines unused | nothing: Rust monomorphises. `is_integral_v<T>` constraint → concrete `usize`; `requires` clauses deleted |
| 35 | `types.hpp` | 193 | 16 files → __abc, external, harden, malloc-c, malloc, malloc_forward, metadata, mpsc_free, printing, sheet_header†, va_reserve, inspect† | `usize` (`:43`), `i8..i64`, `u8..u64`, `uintptr_t`, `addr_t = uintptr_t` (`:54,73`), `ptr_t`, `byte` | **LB** — pervasive base vocabulary | native Rust `usize`/`u8`/`u64`/`c_void`. **Zero code** |
| 36 | `version.hpp` | 46 | inspect, version → both live | `MICRON_ABI`, `MICRON_VERSION_*` | **LB (assertion)** — `static_assert(MICRON_ABI == 9, "fibmalloc requires micron ABI 9")` at version.hpp:47; also read at inspect.hpp:48,107 | `pub const ABC_MALLOC_ABI: u32 = 9;` + a version test. The real purpose is the out-of-process inspector ABI (§4) |

† = the include sits inside a dead guard region or the includer is unreachable. Dead-includer
evidence: `book.hpp:24`, `cache_list.hpp:24`, `free_list.hpp:24`, `doctor.hpp:24`, `doctor_fwd.hpp:24`
each open their body with `FIBMALLOC_LEGACY_SHEETS`/`ABCMALLOC_DOCTOR_HELP`; `sheet_header.hpp:26,37,144`
guard its micron includes and every `atom::` site except the `#else` at :148-150. `malloc.hpp:724`
includes doctor.hpp under `#if defined(ABCMALLOC_DOCTOR_HELP)`. Their only includers are tests
(`tests/core/abcmalloc_arena.cpp:16`, `tests/fib/legacy.cpp:5-7`,
`tests/rigor/abcmalloc_core_allocators.cpp:27-28`).

### §1 totals

| set | headers | lines |
|---|---|---|
| all 36 direct includes | 36 | 14,134 |
| with a live includer | 31 | 10,833 |
| dead-only direct roots | 5 | 3,301 |
| transitive closure, all 36 roots | 225 | 83,731 |
| transitive closure, 31 live roots | 220 | 82,581 |
| reachable only through the 5 dead roots | 5 | 1,150 |
| `micron::` sites in fibmalloc | 623 | 430 live / 193 dead |

Facility clustering of the 623 `micron::` reference sites (`symlive-sam.json`, symbol-level; the 99
distinct symbols are each assigned to exactly one row, so the columns sum to the totals):

| facility | live | dead |
|---|---|---|
| memory-order constants (`memory_order_*`, `atomic_*`) | 123 | 37 |
| mmap family (calls + `prot_*`/`map_*`/`madv_*`/`mmap_failed`) | 53 | 6 |
| error / exception / exit (`exc`, `except::*`, `error::*`, `sys_exit`, `abort`) | 43 | 23 |
| `atom::` ops (load/store/fence/signal_fence/CAS) | 44 | 8 |
| `__chunk` + `page_size` | 35 | 28 |
| type traits + `numeric_limits` + `min`/`max`/`exchange`/`move` | 33 | 17 |
| cmem ops (`memcpy`/`memset`/`bzero`/`zero`/`strlen`) | 19 | 7 |
| `atomic_token` + `atomic_flag` declarations | 24 | 9 |
| `ptr_cast` / `voidify` | 14 | 17 |
| guards / backoff / thread-exit hook (`free_guard`, `__spin_backoff`, `__thread_exit_hook`) | 13 | 0 |
| bit ops (`countr_zero`/`popcount`/`log2_*`/`bit_width`) | 13 | 6 |
| raw `syscall` + `posix::membarrier` + `resources` + `sys_allocator` | 10 | 15 |
| `simd::i256`, `cache_line_size`, `checked::{add,mul}` | 6 | 1 |
| doctor-only signal/pointer surface (`posix::sig*`, `posix::sa_*`, `ar::frame_pointer`, `sentinel_pointer`) | 0 | 19 |
| **total** | **430** | **193** |

The two columns sum to 430 and 193 exactly, which is the check on the clustering: no site is counted
twice and none is dropped. Two grouping notes, so the rows can be re-derived: `min`/`max`/`exchange`/`move`
are counted with type traits because `memory/actions.hpp` supplies them as generic fold-expression helpers
rather than as an allocator facility — of those 15 live `min`/`max` sites only fib_runs.hpp:14
(`inline constexpr usize __fib_direct_limit`) is a constant initialiser, the rest are ordinary runtime
clamps, so the variadic-to-binary rewrite in §2 is needed on live code paths, not just at compile time.
And `posix::membarrier` sits with raw `syscall` (not with the dead signal rows) because fib_gate calls it
twice on a hot path.

## 2. Rust replacement column (exact APIs)

Order of preference: `core`/`std`, then the `libc` crate (0.2.191, checked in the local registry at
`~/.cargo/registry/src/index.crates.io-*/libc-0.2.191/src/unix/linux_like/linux/gnu/b64/riscv64/mod.rs`).

| facility | exact Rust API | source |
|---|---|---|
| `atomic_token<T>` (`get/store/swap/exchange/fetch_add/sub_fetch/CAS`) | `std::sync::atomic::AtomicUsize`/`AtomicU64`/`AtomicU32`/`AtomicI32`/`AtomicPtr<T>` with `load`, `store`, `swap`, `fetch_add`, `fetch_update`/`compare_exchange*`; `AtomicI32::new` needs Rust ≥1.77 | std |
| memory orders | `std::sync::atomic::Ordering::{Relaxed,Acquire,Release,AcqRel,SeqCst}` — exact 1:1 for the five fibmalloc uses. micron also declares `memory_order_consume` (`atomic/atomic.hpp:27`, `:39` → `__ATOMIC_CONSUME`) but fibmalloc never uses it (its `consume` identifiers are the method `arena::consume()` at arena.hpp:1381 and a comment at mpsc_free.hpp:85), which is convenient, because Rust's `Ordering` has **no** `Consume` variant | std |
| `atom::load/store` on **plain** fields | atomic **types**: `#[repr(align(N))]` fields declared `AtomicUsize`/`AtomicU16`/`AtomicU8`/`AtomicPtr`. Do **not** alias a plain field as an atomic | std |
| `atom::thread_fence(seq_cst)` (`atomic/intrin.hpp:373`) | `std::sync::atomic::fence(Ordering::SeqCst)` → `fence rw,rw` on RVWMA | std |
| `atom::signal_fence(seq_cst)` (`:379`) | `unsafe { core::arch::asm!("", options(nomem, preserves_flags)) }` for the exact compiler-only barrier; `fence(SeqCst)` for the safe superset | core::arch::asm! |
| `atomic_flag::test_and_set/clear/ttas` | `AtomicBool::swap(true, Ordering::Acquire)` / `.store(false, Ordering::Release)` / `compare_exchange_weak` loop | std |
| `free_guard<>` | `struct Guard<'a>(&'a AtomicBool)` + `Drop`, or `std::sync::MutexGuard` (`Mutex::lock`) | std + ~10 local lines |
| `__spin_backoff`, `__pause_backoff` | a doubling counter of `std::hint::spin_loop()` escalating to `std::thread::yield_now()`; or `crossbeam_utils::Backoff::{spin_loop,yield_now}`. The *escalation* ports cleanly; the hint itself grants no ordering here **and costs ~3.5 ns per call** — see §6 trap 5 | std / crossbeam-utils 0.8 |
| `__cpu_pause()` | `std::hint::spin_loop()` **plus** a real `fence(Ordering::SeqCst)` or Acquire load where the spin gates a read: the C++ `"memory"` clobber has no `spin_loop` counterpart on riscv64, and `spin_loop()` is not free either (§6 trap 5) | std |
| `__chunk<T>`, `page_size`, `large_page_size` | `struct Chunk { ptr: NonNull<u8>, len: usize }`; `libc::sysconf(libc::_SC_PAGESIZE) as usize` (board = 4096); `const LARGE_PAGE: usize = 2 << 20` | core + libc |
| `mmap/munmap/mprotect/madvise`, `mmap_failed` | `libc::mmap/munmap/mprotect/madvise`, `libc::MAP_FAILED` | libc |
| `prot_*`, `map_*`, `madv_*` | `libc::PROT_NONE/READ/WRITE`, `MAP_PRIVATE/ANONYMOUS/FIXED/NORESERVE`, `MADV_DONTNEED`, `MADV_POPULATE_WRITE` | libc |
| `micron::syscall(SYS_write,…)` | `libc::write(2, …)` or `libc::syscall(libc::SYS_write, 2, …)` on the async-signal-safe path | libc |
| `SYS_gettid/getpid/tgkill` (liveness probe) | `libc::gettid()`, `libc::getpid()`, `libc::syscall(libc::SYS_tgkill, pid, tid, 0)`. Keep kernel tids: they are the arena-owner key across `fork`, which `std::thread::ThreadId` (opaque, non-reusable) cannot serve | libc |
| `posix::membarrier` | `libc::syscall(libc::SYS_membarrier, MEMBARRIER_CMD_REGISTER_PRIVATE_EXPEDITED, 0, 0)` and `…_PRIVATE_EXPEDITED`, hand constants 16 / 8 | libc |
| `countr_zero/popcount/log2_floor/bit_width` | `trailing_zeros()`, `count_ones()`, `ilog2()` (≥1.67), `BITS - leading_zeros()` | core |
| `checked::{add,mul}` | `usize::checked_add`, `usize::checked_mul` → `Option<usize>` | core |
| `min`/`max` | `std::cmp::min/max`, `Ord::min/max` | core::cmp |
| `numeric_limits<T>::max()` | `<usize>::MAX` | core::num |
| `ptr_cast`/`voidify` | `ptr::cast::<T>()`, `NonNull::new_unchecked`, `.cast::<c_void>()`. Note `ptr_cast` is *itself* a `reinterpret_cast<T>(reinterpret_cast<addr_t>(p))` round trip (`memory/addr.hpp:31-39`), so the Rust form drops an integer hop — see §4.2 H7 | core |
| `memcpy`/`memset`/`bzero`/`zero` | `ptr::copy_nonoverlapping`, `<*mut u8>::write_bytes(v, n)`, `slice::fill` | core |
| placement new | `MaybeUninit<T>` + `ptr::write`, then `assume_init` | core |
| `cache_line_size()` | `#[repr(align(64))]` + `const CACHE_LINE: usize = 64` | language |
| `simd::i256` size as an offset | `const HDR_OFFSET: usize = 32` + `const _: () = assert!(core::mem::offset_of!(BlockHeader, user) == 32)` | core::mem::offset_of! (see §4.3 item 1) |
| `__thread_exit_hook` | `libc::pthread_key_create` + `pthread_setspecific`; or `thread_local!` dtor for the non-`pthread_exit` case | libc (see §4.3 item 3) |
| `exc<…>` / `abort(code)` | raw `libc::write(2,…)` then `libc::_exit(code)`, or `std::process::abort()` (loses code) | std::process + libc (see §4.3 item 4) |
| type traits, `types.hpp` aliases | deleted — Rust resolves both in the language | none |
| malloc interposition (`malloc-c.hpp:33` `__MICRON_C_ALLOC_INTERPOSE`, 9 exported entry points) | `#[global_allocator] static A: AbcAlloc = AbcAlloc;` with `unsafe impl GlobalAlloc for AbcAlloc` (`alloc`/`dealloc`/`realloc`/`alloc_zeroed`), **plus** 9 `#[no_mangle] pub unsafe extern "C" fn` exports for the C names | std::alloc + extern "C" |
| OS fallback path | `std::alloc::System` | std::alloc |
| `page_size`-derived guard granule | `libc::sysconf(libc::_SC_PAGESIZE)`, `libc::mmap(.., PROT_NONE, ..)` for guard pages | libc |
| `sys_allocator` / `map_normal` / `map_large` | a `struct MmapAlloc(usize granule)` implementing `GlobalAlloc`, or plain `libc::mmap` wrappers | libc |

## 3. Headline deletion number

**The Rust port deletes all 36 of the 36 direct micron headers (100%) — 14,134 lines of direct
include surface — and the whole 220-header / 82,581-line live transitive closure (83,731 lines /
225 headers counting the dead roots), replaced by roughly 200 lines of Rust over `core` + `std`
plus the `libc` crate.**

The number is honest in four nested scopes, so the claim cannot be read as bigger than it is:

1. **Already dead in C++**: 5 direct headers / 3,301 lines (`__ar.hpp`, `signal.hpp`, `mem.hpp`,
   `cmemory/memset.hpp` as a direct root, `pointers/sentinel.hpp`). Deleting them shrinks the closure
   by only 5 headers / 1,150 lines, because `memset.hpp` is still reached through `cmemory.hpp`.
   That is a fibmalloc win, not a micron win.
2. **Direct surface**: 36 headers / 14,134 lines → 13 live facility families (the clustering
   table in §1, all rows except the dead signal row) → ~200 lines of Rust
   (`free_guard` ~10, Vyukov queue ~120 of ported *logic*, mmap helpers ~40, misc constants ~30).
   **≈70× reduction, ≈98.5% of the direct line count deleted.**
3. **Transitive surface**: 220 headers / 82,581 lines → **0 lines of vendored C++ header source**,
   because Rust's dependency is a compiled crate, not a header graph. Two crates cover it: `libc`
   (mandatory) and `crossbeam-utils` (optional, only for `Backoff`).
4. **Call sites**: 623 `micron::` references → 193 deleted with the dead files, 430 live sites
   collapsing onto ~20 distinct Rust spellings (§2).

What replaces it: `std::sync::atomic` (44 `atom::` sites + 123 order-constant sites + 24 token/flag
declarations), `std::alloc::{GlobalAlloc, System}`, `core::ptr`/`core::num`/`core::cmp`/
`core::mem::offset_of!`, `std::hint::spin_loop`, and `libc` for `mmap`/`mprotect`/`madvise`/
`sysconf`/`membarrier`/`gettid`/`tgkill`/`pthread_key_create`.

## 4. RVWMA hazards and the no-clean-equivalent list

riscv64 is RVWMA: plain loads/stores have no cross-thread order, and an AMO/`lr.sc` implies no
ordering by itself. x86-TSO already gives LoadLoad, LoadStore and StoreStore for free and only
reorders StoreLoad, so anything below that "passes on amd64" is unproven. I separate genuine
weak-order exposure from relaxed reads that are merely advisory.

### 4.1 Correct as written — keep the orders, they are the contract

Each entry below was re-derived from the source line by line rather than assumed. These orders are the
allocator's real contract and must be carried over literally. Where rechecking turned up a *missing*
order rather than a wrong one, the item is moved into §4.2 so this list stays a list of things a port must
not "fix".

- **mpsc_free.hpp** push `:99→:103→:107→:110` (Relaxed `tail` read, Acquire `seq`, payload write,
  Relaxed CAS on `tail` at `:107`, Release `seq` store at `:110`) and pop
  `:124→:126→:129→:130`. The acquire/release *pairing* is right and must survive verbatim: the Acquire
  read of `seq` at `:103` is what stops a producer claiming a slot the consumer has not recycled yet, and
  the Release at `:110` publishes `c.payload` (:108-:109) to the consumer's Acquire at `:126`.
- **mpsc_free.hpp wraparound is ordered by the `seq` tag, not by the tail CAS — do not "fix" the Relaxed
  CAS at `:107` by adding Acquire.** That Relaxed reservation is correct as it stands, and this is the
  item most likely to be "improved" into a slower queue by a port. Two producers can claim indices `N` and
  `N + __capacity`, which are the *same* `__cells[]` element (`tail & __mask`, `:102`), so the second
  producer's plain payload writes at :108-:109 must not overtake the first producer's. The chain that
  guarantees it, verified end to end:
  producer `N` Release-stores `seq = N+1` (:110) → consumer Acquire-loads that `seq` (:126) → consumer
  Release-stores `seq = N + __capacity` (:129) → producer `N+capacity` **Acquire**-loads `seq` at (:103)
  and only proceeds when it matches (:105-:106). That is a transitive happens-before path from the first
  producer's payload writes to the second producer's, through the consumer, so the Relaxed CAS at :107
  never has to carry the ordering itself. Adding Acquire there would be harmless but redundant; removing
  the Acquire at :103 or the Release at :129 breaks the queue. The related invariant worth preserving is
  `drain_snapshot`'s Acquire read of `__tail` at :140 with its comment at :133-:134 ("a later producer can
  finish before the first one publishes") — that snapshot bound plus the spin at :143 is what lets the
  consumer wait out an earlier reservation made by a producer that has not published yet.
- **fib_region.hpp** radix insert `:58`, `:65` Release stores vs lookup `:113`, `:97` Acquire loads;
  the plain `dir.child[index] = next` at `:64` is published by the Release at `:65`. Sound.
- **fib_region.hpp:83** vs `:113` — plain `__fib_regions[i]` Release store / Acquire load. Sound.
- **va_reserve.hpp** `:55/60/73` double-checked `__va_base` (Acquire → `free_guard` → Relaxed →
  Release publish), `:93→:97` Acquire + AcqRel CAS on `__va_offset`, `:178`/`:203` Relaxed reads of
  `__va_base` (written once before any consumer can exist). Sound.
- **tapi.hpp** `:188→:190→:191` (AcqRel CAS on `__arena_pool_next`, then Release store into the pool
  slot and Release `__arena_owner[cur]`), `:209→:210→:211` overflow push (Release owner, Acquire
  head read, AcqRel weak CAS), `:138→:140→:142` guard + re-read + AcqRel CAS, `:96/:162/:175/:299`
  Acquire loads of `__arena_pool`. Sound.
- **mpsc_free.hpp:86-87** `ready_at()` Relaxed peek → later `pop()` Acquire: the standard
  "peek relaxed, commit acquire" shape. Safe. Listed so a port does not collapse it to a plain read.
- **stats.hpp:53-59** all 7 counters are Relaxed (22 relaxed accesses, 0 acquire/release/seq_cst in the
  whole file), including the `compare_exchange_weak` loop on `current_memory_usage` at :67-:70. **Safe and
  correct** — these are pure statistics with no happens-before role, so they are RVWMA-proof as written.
  The rule to record: never let a future `inspect` path use a stats value as a watermark for anything else,
  because Relaxed gives no ordering to anything that reads it afterwards.

### 4.2 Genuine weakly-ordered / x86-masked hazards

**H1. `atom::*` on non-atomic storage: all 44 live sites — 40 against the 11 plain-declared
objects/arrays below, plus 3 fences and 1 CAS that take no memory operand.** C++ `__atomic_*` builtins make
an *operation* atomic on an arbitrary address; Rust makes a *type* atomic. Every field below is declared
plain and accessed atomically, which in Rust is UB via pointer cast; each must move to an `Atomic*`
declaration, changing struct layout and ownership:

| field (declared plain, read/written atomically) | declaration | atomic sites |
|---|---|---|
| `g.active`, `g.requested` | `bool active{}, requested{};` (fib_gate.hpp:20) | fib_gate.hpp:33,:36,:41,:43,:44,:52,:71,:78,:88 |
| `__head` | plain `usize` (mpsc_free.hpp:61) | mpsc_free.hpp:86,:124,:130,:142 |
| `mapped_bytes`, `free_pages`, `tier_bytes[5]` | plain `usize` (arena.hpp:38), reached through `account(usize &counter, …)` (arena.hpp:107) | arena.hpp:109,:1165,:1174,:1181 |
| `__fib_direct::live` (`d->live`, `direct->live`) | plain `bool` | arena.hpp:627,:679,:756,:1053,:1347 |
| `__fib_window::start[]` | `u16 start[__fib_units]{}` (fib_runs.hpp:289) | arena.hpp:347,:419,:670 |
| `requested[]` | `u16 requested[128]{}` (fib_runs.hpp:116) | fib_runs.hpp:121,:127 |
| `live[]` | `u8 live[128]{}` (fib_runs.hpp:134) | fib_runs.hpp:161,:299 |
| `__fib_regions[]` | `__fib_region *[..] {}` (fib_region.hpp:23) | fib_region.hpp:83,:113 |
| `__fib_radix::entry[]` | `uintptr_t entry[256]{}` (fib_region.hpp:41) | fib_region.hpp:58,:65,:97 |
| `__arena_pool[]` | plain `__arena *[]` (tapi.hpp) | tapi.hpp:96,:162,:175,:190,:299 |
| `micron::__thread_exit_hook` | extern function pointer (`bits/__thread_exit_hook.hpp`) | tapi.hpp:149 (the write is the CAS in the row below) |
| *(no object — 3 fences + 1 CAS)* | `atom::thread_fence` ×2, `atom::signal_fence` ×1, `atom::compare_exchange` ×1 | fib_gate.hpp:38,:73 (thread_fence), fib_gate.hpp:40 (signal_fence), tapi.hpp:151 (CAS on the hook) |

That is 40 + 4 = **44**, reconciling with the per-file tally verified against source: arena 12, fib_gate 12,
fib_region 5, fib_runs 4, mpsc_free 4, tapi 7. The three fence sites are the entire explicit ordering in
the gate and are the subject of H4.

Two more fields are atomically-accessed-looking but are **not** in this class, because they are already
`micron::atomic_token` declarations (so they port directly to `Atomic*` types): `overflow_head` /
`overflow_tail` (tapi.hpp:59 and the token at arena.hpp:85) and `__arena_node::next` (tapi.hpp:56 is a
plain `__arena_node *next` but it is only read/written by the thread that owns the node while the
*list head* is the atomic). The `free_guard`-protected `__fib_direct` list edits at arena.hpp:86-87 are
therefore intra-lock and need no atomic type, though H3 does.

**H2. The `account()` counters are a data race by construction, hidden by TSO.**
`account(usize &counter, usize value)` does `atom::store(&counter, value, release)` (arena.hpp:107-109),
but every owner-side mutation passes a *computed plain value*: `account(mapped_bytes, mapped_bytes + w.bytes)`
(arena.hpp:201, also :395, :612, :660) and `account(free_pages, free_pages ± units)` (:199, :335, :373, :424)
— a plain read-modify-write on the same word another thread reads with Acquire (`:1165`, `:1174`, `:1181`).
On x86 the RMW is single-thread-owned and non-tearing so a reader sees old or new. On RVWMA there is no
guarantee that a Release store to a word that is concurrently plain-written is well-defined at all, and a
plain store may be observed out of order relative to a neighbouring store. **In Rust this is UB outright.**
Fix: declare them `AtomicUsize` and use `fetch_add(bytes, AcqRel)` / `fetch_update`, which also removes
the extra round trip. This is the highest-priority *rewrite*, not a translation.

**H3. `__fib_direct::live` is both atomically and plainly accessed, and the two access kinds can run on
different threads.** arena.hpp:647 does `d->live = true;` **plainly** inside `acquire_direct` while
arena.hpp:627 stores the same object with `atom::store(..., release)`; readers use Acquire at :679,
:1053, :1347 and a plain read at :725 (`if ( p != d.base || !d.live )`) and :1522.

Being precise about what is and is not broken here: publication *is* ordered — the object only becomes
reachable through `__fib_publish` (fib_region.hpp:76-89), whose stores are Release at :83 (flat array)
and :58/:65 (radix), so the C++ model does order the preceding plain writes on `base`/`capacity` ahead of
a reader's Acquire load, and `drop_direct` (arena.hpp:604-617) is safe because it un-publishes at :606
before touching the list. The defect is the *access-kind* mixing: a non-atomic access that races with an
atomic access on the same location is a data race in C++ ([intro.races] gives atomics no protection for
conflicting plain accesses) and unconditional UB in Rust. It is not merely theoretical, because the
Acquire loads are not owner-restricted: `__containing_block` (:1053) is called straight from
`__aligned_prefix_readable`/`__aligned_base_of` (malloc.hpp:376, malloc.hpp:398) with no
`owner == this` test and no gate, unlike the gated call at malloc.hpp:658-662, so another thread can be
acquire-loading `live` while the owner plain-writes it at :647. x86 hides this because TSO orders the
stores and because a compiler targeting x86 rarely caches a plain load across a call. On RVWMA neither
hold: store-store needs `fence rw,rw`, and the plain accesses carry no obligation to be observable at all
— the compiler may hoist, split, or reuse a register for them, which is exactly the freedom the C++ model
grants non-atomic accesses racing an atomic one.

Fix: make `live` an `AtomicBool` and use it *everywhere* (Rust has no type-level way to say "plain for the
owner, atomic for everyone else"), and decide whether the ungated readers at malloc.hpp:376/:398 should
hold the gate; also handle the `live`-clear-vs-reader window at :756, which leans on StoreLoad ordering
RVWMA does not give. The `free_guard` on `__fib_radix_lock` at fib_region.hpp:86 is what makes the clear
safe, so keep it.

**H4. `fib_gate.hpp` is the only Dekker pair, and its protection differs per path.** Owner:
Release store `active=true` (:36) → **fence** (:38 or :40) → Acquire load `requested` (:41). Borrower:
Release store `requested=true` (:71) → fence (:73) *or* `membarrier(PRIVATE_EXPEDITED)` (:74) → Acquire
load `active` (:78). Under RVWMA a Release store followed by an Acquire load to a different address is a
broken Dekker without a StoreLoad barrier, so this is the one place where x86-TSO genuinely conceals a bug.
On **this** board the fast branch is taken (probed: `MEMBARRIER_CMD_QUERY`, `REGISTER_PRIVATE_EXPEDITED`
and `PRIVATE_EXPEDITED` all return 0 on kernel 7.3.8), so the owner runs **`signal_fence`** at :40 and the
borrower runs `membarrier` at :74: correctness rests entirely on the IPI-based membarrier giving the owner
an acquire effect. Two porting consequences:
- In Rust, prefer `fence(Ordering::SeqCst)` (:38 semantics) on both sides unconditionally. On RVWMA that
  is one `fence rw,rw` — cheap, and it removes the `signal_fence` subtlety entirely.
- `g.active`/`g.requested` must become `AtomicBool` (H1); the :33 Relaxed fast-path load then reads a
  proper atomic instead of a plain `bool`.

**H5. Sub-word atomics over plain arrays (`u8 live[]`, `u16 requested[]`, `u16 start[]`).** fib_runs.hpp
:121, :127, :161, :299 and arena.hpp :347, :419, :670 do 1- and 2-byte atomic accesses. This CPU's ISA has
`zaamo`/`zalrsc` but **not** `zabha`/`zacas` (probed `isa` line), so LLVM cannot use a byte/halfword AMOs;
it lowers each sub-word atomic to an `lr.w`/`sc.w` load-reserve/store-conditional CAS loop over the
enclosing aligned word — correct, but far more expensive than an x86 `mov`, and it puts every neighbouring
entry in the same word inside one reservation, so unrelated slots contend. Rust additionally forbids
aliasing a plain array as `AtomicU16`, so a naive port is simultaneously unsound and slow. Fix: declare the
arrays `[AtomicU16; N]` / `[AtomicU8; N]` (each element then genuinely is an atomic object; LLVM still uses
word CAS loops without `zabha`, so this buys correctness not speed), or remove the per-entry atomics in
favour of one Release word per run/window. The atomics cannot just be dropped, because the reads are not
all owner-side: `arena.hpp:1353` (`__remote_push` → `r->has(i)`) runs on the **borrower's** thread —
`owner->__remote_push(...)` at tapi.hpp:249, :273 — and its `range->owner != this` test at :1341 passes
for the owner's own arena even though a foreign thread executes it, so it acquires `live[slot]` while the
owner may be at `set()`/`put()` (fib_runs.hpp:299, :121). Replacing per-entry atomics with one publication
word means both sides have to agree on that word.

**H6. `memset`/`bzero` sites are sanitizer-gated.** Every live use (harden.hpp:129,138,147,156,165,180,182,
malloc.hpp:220) sits under `if constexpr (__default_sanitize / __default_zero_on_free / __default_full_on_free /
__default_redzone / ABC_EFF_POISON_ON_FREE)`, which are **false** in all shipped profiles
(config_amd64.hpp:196-231, config_embed.hpp:206-233, config_enterprise.hpp:157-182). So `memory/cmemory.hpp`
+ `cmemory/memset.hpp` are load-bearing only for opt-in hardened builds. `micron::zero` at malloc.hpp:603
is unconditional and is a *different* function (`cmemory/memset.hpp:1135`) — do not confuse it with
`__chunk::zero()` (kmemory.hpp:35), which is a null/empty predicate. `ptr::write_bytes(0, n)` covers both.

**H7. Pointer provenance: `ptr_cast` itself is an integer round trip.** Use exactly these names, all
stable since Rust 1.84 (`strict_provenance` / `exposed_provenance` features), verified by compilation on
this board with rustc 1.98.0 riscv64gc: `ptr::without_provenance`, `ptr::without_provenance_mut`,
`ptr::with_exposed_provenance`, `ptr::with_exposed_provenance_mut`, `NonNull::without_provenance`, and the
pointer methods `addr`, `with_addr`, `map_addr`, `expose_provenance`
(`library/core/src/ptr/mod.rs:886,929,992,1033`; `mut_ptr.rs:144,195,214`; `non_null.rs:98,330,358,372`).
`ptr::with_provenance` and `ptr::from_exposed_addr` were *renamed* during stabilization and **do not
exist** — both are `error[E0425]: cannot find function` on 1.98. These are pointer→integer→pointer
round trips in C++, legal on any memory model, but in Rust they force a deliberate
strict-vs-exposed-provenance decision per site and are the port's largest `unsafe` surface.

Measured in the live files: **36** `reinterpret_cast<uintptr_t>` (pointer→integer) and **63**
`reinterpret_cast<… *>` total. The distinction that matters is which of them reconstruct a pointer from a
*computed* integer, because those have no provenance to inherit and force `with_exposed_provenance` (or a
redesign):

- `memory/addr.hpp:31-39` — `micron::ptr_cast<T>(p)` is literally
  `reinterpret_cast<T>(reinterpret_cast<addr_t>(p))` for non-function pointers, so **every one of the 11
  live `ptr_cast` sites is a full pointer→integer→pointer round trip** (metadata.hpp:58, :64;
  malloc.hpp:54, :83, :112, :451, :469, :501, :564, :566; __sys.hpp:63). Each becomes a plain `cast()` /
  `as *mut T` in Rust, which *keeps* provenance — strictly better, and the 11 sites need no unsafe.
- Genuinely provenance-free (address comes from arithmetic, not from a pointer): `__abc.hpp:82-83`
  (`aligned = (first + alignment - 1) & ~…` then `reinterpret_cast<byte *>(aligned)`),
  `malloc.hpp:423-428` (the same over-aligned scheme, three casts off `aligned`),
  `fib_region.hpp:99-100` (rebuilding `__fib_region *` / `__fib_radix *` out of the atomic
  `uintptr_t entry[]`, including the `entry - 1` tag-bit clear), and `va_reserve.hpp:71-72`
  (`base = reinterpret_cast<addr_t *>(addr + padding)`). Plus `__abc.hpp:84,123` and
  `malloc.hpp:424-426` which stash a raw `byte *` inside the block and read it back.

`fib_region.hpp:99-100` is the hard one: the radix stores **integers derived from pointers** into
`entry[]` (`:58`, `:88` `reinterpret_cast<uintptr_t>(&range) | 1u`) and recovers pointers with
`atom::load` + cast, so the pointer never survives the round trip as a pointer at all. In Rust that is
`AtomicUsize` + `with_exposed_provenance_mut` on the read side, which is an explicit unsafe audit item —
note `ptr::addr`/`with_addr` cannot replace it, because they *preserve* provenance of an existing
pointer and here there is none. Not a weak-order bug, but the largest `unsafe` surface of the port.

**H8. Raw `syscall(SYS_tgkill)` liveness probe (tapi.hpp:74).** The `!= -ESRCH` test relies on
syscall-number ordering only, so no memory-order issue; but note the probe reads another thread's
exit state and therefore must not be reordered across the Acquire load at :138 — in Rust keep the
`__owner_alive()` call inside the Acquire-ordered window.

**H9. `print_arena` / stats iteration over `__arena_pool[]`.** tapi.hpp:296-301 reads
`__arena_pool_next` Acquire, then each slot Acquire. Safe as written; a port must not "optimise" the
slot reads to Relaxed, since the Acquire is what publishes the `new (…)`-constructed arena (tapi.hpp:189).

**H10. `__head` is a plain `usize` accessed through `atom::*` (already counted in H1) — and the queue's
single-consumer invariant is load-bearing in a way the type does not express.** `mpsc_free.hpp:61`
declares `alignas(__cache_line) usize __head;` — not an `atomic_token` like `__tail` at `:60` — yet it is
read and written with `atom::load/store(..., relaxed)` at :86, :124, :130, :142. It is safe only because
exactly one thread ever drains: both consumers are owner-side, `arena.hpp:1473` (`inbox.pop`) and
`arena.hpp:1427` (`inbox.drain_snapshot`), reached from `__remote_drain`/`__maybe_drain` (arena.hpp:1396,
:1499, :1502-1503). Nothing in the type enforces that. The trap for a Rust port: writing this as
`Cell<usize>`/plain field keeps the bug-for-bug behaviour but loses the relaxed-atomic visibility that
`:142`'s loop needs to see its own updates across the `pop()` calls, while declaring it `AtomicUsize`
implies multi-thread access the code never actually does and invites a second consumer. Keep it
`AtomicUsize` for correctness and encode the invariant in the type — take `&mut self` on `pop` /
`drain_snapshot`, which makes a second consumer a compile error instead of a silent data race.

### 4.3 Facilities with no clean Rust equivalent (the real flags)

1. **`simd/types.hpp` → `sizeof(micron::simd::i256) == 32` used as a header offset** (metadata.hpp:53).
   Portable Rust has no 256-bit integer SIMD type at all, and this is a *layout* dependency, not a
   compute one. Replacement is a literal 32 plus a layout assertion. The correct fix is to stop
   deriving `__hdr_offset` from a SIMD vector type. This is also the header that hard-blocks riscv64
   (`simd/types.hpp:13-15` `#error`).
2. **`atom::signal_fence`** (`atomic/intrin.hpp:379`) — no `std` API for "compiler-only barrier with
   ordering semantics". `fence(SeqCst)` is a superset that emits an instruction; the exact equivalent
   is a one-line `asm!`. Needed only at fib_gate.hpp:40 (H4), where I recommend *not* using it.
3. **`__thread_exit_hook`** (`bits/__thread_exit_hook.hpp`) — Rust has no thread-exit hook. A
   `thread_local!` destructor does not run for `pthread_exit`/`fork`-ed threads and can be reordered
   against process exit, which is exactly the leak fibmalloc is defending against (tapi.hpp:96-112,
   :149-152). Needs `libc::pthread_key_create` + `pthread_setspecific`. Solvable in Rust, but not in
   `std`.
4. **`micron::exc<T>` / `abort(int ret)`** (`bits/__exceptions.hpp:135-147`, `defs.hpp:49-53`,
   `exit.hpp:39-49`, `:85-88`) — the facility is *conditional*, and a port has to pick one branch.
   `exc<T>` is `noreturn` and `if constexpr (__use_exceptions) throw T(...); else raise<T>(...)`
   (`__exceptions.hpp:139-146`). `__use_exceptions` is true unless the build is freestanding with no EH
   trampoline (`defs.hpp:49-53`), so in the **default hosted build fibmalloc throws** — and because every
   entry point is `noexcept` (malloc-c.hpp:36-121) with no `catch` in `src/`, that throw reaches
   `std::terminate` → libc `abort()` → `SIGABRT`. micron's own `abort` is *not* on that path: it is only
   reached via the `raise<T>` branch (`__exceptions.hpp:90-99`, `abort(ex.which())` resolving to
   `micron::abort(int)` at exit.hpp:84-90), i.e. only in the freestanding/no-EH build, where it drains
   buffers, writes a diagnostic with raw `SYS_write`, and `sys_group_exit(ret)` — process-wide, with a
   numeric status. So the two builds already differ observably (signal death vs exit code), which a Rust
   port must resolve to one behaviour rather than translate both.
   `std::process::abort` sends `SIGABRT` and loses the numeric exit code; `std::process::exit` runs Rust
   `Drop` for statics and skips the `SYS_write`-only path. Porting is a deliberate choice of one branch,
   and it changes observable test behaviour (exit status `ret` vs death by signal). See trap 7 for the
   separate `sys_exit`-vs-`sys_group_exit` mismatch on the non-`exc` fatal path.
5. **C-ABI malloc interposition** (`malloc-c.hpp:33` defines `__MICRON_C_ALLOC_INTERPOSE` as
   `__attribute__((weak, used, retain))`, applied at :35, 41, 47, 76, 86, 92, 108, 114, 120). fibmalloc
   exports exactly **9** symbols: `malloc`, `calloc`, `realloc`, `free`, `aligned_alloc`,
   `posix_memalign`, `memalign`, `valloc`, `pvalloc`, each `extern "C"` and `noexcept` (:36-121).
   `#[global_allocator]` supplies none of those C names, so the port must emit all 9 itself. Two
   properties need deliberate handling rather than translation: (a) they are **weak**, so a real libc
   wins the link and interposition depends on link order or `LD_PRELOAD` exactly as in C++; (b) the
   `alloc_size(1)` attribute on :35 has no Rust equivalent, so `-Walloc-size` / UBSan `bounds` hints on
   the returned pointer are lost. `malloc_usable_size` is *not* exported (verified by grep over `src/`),
   so it is not a gap.
6. **`map_large` / 2 MiB backing** — riscv64 Linux gives no huge-page guarantee here, so `map_large`
   degrades to an ordinary `mmap` of a 2 MiB-aligned hint. The *granule* is still correct:
   `config_fib.hpp:12-14` picks `__sheet_align_log2 = 21` from `__micron_arch_width_64`, which riscv64
   satisfies by width (the macro is derived from `__CHAR_BIT__`/pointer width, not from `__x86_64__`).
7. **`__chunk`/`__sys.hpp`'s `sys_allocator`** (`__sys.hpp:41-67`) is **dead in the default build**: its
   only instantiations are book.hpp:49,59 (dead) and sheet_header.hpp:73 (dead). So `map_normal`,
   `map_large` and `alloc_auto_sz` are not live-usage blockers, only live *includes*.
8. **Type traits, `numeric_limits`, `min`/`max`, `ptr_cast`, `types.hpp`** — no Rust equivalent *needed*:
   they dissolve into the language. Together they are ~5,700 of the 14,134 direct lines, which is where
   the headline reduction comes from.

## 5. Measured facts (nothing in this document is a guess)

Probe files: `~/.jcode/scratch/fib-micron-lane-sam/probe-size-sam.cpp`, `probe-page-sam.cpp`,
`probe-sys-sam.cpp`. Compiler: clang 22.1.8, `-std=c++23 -fsyntax-only -I micron-sam`.

| quantity | value | evidence |
|---|---|---|
| `sizeof(micron::simd::i256)` (`__hdr_offset`, metadata.hpp:53) | **32** | `static_assert` passes for `--target=x86_64-linux-gnu` (`__m256i`) and `--target=aarch64-linux-gnu` (`int32x4x2_t`) |
| `sizeof(micron::__chunk<byte>)` / `alignof` | **16 / 16** | `static_assert` passes, both targets |
| `micron::page_size` | **x86_64: 4096** (assert passes); **aarch64: 65536** (assert fails with "expression evaluates to '65536 == 4096'") | `kmemory.hpp:17` ← `bits/__arch.hpp:123-128`, which sets 65536 for **`__micron_arch_arm64` or `wasm32`** and 4096 otherwise |
| `micron::large_page_size` | **2 MiB** | `static_assert` passes (`kmemory.hpp:18`) |
| `micron::cache_line_size()` | **64** | all three branches of `memory/cache.hpp:15-25` `return 64`; board sysfs `coherency_line_size` = 64 at every index |
| `sizeof(i256)` **on riscv64** | **unmeasured and unmeasurable**: native build dies at `bits/__arch.hpp:65` (`"Unsupported architecture"`) and `simd/types.hpp:14` (`"no SIMD type backend matched"`) | native `clang++ -fsyntax-only` probe on this board |
| board page size | **4096** | `getconf PAGESIZE` |
| board ISA | `rv64imafdch_zicbom_zicbop_zicboz_ziccamoa_ziccif_ziccrse_zicntr_zicsr_zifencei_zihpm_za64rs_zaamo_zalrsc_zca_zcd_zba_zbb_zbc_zbs_zkt_svade_svvptc` — **no `zabha`, no `zacas`, no `zihintpause`, no `ztso`** | `/proc/cpuinfo` (`isa` line, read directly) |
| `membarrier` support | QUERY=0, REGISTER_PRIVATE_EXPEDITED=0, PRIVATE_EXPEDITED=0 (all errno 0) | `ctypes` syscall probe, kernel 7.3.8 riscv64 |
| `std::hint::spin_loop()` cost on riscv64 | emits `pause` = `0x0100000f`; executes without trapping; **3.53 ns/call** in a `black_box(())` loop (0.506 ns without it, ~3.02 ns net) | `rustc +1.98.0 -O --emit=asm` + `llvm-mc -show-encoding` + 200M-iteration timing on this board; agrees with `fibmalloc-rust-port-design-sam.md` §7.1 |
| `spin_loop()` is not a compiler barrier | `while *x != 0 { spin_loop(); }` over a plain `&u8` hoists the `lbu` out of the loop and spins on a stale register; `while F.load(Acquire) {}` keeps `lb` + `fence r, rw` inside the body | `rustc +1.98.0 -O --emit=asm`, disassembled both forms |
| libc riscv64 constants | `SYS_mmap 222`, `SYS_munmap 215`, `SYS_mprotect 226`, `SYS_madvise 233`, `SYS_getrandom 278`, `SYS_membarrier 283`, `MAP_NORESERVE 16384`, `PROT_NONE/READ/WRITE 0/1/2`, `MADV_DONTNEED 4`, `MADV_POPULATE_WRITE 23` | libc 0.2.191 `unix/linux_like/linux/gnu/b64/riscv64/mod.rs` + `linux_like/mod.rs` |
| `__sheet_align_log2` on riscv64 | **21** (2 MiB) | `config_fib.hpp:12-14` keyed on `__micron_arch_width_64`, which riscv64 satisfies (width, not x86) |
| `ABC_FIB_SIMD` on riscv64 | **0** | `config_fib.hpp:121-124` requires `__micron_x86_sse2` or `__micron_arm_neon`; hence fib_tree.hpp:226 takes the `#else` loop at :228 and cmemory/memcpy.hpp is unreachable |
| `__use_exceptions` for this build | **true** unless `-ffreestanding` | `defs.hpp:49-53`; `__micron_freestanding` comes only from `__STDC_HOSTED__ == 0` (`bits/__arch.hpp:582-584`). `scripts/freestanding.py:56-59` passes `-ffreestanding -fno-exceptions` (then `exc` = write+abort); the default hosted build uses `throw` |

Because `__use_exceptions` is **true** in the default hosted build, the 20 live `exc<…>` sites are
`throw` from inside `noexcept` entry points (`malloc-c.hpp:36-121`), i.e. `std::terminate` → abort,
with no `catch` anywhere in `src/` (grep for `try {`/`catch (` finds none). Either way, no Rust
exception machinery is required; a Rust port picks one behaviour explicitly (§4.3 item 4).

## 6. Traps found by reading, worth knowing before the port starts

1. **`micron::zero` lives in the header you think is dead.** malloc.hpp:603 calls it; the declaration
   is `memory/cmemory/memset.hpp:1135`, a file with no live *direct* includer — it is reached only
   because harden.hpp:10 includes `memory/cmemory.hpp`. So "5 dead headers / 3,301 lines" counts dead
   *roots*; the closure only loses 5 headers / 1,150 lines. And `__chunk::zero()` (kmemory.hpp:35) is a
   different function with the same name: it is a **predicate** (`ptr == nullptr or len == 0`), used at
   arena.hpp/malloc_forward.hpp live sites. A port must not merge them.
2. **fibmalloc's `src/` is a copy of micron's own vendored allocator.** `micron/src/memory/allocation/abcmalloc/`
   contains the same `__abc.hpp`, `arena.hpp`, `book.hpp`, `metadata.hpp`, `mpsc_free.hpp`, `tapi.hpp`,
   `doctor.hpp`. So symbol lookup returns multiple candidates and "who declares X" can be answered in two
   trees. §1 attributes against the fibmalloc copy, and every `micron/...` cite points into `micron-sam/src/`.
3. **`mutex/locks.hpp` is a heavyweight umbrella** (`:217-225` pulls `queue_lock`, `recursive_lock`,
   `spin_lock`, `unique_lock`, `clh_lock`) included by tapi.hpp:30 for **zero** live symbols — `free_guard`
   already arrives directly in fib_gate.hpp and va_reserve.hpp. Deleting that one include is the largest
   single closure reduction available even to the C++ build.
4. **The generic profile is the amd64-named file.** `config.hpp:34` `#else` → `config_amd64.hpp`, and that
   file's only arch-dependent content is `micron::page_size` (:33) and `numeric_limits<usize>::max()` (:69),
   plus `__default_multithread_safe` gated on `__micron_freestanding` (:84-88). So riscv64 needs no new
   profile file — it needs a riscv64-capable micron.
5. **`bits/__pause.hpp` has no `#else`** (`:14-19`): x86 `pause` (:15), ARM `yield` (:17-18), nothing
   otherwise, and the two real branches carry a `"memory"` clobber. If you only patched `__arch.hpp` to
   gain riscv64, all four live spin loops (fib_gate.hpp:44, :78; mpsc_free.hpp:143; external.hpp:40) plus
   micron's whole lock family lose their delay entirely. To be precise about what is and is not lost: the
   `"memory"` clobber is *not* what keeps those loops re-reading the flag — each condition already
   contains an Acquire atomic (`atom::load(&g.requested, acquire)` / `atom::load(&g.active, acquire)` /
   `test_and_set(acquire)` / `pop()`'s Acquire on `seq` at mpsc_free.hpp:126), and an acquire load is
   itself a compiler barrier that must be re-executed per iteration (verified: a
   `while F.load(Acquire) {}` loop keeps its `lb` + `fence r, rw` inside the loop body, whereas a
   non-atomic `while *x != 0 {}` hoists the load and compiles to `j .self`). So correctness of the spin
   condition survives the empty body; what is lost is only the hint — busy loops hammer the line harder,
   and on an SMT or bandwidth-limited part that measurably slows the thread that is trying to release it.
   `__spin_backoff` would then burn 64 iterations
   (`__backoff.hpp:24-28`, ceiling `MICRON_LOCK_SPIN_LIMIT 64` at `:72`) of literally nothing, because
   `__cpu_pause()` has no body on riscv64 — no hint, no delay, no barrier. (That is the C++ case and it is
   distinct from the Rust case below: `std::hint::spin_loop()` does emit something, and it costs.)

   The Rust replacement, though, is wrong in a way worth writing down — and "inert" would be the wrong
   word for it. `std::hint::spin_loop()` on riscv64 does reach for `pause` — `library/core/src/hint.rs:290`
   dispatches `target_arch = "riscv64"` to `crate::arch::riscv64::pause()`, which is
   `asm!(".option push; .option arch, +zihintpause; pause; .option pop",
   options(nomem, nostack, preserves_flags))`
   (`library/stdarch/crates/core_arch/src/riscv_shared/mod.rs:46-58`). Verified on this board, so the two
   failure modes stay separate:

   - **It really is emitted and really is executed.** `rustc +1.98.0 -O --emit=asm` on a
     `spin_loop(); read_volatile(flag)` loop emits `.option arch, +zihintpause` + `pause` inside `#APP`,
     encoding `0x0100000f` (little-endian `0f 00 00 01`, confirmed with `llvm-mc -show-encoding`), and a
     1000-call loop runs with rc 0, so it does not trap here even though the ISA lacks `zihintpause`.
   - **It grants no ordering and does not force a re-read.** The stronger half of that is directly
     observable, and it is the point a porter is most likely to get wrong: compiling
     `while *x != 0 { spin_loop(); }` over a plain `&u8` emits a single `lbu` *before* the loop and then
     spins on the stale register — the `pause` is in the loop body, the load is not. So `spin_loop()` is
     not a compiler barrier and must never be used in place of one. Both reasons hold, and only the second
     is about the ISA: it is `options(nomem)`, which is what permits the hoist above (the control loop
     without the hint reads once too, so the hoist is attributable to `nomem` rather than to an unrelated
     pass); and on the hardware side, `0x0100000f` is a `FENCE`-opcode **hint** encoding, `fm=0,
     pred=0001, succ=0000`, i.e. `pred=W`, `succ=0` — the encoding the Zihintpause chapter specifies,
     and a no-op for ordering because the successor set is empty (an earlier revision called `pred=0001`
     "the reserved hint bit", which is wrong: `0001` is `W`). Do not describe it as a `FENCE.TSO`:
     `fence.tso` is `0x8330000f` (`fm=8, pred=0011, succ=0011`), a different instruction that *would*
     actually order, and one this board does not advertise `ztso` for. `llvm-mc` will not even
     assemble a bare `pause` without the `.option arch` line. Field layout, evidence, and the
     re-verification commands are in `docs-sam/riscv-fence-encodings-sam.md`.

   So the honest statement is **no ordering effect and no delay guarantee, but real per-call cost**. That
   cost is not free: measured on this Titan, a 200M-iteration loop body of `black_box(())` runs at 0.504 ns
   and the same body plus `spin_loop()` at **3.529 ns**, i.e. **~3.03 ns net per call**; re-measured
   independently for this document in the identical shape I get 0.506 / **3.531** / 3.024 ns, agreeing to
   three digits with `docs-sam/fibmalloc-rust-port-design-sam.md` §7.1. The net depends on loop-body
   composition — with `black_box(i)` carrying a live induction variable instead of `black_box(())` the
   same measurement gives 4.94 ns net — so treat ~3 ns as the floor, not the figure. The practical
   consequence: a porter who reads "inert" expects a free hint and silently adds ~3 ns to every spin
   iteration, in exactly the loops upstream tuned against x86 `pause`.

   Use `spin_loop()` only as a throughput hint. Note this does **not** mean every Rust spin loop is
   missing a barrier: a port that writes the condition as `while flag.load(Ordering::Acquire) { .. }` is
   already ordered by the acquire load, exactly as the C++ is, and needs no extra fence. What must not
   happen is the reverse substitution — relying on `spin_loop()` *instead of* an acquire load, or keeping
   a plain `Cell`/non-atomic read in the condition and assuming the hint makes it visible. Where a spin is
   hot enough that 3 ns/iteration matters, drop the hint and let the `Ordering::Acquire` load carry the
   loop.
6. **No riscv64 syscall-code header exists**: `micron/src/bits/` ships only
   `__syscall_codes_{amd64,arm32,arm64,i386}.hpp`, and `syscall.hpp:13-31` has no `#else`. A shim would
   have to author the entire riscv64 `SYS_*` table that libc already provides.
7. **`abort_state()` does not do what its own comment claims, and it is the fatal-error path.**
   `harden.hpp:17-23` is commented `// NOTE: sys_exit terminates the whole process` and calls
   `micron::sys_exit(__MICRON_ABCMALLOC_CRITICAL_EXIT)` (= 11). But `sys_exit` is
   `micron::syscall(SYS_exit, ret)` (`exit.hpp:32-36`) and `SYS_exit` is **per-thread**; micron has the
   process-wide primitive immediately below it, `sys_group_exit` (`exit.hpp:39-50`, `SYS_exit_group`),
   and its own `abort(int ret)` (`exit.hpp:84-90`) uses *that*. Riscv64 numbers confirm the difference
   is real and not aliased: `SYS_exit = 93`, `SYS_exit_group = 94` (libc
   `…/gnu/b64/riscv64/mod.rs:576,710`). So in a multithreaded program `abort_state()` kills only the
   calling thread and lets the rest of the process keep allocating against state that was just declared
   corrupt, while `exc<…>`-driven failures (freestanding build) do terminate the process — two different
   fatal-error semantics in one allocator. In a single-threaded program the two coincide, which is why
   this has not shown up.
   Reachability, stated conservatively: the live-in-default path is
   `reset_page` → `fail_state()` on gate-acquisition failure (arena.hpp:1298-1300, reached from
   malloc.hpp:91) through `fail_state` mode 0 (`__default_fail_result = 0`, config_amd64.hpp:149,
   config_embed.hpp:155, config_enterprise.hpp:112) → `abort_state`. The other `fail_state()` sites are
   compiled out by default: arena.hpp:735 and :1201 are inside `if constexpr (__default_redzone)`
   (false, config_amd64.hpp:231) and :1301 is inside `if constexpr (__default_persistent_mode)` (false
   unless `MICRON_ABC_PERSISTENT`, config_amd64.hpp:36-39). The `check_oom()` callers arena.hpp:829 and
   :1073 are behind `__default_oom_enable = false` (config_amd64.hpp:158), and `handle_double_free`
   (harden.hpp:41-55, which does reach `abort_state` with `__default_double_free_action = 2`,
   config_amd64.hpp:209) has **no caller anywhere in `src/` or `tests/`** — it is dead surface.
   This is a correctness issue in the C++ as it stands, not an riscv64 or RVWMA artifact. For the port,
   make one explicit decision: `libc::_exit`/`SYS_exit_group` (process-wide, matches the comment and
   `raise`/`micron::abort` path) versus `std::process::abort` (process-wide via `SIGABRT`, but a different exit
   status, so tests that assert on code 11 change expectations). Do not translate `sys_exit` →
   "thread exit" and thereby preserve the bug.

## 7. Verdict: does anything force a C++ shim?

**No. Keep no C++ shim. Port the 13 live facility families to `core`/`std`/`libc` and delete micron.**

The four things that could conceivably force a shim, and their actual status:

- **Architectural primitives.** All 44 `atom::` sites, 123 order-constant sites, 24 atomic
  declarations, 3 fences and 1 CAS are `std::sync::atomic` with a 1:1 ordering mapping. All kernel
  interaction (`mmap`/`mprotect`/`madvise`/`sysconf`/`membarrier`/`gettid`/`tgkill`/
  `pthread_key_create`) exists in `libc` for riscv64 — verified constant by constant in §5.
  Nothing is left over.
- **Language features Rust lacks.** Only three, and none needs C++: atomic access to plain storage
  (fixed by declaring the fields atomic — H1, H2, H3, H5, H10, a design change); placement new (4 live sites →
  `MaybeUninit`/`ptr::write`); a thread-exit hook (→ `libc::pthread_key_create`).
- **Compile-time SIMD sizing.** The one hard blocker, and it is used for a single number: 32. It is
  deleted, not shimmed.
- **Custom ABI.** None. No `sysv_abi`/`regparm`/`thiscall`/`ms_abi` anywhere in `src/`; the only
  `[[gnu::naked]]` functions are in the dead doctor.hpp:274,292. `malloc-c.hpp`'s C ABI is `extern "C"`.

Now the shim's cost side, measured here rather than asserted:

- the live closure is **220 headers / 82,581 lines** carrying **938 arch-token occurrences across
  574 `#if`/`#elif` predicate lines in 119 files** (`archcount-sam.py`);
- the whole micron tree is 1,250 files / 434,389 lines with **2,360 arch-token occurrences across
  1,597 arch-predicated `#if` lines in 308 files**;
- and the shim still has to clear, in a dependency we do not own: `bits/__arch.hpp:64-66` (`#error`),
  `simd/types.hpp:13-15` (`#error`), the absent riscv64 `SYS_*` table (§6 trap 6), a `#else` in
  `__pause.hpp`, sub-word atomic lowering without `zabha`/`zacas`, and the entire §4.2 hazard audit —
  because none of the H1-H10 issues are *architecture* bugs; they are ordering bugs that TSO is hiding
  today, and they must be fixed whether or not micron stays.

So a shim buys a C++ dependency and still leaves the RVWMA work on the table, plus a fork to re-apply on
every micron pull. The port route deletes 36/36 direct headers (14,134 lines), 220 headers / 82,581 lines
of closure, and needs ~200 lines of Rust over `std` + `libc`. Recommendation: port, and treat §4.2 H1-H3 (+ H10)
as
correctness fixes to upstream fibmalloc itself, independent of language.
