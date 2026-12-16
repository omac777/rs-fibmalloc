# fibmalloc upstream test/bench intent, ported as invariants

Read-only analysis lane. No C++ was built (upstream cannot compile on riscv64: `micron/src/bits/__arch.hpp:65`
falls through to `#error "Unsupported architecture. Is your compiler working properly?"`, verified earlier, 20 errors).
No Rust was written or modified. Nothing under any fibmalloc tree was edited or committed.

**Tree used:** the in-workspace upstream is
`/home/fedora/milkv-titan-f45-vibe-jcode/fibmalloc-upstream-sam` (remote `https://github.com/rfgplk/fibmalloc.git`,
HEAD `a7d1b67 "Update README.md"`, 2 commits). I analysed a byte-identical scratch clone so the workspace tree stayed
untouched:

```
/home/fedora/.jcode/scratch/fib-src-sam/fibmalloc     diff -rq tests/ src/ -> 0 differences vs fibmalloc-upstream-sam
/home/fedora/.jcode/scratch/fib-src-sam/micron-sam    the micron dependency (read for guards only)
```

All citations use paths relative to the fibmalloc root, so they resolve identically in either tree. The other name
that appeared in my assignment, `rfgplk-fibmalloc-sam`, does not exist.

Scratch is disposable, so this document is the durable artefact; the probe binaries behind the riscv64 numbers
(`$JCODE_SCRATCH_DIR/fib-atomics-sam/cost2.rs`, `emits.rs`) are cheaply regenerable. There is no `fibmalloc/` Rust
port tree in the workspace yet, so §5 proposes files rather than editing them.

Constants, offsets, and the fib topology numbers come from `docs-sam/fibmalloc-buddy-tree-and-runs-sam.md`
(the buddy-tree lane), not re-derived here.

---

## 0. Reading this document: the harnesses and the verdict conventions

Three things determine whether a "pass" means anything upstream, so state them once here.

**(a) The exit-code convention is inverted from Rust.** `scripts/check.py:189-193` computes
`expected = 0 if folder == "tests" or name in ("dtor_order", "abcmalloc_arena", "abcmalloc_soak_rand") else 1`.
So every file under `tests/core/`, `tests/rigor/`, `tests/doctor/` **must exit 1 to pass**, and `main()` ends with
`return 1`. A `return 0` in those trees *is* the failure signal. The three exceptions are named at `check.py:192`.

That is why the "verdict" lines in many rigor tests are `require(...)` calls whose only effect on failure is
`abort(6)` (`snowball.hpp:57` → `micron::abort(6)`), and reaching `return 1` at the end is the success path.

**Consequence for the port:** do not transcribe `return 1` semantics. In Rust a test passes when it returns `()`.
What must be transcribed is the *set of require() conditions*, which §2 does one file at a time.

**(b) snowball `require` is fatal, not accumulating.** `snowball.hpp:54-58` defines `__exit()` as `[[noreturn]]` and
`micron::abort(6)`; `require` reaches it at `:69`/`:72`. So a snowball test reports its *first* violation and dies.
`sb::skip(why)` (`snowball.hpp:332-336`) increments `__global_skips`, and nothing in `check.py` asserts on that
counter, so a skip is not a pass. Two notes there are worth stealing: the comment at `:40-43` explains that `abort`
rather than `exit` is required because a `require` trip while workers are parked on a flag leaves the grader hanging;
and `:332` states the right rule for config-gated arms — *"assert something DIFFERENT in each arm rather than
asserting nothing in one"* — which §5.7 promotes to a universal requirement.

**Consequence:** any test whose only guard is `require_true(true)` or a `skip` is decoration. I flag those.

**(c) The fib/ fixtures use a different verdict style.** `tests/fib/*.cpp` mostly `return <int code>` from `main()`,
and `scripts/compat.py` runs them with `run(exe)` under `check=True`, so any nonzero exit fails the build lane.
`tests/fib/tree.cpp` additionally runs under `-DABCMALLOC_DISABLE` with `expected = 0` in `cross.py`. These fixtures
are the ones whose *numeric* exit codes are meaningful diagnostics; I preserve that idea as named assertion phases
in the Rust proposal rather than as magic integers.

---

## 1. Inventory: every test and bench target

"Depends" column: `libc` = needs `<cstdlib>`/`<cstring>`/`<vector>` host runtime; `pthread` = needs threads;
`mmap` = needs `mmap`/`mprotect`/`mincore`/`getrusage`/`setrlimit` syscalls; `micron` = pulls micron headers
(`mc::infolog`, `micron::string`, `micron::__chunk`, `micron::atomic_token`, `__cpu_pause`); `fib-int` = reaches
into fibmalloc internals (`__fib_window`, `__fib_topology`, `__arena`, `__remote_push`, `__abc_inspect`).

Note on what the harnesses actually run: `scripts/check.py:cases()` walks `tests/**/*.cpp` and **skips folders named
`general`, `fib`, `abi`** (`check.py:185`). `tests/fib/` is driven by `scripts/compat.py` and `scripts/cross.py`;
`tests/abi/` by `compat.py` + `tests/abi/standalone.sh`; `benches/*` by `bench.py` /
`allocation_bench.py` / `growth.py` / `legacy_bench.py`. `tests/general/*` is skipped and is nine assertion-free
bench drivers, not a coverage tier (§3.1.2). `--matrix` also pulls cases from the *micron* repo
(see §1.8).

### 1.1 Top-level `tests/*.cpp` (expected exit 0)

| # | file | entry | exercises | depends |
|---|---|---|---|---|
| T01 | `simple.cpp` | `main` | one 1 KiB alloc, byte-wise write+read-back, free | libc, micron (infolog) |
| T02 | `alignment.cpp` | `main` | 13 power-of-two sizes, alignment ≥ `alignof(max_align_t)` | libc |
| T03 | `shuffle.cpp` | `main` | 1000 random-size allocs, shuffled, freed in 2 halves | libc |
| T04 | `realloc.cpp` | `main` | 500 blocks grown/shrunk via **malloc+memcpy+free**, not `realloc` | libc |
| T05 | `is_zeroed.cpp` | `main` | 512 allocs sizes 1..1024, asserts whole block reads back 0 | libc, micron |
| T06 | `leak.cpp` | `main` | 1000 allocs, all freed; asserts only the local pointer array was nulled | libc |
| T07 | `stress.cpp` | `main` | 100k random malloc/realloc/free over 1024 slots, memset each time | libc, micron |
| T08 | `extensive.cpp` | `main` | 100M iterations of `free(malloc(i))`, i in 0..1e8 | libc, micron |
| T09 | `extensive_tiered.cpp` | `main` | 1M triples at `i`, `3i`, `100i` | libc, micron |
| T10 | `fuzz.cpp` | `main` | 200k ops over 1024 slots, pattern fill + realloc-prefix verify | libc, micron |
| T11 | `fuzz_conv.cpp` | `main` | 100k ops over 4-deep pointer chains, realloc-prefix verify | libc, micron |
| T12 | `list_strings.cpp` | `main` | 1M push/pop on a malloc'd linked list, pattern verify | libc, micron |
| T13 | `tree.cpp` | `main` | 100k-node N-ary tree, 3 verify passes over node payloads | libc |
| T14 | `broad.cpp` | `main`+16 fns | the grab-bag suite: basic, zero-size, realloc, alignment, integrity, boundaries, many-small, many-large, fragmentation, realloc-stress, random-ops, random-sizes, pathological, perf, double-free awareness | libc; `main` returns `failed==0?0:1` |
| T15 | `primary.cpp` | `main` | 63 named `sb::test_case` blocks over malloc/free/calloc/realloc (see §2.14) | libc, micron, snowball |
| T16 | `threading.cpp` | `main` | 2 pthreads × 1000 ops, independent alloc/free | libc, pthread |

`tests/tree.cpp` and `tests/primary.cpp` coexist with the fib tests of the same idea; `tree.cpp` is a *data-structure*
stress on the allocator, `tests/fib/tree.cpp` is the *buddy tree* unit test. Do not conflate them.

### 1.2 `tests/core/*` (mirror suite; expected exit 1 unless noted)

| # | file | exercises | depends |
|---|---|---|---|
| C01 | `abcmalloc_alloc_free.cpp` | 1000× `malloc(1024)`/`free`, pointer escaped through `void *volatile` to defeat DCE | libc, micron |
| C02 | `abcmalloc_arena.cpp` | `__arena::push/pop` round-trip, 2050 mixed-size pairs, pinned-block isolation, `stats_t` self-consistency (**expects exit 0**) | libc, micron, snowball, fib-int |
| C03 | `abcmalloc_imm.cpp` | `micron::string`/`vector` lifetime exercise, 65536-element vector | micron |
| C04 | `abcmalloc_info.cpp` | prints `musage()` total + per-class (precise/small/medium/large/huge) | micron |
| C05 | `abcmalloc_leak.cpp` | infinite `alloc(1025)`/`dealloc` loop; harness observes RSS, binary never returns | micron, snowball |
| C06 | `abcmalloc_vet.cpp` | `within()` / `is_present()` truth table across alloc/dealloc, incl. `is_present(nullptr)` false | micron, snowball |

`fixture_defines` (`check.py:27-32`) adds `-DFIBMALLOC_LEGACY_SHEETS` to `core/abcmalloc` (micron copy) and
`rigor/abcmalloc_core_allocators`.

### 1.3 `tests/rigor/*` (expected exit 1; 17 files, numbered R01–R18 with R06 unused)

| # | file | exercises | depends |
|---|---|---|---|
| R01 | `abcmalloc.cpp` | per-tier alloc/write/read at precise(256)/small(513)/medium(4096)/large(32768)/huge(262144); `within()`; first/last byte; 200+500 live bitmap saturation; 4096 churn cycles; calloc zeroing; realloc grow/shrink | libc, micron, snowball |
| R02 | `abcmalloc_align_predicate.cpp` | **the alignment-predicate regression**: `micron::__native_alignment == abc::native_block_alignment`; 32-aligned value types get 32-aligned nodes; `round_trips(32/16/64, …)` via `is_present()` on the block start, with positive, control, and *negative* controls | libc, micron, snowball, fib-int |
| R03 | `abcmalloc_cache_grants.cpp` | buddy cache must not serve an oversized block: `query_size(small) <= 2*small + __hdr_offset - 1`; skipped oversized entry stays available for a matching request | libc, micron, snowball, fib-int |
| R04 | `abcmalloc_c_aligned.cpp` | C aligned family `posix_memalign`/`memalign`/`aligned_alloc`/`valloc`/`pvalloc`: alignment, stamp verify, `__aligned_base_of` round-trip, 10k pairs bounded `musage` growth (+1 MiB tolerance), rejection of non-power-of-two / null-pp alignment | libc, micron, snowball, fib-int |
| R05 | `abcmalloc_core_allocators.cpp` | TLSF + buddy allocators standalone: boundary split without overlap, `used()==0` after full drain, single top block on full coalesce, `__flag_invalid` on double-free, overflow rejection without mutating accounting; uses `block_tags[]`, `free_mask`, `free_lists[]`, `fl_bitmap` internals | libc, micron, snowball, fib-int |
| R07 | `abcmalloc_cross_sized.cpp` | cross-thread **sized** dealloc (the fatal path), 192×96B handoff; then VA-reservation exhaustion via `__va_carve`, forcing blocks outside the reservation and requiring `__owner_of() != nullptr` for each | libc, micron+threads, snowball, fib-int (`__va_contains`, `__va_carve`, `__owner_of`) |
| R08 | `abcmalloc_harden.cpp` | `MICRON_ABC_ZERO_ON_FREE` / `POISON_ON_FREE` / `REDZONE` / `ENFORCE_PROVENANCE`: same-thread, size-less, cross-thread free scrubbing; over-sized free clamped not overrun; **foreign pointer not written through**; poison byte `0x7B`; 16-byte user alignment under redzone | libc, micron+`__cpu_pause`, snowball, fib-int |
| R09 | `abcmalloc_huge_boundary.cpp` | order-8 cliff `2^25-32 / -31 / 2^25`; S-1/S/S+1 bracket walk from 2^20 upward; top-of-range reuse; live bracket freed in reverse; 16384 live 513..4095B blocks; `balloc(S).len >= S` at tier boundaries | libc, micron, snowball |
| R10 | `abcmalloc_persistent.cpp` | under `__default_persistent_mode`: **freed addresses are never regranted** (`seen_contains`), `relinquish()` does not unmap (content intact), re-free of a tombstoned block is terminal (no resurrection) | libc, micron, snowball |
| R11 | `abcmalloc_realloc.cpp` | `query_size` honesty (`q >= n`), 16-byte alignment, full fingerprint over the whole granted region; realloc prefix + `query_size` + full-region usability; adjacent-live-block protection; ascending/descending tier crossings; nullptr→alloc, size-0→free, identity | libc, micron, snowball, `abc_rigor` |
| R12 | `abcmalloc_sizes.cpp` | `alloc`/`balloc`/`calloc` round-trip for every `2^12 .. 2^31`; tier-exhaust `80 × 2^k` (> `__max_sheets_huge` = 64); mixed-size interleave freed in reverse; **strict 2 GiB single allocation**; `__alloc_limit` skip on 32-bit | libc, micron, snowball |
| R13 | `abcmalloc_soak.cpp` | single-threaded deterministic 65.5M-op soak (default 1e9): long-tail churn (8192 slots) + pinned cohort (256) + checkerboard fragmentation waves; sweep-every-1M verify; `musage` leak tripwire at `warm + 1 GiB`; `allocs == frees` | libc, micron, snowball, `abc_rigor`, `__cpu_pause` |
| R14 | `abcmalloc_soak_rand.cpp` | same body, **10 runs, fresh random seed per run**, all seeds recorded in a `[SEEDS]` line; harness requires `total~<ops>` markers and 10 `PASSED` lines (`check.py:150-167`) | libc, micron, snowball |
| R15 | `abcmalloc_soak_mt_realloc.cpp` | 16 threads × 512 slots; **every live set rotates to a different worker each epoch** via a phase barrier, so realloc always crosses a live arena; asserts `hard_errors == 0` **and `soft == 0`**, `allocs==frees`, `moves == reallocs`, `grows != 0 && shrinks != 0`, `after_usage <= warm + n·384 MiB`; sizes sampled from `tier_edges[]` | libc, micron+threads, snowball, `abc_rigor`, `__cpu_pause` |
| R16 | `abcmalloc_soak_serial_bulk.cpp` | long alloc *chains* (1024..8192 blocks) to ~8 GiB live; stochastic sweep frees ~20% of chains; soft cap 24 GiB pauses allocation, **hard cap 30 GiB aborts**; `live_count == 0 && live_bytes == 0` at drain | libc, micron, snowball, `abc_rigor`; harness uses `run_bulk` + `os.wait4` peak RSS |
| R17 | `abc_overlap_probe.cpp` | 2M ops, 4096-slot table: **every freshly returned block is range-disjoint from every live block at the instant of handoff** | libc, micron, snowball |
| R18 | `abcmalloc_stress.cpp` | 40+ named cases: tier-cross realloc ladder, 200-cycle realloc oscillation, 4096-iter fingerprint fuzz, bitmap saturation per tier, checkerboard fragmentation, middle-out free order, `vector<vector<vector<u64>>>` nesting, `aligned_alloc` accept/reject matrix, `salloc` zeroing, 1024 retire-then-alloc cycles, `launder`, interior `within()`, `query_size` nonzero, `musage` sanity, reuse storms (32768×256B, 16384×4KiB), stride writes over 128 KiB, `fetch<T>`, `is_present`; plus a **`(FAILS)` soft-check block** (§3.6) | libc, micron, snowball |

### 1.4 `tests/doctor/*` (expected exit 1; `-DABCMALLOC_DOCTOR_HELP`; `wild` expects −11/SIGSEGV)

| # | file | exercises | depends |
|---|---|---|---|
| D01 | `dtor_order.cpp` | ABC-11 teardown-order regression: a namespace-scope `micron::string` freed during static destruction must not fault; `balloc(543).len == 576` exactly; filling to the full granted length is **not** an overflow per `doctor::fsck() == 0`; sized free from a non-owning thread accepted (**expects exit 0**) | libc, micron+threads, snowball, fib-int |
| D02 | `faults.cpp` | argv-selected fault rigs: `double`, `wrongsize`, `foreign`, `corrupt`. Runs with no argv → returns 1 vacuously (§3.2). **The harness never passes argv**, so this is a source-only rig | libc, micron |
| D03 | `overflow.cpp` | past-end write (24→40) then `fsck()`; header clobber via `__builtin_memcpy(q-32,…)` then `fsck()` | libc, micron |
| D04 | `selftests.cpp` | crash-safe handler recovers from a guarded fault ×17 (SA_NODEFER regression); **ledger allocated off the abcmalloc VA (H2)** | libc, micron |
| D05 | `structdump.cpp` | `on_bad_free` diagnostics for a clobbered TLSF `bsize` and a clobbered buddy order; `hw` argv branch mprotects a page PROT_NONE then reads it | libc, micron, mmap |
| D06 | `wild.cpp` | raw-syscall SIGSEGV harness: `sigprocmask`+`tgkill(USR2)`, then NULL deref / non-canonical deref / PROT_NONE guard-page write | libc, mmap, raw syscalls |

`check.py:141-145` additionally requires `doctor/wild`'s log to contain "SIGSEGV", so a *clean exit* is a failure there.

### 1.5 `tests/fib/*` (compat.py/cross.py only; not part of the mirror gate)

These are the fixtures closest to what the Rust port actually needs, because they test the buddy tree and the
run/window machinery rather than libc conformance.

| # | file | exercises | depends |
|---|---|---|---|
| F01 | `tree.cpp` | **the strongest test in the repo.** For all 4 layouts: free-list list-walk integrity vs a shadow `bins[]` array; every interval of rank r that is fully free is discoverable (`supply == possible` via `__fib_yields`); `take(rank)` returns exactly the node the *child-link walk* predicts, not just any valid node; `bool(possible) == bool(id)`; busy-map interval marking; `track()` swap zeroing; final all-available drain; `state[__fib_nil] == inactive`. Plus `static_assert`s that `__fib_tree` is neither copyable nor movable | libc (no micron) |
| F02 | `descriptor.cpp` | the ELF-published inspector descriptor resolves: `__fib_layouts` read at offsets 64/66/68 with stride 70; `__abc_inspect` offsets (`off_windows`, `off_region_base`, `off_region_size`, `off_first_unit`, `off_runs`, `off_run_node`, `off_address`, `off_stride`, `off_slots`, `off_live`, `off_tree_mask`, `off_tree_heads`, `off_node_states`) walk a live window and return the live-slot byte; `live_slot` goes 1→0 across a dealloc; `__arena_node` field offsets | libc, micron, fib-int, `.micron.fibmalloc.roots` section |
| F03 | `subtree.cpp` | sparse-window fixture: `__fib_lookup` maps grants to the expected window, `FIBMALLOC_SUBTREE_RECLAIM` flips the expectation; per-unit fill of a 256 KiB grant; `arena.present()`; a quarantined run keeps its `node`; `tree.state[node] == occupied` for every run; `start[shape.start+i] == shape.start+1` for all pages of the run; `pages_in_use`/`runs_in_use` accounting; `__remote_drain()==1` frees exactly the quarantined grant; double `pop` fails | libc, micron, fib-int |
| F04 | `queue.cpp` | `__mpsc_free_queue<4>`: wrap-around across `usize` max (`(~0>>1)-3` and `~0-3`); full queue rejects; strict FIFO order; `maybe_nonempty()` false after drain; `drain_snapshot` sees a consistent prefix while a concurrent producer publishes into a held cell | libc, `<thread>`, micron atomics, fib-int |
| F05 | `run_batch.cpp` | run geometry from the inside: after 256×32B allocs, first run has `slots==128`, `has(0)`, `used == (cached?64:1)`, `vacant_bits[0] == (cached?0:~1)`; no other slot live; end bytes intact; `__route_dealloc(p+1,0)` and post-free `__route_dealloc(p,0)` both reject; `__remote_push` of 120 blocks then `__remote_drain` clears all; `freeze_sheet` forces the next alloc into a *different* window; `relinquish` frees | libc, micron, fib-int |
| F06 | `reclaim.cpp` | selective reclaim: split every large enough extent, hold grants, free together; a **queued live grant stays live** through a `__remote_push` (`anchor[0] == 91` after an intervening large push); `FIBMALLOC_SUBTREE_RECLAIM`/`__fib_class_demand[1]` gate whether the grant is reused in-window or on a new window; `anchor_run.cls == 1`; final small grant still presentable and poppable | libc, micron, fib-int |
| F07 | `remote_poll.cpp` | `__poll_remote` services the ring bound: 2, 12, and **65 posts** (65 spills into overflow) — after one poll, `items[0]` and `items[64]` are no longer present, and `__remote_drain()` returns `count - expected` | libc, micron, fib-int |
| F08 | `reuse.cpp` | exact-start hint rule for a 700B block spanning two pages: `__route_dealloc(p+32,0)` and `(p+699,0)` reject, `query_size(p) >= 700`, post-free route rejects; `balloc(4096)/balloc(8192)` aliasing; freed 8192 block is regranted as `again == b.ptr`; `freeze_sheet` clears hints so a cached neighbour never returns from a frozen window | libc, micron, fib-int |
| F09 | `spare.cpp` | trim/reuse of backing: find a window with `trim`, pop and check `__fib_lookup(base)==nullptr` but `mincore` still resident; a later grant on the same backing is present and resident at the last page; `reset_page` unmaps (`!lookup && !resident`); repeated for a second worker thread, and after worker exit | libc, `<thread>`, **mmap (`mincore`)**, fib-int |
| F10 | `retention.cpp` | `FIBMALLOC_RETAIN_BYTES_PER_WORKER` budget rounded down to whole backings (`static_assert(allowed == 0 \|\| allowed == 3)`); retained windows are fully resident (`mincore` on the last page); `reset_page` releases; survivor stays live across thread handoff | libc, `<thread>`, **mmap (`mincore`)**, fib-int |
| F11 | `teardown.cpp` | the stable-ID fix for the `abcmalloc_stress.cpp` random-teardown defect: 4096 live blocks at {64,384,1500,8192}, each filled with a **stable-id-keyed** pattern `pattern(i,j)` (not array index), then verified at each pop under swap-removal, every byte | libc, micron |
| F12 | `temporal.cpp` | worker handoff: `launder(size)` for 96/8192/512KiB, twice returns the same pointer on the same thread, a *successor* thread on the same arena gets a different pointer with the old one still live and intact; `retire` vs `dealloc` backlog semantics (128/8192/1 MiB) with `fresh == old` forbidden for retire; a thread that exits with posted frees drains them; `freeze` on another thread; `__default_redzone` realloc/launder_chunk/`query_size == len` interactions | libc, `<thread>`, micron, fib-int |
| F13 | `workers.cpp` | **prefault property**: 1536 × 32B allocs cause zero additional minor faults (`getrusage(RUSAGE_SELF).ru_minflt` delta == 0); cross-thread free of all 1536 with `query_size >= 32`; `__remote_drain()` returns ≤ 64 per call and totals 1536; `resize_chunk(p, ~0, 97)` fails without touching the block; 5 MiB spans; foreign-thread `freeze_sheet`/`relinquish` while owner allocates 20000 blocks | libc, `<thread>`, **getrusage**, fib-int |
| F14 | `worker_failure.cpp` | OOM path: under `setrlimit(RLIMIT_AS, 1)`, `alloc`/`salloc`/`calloc` all return null **and** `query_size(block) >= 64` still works on a pre-existing block; a foreign free routes and drains; after restoring the limit, allocation works again | libc, `<thread>`, `__cpu_pause`, **setrlimit/getrlimit**, fib-int |
| F15 | `failure.cpp` | realloc-failure preservation: under a 128 MiB RLIMIT_AS, `abc::realloc(p, 512MiB)` and `::realloc(p, 512MiB)` both fail leaving `p` live and its byte 542 intact; later 4 MiB alloc still succeeds | libc, mmap/rlimit |
| F16 | `legacy.cpp` | legacy sheet path: `__fib_region` publish/unpublish at a *low* synthetic address (`__sheet_align`) so the outside index is used before the first real reservation; `__tlsf_list` and `__buddy_list` temporal allocate/tombstone/deallocate accounting; `__oor_insert`/`__oor_retire`/`__oor_owner_of` for 65536 and 4096 extents; `sheet<4096>` and `tlsf_sheet<64>` move-construct/move-assign preserving ownership; `__fib_tree` uncopyable/unmovable | libc, micron, fib-int |
| F17 | `sparse_window.hpp` | *fixture*, not a target: builds the single-window-sparse state used by F03 (`remove_other_windows`, `ts_pop`, `__remote_push`) | micron, fib-int |

### 1.6 `tests/abi/*` (compat.py, standalone.sh, freestanding.py)

| # | file | exercises | depends |
|---|---|---|---|
| A01 | `c_caller.c` | C TU calls the C ABI: `__boot_abcmalloc`, `calloc(8,16)` zeroed at byte 127, cross-TU ownership (`fib_client_owns`), `realloc` preserves byte 7, `posix_memalign(4096,513)` aligned, `malloc`/`aligned_alloc`/`memalign`/`valloc`/`pvalloc` all non-null and writable | libc only (pure C) |
| A02 | `provider.cpp` | `extern "C"` entry points over the C++ API; `query_size(p) == balloc(p).len`; dealloc with the granted size | micron, fib-int |
| A03 | `second.cpp` | a second TU allocating from the same provider (ODR / single-instance check) | micron |
| A04 | `standalone.cpp` | installed-header build: `static_assert(MICRON_ABI == 9)`, `balloc`/`dealloc`, and **interposition polarity** — `std::malloc` is owned by fibmalloc unless `-DABCMALLOC_DISABLE` | libc, micron |
| A05 | `standalone.c` | same through a real C caller against the installed lib | libc |
| A06 | `freestanding.cpp` | no-libc: `__boot_abcmalloc`, `balloc(97)`/`balloc(8192)`, `resize_chunk`, tail-byte write, dealloc | **no libc**, `main(int,char**,char**)` |
| A07 | `standalone.sh` | `readelf -SW` must show `.micron.fibmalloc`; `nm -D --defined-only` must list **`W` (weak)** for all 10 exported entry points; both shared and static link paths run | binutils |

`compat.py` additionally asserts, per profile (`abc`, `fib`, `fib-policies`): identical C symbol names/bindings/
visibility across profiles; exactly one of `.micron.abcmalloc`/`.micron.fibmalloc` present; the fibmalloc section is
`A` (allocatable) and **not** `W` (writeable) — read-only geometry; and with `-DABCMALLOC_DISABLE` or
`-D__micron_sanitizer_owns_heap` the provider emits no export symbols except `__boot_abcmalloc`.

### 1.7 `benches/`

| # | file | measures | notes | depends |
|---|---|---|---|---|
| B01 | `abcmalloc_bench.cpp` (529 L) | bulk alloc/free throughput per size class, provider-vs-provider | `print_header` emits `# benchmark=`/`# description=` consumed by bench.py | libc, micron |
| B02 | `abcmalloc_hot_bench.cpp` (317 L) | hot-path (cached) malloc/free/realloc cost | same | libc, micron |
| B03 | `abcmalloc_interleaved_bench.cpp` (358 L) | interleaved multi-size churn | same | libc, micron |
| B04 | `abcmalloc_latency_bench.cpp` (110 L) | per-op p50/p90/p99/p99.9/max latency histograms; calibration loop `value += i` over 2M ops | `ticks()` is x86 TSC | libc, micron |
| B05 | `allocation_profile.cpp` (401 L) | cross-provider allocation profile via `allocation_provider.hpp` | glibc/mimalloc/jemalloc/tcmalloc/tbbmalloc or micron | libc |
| B06 | `malloc_pathways_bench.cpp` (440 L) | each C entry point path (malloc/calloc/realloc/aligned family) cost | x86 TSC | libc |
| B07 | `malloc_pathways_mt_bench.cpp` (365 L) | same, multi-threaded | libc, pthread |
| B08 | `fib_tree.cpp` (117 L) | **pure tree cost, no allocator**: `init` ns/tree over 256 fresh trees; `split` ns/pair (take+release at rank i%3, with all roots above max_rank consumed so each pair must split+coalesce); `fill` ns/pair (take rank 0 until empty then release all); wall vs `CLOCK_THREAD_CPUTIME_ID` | libc, no micron threading |
| B09 | `fib_growth.cpp` (50 L) | 1024 × 32 KiB grants, per-op ticks, `musage()` backing, and `getrusage(RUSAGE_THREAD)` voluntary+involuntary context switches; prints base musage and the minflt delta before/after the 256th block | libc, **getrusage** |
| B10 | `fib_workloads.cpp` (264 L) | latency histograms over real workload shapes; reads `/proc/<pid>/smaps_rollup`-style fields for peak/retained KiB; external-provider variant via `FIBMALLOC_BENCH_EXTERNAL_C` | libc, pthread, mmap, **`__cpu_pause`** |
| B11 | `bench_common.hpp` | shared: `monotonic_ns`, `ticks`, `pin_cpu`, `measure`, `measure_lifecycle`, `summarize`, `clobber` | `ticks()` is **arch-guarded, §4** | libc |

### 1.8 Matrix-only cases (`check.py --matrix`, files live in the micron tree)

`abcmalloc_adversarial.cpp` (deterministic contention shapes + `live_registry` cross-thread reuse-while-live
detection), `abcmalloc_concurrent.cpp` (8/16/32-thread independent churn + cross-thread donation through the MPSC
dealloc path), `abcmalloc_mt.cpp` (1P/1C MPSC free + bidirectional cross-thread + `musage()` cross-arena
aggregation), `abcmalloc_soak_mt.cpp`, `abcmalloc_arena_recycle.cpp` (12 waves × 8 short-lived churning arenas,
usable after 96 thread-arenas), `core/abcmalloc.cpp`, `compiletests/abc_inspect_layout.cpp` (compile-time layout
assert), and the `tests/memory/*.duck` arms (`mem_exhaustive_small`, `mem_fill_patterns`, `mem_large_nt`,
`mem_overlap_exhaustive`) minus any `--arm`/`--arm64`/`--i386` line.

### 1.9 `tests/snowball/*`, `tests/support/*`

Harnesses, not targets. `snowball.hpp` (1083 L): `test_case`/`end_test_case`/`require*`/`check*`/`skip`, plus
`__addr_readable` and a frame-pointer stack walk. `snowball_ext.hpp`, `snowball_ext.hpp` add typed check helpers.
`support/abc_rigor.hpp` (486 L): the fingerprint kit (§5.0) — this is the most valuable file in the repo for the
port and §5 reuses it wholesale.

---

## 2. Invariants, per test

Format for every entry, mirroring `swtd.md`: **Goal of test** / **How the test works** / **What the test checks** /
**Pass criteria**, then **Strength** (my verdict on whether it constrains the allocator) and **Port** (the Rust test
I would write instead). Notation: `granted(p)` = the usable length the allocator reports for `p` (`query_size(p)`, or
`balloc(s).len`); `fill(p,n,k)` writes a pattern keyed on `(p or id, n, k)` and `verify(p,n,k)` re-reads every byte.

The canonical shape most of the suite aims at:

> **INV-CORE** Forall request sizes `s` in the tested set, `alloc(s)` returns `p != null` with
> `align(p) >= min_align`, `granted(p) >= s`, and for all `i in [0,s)`, after `fill(p,s,k)` a re-read yields
> `p[i] == pattern(k,i)`. Furthermore `[p, p+granted(p))` is disjoint from every other live block's range.

The disjointness clause is what turns "non-null" into a real property. Upstream states it only in
`abc_overlap_probe.cpp` and `abcmalloc_core_allocators.cpp`; I promote it to a universal check in §5.

### 2.1 `tests/simple.cpp` (T01)

**Goal of test:** confirm the most basic contract: a request returns memory that belongs to the caller.
**How the test works:** `malloc(1024)`, write `i & 0xFF` to every byte, immediately read every byte back and
`assert` it matches, print, `free`, then `return 0`. Its only output is `mc::infolog("Tests passed")`.
**What the test checks:** byte-for-byte round-trip of a 1 KiB block, at one size, with no intervening allocation.
**Pass criteria:** no assertion fires; exit 0 (`check.py` expects 0 for top-level `tests/`).
**Strength: weak.** Single size. Write and compare are adjacent in the same expression, so the compiler can satisfy
it from a register and the store may never reach memory. No alignment check, no `granted >= s`, no re-read after any
other operation, and nothing at all on the `free`.
**Port:** fold into `alloc_matches_request_across_all_tiers` (§5.1) with the size set widened and a mandatory
`verify` after 1000 interleaved allocations, so a later grant cannot trample it silently.

### 2.2 `tests/alignment.cpp` (T02)

**Goal of test:** every returned pointer is usable for any standard type.
**How the test works:** for `s` in {1,2,4,…,4096} (13 sizes), `malloc(s)`, test `((uintptr_t)p % alignof(max_align_t)) == 0`, `free`.
**What the test checks:** only the alignment of the returned pointer, for 13 sizes, with no write.
**Pass criteria:** all 13 pointers non-null and 16-aligned; exit 0.
**Strength: medium.** The invariant is right but shallow. It checks the *user* pointer only, which is the wrong
quantity when over-alignment is implemented with an interior pointer plus a hidden prefix (`§4.4`), because then the
returned pointer is aligned while the block start is not, and `free` depends on the hidden prefix being found.
**Port:** `alignment_floor_is_arch_honest` (§5.5.5) adds the missing half: `block_of(p)` must resolve and
`dealloc(p)` must work for `a` in {8,16,32,64,…,4096}, plus a negative control proving the alignment predicate can
be false (R02's shape).

### 2.3 `tests/shuffle.cpp` (T03)

**Goal of test:** allocation and free order are independent, i.e. no implicit LIFO requirement.
**How the test works:** allocate 1000 blocks of random size, fill each with a per-block pattern, `std::shuffle` the
pointer array, verify each block's pattern in shuffled order, then free the first half and then the second half.
Finally `for (auto ptr : blocks) assert(ptr == nullptr)`.
**What the test checks:** pattern survival across a shuffled traversal (real), and the final loop checks the test's
own nulling (nothing).
**Pass criteria:** all 1000 verifications match; exit 0.
**Strength: medium, and the reclaim claim is vacuous.** The verify loop genuinely detects cross-block trampling.
The `assert(ptr == nullptr)` loop cannot fail; it is `assert(x == x)` over an array the test wrote two lines earlier.
**Port:** keep the traversal, drop the reclaim claim. State the invariant as: forall permutations π of a live set,
freeing in order π leaves the pool consistent (subsequent allocations succeed, `fsck` clean, no double-handout).
Verify consistency with §5.2's overlap + registry checks, not with pointer arithmetic on a local array.

### 2.4 `tests/realloc.cpp` (T04)

**Goal of test:** growing and shrinking a live block preserves its prefix.
**How the test works:** 500 blocks; each round "resizes" by hand: `alloc(new)`, `memcpy(min(old,new))`, `free(old)`,
then compares the copied prefix.
**What the test checks:** `memcpy` and the harness's own bookkeeping. **`realloc` is never called.**
**Pass criteria:** prefix matches; exit 0.
**Strength: weak / misnamed.** It cannot fail for any allocator behaviour, since the allocator is not involved in
the copy. Its name is misleading and it creates false coverage confidence in the mirror suite.
**Port:** delete, replaced by `realloc_preserves_prefix_over_reported_grant` (§5.3) which calls the real entry point
across tier edges in both directions.

### 2.5 `tests/is_zeroed.cpp` (T05)

**Goal of test:** document that freshly obtained memory reads back as zero.
**How the test works:** 512 allocations of sizes 1..1024, `memset(0)` the expectation by *reading* every byte and
asserting it is 0, then free.
**What the test checks:** forall `s` in 1..1024, forall `i < s`: `alloc(s)[i] == 0`.
**Pass criteria:** every byte zero; exit 0.
**Strength: strong assertion, wrong contract.** It passes because fibmalloc hands out never-before-written pages.
It is not portable to any allocator that recycles, and this allocator recycles by design (R03 asserts reuse). So a
correct Rust port can fail this test.
**Port:** `no_zero_contract_on_recycled_malloc` (§5.1): assert zeroing only for the *first* grant of a fresh window,
and assert that no zeroing claim holds after a free/realloc cycle. See §3.3.

### 2.6 `tests/leak.cpp` (T06)

**Goal of test:** show that a balanced alloc/free workload leaks nothing.
**How the test works:** 1000 allocations, fill, free all, then set each array slot to `nullptr`, then loop asserting
every slot is `nullptr`.
**What the test checks:** the test's own stores. Nothing about the allocator's internal state.
**Pass criteria:** the final loop never fires; exit 0.
**Strength: fully vacuous.** It cannot fail. It is the clearest example of the pattern in §3.1.
**Port:** replaced entirely by §6's four reclaim layers, which measure RSS, accounting, and mapping state.

### 2.7 `tests/stress.cpp` (T07)

**Goal of test:** 100 000 random malloc/realloc/free operations over a 1024-slot table never corrupt the heap.
**How the test works:** fixed-seed RNG; each op picks a slot and either allocates (with a random size), reallocs, or
frees; every live slot is `memset` after each allocation.
**What the test checks:** non-null returns and absence of a crash. Corruption would be caught only accidentally, by
the next `memset` on the same slot.
**Pass criteria:** 100k ops complete; exit 0.
**Strength: medium.** Wide state coverage, thin oracles. No live-slot verification pass, no overlap check, no
`granted >= s`.
**Port:** `single_thread_soak` (§5.4) keeps the op mix but adds `fp_check` sweeps over **all** live slots every
1M ops, plus the `LiveRegistry` double-handout check, which is what upstream does in `abc_overlap_probe.cpp`.

### 2.8 `tests/extensive.cpp` / `extensive_tiered.cpp` (T08, T09)

**Goal of test:** every size from 0 to 1e8 must allocate and free, exercising every tier and every rank transition.
**How the test works:** `for (i in 0..1e8) free(malloc(i))`. Tiered variant: 1M iterations of three allocations at
`i`, `3i`, `100i` freed in reverse.
**What the test checks:** success only. Not even that reliably: the pointer is unused, so an optimizer can delete the
call (contrast `core/abcmalloc_alloc_free.cpp`, which introduces `void *volatile escaped` precisely to stop that).
**Pass criteria:** no null dereference; exit 0.
**Strength: medium.** Enormous coverage, zero depth. Its real value is as a fuzzing substrate: it is very likely to
hit a rank-transition bug, but only because the subsequent allocation crashes, not because the test asserts. The
source says so: `// comp with debug_notices = true to verify correct patterns`.
**Port:** keep as a `#[ignore]`-by-default long test, but make the pointer volatile (`std::hint::black_box`) and
add a periodic `query_size >= s` assertion. Cheaper and stronger: §5.1's explicit tier-edge size set.

### 2.9 `tests/fuzz.cpp` (T10)

**Goal of test:** realloc preserves the prefix under a random op stream.
**How the test works:** 200k ops over 1024 slots. On realloc: read the old size, `realloc`, then for
`i < min(old,new)` (clamped by `i < a.size`) assert `q[i] == pat0[i]`, then choose a *new* pattern.
**What the test checks:** the genuine realloc-prefix property, one step deep.
**Pass criteria:** all prefix checks match; exit 0.
**Strength: medium-strong.** Right property, right entry point. Two gaps: the pattern is re-chosen after each check
so a corruption is only caught on the very next op; and `if (p && sz) memset(...)` (§3.2) silently shrinks coverage
when an allocation returns null.
**Port:** `realloc_preserves_prefix_over_reported_grant` (§5.3) with a stable id-keyed fingerprint (so it survives
the move, `abc_rigor.hpp:81`) and hard-fail on null.

### 2.10 `tests/fuzz_conv.cpp` (T11)

**Goal of test:** pointer-valued payloads survive a realloc of the block that stores them.
**How the test works:** 100k ops maintaining 4-deep pointer chains; each realloc verifies the prefix as in T10, then
re-links the chain.
**What the test checks:** prefix preservation, plus that the chain links remain dereferenceable.
**Pass criteria:** chains walk cleanly; exit 0.
**Strength: medium.** Chain interiors are written once at construction and never re-verified after a move, so a
stale interior pointer is only caught if the walk happens to touch that link.
**Port:** §5.4 churn with `gen`-keyed fingerprints; the generation counter is what makes a stale link *detectable*
rather than merely unlikely.

### 2.11 `tests/list_strings.cpp` (T12)

**Goal of test:** a live block is never scribbled by unrelated allocations, over a realistic data structure.
**How the test works:** 1M push/pop operations on a malloc'd linked list whose nodes hold malloc'd strings; each node
records `(size, pattern)`; on eviction, the whole payload is re-read and compared.
**What the test checks:** forall live node `n`, at insert time and again at eviction time, every byte of `n`'s
payload equals its recorded pattern.
**Pass criteria:** 1M ops, zero mismatches; exit 0.
**Strength: strong.** Whole-region verify at two separated points means a trample is caught even if it happens
mid-run. This is the best of the top-level tests.
**Port:** keep as-is, in Rust, as `live_payload_survives_churn`, with the fingerprint keyed on a stable id
(see F11/R18 §3.6 for the bug that bit the equivalent C++ check).

### 2.12 `tests/tree.cpp` (T13)

**Goal of test:** a large N-ary tree of malloc'd nodes survives construction and three verification passes.
**How the test works:** build 100k nodes; seed from `steady_clock`; each node holds a payload string and a parent
pointer; three passes verify payloads and `child[i].parent == this`.
**What the test checks:** payload byte equality and pointer-graph self-consistency.
**Pass criteria:** all three passes clean; exit 0.
**Strength: strong-ish but not reproducible** (§3.4 — time-seeded).
**Port:** keep, with a fixed seed plus a seed-printing harness like R14.

### 2.13 `tests/broad.cpp` (T14), 16 sub-suites

**Goal of test:** broad functional coverage of the C API surface.
**How the test works:** 16 functions, each with its own `TEST_ASSERT(cond, msg)` counters, `main` returns
`failed == 0 ? 0 : 1`.
**What the test checks:** per sub-suite, in the swtd shape:

| sub-suite | how it works | what it checks | pass criteria | strength |
|---|---|---|---|---|
| `basic_malloc_free` | alloc 100B/1B/1MiB/100MiB, free; `free(NULL)`; 10 allocs | non-null only; two asserts are literally `TEST_ASSERT(true,…)` | the non-null ones | **weak** |
| `zero_allocation` | `malloc(0)` twice, compare | `p1 == null \|\| p1 != p2`, then both freeable | no aliasing of two zero-size results | **good**: permits both standard behaviours, rejects only aliasing |
| `basic_realloc` | NULL→alloc equivalence; grow/shrink; `realloc(p,0)`; 5 doublings | whole old region prefix; 10-byte fingerprint | prefix matches | medium |
| `realloc_edge_cases` | 1KiB→10MiB; same-size; 200/100 alternating ×10 | the 1 KiB prefix; contents unchanged on same-size | succeeds | medium |
| `alignment` | malloc ladder + realloc ladder | `ptr == null \|\| align(p) >= 8` | all aligned | **weak**: a null passes silently (§3.2.1) |
| `data_integrity` | position-keyed pattern over 1024 and 512 bytes | byte-for-byte, re-verified after 512→2048 grow | zero mismatches | good |
| `boundaries` | 17 powers of two; boundary ∈ {64,256,1024,4096} at `b-1,b,b+1` | whole-region write+verify | all succeed | **good**; the `b±1` triple is the shape I reuse |
| `many_small_allocations` | 10k allocs sized 16..80 | non-null | all non-null | medium |
| `many_large_allocations` | 100 × 1 MiB | non-null | **`ptrs.size() > 0`** | **weak**: one success out of 100 passes |
| `fragmentation` | 1000 alternating 32/1024; free every other; refill | that holes are reusable | **`realloc_count > 0`** of 500 | **weak**: "at least one" not "all" |
| `realloc_stress` | 100 reallocs to `16+(i*i*13)%10000` | a monotone non-increasing `min_size` prefix | prefix matches | **good**: tracks that shrinks reduce the preserved set |
| `random_operations` | 5000 ops, `std::random_device` | non-null, no crash | **`> 0` successes** | **weak** + unreproducible |
| `random_sizes` | 100 × 5 size distributions | non-null | **`ptrs.size() > 0`** | **weak** |
| `pathological_patterns` | 1000 same-size cycles; growing pyramid; reverse free; 16/8192 alternating | mostly completion | two asserts are `> 0` or `true` | mixed |
| `performance` | three timing loops | nothing | `TEST_ASSERT(true,…)` | **decoration**; belongs in §1.7 |
| `double_free_awareness` | free twice, print whether the address was reused | prints only | `TEST_ASSERT(true,…)` | **explicitly not a safety guarantee**; port as an observation, never an assert |

**Port:** keep `zero_allocation`, `data_integrity`, `boundaries`, `realloc_stress`, `double_free_awareness` (as a
`println`, not an assert). Drop the rest in favour of §5.1–§5.3, which assert on all iterations rather than `> 0`.

### 2.14 `tests/primary.cpp` (T15)

**Goal of test:** a named-case catalogue over the four C entry points.
**How the test works:** 63 `sb::test_case { "name", []{…} }` blocks, each with `require*` guards, run by the snowball
runner.
**What the test checks:** per case: non-null, alignment, writability, `query_size >= request`, calloc zeroing at
several offsets, realloc prefix at each of 17 doublings from 1 byte, free(NULL), and cross-size reuse.
**Pass criteria:** every case's requires hold (a violation aborts with code 6, so a 0 exit means all 63 passed).
**Strength: good** — the naming gives per-case attribution, which the single-`main` tests lack. The 1-byte→64 KiB
realloc chain is the single most useful case in it.
**Port:** keep the case *names* as Rust test names (`#[test] fn realloc_chain_1b_to_64k()`), because attribution is
the point.

### 2.15 `tests/threading.cpp` (T16)

**Goal of test:** concurrent use from two threads does not break the allocator.
**How the test works:** `pthread_create` ×2; each does 1000 iterations of `malloc`/write/`free` on independent
blocks; accumulates `freed_bytes += size; // approximate`; prints the totals; joins.
**What the test checks:** nothing. There is no assertion anywhere in the file. A `catch (memory_error &)` even
converts an allocation failure into a printed line and a null pointer (§3.2.6).
**Pass criteria:** the process exits 0, i.e. it did not crash.
**Strength: weakest test in the repo** for a concurrent allocator.
**Port:** `mt_realloc_epoch_rotation` and `adversarial_contention_shapes` (§5.4): barrier-synchronised epochs so
grants really cross threads, the `LiveRegistry` for double-handout detection, and full fingerprints on every live
slot at every epoch boundary.

### 2.16 `tests/core/abcmalloc_alloc_free.cpp` (C01)

**Goal of test:** 1000 × (`malloc(1024)`/`free`) survives in the mirror build.
**How the test works:** loop, and store the pointer into `void *volatile escaped` so the calls are not dead-code
eliminated. Then `return 1`.
**What the test checks:** that the calls happen. No property is asserted.
**Pass criteria:** exit 1, which `check.py:189-193` *inverts* into a pass.
**Strength: a build/link smoke test, not a test.** Its only real content is the `volatile` trick, which is worth
knowing about because it means the equivalent Rust test needs `black_box`.
**Port:** covered by `single_thread_soak`. Keep only as a `smoke_test` for interposition.

### 2.17 `tests/core/abcmalloc_arena.cpp` (C02, expects exit 0)

**Goal of test:** the `__arena` push/pop interface is a sound hybrid of bump allocation and buddy recycling.
**How the test works:** push a grant, write its first and last byte, pop it; 2050 push/pop pairs with sizes 1..1e6
from `xorshift32(0xBADC0DED)`; pin one 4096 block and push 8192 intervening blocks sized 30..4522 B; then, if
`MICRON_ABC_STATS`, read `stats_t`.
**What the test checks:** forall requests `w`: `push(w)` returns `!invalid && ptr != null && len >= w`, both
endpoints writable, and `pop` returns true; the pinned block's bytes are unchanged by 8192 pushes; and the counter
self-consistency `dealloc <= alloc`, `throughput >= req`, `freed <= throughput`.
**Pass criteria:** all requires hold; exit 0 (one of the three explicit exceptions at `check.py:192`).
**Strength: strong** on the grant contract. The stats case is a **skip** in the default build because
`MICRON_ABC_STATS` is off, so that assertion never runs unless configured (§3.2.4).
**Port:** `arena_push_pop_recycles` + `pinned_block_survives_churn` (§5.6), plus making the stats case *fail* rather
than skip when counters are compiled out (§5.7).

### 2.18 `tests/core/abcmalloc_imm.cpp` (C03)

**Goal of test:** `micron::string` and `micron::vector` live correctly on top of the allocator.
**How the test works:** build/destroy a 65536-element vector and assorted strings; no `alloc` call is made directly.
**What the test checks:** that containers construct, mutate, and destruct without crashing.
**Pass criteria:** exit 1 (= pass).
**Strength: smoke test.** Not an allocator invariant; it tests the container layer.
**Port:** unnecessary — Rust's ownership system makes this a compile-time property. Skip, and say so.

### 2.19 `tests/core/abcmalloc_info.cpp` (C04)

**Goal of test:** print the allocator's self-reported accounting.
**How the test works:** call `musage()`, print total and per-class (precise/small/medium/large/huge) figures.
**What the test checks:** nothing; it is an observation dump.
**Pass criteria:** exit 1 (= pass).
**Strength: not a test.** Useful as a baseline for §6's bounded-growth checks.
**Port:** expose `fib::stats()` and make the *report* part of §6's Layer 2, where the numbers actually gate.

### 2.20 `tests/core/abcmalloc_leak.cpp` (C05) — the reclaim oracle

**Goal of test:** prove that a balanced churn workload does not grow resident memory.
**How the test works:** `for (;;) for (i in 1..500) { a = alloc(1025); dealloc(a); }` — the binary **never returns**.
`check.py:126-127` recognizes the name, sets `stage = "RSS observation"`, and hands it to
`scripts/observe.py::observe_leak`, which samples `/proc/<pid>/stat` once per second for 12 s.
**What the test checks:** two external quantities: CPU time (`[11]+[12]`, utime+stime) and RSS (`[21]`, in pages).
**Pass criteria:** `samples[-1].cpu > samples[2].cpu` (still running, not wedged) **and**
`max(rss for samples[3:]) <= samples[2].rss + 256` pages (1 MiB).
**Strength: strong, and the only true reclaim proof upstream.** The verdict lives entirely outside the binary.
**Port:** §6 Layer 1, `reclaim_bounds_resident_memory`, with the same sampling rule plus an explicit
"the churn actually happened N times and touched every page" guard, so it cannot pass for the wrong reason.

### 2.21 `tests/core/abcmalloc_vet.cpp` (C06)

**Goal of test:** the liveness predicate is exact, including on pointers the allocator never handed out.
**How the test works:** for one size per class, `within()` a live block, `dealloc`, then `is_present()` on the same
address; also `is_present(nullptr)`.
**What the test checks:** `is_present(p)` is true iff `p` is live, and the null case is false.
**Pass criteria:** both halves observed; exit 1 (= pass).
**Strength: strong as a predicate test.** The negative half (false after dealloc) is exactly what makes it worth
porting, because the positive half alone is satisfiable by a stub that always says true.
**Port:** `liveness_predicate_is_exact` (§5.2), plus a required non-vacuity count of both outcomes (§5.7).

### 2.22 `tests/rigor/abcmalloc.cpp` (R01)

**Goal of test:** each tier routes to its own path and every tier's grant is usable.
**How the test works:** alloc at precise(256)/small(513)/medium(4096)/large(32768)/huge(262144); write, read back,
check `within()`, check first and last byte; hold 200 then 500 live blocks and check payloads stay distinct; churn
4096 alloc/free cycles; `calloc` zeroing; realloc grow and shrink.
**What the test checks:** INV-CORE per tier representative, plus live-set isolation under saturation.
**Pass criteria:** every require holds; exit 1 (= pass).
**Strength: strong.** Tier representatives plus bitmap saturation is a real combination.
**Port:** §5.1's size set is denser than R01's five representatives; keep R01's 500-block live set in
`no_live_blocks_overlap`.

### 2.23 `tests/rigor/abcmalloc_align_predicate.cpp` (R02) — best-designed test in the repo

**Goal of test:** the alignment routing bound that callers derive must be the *same value* the allocator uses, and
the block-resolution predicate must actually discriminate.
**How the test works:** `require(micron::__native_alignment == abc::native_block_alignment)`; allocate value types
declared `alignas(32)` and check the node is 32-aligned; `round_trips(32/16/64, …)` takes the returned pointer,
derives the block start, and asks `is_present()` on it before and after release; then a **positive control** (a
plain 16-byte grant resolves), a **control**, and a **negative control** that proves `is_present` can answer `false`
and that the alignment predicate can be false (an address 16 past a 32-aligned one).
**What the test checks:** equality of two independently derived constants; round-trip resolvability at three
alignments; and the discriminability of the predicate itself.
**Pass criteria:** all requires hold; exit 1 (= pass). With `MICRON_ABC_REDZONE` off the file itself notes the cases
become "regression coverage, not the finding", and `require(native != __hdr_offset)` is then not exercised.
**Strength: the strongest design in the repo**, because it is the only test that deliberately includes assertions
that would fail if the mechanism under test were stubbed out. The comment explaining why — anyone deriving the bound
from `__hdr_offset` or a literal 32 "disagrees with the allocator at exactly alignment 32, and nowhere else" — is
the whole reason the test exists.
**Port:** §5.5.5 + `liveness_predicate_is_exact`, and promote "include a control that would fail" from a special
case to the universal rule in §5.7.

### 2.24 `tests/rigor/abcmalloc_cache_grants.cpp` (R03)

**Goal of test:** a per-class free cache must not satisfy a small request with an oversized block, and must not lose
the entry it skipped.
**How the test works:** `p = alloc(large)`; `q = alloc(small)`; `r = alloc(large)`; then compare `q`'s reported size
against the bound, and under per-class caching check that `r == p`.
**What the test checks:** `query_size(alloc(small)) <= 2*small + __hdr_offset - 1`; `r != q`; the skipped entry is
still available; `q`'s first/last bytes unchanged by `r`'s allocation.
**Pass criteria:** requires hold. Note `verify(p != nullptr); if (!p) return;` in `probe` — a null counts one failure
and skips six further assertions on that pair (§3.2.3).
**Strength: strong**, with a config-conditional identity clause.
**Port:** `grant_is_bounded_for_small_requests` (§5.1) with hard-fail on null.

### 2.25 `tests/rigor/abcmalloc_c_aligned.cpp` (R04)

**Goal of test:** the whole C aligned-allocation family is coherent, including its rejection rules.
**How the test works:** forall `a` ∈ {8,…,4096} × `n` ∈ {1,7,32,100,333,4096,65536}: call
`posix_memalign`/`memalign`/`aligned_alloc`/`valloc`/`pvalloc`, stamp the whole region, verify it, round-trip
`__aligned_base_of`; then feed it a stack address, a static, null, a plain `malloc` result, an under-aligned value,
and a *copied prefix at another address*, expecting rejection; then 10k 8 KiB pairs measuring `musage` growth; then
`realloc` a `posix_memalign` pointer.
**What the test checks:** alignment, whole-region writability, base resolution, rejection of six foreign-input
classes, `after <= before + (1 << 20)`, and realloc-on-aligned preserving contents while freeing the old block.
**Pass criteria:** all requires hold; exit 1 (= pass).
**Strength: strong**, and one of only two tests with a deliberate negative-control section.
**Port:** §5.5.5 plus `foreign_pointers_are_rejected` (reuse R08's "never written through" check).

### 2.26 `tests/rigor/abcmalloc_core_allocators.cpp` (R05)

**Goal of test:** TLSF and the buddy allocator are individually correct as standalone pools, independent of the
routing layer.
**How the test works:** 64+ blocks at the TLSF size-class boundaries inside a fixed 64 KiB buffer; free odd indices,
then even; then exhaust and return everything; then deliberately overflow a size and double-free.
**What the test checks:** pairwise `non_overlapping` at handoff; `used()` returns to 0; after full return exactly one
top free block with `bsize == pool total`, `flags == __block_free`, correct `prev_phys`; a second `deallocate` returns
`__flag_invalid`; buddy restores `free_mask == 1 << (max_order-1)` and every `tags[i] == __tag_none`; and an
overflow request returns `{null,0}` **without mutating accounting counters**.
**Pass criteria:** all requires hold; exit 1 (= pass). Built with `-DFIBMALLOC_LEGACY_SHEETS` (`check.py:27`).
**Strength: strong** at metadata level — this is what F01 does for the fib tree, and it is the best available spec
for a Rust `BuddyPool`. One weak line: `require(alloc.fl_bitmap != 0, true)` after full return is a loose proxy
where the buddy sibling asserts the exact mask (§3.1.11).
**Port:** `tlsf_pool_boundaries`, `buddy_pool_restores_top`,
`overflow_sizes_reject_without_side_effects` (§5.6); replace the `!= 0` with the exact expected bitmap.

### 2.27 `tests/rigor/abcmalloc_cross_sized.cpp` (R07)

**Goal of test:** freeing a block from a thread that does not own it, *with* a size argument, must not be fatal —
and must still work for blocks outside the VA reservation.
**How the test works:** thread A allocates 192 blocks of 96..127 B, publishes them with a `release` store; thread B
frees each with its granted size. Phase two exhausts the reservation via `__va_carve` so grants land outside it, then
requires `__owner_of(p) != nullptr` for each.
**What the test checks:** no `memory_error_abc_dealloc_size`; correct bytes intact after the handoff; and
`require_true(outside > 0)`.
**Pass criteria:** all requires hold; exit 1 (= pass). Uses `__cpu_pause` in the handoff spin (a no-op here, §4.1).
**Strength: strong**, and it is the **only** test in the repo that asserts its own setup was effective —
`require_true(outside > 0)` means the test fails when it stops covering the case it targets. That single line is
worth more than most of `broad.cpp`.
**Port:** copy that discipline verbatim into §5.4's `cross_thread_sized_free` and into §5.7's universal rule.

### 2.28 `tests/rigor/abcmalloc_harden.cpp` (R08)

**Goal of test:** the four hardening knobs do what they claim, and foreign pointers are provably untouched.
**How the test works:** compile-time variants `MICRON_ABC_ZERO_ON_FREE` / `POISON_ON_FREE` / `REDZONE` /
`ENFORCE_PROVENANCE`; free same-thread, size-less, and cross-thread; free with an over-stated size against a block
with a sentinel after it; call `dealloc` on a stack pointer; realloc under redzone and write exactly to the new last
byte.
**What the test checks:** zeroing/poisoning occurs on all three free paths (poison byte `0x7B`); an over-sized free
is clamped so the sentinel survives; a foreign pointer is **never written through**; redzone keeps 16-byte user
alignment and re-arms the trailing canary on an in-place grow.
**Pass criteria:** all requires hold; exit 1 (= pass).
**Strength: strong.** "Foreign pointer not written through" is the assertion most hardening implementations forget.
**Port:** keep all four knobs as Rust feature flags and port each assertion, especially the foreign-pointer one.

### 2.29 `tests/rigor/abcmalloc_huge_boundary.cpp` (R09)

**Goal of test:** the buddy order boundary is exact, with no off-by-one at `2^25`.
**How the test works:** allocate `2^25-32`, `2^25-31`, `2^25` simultaneously and touch head/mid/tail; walk
`S = 2^k, k >= 20` allocating `S-1`, `S`, `S+1`; free the live bracket in reverse; hold 16384 live blocks sized
513..4095 B to force the small tier past its initial sheet.
**What the test checks:** all three cliff sizes succeed; `balloc(S).len >= S` at tier boundaries; the top-of-range
block is regranted after free; tier growth actually happened.
**Pass criteria:** all requires hold; exit 1 (= pass).
**Strength: strong.** `2^25-32 / -31 / 2^25` is precisely the triple a rounding error survives.
**Port:** `power_of_two_bracket_walk` (§5.1) plus a Rust `order_of(len)` unit test asserting the boundary function
directly, not only through allocation.

### 2.30 `tests/rigor/abcmalloc_persistent.cpp` (R10)

**Goal of test:** in persistent mode, addresses are never recycled.
**How the test works:** alloc/free cycles recording every returned pointer in a vector; on each new grant, a linear
`seen_contains` scan asserts it was never handed out before; then `relinquish()` and read the old bytes; then re-free
a tombstoned block and alloc again.
**What the test checks:** address monotonicity; `relinquish` neither unmaps nor clears (content intact); a re-free is
terminal — no resurrection.
**Pass criteria:** requires hold; exit 1 (= pass). **But** the whole body is inside
`if (__default_persistent_mode)` with `else require_true(true)`, so in the default configuration this test asserts
nothing (§3.1.8).
**Strength: strong when enabled, vacuous when not.** A green run does not tell you which happened.
**Port:** make the configuration requirement *fail* rather than skip (§5.7), or build the test twice with the
feature on and off and assert the different behaviour in each.

### 2.31 `tests/rigor/abcmalloc_realloc.cpp` (R11)

**Goal of test:** `query_size` is honest about what is writable, and realloc keeps its promises within that report.
**How the test works:** allocate across tier edges; for each live block `full_check` the **entire granted region**, not
just the request; keep 64 neighbours live with fingerprints; realloc up and down through tier edges; test the special
cases.
**What the test checks:** `q >= n`; 16-byte alignment; the whole granted region writable and isolated; prefix
preservation; `realloc(null,n)` ≡ alloc; `realloc(p,0)` ≡ free; same-size identity; a grow never corrupts a neighbour.
**Pass criteria:** `hard_errors == 0` and all requires hold; exit 1 (= pass).
**Strength: strong**, and the key design choice is checking the *granted* region: an allocator that reports more than
it grants is caught here.
**Port:** this is the spec §5.3 adopts as hard invariants, per the decision in §3.6.

### 2.32 `tests/rigor/abcmalloc_sizes.cpp` (R12)

**Goal of test:** no size class is broken, including the huge tiers and a 2 GiB single allocation.
**How the test works:** every `2^12..2^31`: `alloc`/`balloc`/`calloc` round-trip with `spot_write_verify`; then 80
simultaneous blocks of `2^18`…`2^24` (exceeding `__max_sheets_huge = 64`); then interleaved mixed sizes freed in
reverse; then one strict `1 << 31` with first/mid/last writes; `__alloc_limit` skip on 32-bit.
**What the test checks:** success, 8-alignment, and three written bytes per block.
**Pass criteria:** all requires hold; exit 1 (= pass).
**Strength: medium-strong.** Its value is the 80-block exhaustion case: it is the canary for the historical "Bug A"
where the allocator returned silent `{null,0}` past the sheet cap. The coverage hole is `spot_write_verify` — three
bytes for a 2 GiB grant never proves the grant is writable (§3.5).
**Port:** `tier_exhaust_beyond_sheet_cap`, `strict_2gb_allocation`, and **replace spot checks with full fingerprints
below `FP_FULL_LIMIT` and head/mid/tail canaries above, printed as an explicit coverage budget** (§5.0, §5.7).

### 2.33 `tests/rigor/abcmalloc_soak.cpp` / `_soak_rand.cpp` (R13, R14)

**Goal of test:** find rare corruption under long, deterministic, reproducible churn.
**How the test works:** default 1e9 ops (65.5M in the shipped log): 8192-slot long-tail churn, a 256-block pinned
cohort, checkerboard fragmentation waves; `fp_check` sweeps every 1M ops; `musage` tripwire at `warm + 1 GiB`;
`allocs == frees` at the end. R14 is the same body run 10× with a fresh seed each time and all seeds printed on one
`[SEEDS]` line, which `check.py:150-167` parses along with `total~<ops>` markers and 10 `PASSED` lines.
**What the test checks:** fingerprint integrity, pinned-cohort integrity, accounting balance, bounded mapped growth.
**Pass criteria:** zero errors; `usage <= warm + 1 GiB`; for R14, 10 passes **and** 10 recorded seeds.
**Strength: medium-strong.** Enormous reach, but above `ABC_FP_FULL_LIMIT = 4096` it uses head/mid/tail canaries
only, so a middle-of-block corruption is invisible by design. R14's seed printing is the correct reproducibility
pattern; adopt it.
**Port:** `single_thread_soak` + `st_random_seed_soak` (§5.4), keeping the seed-print contract.

### 2.34 `tests/rigor/abcmalloc_soak_mt_realloc.cpp` (R15)

**Goal of test:** prove that realloc works when the block's owner changes underneath it, which is the case that a
per-arena free list gets wrong.
**How the test works:** 16 threads × 512 slots. Each epoch, a barrier makes **every live set rotate to the next
worker**, so each realloc is issued from a thread that did not allocate the block. Sizes come from `tier_edges[]`.
Counters: `allocs`, `frees`, `reallocs`, `moves`, `grows`, `shrinks`, `foreign`, `oom`, `hard_errors`, `soft`.
**What the test checks:** `hard_errors == 0` **and `soft == 0`** (stricter than the single-threaded soak),
`allocs == frees`, `moves == reallocs`, `grows != 0 && shrinks != 0`, `foreign == reallocs + oom`, and
`after_usage <= warm + n·384 MiB`.
**Pass criteria:** all of the above; exit 1 (= pass).
**Strength: strong**, and the best-designed concurrency test: `moves == reallocs` and `foreign == reallocs + oom`
are *coverage assertions* proving the scenario was actually the intended one, in the same spirit as R07's
`require_true(outside > 0)`.
**Port:** `mt_realloc_epoch_rotation` (§5.4), including the coverage clauses. Note the `soft == 0` requirement
conflicts with `abc_rigor.hpp`'s own stance that soft prefix losses are legitimate (§3.6) — pick one and say which.

### 2.35 `tests/rigor/abcmalloc_soak_serial_bulk.cpp` (R16)

**Goal of test:** verify bounded memory under very large live sets, where tier transitions and window growth are
saturated.
**How the test works:** build long alloc *chains* of 1024..8192 blocks until ~8 GiB is live; every so often a
stochastic sweep frees ~20% of chains; a 24 GiB soft cap pauses allocation, a 30 GiB hard cap aborts.
`check.py` runs it through `run_bulk` and takes peak RSS from `os.wait4`.
**What the test checks:** that the caps are honoured and that after the final drain `live_count == 0` and
`live_bytes == 0`.
**Pass criteria:** no abort; drained to zero; peak RSS within the harness budget.
**Strength: medium.** The caps are real contracts; the zero-drain check is bookkeeping on the test's own counters, so
it proves the test's arithmetic, not the allocator's reclaim (§6 explains why `musage` cannot show return-to-zero).
**Port:** `bulk_memory_bounded` (§5.4) with the added requirement `reached == true` so the test cannot pass by
allocating nothing; move the actual reclaim proof to §6 Layers 1 and 3.

### 2.36 `tests/rigor/abc_overlap_probe.cpp` (R17)

**Goal of test:** the single most important allocator invariant, stated with nothing else in the way.
**How the test works:** 2M ops over a 4096-slot live table with long-tail sizes. On each new grant, scan all live
slots and fail if `[p, p+n)` intersects any of them. On violation it dumps both blocks' `query_size`, `is_present`,
and span, and whether the new block lies below the live one.
**What the test checks:** no two live ranges ever overlap at the instant of handoff.
**Pass criteria:** zero violations; the trailing `require_true(true)` at line 154 is decoration (§3.1.9) — the real
guards are `require_true(false)` inside the violation branches.
**Strength: strong and simple. The best test in the repo per unit of complexity.**
**Port:** `no_live_blocks_overlap` (§5.2), plus the `verifies > 1e6` non-vacuity floor so an accidentally
short-circuited scan cannot pass.

### 2.37 `tests/rigor/abcmalloc_stress.cpp` (R18)

**Goal of test:** 40+ exotic shapes that no other test covers.
**How the test works:** named cases: tier-cross realloc ladder, 200-cycle realloc oscillation, 4096-iter fingerprint
fuzz, bitmap saturation per tier, checkerboard fragmentation, middle-out free order, nested
`vector<vector<vector<u64>>>`, `aligned_alloc` accept/reject matrix, `salloc` zeroing, 1024 retire-then-alloc cycles,
`launder`, interior `within()`, `query_size` nonzero, `musage` sanity, reuse storms (32768×256 B, 16384×4 KiB),
stride writes over 128 KiB, `fetch<T>`, `is_present`. Plus a separate `(FAILS)` soft block.
**What the test checks:** as listed; each named case has its own requires.
**Pass criteria:** hard requires hold; the four `(FAILS)` blocks are counted but excluded (§3.6).
**Strength: mixed.** Most cases are strong. The `(FAILS)` block is the most informative content in the file, and one
of its four entries is a **test bug, not an allocator bug** (§3.6 item 4).
**Port:** keep the named cases; resolve the `(FAILS)` set as §3.6 prescribes rather than inheriting it.

### 2.38 `tests/doctor/dtor_order.cpp` (D01, expects exit 0)

**Goal of test:** regression for ABC-11: freeing heap memory during static destruction must not fault.
**How the test works:** a namespace-scope `micron::string` whose destructor runs after `main`; `balloc(543)`, write
the *full* granted length, `doctor::fsck()`, free from a non-owning thread.
**What the test checks:** the process survives teardown (oracle: exit 0 vs SIGABRT/134); `balloc(543).len == 576`
**exactly**; a write to the full grant is not reported as an overflow by `fsck()`; sized cross-thread free is accepted.
**Pass criteria:** exit 0. Notably it has **no in-main assertion for the headline case by design** — the fault *is*
the failure signal.
**Strength: strong**, and the exact-grant assertion (`576`, not `>= 543`) is a good pin for bit-comparable ports.
**Port:** in Rust, `#[test] fn drop_after_main()` cannot express static-destruction ordering the same way; use a
`static AtomicBool` teardown guard plus a `#[used]` `extern "C"` dtor test, or a subprocess test that asserts exit
status 0 vs signal. Keep the `granted == 576` exactness assertion — it is the part most likely to drift.

### 2.39 `tests/doctor/faults.cpp` (D02)

**Goal of test:** provide argv-selectable rigs that *should* trip the doctor.
**How the test works:** `if (arg == "double") …; if (arg == "wrongsize") …; if (arg == "foreign") …; if (arg ==
"corrupt") …`, then `return 1`.
**What the test checks:** nothing when run without argv. **`check.py` never passes argv**, so in the gate this test
is a guaranteed vacuous pass (§3.1.10).
**Pass criteria:** exit 1 (= pass), always.
**Strength: vacuous as wired; useful as a manual rig.**
**Port:** make the rigs `#[test] #[should_panic]` cases driven by the test harness itself, so an unrun arm is
visible as a missing test rather than a pass.

### 2.40 `tests/doctor/overflow.cpp`, `selftests.cpp`, `structdump.cpp`, `wild.cpp` (D03–D06)

**Goal of test:** these are *oracle rigs*, not invariant tests: they check that a fault is detected and reported.
**How the test works:** `overflow.cpp` writes 40 bytes into a 24-byte grant and calls `fsck()`; clobbers the header
via `__builtin_memcpy(q-32,…)` and calls `fsck()`. `selftests.cpp` proves the crash-safe handler recovers from 17
nested guarded faults (the `SA_NODEFER` regression) and that the ledger is allocated off the abcmalloc VA.
`structdump.cpp` drives `on_bad_free` with a clobbered TLSF `bsize` and a clobbered buddy order; its `hw` argv branch
mprotects a page `PROT_NONE` and reads it. `wild.cpp` uses raw syscalls (`sigprocmask`, `tgkill(USR2)`, `mmap`) to
trigger NULL deref, non-canonical deref (`0xDEAD000000000000`), and a guard-page write.
**What the test checks:** that diagnostics are produced and/or signals raised.
**Pass criteria:** exit 1 (= pass) for D03–D05; `wild` is expected to die with −11/SIGSEGV **and** its log must
contain "SIGSEGV" (`check.py:143-147`) — a clean exit is a failure there.
**Strength: appropriate for their purpose, but they are not correctness tests.** Do not port as invariants.
**Port:** as `#[should_panic]` tests for the doctor build; `wild`'s non-canonical arm becomes §5.5.6's
`lookup(non_canonical)` *safe-return* test, since riscv64 non-canonical behaviour differs from x86's and faulting is
not the desired outcome for a lookup.

### 2.41 `tests/fib/tree.cpp` (F01) — the strongest test in the repo

**Goal of test:** prove the Fibonacci buddy tree is a correct, complete, and deterministic allocator for its
interval set, independent of the rest of the code.
**How the test works:** for each of the four layouts (derived from `__fib_layouts{65536, 262144, 1048576,
__fib_window_bytes}` at `fib_tree.hpp:116`, i.e. **63 / 127 / 255 / 511 units** once
`pages = (window - __fib_guard) / __fib_unit` at `:111` divides, with `__fib_guard` = one page when
`FIBMALLOC_GUARD_PAGES` is on and 0 otherwise per `config_fib.hpp:40` — so the last layout is 511 or 510 depending on
that flag, which is why the guard flag belongs in the test's configuration matrix): (a) an exhaustive rank sweep —
take every rank to exhaustion, release all in random order; (b) 50 000 randomized take/release steps
(`tree.cpp:116`) with a full re-verify every 503 steps (`:117`); (c) a shadow model (`bins[]` counters, a `busy[]`
per-unit map, and an independent structural child-link walk) computed alongside. `layout_id & 1` decides whether
`track()` is installed *before* `init` (`tree.cpp:58-59`).
**What the test checks:** the eleven properties listed in §2.41a below.
**Pass criteria:** `verify()` calls `std::abort()` on any violation, so exit 0 means all eleven held at every
sampled step of every layout.
**Strength: strongest test in the repo**, because it checks the tree *as a data structure* against an independent
model rather than checking that a program did not crash.

#### 2.41a The eleven properties

1. **List integrity + exact accounting** — forall rank `r`: the walk `heads[r] → links[id].next` terminates in
   ≤ `count` steps, never revisits an id, every id ≤ `count`, every visited node has `nodes[id].rank == r`,
   `links[head].prev == 0`, and the walk length **equals** `bins[r]`.
2. **Mask ↔ heads bijection** — `mask` bit `r` is set iff the walk at `r` yielded a nonzero count.
3. **Nil invariant** — `state[__fib_nil] == inactive` always; nil is never inserted.
4. **State/list consistency** — forall ids: `seen[id]` iff `state[id] == available`. `state` is a derived view of
   list membership and can never drift.
5. **Out-of-range requests are rejected, not clamped** — `take(rank_count)`, `take(32)`, `take(255)` return nil and
   all invariants still hold afterwards.
6. **Supply equals possibility (completeness)** — forall `r`: the count of fully-free, in-window intervals of rank
   `r`, computed from the shadow `busy[]` map, equals `Σ_{i >= r} bins[i] · yields[i][r]`. This makes the
   split-yields table a checked theorem rather than a comment.
7. **Deterministic best-fit** — `take(r)` returns *exactly* the id that an independent structural walk predicts.
   Not "some valid node". This pins the choice, which is what makes a port bit-comparable.
8. **Soundness of success** — if `take(r)` yields `id`: `nodes[id].rank == r`, `start + sizes[r] <= __fib_units`,
   and no unit in the interval was already busy.
9. **Soundness of release** — `release(id)` restores exactly the units `id` covers; invariants 1–4 hold again.
10. **Track detach/attach** — `tree.track(other)` zeroes the old `bins` array completely and the new array is
    immediately consistent with a fresh walk; `tree.track(nullptr)` leaves it zeroed.
11. **Full drain** — after releasing everything, every layout root is `available` and 1–4 hold.

Plus two compile-time checks: `__fib_tree` is neither copyable nor movable.
Constants reused from the buddy-tree lane: `__fib_units = 511`, `count = 2·511 − root_count`,
`rank_count = max_rank + 1`, sizes from Fibonacci starting (1,2), layout masks {0x22, 0x110, 0x841, …}.

**Port:** `fib_tree_oracle` + `fib_tree_take_matches_structural_walk` (§5.6), with properties 1–11 checked after
**every** step rather than every 503, and the RNG fixed at `2654435761` with xorshift32 so the sequences match the C++
run exactly.

### 2.42 `tests/fib/descriptor.cpp` (F02)

**Goal of test:** the geometry the inspector publishes in the ELF section must describe the real structures.
**How the test works:** read `__fib_layouts` through byte offsets 64/66/68 with stride 70; use `__abc_inspect`'s
offset table (`off_windows`, `off_region_base`, `off_region_size`, `off_first_unit`, `off_runs`, `off_run_node`,
`off_address`, `off_stride`, `off_slots`, `off_live`, `off_tree_mask`, `off_tree_heads`, `off_node_states`) to walk a
live window as raw bytes and return the live-slot byte; also `__arena_node` field offsets.
**What the test checks:** each published offset resolves to the expected value; `live_slot` goes 1 → 0 across a
dealloc; `head != 0` iff `mask & (1 << rank)` for all ranks.
**Pass criteria:** all offsets resolve; exit 0.
**Strength: strong, and uniquely valuable** — it is the only test that reads the allocator *through its published
metadata* rather than through its headers, which is exactly how an external debugger or the doctor will use it.
**Port:** `inspector_descriptor_offsets` (§5.6). The C++ offsets cannot be reused, so the Rust port must publish an
equivalent table via `offset_of!` and test it by byte-walking, deliberately **not** through Rust field access.

### 2.43 `tests/fib/subtree.cpp` (F03)

**Goal of test:** with a single sparse window, grants, runs, nodes, and the page hint table stay mutually consistent.
**How the test works:** `sparse_window.hpp` removes every other window; allocate a 256 KiB grant; walk the window's
runs; quarantine one grant; check the page hint table entries for every page of the run; `__remote_drain()`.
**What the test checks:** `__fib_lookup` maps each grant to the expected window (flipped by
`FIBMALLOC_SUBTREE_RECLAIM`); per-unit fill of the whole 256 KiB grant succeeds; `arena.present()` agrees; a
quarantined run keeps its `node`; `tree.state[node] == occupied` for every run; `start[shape.start+i] ==
shape.start+1` for **all** pages of the run; `pages_in_use`/`runs_in_use` counters; `__remote_drain() == 1` frees
exactly the quarantined grant; a second `pop` fails.
**Pass criteria:** exit 0.
**Strength: strong**, and the hint-table-per-page check is the kind of thing a port forgets.
**Port:** `hint_table_sizes` (§5.6), run under `RUN_HINT_COUNT` = 1, 256, 1024 to catch index-modulo mistakes.

### 2.44 `tests/fib/queue.cpp` (F04)

**Goal of test:** the MPSC free queue is correct at the boundaries of its counters and its publication protocol.
**How the test works:** two phases. (1) Forcibly initialise head/tail to `(~usize>>1)-3` and then `~usize-3`, run 3
rounds of 4 pushes and 4 pops on `__mpsc_free_queue<4>`, and push a 5th time. (2) Manually advance tail to 1 so
producer 1 publishes cell 1 while cell 0 is still unwritten, then `pop`, then `drain_snapshot` while a concurrent
thread fills cell 0 and the callback itself pushes into the queue during the drain.
**What the test checks:** every push in a non-full round succeeds; the 5th push fails; pops are strict FIFO;
`maybe_nonempty()` is false after drain; `pop` must **not** skip ahead to a newer sequence number; `drain_snapshot`
yields exactly the contiguous prefix, in index order (`items+0`/size 0, then `items+1`/size 1), sees the concurrent
item as #2, and a following `pop` retrieves it.
**Pass criteria:** exit 0.
**Strength: strong.** The wrap-around phase targets precisely the bug class that a `usize` counter masked by `& mask`
hides, and the out-of-order publication phase tests the protocol rather than the happy path.
**Port:** `remote_ring_wraparound` and `mpsc_partial_publish_is_invisible` (§5.6), nearly verbatim.

### 2.45 `tests/fib/run_batch.cpp` (F05)

**Goal of test:** the batch-of-slots run layout and its bitmap agree with reality at the exact-32-byte class.
**How the test works:** 256 × 32 B allocations; then inspect the first run's internals directly; attempt routing
deallocations at interior addresses; push 120 blocks to the remote queue and drain; `freeze_sheet`; `relinquish`.
**What the test checks:** `slots == 128`; exactly slot 0 `has(0)` after the first alloc; `used == (cached ? 64 : 1)`;
`vacant_bits[0] == (cached ? 0 : ~1)`; forall `j in 1..64`: `!has(j)` **and** `!is_present(addr + j*32)`; end bytes of
each block intact; `__route_dealloc(p+1,0)` and post-free `__route_dealloc(p,0)` both reject; all 120 pushed blocks
are absent after draining; the next allocation lands in a **different** window after freeze.
**Pass criteria:** exit 0.
**Strength: strong.** It checks the bitmap, the counter, and the allocator's own liveness view against each other, so
a single-source-of-truth violation is caught whichever field drifts.
**Port:** `run_slot_bitmap_matches_live_set` (§5.6) plus `interior_pointers_are_not_freeable` (§5.2).

### 2.46 `tests/fib/reclaim.cpp` (F06)

**Goal of test:** large-extent reclaim policy does not disturb a live small block, and the policy bits are honoured.
**How the test works:** split every extent large enough, hold grants, free them together; keep an "anchor" small
grant, push it to the remote queue, then take a large grant and write through the neighbour; assert across the
`FIBMALLOC_SUBTREE_RECLAIM` × `__fib_class_demand[1]` matrix.
**What the test checks:** the anchor stays live (`anchor[0] == 91`) after an intervening large push; a neighbour byte
written through the new grant does not touch it; whether the grant is reused in-window or on a new window matches the
policy bits; `anchor_run.cls == 1`; the final small grant is still presentable and poppable.
**Pass criteria:** exit 0.
**Strength: strong.** Asserting a whole truth table over two policy flags is much better than asserting one outcome.
**Port:** `reclaim_policy_matrix` (§5.6, grouped with `region_publish_unpublish_low_address`).

### 2.47 `tests/fib/remote_poll.cpp` (F07)

**Goal of test:** one poll services the whole ring including its overflow spill.
**How the test works:** post 2, then 12, then **65** blocks (65 is chosen to spill past the 64-entry ring), call
`__poll_remote` once, then `__remote_drain()`.
**What the test checks:** after one poll, `items[0]` and `items[64]` are both no longer present, and `__remote_drain()`
returns exactly `count - expected`.
**Pass criteria:** exit 0.
**Strength: strong and cheap** — 65 posts against a 64-deep ring is exactly the off-by-one boundary.
**Port:** keep the 65 (and add 63, 64, 128) as `remote_poll_covers_overflow`.

### 2.48 `tests/fib/reuse.cpp` (F08)

**Goal of test:** the page-hint reuse path never grants an aliased or mis-scoped block.
**How the test works:** allocate a 700-byte block spanning two pages (with a 768-byte capable class), attempt
routing at `p+32` and `p+699`, then `balloc(4096)`/`balloc(8192)` and a free/re-alloc cycle, then `freeze_sheet`.
**What the test checks:** interior routes reject while only the exact start succeeds; `query_size(p) >= 700`;
post-free the exact start also rejects; `balloc(4096)` and `balloc(8192)` aliasing behaves as documented; a freed
8192 block is regranted as the *same* pointer (`again == b.ptr`); `freeze_sheet` clears hints so a cached neighbour
never returns from a frozen window.
**Pass criteria:** exit 0.
**Strength: strong**, and the hint-clearing-on-freeze rule is a subtle contract worth pinning.
**Port:** `interior_pointers_are_not_freeable`, `freeze_is_a_partition_boundary`.

### 2.49 `tests/fib/spare.cpp` / `retention.cpp` (F09, F10)

**Goal of test:** prove what memory is actually returned to the OS versus merely unregistered.
**How the test works:** find a window with `trim`; `pop` it; check both `__fib_lookup(base)` and `mincore(base)`.
Allocate a later grant on the same backing and check both again; `reset_page(base)`; repeat on a second worker
thread and after that worker exits. `retention.cpp` sets `FIBMALLOC_RETAIN_BYTES_PER_WORKER`, allocates past it,
and counts retained backings.
**What the test checks:** after `pop`: unregistered **but still resident** (trim keeps the mapping for reuse); after
`reset_page`: **neither** registered nor resident; retained backings are fully resident (checked on the last page);
`retained_backings == allowed` exactly, where `allowed = budget / window_bytes` and
`static_assert(allowed == 0 || allowed == 3)`; a survivor grant stays live across thread handoff.
**The `mincore` helper aborts on any errno other than ENOMEM** (`spare.cpp:12-18`), so a wrong errno is a failure,
not a silent false. That detail is what makes the check trustworthy.
**Pass criteria:** exit 0.
**Strength: strong; the only genuine OS-level reclaim tests upstream.**
**Port:** §6 Layer 3 verbatim, including the errno discipline.

### 2.50 `tests/fib/teardown.cpp` (F11)

**Goal of test:** every byte of every live block survives a fully random teardown order.
**How the test works:** 4096 live blocks sized from {64, 384, 1500, 8192}, each filled with a pattern keyed on a
**stable id** stored with the block, not on its array index; free in random order using swap-removal; verify every
byte at each pop.
**What the test checks:** forall `i`, at eviction: all `sizes[i%4]` bytes equal `pattern(i,j)`.
**Pass criteria:** exit 0.
**Strength: strong**, and it exists specifically because R18's equivalent used the array index for verification
after swap-removal, producing a false failure (§3.6 item 4). It is the corrected version of a broken test.
**Port:** adopt its keying rule as mandatory in `LiveSet` (§5.0). Any test that swap-removes must key on the id.

### 2.51 `tests/fib/temporal.cpp` (F12)

**Goal of test:** grant identity is per-worker over time: laundering never hands the same address to two workers.
**How the test works:** `launder(size)` twice on the same thread for 96 B, 8 KiB, 512 KiB; spawn a successor thread
on the same arena and launder again; compare `retire` and `dealloc` backlog semantics at 128 B / 8192 B / 1 MiB; exit
a thread with posted frees; `freeze` from another thread; exercise `__default_redzone` with realloc and
`launder_chunk`.
**What the test checks:** same thread → same pointer; different thread → different pointer with the **old one still
live and intact**; `retire` forbids immediate regrant (`fresh == old` not allowed) where `dealloc` allows it; a
thread exiting with posted frees still gets them drained; `query_size == len` under redzone.
**Pass criteria:** exit 0.
**Strength: strong.** The retire-vs-dealloc distinction is a real API contract with no other coverage.
**Port:** §6 Layer 4's generation-token test expresses this more directly than `is_present` does.

### 2.52 `tests/fib/workers.cpp` (F13)

**Goal of test:** allocation from a prefaulted arena is syscall-free and bounded per drain call.
**How the test works:** warm the arena; snapshot `getrusage(RUSAGE_SELF).ru_minflt`; allocate 1536 × 32 B; snapshot
again; free all 1536 from another thread; drain in a loop; `resize_chunk(p, ~0, 97)`; allocate 5 MiB spans; call
`freeze_sheet`/`relinquish` from a foreign thread while the owner allocates 20000 blocks.
**What the test checks:** **the minor-fault delta is exactly 0**; every `query_size >= 32` after the cross-thread
free; each `__remote_drain()` call returns **≤ 64**; the drain total is exactly 1536; the oversized resize fails
without touching the block.
**Pass criteria:** exit 0.
**Strength: strong and quantitative.** `== 0` and `<= 64` are real bounds a regression can violate; most tests in
the repo assert nothing numeric.
**Port:** `prefault_steady_state` (§5.4). Note this is the one test whose pass condition depends on the kernel
prefaulting behaviour, so record the kernel version in the report.

### 2.53 `tests/fib/worker_failure.cpp` / `failure.cpp` (F14, F15)

**Goal of test:** allocation failure is clean, non-destructive, and recoverable.
**How the test works:** `setrlimit(RLIMIT_AS, 1)` (or 128 MiB in `failure.cpp`), then call `alloc`, `salloc`,
`calloc`, and `realloc` to 512 MiB on a live 543-byte block; then restore the limit and allocate again.
**What the test checks:** the three allocation entry points all return null; `query_size(block) >= 64` still works on
a pre-existing block; a foreign free still routes and drains; the failing realloc leaves the original live with byte
542 intact; after restoring the limit, a fresh 4 MiB allocation succeeds.
**Pass criteria:** exit 0.
**Strength: strong**, and this is precisely the contract most ports get wrong. Caveat: both files assume `mmap`
refusal is the *only* failure mode, so the outcome is overcommit-policy dependent (§3.1.12).
**Port:** `realloc_failure_leaves_original_intact`, `alloc_failure_is_not_silent` (§5.2), with a fail-injection hook
instead of `setrlimit` so the test is kernel-policy independent.

### 2.54 `tests/fib/legacy.cpp` (F16)

**Goal of test:** the legacy sheet path and the out-of-range index behave, and ownership transfers on move.
**How the test works:** publish a `__fib_region` at a *low* synthetic address (`__sheet_align`) so the outside index
is exercised before any real reservation exists; run `__tlsf_list` / `__buddy_list` temporal
allocate/tombstone/deallocate accounting; `__oor_insert`/`__oor_retire`/`__oor_owner_of` for 65536 and 4096 extents;
move-construct and move-assign `sheet<4096>` and `tlsf_sheet<64>`.
**What the test checks:** `lookup(low) == &region`, then null after unpublish; move preserves the address and
**transfers** ownership (`__owner_of(original) == nullptr` after the move); `release()` unbinds;
`__fib_tree` is uncopyable/unmovable.
**Pass criteria:** exit 0.
**Strength: strong**; the ownership-transfer assertion is the part a naive Rust port would silently get wrong by
deriving `Clone`.
**Port:** `region_publish_unpublish_low_address` (§5.6) and a Rust move-semantics counterpart asserting the source is
invalidated, which the type system gives for free but the raw API still needs tested.

### 2.55 `tests/abi/*` (A01–A07)

**Goal of test:** the C ABI and the ELF shape are what consumers assume.
**How the test works:** `c_caller.c` (pure C TU) calls `__boot_abcmalloc`, `calloc(8,16)` (checks byte 127 is zero),
cross-TU ownership, `realloc` (byte 7), `posix_memalign(4096,513)`, and the whole aligned family; `provider.cpp`
exposes `extern "C"` entry points and asserts `query_size(p) == balloc(p).len`; `second.cpp` allocates from a second
TU; `standalone.cpp` builds against *installed* headers with `static_assert(MICRON_ABI == 9)` and checks interposition
polarity; `freestanding.cpp` builds with no libc and `main(int,char**,char**)`; `standalone.sh` runs
`readelf -SW` and `nm -D --defined-only`.
**What the test checks:** all 10 exported entry points exist and are **weak (`W`)**; symbol names/bindings/visibility
are identical across profiles; exactly one of `.micron.abcmalloc`/`.micron.fibmalloc` is present; the fibmalloc
section is allocatable (`A`) and **not writeable** (so the geometry is genuinely read-only); with
`-DABCMALLOC_DISABLE` or `-D__micron_sanitizer_owns_heap`, no export symbols except `__boot_abcmalloc`;
`std::malloc` is owned by fibmalloc unless disabled.
**Pass criteria:** every grep in `standalone.sh` matches; `compat.py`'s symbol/section asserts pass.
**Strength: strong**, and mostly a *build* test rather than a runtime one — which is why it is the part most easily
kept when the runtime tests cannot be built at all.
**Port:** keep the section/symbol assertions as a Rust `build.rs` + shell test (`nm -D` works unchanged on riscv64
ELF). Rust weak-symbol emission is the risk: verify with `readelf` rather than assuming `#[no_mangle]` gives `W`.

### 2.56 Bench targets that encode properties (B08, B09, B11)

**Goal:** measure the tree and the growth path, and in doing so state two checkable properties.
**How they work:** `benches/fib_tree.cpp` measures `init` (ns/tree over 256 fresh trees), `split` (ns/pair of
take+release at rank `i%3`), and `fill` (ns/pair), reporting wall time next to
`clock_gettime(CLOCK_THREAD_CPUTIME_ID)`. Before the split loop it **consumes every root above `max_rank`**.
`benches/fib_growth.cpp` does 1024 × 32 KiB grants, printing per-op ticks, `musage()`, and
`getrusage(RUSAGE_THREAD)` voluntary+involuntary switches, plus the minflt delta across the 256th block.
**What they check:** nothing numerically, but the *setups* encode two properties: the split path really does
split-and-coalesce every pair (else the benchmark measures the trivial path), and allocation on a prefaulted arena
should cost zero context switches.
**Pass criteria:** completion only.
**Port:** keep both setups as test *preconditions* (§2.56, §5.4's `prefault_steady_state`), and fix the clock:
`bench_common.hpp:29`'s `#else` arm returns **nanoseconds where callers divide by ticks** on riscv64 (§4.3), and
`scripts/allocation_bench.py:294-295` simply refuses to run on non-x86. Report ns and cycles as separate fields.

## 3. Tests that are weak, plainly

I would not trust any of the following as a spec of correctness, and a Rust port should not count them as coverage.

### 3.1 Assert nothing about the allocator

1. **`tests/leak.cpp` (T06) — fully vacuous.** The "leak detection" loop scans `live_allocations`, whose every element
   was assigned `nullptr` by the loop two lines earlier. It is `assert(nullptr == nullptr)` over an array the test
   itself wrote. It cannot fail. It contains no observation of the allocator.
2. **`tests/general/*` is not a test group at all.** The nine files are bench drivers
   (`abcmalloc_bench_abc.cpp`, `abcmalloc_bench_malloc.cpp`, `abcmalloc_bench_abc_4gb.cpp`, …) and **none of them
   contains a single `assert`** (`grep -l assert tests/general/*.cpp` → 0 files). They only allocate and stash the
   result in a global `void *volatile escaped`. Upstream says so itself: *"Nine historical drivers under
   tests/general are upstream benchmark targets"* (`validation_report.py:279`). So `check.py:185` skipping the folder named `general`
   skips benchmarks, not coverage — but anyone reading the file tree would reasonably assume otherwise.
3. **The top-level `assert`-based tests are live but shallow.** No script passes `-DNDEBUG`
   (`check.py:92-105` builds `-std=c++23 -O2 -march=native -w -fno-omit-frame-pointer -DMICRON_ABCMALLOC_STD=1`), so
   `assert` in `simple.cpp`, `shuffle.cpp`, `stress.cpp`, `fuzz.cpp`, `is_zeroed.cpp` does fire. The weakness is what
   they assert: `simple.cpp`'s inner guard is `assert(mem[i] == (unsigned char)(i & 0xFF))` written on the line
   immediately after storing that exact value, so it tests the store-to-load forwarding of a live pointer, not the
   allocator's promise. And `core/abcmalloc_alloc_free.cpp` is the honest version of the same intent: no assertions
   at all, just `return 1`.
4. **`tests/broad.cpp`: the `TEST_ASSERT(true, …)` calls** — "free(NULL) does not crash", "multiple free calls
   complete", "free() on malloc(0) result is safe", "realloc(ptr,0) completes", "freed all small/large allocations",
   "reverse-order free pattern completed", "Created fragmented memory state", "Memory reuse pattern test completed".
   Any test whose body ran to the macro passes. Also `test_many_large_allocations` passes on `ptrs.size() > 0`, i.e.
   **one** successful 1 MiB allocation of a hundred is a pass; `test_random_sizes` likewise; `test_fragmentation`
   requires only `realloc_count > 0` of 500 attempts.
5. **`tests/shuffle.cpp` (T03) — same defect as T06.** The final `for (auto ptr : blocks) assert(ptr == nullptr)`
   checks the test's own nulling, not that memory was reclaimed.
6. **`tests/realloc.cpp` (T04) — does not test realloc.** It does `alloc` + `memcpy` + `free` by hand, so the
   allocator's own `realloc` is never called. Its name is misleading and its content tests `memcpy`.
7. **`tests/threading.cpp` (T16) — no assertion of any kind.** It prints "Approx total allocated/freed". The word
   "approx" is in the source comment (`freed_bytes += size; // approximate`). Nothing checks overlap, liveness, or
   corruption. Also `srand(time(nullptr))`.
8. **`tests/rigor/abcmalloc_persistent.cpp` when `__default_persistent_mode == false`**: the whole test body is replaced
   by `require_true(true)`. Likewise `abcmalloc_align_predicate.cpp` prints that without `-DMICRON_ABC_REDZONE=true`
   its cases "are then regression coverage, not the finding". Both are honest about it, but a green run does not
   distinguish "verified" from "compiled out".
9. **`tests/rigor/abc_overlap_probe.cpp` ends with `require_true(true)`** at line 154 as its verdict line. The real
   assertions are `require_true(false)` inside the violation branches, which is fine, but the summary is decoration
   and a run that never entered a branch looks like an assertion.
10. **`tests/doctor/faults.cpp` (D02)** with no argv runs all four `if` arms false and returns 1 = pass. Under
   `check.py` it is always run with no argv. **It is a guaranteed vacuous pass in the gate.**
11. **`tests/rigor/abcmalloc_core_allocators.cpp:108` `require(alloc.fl_bitmap != 0, true)`** — asserting a nonzero
    free-list bitmap after every block was returned is a weak proxy for pool health; the sibling buddy test asserts the
    exact expected mask, and line 109 of the same block does it properly with
    `require(alloc.deallocate(blocks[0].ptr) == abc::__flag_invalid, true)`.
12. **`tests/fib/failure.cpp` / `worker_failure.cpp` RLIMIT_AS assumptions.** Both set `RLIMIT_AS` to 1 or 128 MiB and
    assume the allocator's *only* failure mode is `mmap` refusal. A kernel with overcommit heuristics different from
    the author's makes the outcome environment-dependent.

### 3.2 Conditional guards that pass by absence

1. **`ptr == nullptr || is_aligned(...)`** (`broad.cpp:252`, `:261`). A null return satisfies the alignment assertion
   trivially. The same pattern appears in `fuzz.cpp` as `assert(p != nullptr || sz == 0)`.
2. **`if (p && sz) memset(...)`** (`fuzz.cpp:44`, `:63`) — a null pointer silently skips the fill and therefore the
   later verify, shrinking coverage without failing.
3. **`if (!p) return;`** in `abcmalloc_cache_grants.cpp:probe` (`verify(p != nullptr); if (!p) return;`) counts a
   null as one failure and skips 6 further assertions on that pair.
4. **`sb::skip`** (`snowball.hpp:333-336`) increments `__global_skips` (declared `:38`, read back `:350`, exposed to
   the runner at `:1081`) but nothing checks that count. `abcmalloc_arena.cpp`'s
   stats case is skipped entirely when `MICRON_ABC_STATS` is off, which is the default, so that case never asserts in
   the standard build.
5. **`(FAILS)`-marked soft checks** in `abcmalloc_stress.cpp` (§3.6) print and count; they never fail the run.
6. **`try { p = abc::malloc(size) } catch (memory_error &e) { cout << e.what() }`** in `threading.cpp:29` swallows an
   allocation failure and continues with `ptr == null`.

### 3.3 Tests that assert a contract the allocator does not owe

- **`tests/is_zeroed.cpp` (T05)** asserts `malloc` returns zeroed memory. With `__default_launder`/recycling on, or in
  any Rust port that reuses freed blocks (which the fib allocator explicitly does — `R03` asserts the reuse), this
  test will fail *while the allocator is correct*. Treat it as a **documentation probe of the current config**, not an
  invariant. If it is ported at all, port it as "freshly mapped memory is zero" scoped to the first allocation of a
  window, and mark the recycled case as explicitly not covered.

### 3.4 Nondeterminism that defeats reproduction

- `broad.cpp` `test_random_operations` and `test_random_sizes` seed from `std::random_device` — a failure cannot be
  reproduced. Contrast with `fuzz.cpp`/`stress.cpp`/`tree.cpp(fib)`/`abc_rigor.hpp`, all of which use fixed seeds, and
  `soak_rand.cpp`, which prints its seeds so a failure is recoverable. Port the fixed-seed discipline.
  `abc_rigor.hpp:69` sets `using rng_t = micron::math::rng::xoshiro256ss` for the rigor kit, while
  `abcmalloc_stress.cpp:1401` uses a local `xorshift32 rng(0x12345678u)` for its teardown shuffle.
- `tests/tree.cpp` (T13) seeds from `steady_clock`.
- `extensive.cpp` runs 100M allocations with a size derived from the loop counter, so it is deterministic, but
  its *duration* is machine-dependent; on this box it is far too slow to be a unit test.

### 3.5 Coverage holes that a naive port would inherit

- `spot_write_verify` in `abcmalloc_sizes.cpp` writes **three bytes** for sizes up to 2 GiB. Combined with R03's
  `query_size <= 2*small + __hdr_offset - 1`, it means the *grant* size is never proven writable for the huge tiers.
- `fp_write` / `fp_check` in `abc_rigor.hpp:129-131` use head(8)/mid(8)/tail(8) canaries instead of a full fill
  above `ABC_FP_FULL_LIMIT = 4096` (`:63`), so a corrupted byte in the middle of a 1 MiB block is invisible. The
  source is explicit that the two must stay paired — *"ALWAYS pairs with fp_check (same adaptivity) so a free-time /
  sweep verify never reads an unwritten middle of a big block"* — so the port must keep that as a rule, not a note.
  The stress-suite canary is 64 bytes (`abcmalloc_stress.cpp:1406`, `usize h = sz < 64u ? sz : 64u`), not the whole
  block, which is the other half of why F11 had to be written.
- `fuzz.cpp` uses `pat_dist` per iteration, so a realloc that returned the same block and re-filled it cannot be
  distinguished from one that moved it. `block_of`/`is_present` comparisons exist in R02/R04 but not in the fuzzers.

### 3.6 Documented-failure soft checks — do **not** port these as passing tests

`abcmalloc_stress.cpp:1293-1412` contains four `soft_check` blocks that are known to fail and are excluded from the
verdict:

1. `(FAILS)` tier-cross realloc round-trip preserves the full prefix — realloc across tiers loses bytes beyond the
   tier-quantized boundary.
2. `(FAILS)` `query_size` reports usable bytes ≥ requested across all tiers — the buddy tier **under-reports**.
3. `(FAILS)` `musage` strictly grows after a huge allocation — sheet-granularity accounting means a single huge block
   can move nothing.
4. `(FAILS)` round-robin random-order free across hot tiers preserves fingerprints — this is the one whose root cause
   was the harness bug: **the fill used the original insertion index `i`, the verify used the array index `j` after
   swap-removal** (`abcmalloc_stress.cpp:1407`, `fp_check(bag[j].p, h, j, TAG_H)` immediately before
   `bag[j] = bag[i - 1]` at `:1410`).

The `checks` list at `compat.py:212-244` is upstream's own English summary of what each fib fixture proves, and
`validation_report.py:368` names the harness defect directly: *"Its random teardown writes each fingerprint using the
original insertion index, then verifies it using the current array index after swap-removal. The additional stable-ID
test checks every byte of 4,096 live allocations through random teardown."* So defect (4) is a **test bug fixed by
F11**, not an allocator bug.

The other three are real allocator behaviour, and `abc_rigor.hpp:do_realloc` accordingly demotes prefix preservation
to a *soft* counter `c.soft` with the comment "buddy-tier query_size under-reports, so abc may legitimately copy
fewer bytes than min(old,new)". **But `abcmalloc_soak_mt_realloc.cpp:238` asserts `total.soft == 0`.** So upstream is
inconsistent about whether prefix-preservation-within-the-report is a hard contract.

**Port decision, stated plainly:** the Rust port should pick one. My recommendation is to define the contract as
`granted(p) >= s` (always) plus `granted(p)` is *stable* for the life of the block (so a port may report a padded
grant, but never a shrinking one), and then make prefix preservation a **hard** invariant over `min(old_granted,
new_size)`. That is strictly stronger than the `(FAILS)` set admits and matches what `abcmalloc_realloc.cpp` (R11)
already asserts with `full_check`. Do not carry items 1–3 forward as tolerated failures.

---

## 4. x86-only facilities and how they are guarded

The headline finding: **there is no TMO, ENQCMD, AVX-512, or `_mm_*` usage anywhere in `fibmalloc/src`, `tests`, or
`benches`.** `grep -rn 'ENQCMD|umonitor|xtest|xabort|WBNOINVD|_mm_' src/ tests/ benches/` returns nothing. What
exists is one architectural `memcpy` fast path, one spin hint, one TSC timing source, one compiler-flag arm, and a
set of x86-flavoured config constants. Each is listed with its guard and its riscv64 consequence.

### 4.1 `__cpu_pause()` — the spin hint

- Header: `micron/src/bits/__pause.hpp:11`.
  ```
  #if defined(__micron_arch_x86_any)      asm volatile("pause" ::: "memory");
  #elif defined(__micron_arch_arm_any)   __asm__ __volatile__("yield" ::: "memory");
  #endif   // riscv64: no branch, expands to NOTHING
  ```
- **This is the silent-disappearance case the brief warns about.** On riscv64 the function body is *empty but still a
  compiler barrier?* No — worse: the barrier lives inside the `asm`, so with no `#elif` arm there is **no
  `asm volatile` at all**, therefore no memory barrier, therefore a spin loop like
  `while (stage.load(acquire) != 1) __cpu_pause();` degrades to a pure load loop with no hint and no fence. It still
  works (the `acquire` load is itself a `fence r,rw` in Rust's model), but it burns power and can starve an SMT sibling
  on x86 — and on this box there are no SMT siblings (`thread_siblings_list` is `0`,`1`,…`7` for `cpu0`…`cpu7`, i.e. one
  hart per core across all eight), so it is only a thermal issue.
- Sites in fibmalloc that call it: `src/doctor.hpp` (lock `test_and_set` spin), `src/external.hpp`,
  `src/fib_gate.hpp` (the request/active handoff), `src/mpsc_free.hpp` (`pop` retry loop), `src/tapi.hpp`,
  `tests/support/abc_rigor.hpp:45` (include), `tests/fib/worker_failure.cpp`,
  `tests/rigor/abcmalloc_cross_sized.cpp`, `tests/rigor/abcmalloc_harden.cpp`,
  `tests/rigor/abcmalloc_soak_mt_realloc.cpp:88`, `benches/fib_workloads.cpp`.
- Guarded *only* by `__pause.hpp`; no call site has its own `#if`.
- **Port:** `std::hint::spin_loop()`. I measured what that actually emits here: with the baseline `riscv64gc-unknown-linux-gnu`
  target `rustc -O --emit=asm` emits the real **`pause` instruction**, wrapped as `.option arch, +zihintpause` followed
  by `pause` (word `0x0100000f`), because `core::hint::spin_loop` dispatches to `crate::arch::riscv64::pause()` on
  `target_arch = "riscv64"` with **no feature gate at all** — the extension is asserted to the assembler by that
  `.option` line rather than by the target's arch string. So unlike C++, the Rust port *does* get a hint, on every
  riscv64 build. There is no per-profile `fence r,rw` fallback inside `spin_loop` (an earlier revision of this bullet
  attributed the emission to `Zicsr` plus binutils accepting a raw `.word`, and named such a fallback; both were
  wrong — the `_ => { /* do nothing */ }` arm applies only to architectures absent from that dispatch list, not to a
  riscv64 profile lacking `zihintpause`).
  The portability rule for the Rust suite is: **never write a spin loop without `spin_loop()`, and never rely on
  `spin_loop()` for correctness** — the hint orders nothing (`succ=0`, see `docs-sam/riscv-fence-encodings-sam.md`),
  and a future std could compile it to nothing on this target, so it must be legal for it to do so.

### 4.2 `ABC_FIB_SIMD` — the SIMD tree-initialisation memcpy

- Guard, `src/config_fib.hpp:121`:
  ```
  #if !defined(__micron_simd_generic) && !defined(MICRON_NO_SIMD) && (defined(__micron_x86_sse2) || defined(__micron_arm_neon))
  #define ABC_FIB_SIMD 1
  #else
  #define ABC_FIB_SIMD 0
  #endif
  ```
- Use, `src/fib_tree.hpp:8` (include) and `:226`:
  `micron::memcpy(heads, layout.heads, sizeof(heads)/sizeof(*heads))` on the SIMD arm, a scalar `for` loop otherwise.
- **riscv64 falls to `ABC_FIB_SIMD 0`** because `__micron_x86_sse2`/`__micron_arm_neon` are undefined. Note the
  comment at `:120`: *"the simd header checks for sse2 or neon before constexpr branches are discarded"* — the guard
  is deliberately about the *preprocessor*, not `if constexpr`.
- This is the one place where the upstream x86/NEON path is genuinely skipped on riscv64. It is also exercised:
  `compat.py:133` builds `tests/fib/tree.cpp` with `-DFIBMALLOC_GUARD_PAGES=1 -DMICRON_NO_SIMD`, i.e. **the scalar arm
  is already a required configuration**, so the riscv64 path is not untested upstream. That is good news for the port.
- **Port:** no SIMD needed; `copy_from_slice` on the heads array. But keep the *equivalence* test: the scalar and
  vector initialisation must produce byte-identical `heads[]`, `mask`, and per-rank `state[]`.

### 4.3 `ticks()` — the benchmark clock

- `benches/bench_common.hpp:27-40`:
  ```
  #if defined(__x86_64__) || defined(__i386__)   lfence; rdtsc; lfence   (serialising TSC read)
  #elif defined(__aarch64__)                     mrs %0, cntvct_el0
  #else                                          monotonic_ns()   // nanoseconds, not ticks
  #endif
  ```
- **On riscv64 the `#else` arm returns nanoseconds while the callers divide by a tick count**, so `cycles_per_op` is
  silently reported in ns and is not comparable to the published x86 figures. `scripts/allocation_bench.py:294-295`
  hard-fails this instead of degrading: `if platform.machine() != "x86_64": parser.error("this suite uses the x86-64
  timestamp counter")`.
- **Port:** use `rdtime`/`cycle` CSR via `core::arch::riscv64::__rdtime()` or `clock_gettime(CLOCK_MONOTONIC_RAW)`, and
  **never mix units in one number**. The riscv64 ISA here has `zicntr` and `zihpm`, so `cycle` and `instret` CSRs exist;
  but `rdtime` is a 64-bit read needing `fence.r` on some implementations for atomicity (Ziccrse is present). Report ns
  and cycles as separate fields, as `fib_tree.cpp` already does with `wall` vs `cpu`.

### 4.4 `native_block_alignment` / `__hdr_offset` — the alignment seam

- `src/malloc.hpp:359`: `inline constexpr usize native_block_alignment = __default_redzone ? 16 : __hdr_offset;`
  where `__hdr_offset = sizeof(micron::simd::i256) = 32` (`src/metadata.hpp:53`). Routing at `:413`, `:447`, `:465`,
  `:512`: `if (alignment <= native_block_alignment) return grant(size);` else take the over-aligned path which returns
  an **interior pointer** with an `__aligned_prefix` stashed immediately before it.
- `__default_redzone` is `16` bytes and off unless `MICRON_ABC_REDZONE` (`config_amd64.hpp:231`, `__default_redzone_size = 16`).
- The x86-64-specific part: **the value 16 equals `alignof(max_align_t)` on x86-64 LP64 but the constant 32 is the SIMD
  header width, not a hardware page or register requirement.** `R02` is the whole test written around the fact that
  "any caller that derives the bound itself — from `__hdr_offset`, or from a literal 32 — disagrees with the allocator
  at exactly alignment 32, and nowhere else."
- **Port hazard:** riscv64 also has 16-byte `max_align_t` and 8-byte natural alignment for `double`; the vector extension
  (present as `svv` in this ISA string) has 32-byte `vlenb`-dependent access on this part. So a Rust port must **publish
  `native_block_alignment` as a named constant derived from the header layout, and assert it** — exactly as R02 does
  (`require(micron::__native_alignment == abc::native_block_alignment)`), with the second half
  (`require(native != __hdr_offset)`) only meaningful when the redzone is on.
- `check.py:62` compiles the `--upstream-flags` rigor/doctor arms with **`-Ofast -mavx2 -mbmi`**, which on riscv64 is an
  unknown-ISA-option error; the lane that builds this way cannot run here at all. Note the doctor arms build `-O0 -g`.

### 4.5 Other x86-flavoured assumptions found (not `_mm_*`, but arch-conditional)

- `micron/src/bits/__arch.hpp:124`: `#if defined(__micron_arch_arm64) || defined(__micron_arch_wasm32)` →
  `__micron_page_size_default 65536`, `#else` → `4096`. riscv64 takes the `4096` arm; **verified correct on this box**
  (`getconf PAGESIZE` = 4096).
- `__arch.hpp:76`: *"arches whose kernel ABI is the asm-generic unified syscall table (arm64; riscv64 in the future)"*
  — the comment says riscv64 is anticipated but **not yet in the `#if`**, which is part of why the build fails.
- `__arch.hpp:577`: the `u128`/vector fallback `#if` tests `__micron_x86_avx2 && __micron_x86_fma` or ARM NEON; riscv64
  has neither, so it falls to whatever `#else` exists. Flag: a Rust port should not inherit a 128-bit-atomic assumption
  that only worked because of a SIMD pair.
- `src/config_amd64.hpp` is the x86-64 profile and is the one used for the tier constants (`__class_small/medium/…` =
  512/4096/32768/262144, from `config_amd64.hpp:43-54`). `cross.py:75` shows it can be force-included on another arch
  via `-DABCMALLOC_CONFIG_HEADER="config_amd64.hpp"`. The riscv64 port should pin **which** config it means to match.
- `src/doctor.hpp` uses `SIGSEGV`-recovery handler assumptions; `tests/abi/standalone.sh:16` checks `nm -D` for weak
  symbols, which is ELF-generic (works on riscv64 ELF, verified pattern).
- `micron/simd/__bits/*` (sse2/sse3/sse4/avx/avx2/avx512vl/fma/popcnt/aes) exist only in the micron dependency and are
  **not referenced from fibmalloc sources** other than the `memcpy.hpp` include at `fib_tree.hpp:9`.

---

## 5. Proposed Rust test suite

Target crate layout: `fibmalloc-sam/tests/` integration tests over a `fib` module, plus `#[cfg(test)]` unit tests for
the tree. Every test below names the invariant it enforces and the upstream file it came from.

### 5.0 Shared kit (port of `tests/support/abc_rigor.hpp`)

Reuse verbatim, in Rust, the pieces upstream already proved out; do not reinvent them.

```rust
/// Location-independent per-byte fingerprint keyed on (id, gen, off).
/// From abc_rigor.hpp:81 fp_byte. realloc moves never invalidate it; two live
/// blocks with distinct (id, gen) can never collide.
fn fp_byte(id: usize, gen: u32, off: usize) -> u8 {
    let mut x = (id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (gen as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9)
        ^ (off as u64).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 33; x = x.wrapping_mul(0xFF51_AFD7_ED55_8CCD); x ^= x >> 33;
    x as u8
}
const FP_FULL_LIMIT: usize = 4096;          // abc_rigor.hpp:63 ABC_FP_FULL_LIMIT
// fp_write / fp_check: full fill for n <= FP_FULL_LIMIT, else head[0..8)/mid/tail canaries.
// MUST keep write and check the same adaptivity (abc_rigor.hpp:128 NOTE) or a
// free-time verify reads an unwritten middle.

struct Rng(u64);                            // xoshiro256** stand-in; xorshift32 (abc_rigor.hpp:26) is fine
                                            // for the short deterministic cases
struct LiveSet<const N: usize> { ptr: [*mut u8; N], sz: [usize; N], gen: [u32; N], live: usize, owner: usize }
impl LiveSet<N> { fn key(&self, slot: usize) -> usize { self.owner * N + slot } }

/// Global live-address registry, abc_rigor.hpp:408. Direct-mapped, 1 MiB of 1M u64 slots,
/// one atomic CAS per op, NO false positives.
/// Discipline (keep exactly): note_alloc AFTER alloc returns, note_free BEFORE dealloc.
/// That closes the free->reuse window, so a bucket already holding the same address is a
/// genuine double-handout.
struct LiveRegistry { slot: [AtomicU64; 1 << 20], collisions: AtomicU64, tracked: AtomicU64 }
fn bucket(a: u64) -> usize { let a = (a >> 4).wrapping_mul(0x9E37_79B9_7F4A_7C15); (a >> (64 - 20)) as usize & MASK }

/// Long-tailed size sampler, abc_rigor.hpp:171. Keep the tier ceilings as named consts:
/// precise 256, small 512, medium 4096, large 32768, huge 262144 (config_amd64.hpp:43-54)
/// with band weights 700/180/80/30/20 per mille.
fn sample_size_longtail(r: &mut Rng) -> usize
fn sample_size_pinned(r: &mut Rng) -> usize   // 512 .. 8192
```

**Assertion style:** each Rust test returns `Result<(), Violation>` or uses `assert!`; never a bare `!= null` check.
Every test must end with a **non-vacuity assertion** (see §5.7) proving the test could have failed.

### 5.1 Tier and size-sweep tests

#### `alloc_matches_request_across_all_tiers` (replaces T01, T02, C01, R01's tier reps)
**Goal of test:** every request size in the tier map yields a grant that is aligned, at least as large as requested,
and writable across its full reported length, without aliasing.
**How the test works:** for each `s` in the explicit set
`{0,1,2,7,8,15,16,17,31,32,33,63,64,127,128,255,256,257,511,512,513,1024,4095,4096,4097,32767,32768,32769,262143,262144,262145,1<<25,(1<<25)+1,1<<31}`:
`p = alloc(s)`; if `s > 0`, `fp_write(p, s, id, 1)`; allocate 64 *other* blocks of unrelated sizes; `fp_check(p, s, id, 1)`;
assert `query_size(p) >= s` and the alignment floor; `dealloc(p)`. The id is a stable counter, never the loop index.
**What the test checks:** INV-CORE at each size, plus that the grant's bytes survive 64 intervening allocations
(which is the part T01 is missing: its write and read are adjacent).
**Pass criteria:** every `p` non-null; `granted(p) >= s`; `granted(p) % 8 == 0`; zero fingerprint mismatches;
`granted(p)` unchanged before and after the 64 intervening allocs.
**Could pass vacuously if:** the size set is built from a constant the compiler folds away, or `s == 0` dominates.
Guard: assert `sizes.len() == 34` and count `fp_check` calls, requiring `> 30` decisive checks.

#### `grant_is_bounded_for_small_requests` (from R03)
**Goal of test:** a per-class free cache must not satisfy a small request with an oversized block, and must not lose
the entry it skipped.
**How the test works:** `p = alloc(large)`; `q = alloc(small)`; `r = alloc(large)`. Read `query_size(q)`; compare
`r` against `p`; write `q`'s endpoints, allocate `r`, re-read `q`'s endpoints.
**What the test checks:** `query_size(q) <= 2*small + HDR_OFFSET - 1`; `r != q`; the skipped entry is still available
(`r == p` when per-class caching is on and redzone/launder off); `q` untouched by `r`'s allocation.
**Pass criteria:** all four hold, and `q` is non-null (hard fail, not `if (!q) return;` as upstream does).
**Could pass vacuously if:** the cache is empty so `q` was freshly granted and the bound holds trivially. Guard:
repeat 64 times in a fresh process phase and require at least one iteration where `r == p` (the cache-hit path),
failing the test if the cache never engages.

#### `power_of_two_bracket_walk` (from R09)
**Goal of test:** the buddy order boundary is exact, with no off-by-one at a power-of-two grant size.
**How the test works:** for `k` in `20..=31` (this box's config limit decides the top), allocate `2^k - 1`, `2^k`,
`2^k + 1` simultaneously; touch head, mid, and tail of each; free in reverse order; repeat with the next `k`.
**What the test checks:** all three bracket sizes succeed; `balloc(S).len >= S`; the top-of-range block is regranted
after free (proving the extent came back rather than being orphaned).
**Pass criteria:** 12 bracket groups walked with zero failures, and the regrant identity holds at least once.
**Could pass vacuously if:** the allocator satisfies every size from the same rounded-up extent, so the bracket never
crosses a boundary. Guard: assert that at least one `k` produced three *different* `granted` values — if the
granularity is coarser than the bracket, the test says so instead of silently under-covering.

#### `tier_exhaust_beyond_sheet_cap` (from R12, the Bug A canary)
**Goal of test:** exceeding the huge-tier sheet cap must not produce a silent null.
**How the test works:** hold 80 simultaneous blocks of `2^18`, then 80 of `2^20`, `2^22`, `2^24`, freeing each batch
in reverse. The config's `__max_sheets_huge` is 64, so 80 exceeds it deliberately.
**What the test checks:** forall sizes, forall 80 indices: non-null, `granted >= s`, and one probe write per block.
**Pass criteria:** 320/320 allocations succeed. Zero nulls.
**Could pass vacuously if:** the probe write is skipped for null pointers. Guard: count successes and assert
`successes == 320`, not `successes > 0` (the `broad.cpp` habit, §3.1.4).

#### `strict_2gb_allocation` (from R12)
**Goal of test:** a single request at `1 << 31` works end to end, exercising the outermost radix levels.
**How the test works:** record RSS/`mapped` before; `alloc(1 << 31)`; write byte 0, `S/2`, `S-1`; read back; free.
**What the test checks:** non-null, the alignment floor, and three far-apart bytes round-trip across a 2 GiB span.
**Pass criteria:** all three bytes match **and** `mapped` rose by at least 2 GiB.
**Could pass vacuously if:** the allocation is backed by lazily-faulted zero pages and the kernel returns success
without committing; three bytes never prove 2 GiB is usable. Guard: the `mapped` delta is mandatory. Also
`#[ignore]` by default so CI without the RAM skips visibly, while `cargo test -- --ignored` runs it here (62.7 GiB).

#### `no_zero_contract_on_recycled_malloc` (replaces T05)
**Goal of test:** state precisely what zeroing the port does and does not promise, instead of asserting T05's
incidental behaviour.
**How the test works:** force a brand-new window (freeze the current one), allocate a block larger than any cache
line, and check all bytes are zero. Then write a non-zero pattern, free, re-allocate the same size, and check the
pattern is *still there*.
**What the test checks:** first-touch memory is zero, and recycled memory is *not* zeroed (unless `salloc`/
`zero_on_free` is configured, in which case the arms invert).
**Pass criteria:** exactly one of the two arms asserts per configuration, and the test records which arm ran.
**Could pass vacuously if:** both arms assert `true`. Guard: the arms must assert *opposite* propositions about the
same byte, and the test fails unless it observed both a zero and a non-zero first read. This is snowball's own advice
at `snowball.hpp:332`, applied.

### 5.2 Aliasing, liveness, and provenance

#### `no_live_blocks_overlap` (from R17; the single best invariant in the repo)
**Goal of test:** no two live blocks ever share a byte.
**How the test works:** 200k ops (CI) / 2M ops (full) over a 4096-slot `LiveSet` with long-tail sizes
(`sample_size_longtail`); on every handoff, scan all live slots for range intersection with `[p, p+granted(p))`; on a
violation, record both blocks' `granted`, `is_present`, span, and whether the new block lies below the live one.
**What the test checks:** pairwise disjointness of live ranges at the instant of handoff, using the *granted* extent
rather than the request, so an allocator that over-reports is caught.
**Pass criteria:** zero overlaps, and a `verifies` counter above the op-count floor.
**Could pass vacuously if:** the scan is `for j in 0..live_count` while `live_count` is read after the slot is
inserted, making it compare the block with itself and exit early; or if the long-tail sampler collapses to one size.
Guard: the scan must skip `j == self` explicitly, and the test asserts the size histogram touched all five tiers.

#### `no_address_is_live_twice` (from `abc_rigor.hpp:408` `live_registry`)
**Goal of test:** catch a double handout that ranges alone would miss (same address, non-overlapping sizes).
**How the test works:** a direct-mapped 1M-slot table of `AtomicU64`; `note_alloc(p)` **after** `alloc` returns and
`note_free(p)` **before** `dealloc`, in that order, so the free-to-reuse window is closed and a collision is genuine.
**What the test checks:** no bucket ever holds an address that is currently handed out.
**Pass criteria:** `collisions == 0` and `tracked == 0` after the final drain.
**Could pass vacuously if:** the counters are compiled out or the bucket function is a constant so everything collides
into one slot and the CAS "succeeds" by always overwriting. Guard: assert `tracked > 10_000` mid-run (real registrations
happened) and `bucket` distributes — a separate unit test asserts 1M distinct inputs land in > 900k distinct buckets.

#### `liveness_predicate_is_exact` (from C06, with R02's negative control)
**Goal of test:** the liveness query answers correctly in *both* directions, so it is not a constant.
**How the test works:** 64 iterations per tier: `p = alloc(n)`; assert `is_present(block_of(p))`; `dealloc(p)`; assert
`!is_present(block_of(p))`; also `is_present(null)` and `is_present(&stack_local)`.
**What the test checks:** the predicate is true exactly for live grants, and false for freed, null, and foreign.
**Pass criteria:** all four cases hold, **and** the test records that it observed at least one `true` and one `false`
from the *same address* over time.
**Could pass vacuously if:** a stub returning `true` passes the live half and the foreign cases never run because of
an early return. Guard: the both-directions counter is a hard requirement (§5.7). This is the exact reason R02 exists.

#### `interior_pointers_are_not_freeable` (from F05, F08)
**Goal of test:** the router accepts only an exact block start, so a stray interior pointer cannot corrupt metadata.
**How the test works:** `p = alloc(700)` (a size spanning two pages with a 768-byte capable class); attempt
`route_dealloc(p+1)`, `(p+32)`, `(p+699)`; then `dealloc(p)`; then `route_dealloc(p)` again post-free.
**What the test checks:** four rejections and one acceptance, and the post-free rejection (no double free).
**Pass criteria:** all five outcomes match exactly.
**Could pass vacuously if:** every route returns false because the router is broken in the other direction. Guard:
the `dealloc(p)` in the middle must return true, proving the router can accept something.

#### `realloc_failure_leaves_original_intact` (from F15, F14)
**Goal of test:** a failing growth operation is non-destructive and non-fatal.
**How the test works:** `p = alloc(543)`, `fp_write` the whole grant; install a fail-injection hook (or
`setrlimit(RLIMIT_AS, 128MiB)` as upstream does); `q = realloc(p, 512MiB)`; assert null/`Err`; `fp_check(p, 543, …)`
**byte for byte**; restore; `alloc(4MiB)` succeeds.
**What the test checks:** the failure path returns without freeing, without moving, and without writing.
**Pass criteria:** null result, `is_present(p)` true, all 543 bytes intact, later 4 MiB alloc succeeds.
**Could pass vacuously if:** the injection never fires (the alloc succeeds) and the test skips the whole assertion.
Guard: assert the injection *was* consulted (`injections == 1`). Prefer the hook over `setrlimit`, because upstream's
rlimit arms assume `mmap` refusal is the only failure mode (§3.1.12) and that is kernel-policy dependent.

#### `alloc_failure_is_not_silent` (from R12, F14)
**Goal of test:** all three entry points agree when memory runs out, and none of them panics.
**How the test works:** under the injected failure, call `alloc`, `salloc`, `calloc(n, m)` (including the
`n*m` overflow shape), and `alloc(usize::MAX)`; also query `granted` on a block allocated before the limit.
**What the test checks:** all return null/`Err`; `query_size` on a pre-existing block still works; the overflow
request is rejected **without mutating accounting counters** (R05's discipline).
**Pass criteria:** 5/5 failures plus unchanged counters.
**Could pass vacuously if:** the counters are not compiled in, so "unchanged" is trivially true. Guard: the counters
must have advanced earlier in the same test (`alloc_requests > 0`) before the unchanged assertion means anything.

### 5.3 Realloc contract

#### `realloc_preserves_prefix_over_reported_grant` (from R11; resolves §3.6)
**Goal of test:** make prefix preservation a hard invariant, over the *reported* grant, removing upstream's
hard-or-soft inconsistency between `abc_rigor.hpp` (soft) and `abcmalloc_soak_mt_realloc.cpp:238` (hard, `soft == 0`).
**How the test works:** 10k transitions over `tier_edges = {1,255,257,511,513,4095,4097,32767,32769,262143}`,
ascending and descending: `p = alloc(n0)`, `fp_write(p, g0, id, gen)` where `g0 = granted(p)`,
`q = realloc(p, n1)`, `keep = min(g0, n1)`, `fp_check(q, keep, id, gen)`.
**What the test checks:** the preserved prefix is exactly `min(old_granted, new_size)`, and the fingerprint is
address-independent so a move never invalidates it.
**Pass criteria:** zero hard errors and zero soft errors — one number, no `(FAILS)` category.
**Could pass vacuously if:** `keep` is computed from the *request* rather than the grant, making it 0 for shrink
cases. Guard: assert `Σ keep > 0` and `grows != 0 && shrinks != 0` (borrowed from R15's coverage assertions).
**Note:** if the port cannot meet this, the correct fix is to make `granted` honest, not to reintroduce `soft`.

#### `realloc_query_size_is_monotone` (replaces `(FAILS)` #2)
**Goal of test:** the grant report never lies downward within a block's life.
**How the test works:** record `g0 = granted(p)`; realloc to `n1`; record `g1 = granted(q)`; assert `g1 >= n1` and
(`n1 <= g0` implies `g1 == g0`, i.e. an in-place shrink keeps its report).
**What the test checks:** `granted >= request` always, and stability of the report under shrink.
**Pass criteria:** holds for all 10k tier-edge pairs.
**Could pass vacuously if:** `granted` returns the request, which satisfies every clause while making R11's
full-region checks meaningless. Guard: assert at least one block where `granted > request` was observed.

#### `realloc_never_tramples_a_neighbour` (from R11)
**Goal of test:** a growing block cannot write into an adjacent live block.
**How the test works:** 64 live blocks, each fully fingerprinted; repeatedly realloc slot `i` up through the tiers and
back; after **every** step re-verify all 64 blocks.
**What the test checks:** forall neighbours, forall steps: byte-identical.
**Pass criteria:** zero mismatches over the full matrix (64 blocks × steps).
**Could pass vacuously if:** reallocation always returns the same pointer because the arena is empty, so neighbours
never abut. Guard: pre-fill the arena so growth must either coalesce or copy; assert `moves > 0`.

#### `realloc_special_cases` (from R11, R18, T14)
**Goal of test:** the four degenerate forms of realloc are defined, not accidental.
**How the test works:** `realloc(null, n)`; `realloc(p, 0)`; `realloc(p, same_size)`; `realloc(null, 0)`.
**What the test checks:** alloc-equivalence; free-equivalence plus null return; content preservation with optional
identity; null without a crash.
**Pass criteria:** each case's distinct expectation holds — importantly `realloc(p,0)` must make
`is_present(p)` false, else a leak hides behind a null return.
**Could pass vacuously if:** the `realloc(p,0)` liveness check runs before the call. Guard: order is asserted by the
test's own structure — it counts `is_present` observations before and after and requires both.

#### `realloc_chain_1b_to_64k` (from T15 `primary.cpp`)
**Goal of test:** the ladder from the smallest possible block to a medium block preserves everything, at each step.
**How the test works:** `alloc(1)`; write a position-keyed fingerprint; 17 doublings, each verifying the preserved
prefix and the alignment floor.
**What the test checks:** 17/17 prefix preservation and alignment.
**Pass criteria:** all steps pass with the alignment invariant intact.
**Could pass vacuously if:** the 1-byte prefix is trivially preserved at every step. Guard: at each step, also write
one byte at the *new* end and re-verify the *whole* grown region on the next iteration, so the prefix grows.

### 5.4 Churn, soak, and concurrency

#### `single_thread_soak` (from R13)
**Goal of test:** find rare corruption that short tests cannot reach.
**How the test works:** 8192-slot long-tail churn plus a 256-block pinned cohort; every 250k ops a checkerboard
fragmentation wave (fill, strided free with stride 2..5, refill); a full `fp_check` sweep every 1M ops; a mapped-
capacity tripwire at `warm + 1 GiB`; seed printed.
**What the test checks:** fingerprint integrity of all live slots at sweep points, pinned cohort integrity,
`allocs == frees`, bounded mapped growth.
**Pass criteria:** `hard_errors == 0` and `soft == 0` (adopting R15's stricter stance per §3.6).
**Could pass vacuously if:** the op budget is lowered by an env var nobody reads, or sweeps are skipped because the
counter overflows. Guard: print ops executed and sweeps performed; assert both against the requested budget. Above
`FP_FULL_LIMIT` the canary covers only head/mid/tail (§3.5) — so the test also asserts a *full*-coverage count
(`blocks_under_4096`) so a reviewer sees how much of the state is deeply checked versus spot-checked.

#### `st_random_seed_soak` (from R14)
**Goal of test:** make a soak failure reproducible instead of a mystery.
**How the test works:** run the same body 10 times, fresh seed each run, all seeds on one `[SEEDS]` line.
**What the test checks:** the same properties, over 10 independent trajectories.
**Pass criteria:** 10 passes **and** 10 recorded seeds, matching upstream's harness contract
(`check.py:158-170` parses both the `total~<ops>` markers and the `PASSED` count).
**Could pass vacuously if:** the seed line is printed but the seed is not actually used. Guard: assert the 10
trajectories produced distinct final `allocs` counts.

#### `cross_thread_sized_free` (from R07)
**Goal of test:** freeing with a size argument from a non-owning thread is not fatal — the historical crash.
**How the test works:** thread A allocates 192 blocks of 96..127 B and publishes the pointers with a `release` store;
thread B spins on an acquire flag (with `spin_loop()`), then frees each with its granted size.
**What the test checks:** no panic/abort; `freed == 192`; the bytes of a control block stay intact across the handoff.
**Pass criteria:** all 192 freed, zero errors, and — copied from R07's self-check — `require(outside_reservation > 0)`
in the VA-exhausted variant.
**Could pass vacuously if:** thread B runs after A has exited, so there is no real race; or the exhaustion phase
never exhausts. Guard: barrier the threads to overlap, and keep R07's "assert your setup worked" line, which is the
single best habit in the upstream suite.

#### `mt_realloc_epoch_rotation` (from R15)
**Goal of test:** realloc is correct when the block's owner changed underneath it.
**How the test works:** 16 threads × 512 slots; each epoch a barrier rotates every live set to the next worker, so
every realloc is issued by a thread that did not allocate the block; sizes from `tier_edges`.
**What the test checks:** `hard_errors == 0`, `soft == 0`, `allocs == frees`, `moves == reallocs`,
`grows != 0 && shrinks != 0`, `foreign == reallocs + oom`, and `usage_after <= usage_warm + n*384 MiB`.
**Pass criteria:** all of the above.
**Could pass vacuously if:** the barrier degenerates so each thread keeps its own sets — then `foreign` is 0 and the
test measures nothing. Guard: `moves == reallocs` and `foreign == reallocs + oom` are precisely the coverage clauses
that prevent this; port them unchanged. They are why R15 is the strongest concurrency test upstream.

#### `arena_migration_waves` (from micron `abcmalloc_arena_recycle`)
**Goal of test:** short-lived worker threads do not exhaust or corrupt the arena pool.
**How the test works:** 12 waves × 8 churning threads; then 96 more thread lifetimes; then allocate on the main thread.
**What the test checks:** zero errors, and the allocator remains usable afterwards.
**Pass criteria:** final main-thread allocation succeeds; per-thread arena accounting returns to its baseline.
**Could pass vacuously if:** threads are joined but their arenas are never inspected. Upstream notes the constraint
this tests: *one arena per allocating thread from a pool of 64, never recycled on thread exit*
(`abc_rigor.hpp:31-35`), so > 63 worker lifetimes share `arena[0]` by design. The Rust port must state which policy
it implements, and this test must assert *that* policy, not a vague "still works".

#### `adversarial_contention_shapes` (from micron `abcmalloc_adversarial`)
**Goal of test:** specific interleavings, not random ones, so a failure is describable.
**How the test works:** three shapes — (A) all threads on one size class, barrier-synchronised bursts; (B) phase-
shifted classes `(phase + i) % K`; (C) waves of short-lived workers reusing TLS.
**What the test checks:** registry `collisions == 0`, fingerprints intact, completion within a timeout.
**Pass criteria:** all three shapes clean.
**Could pass vacuously if:** the barrier is `Arc<Barrier>` with a wrong party count so threads never actually align,
or the timeout is so generous a livelock reads as slow-but-passing. Guard: assert observed overlap — count of ops
where two threads were inside `alloc` simultaneously, via a shared atomic gauge, and require it above a floor.

#### `bulk_memory_bounded` (from R16)
**Goal of test:** tier transitions and window growth are saturated without unbounded growth.
**How the test works:** allocate chains of 1024..8192 blocks to ~8 GiB live; every so often a stochastic sweep frees
~20% of chains; a soft cap pauses, a hard cap aborts; final drain.
**What the test checks:** caps honoured, `live_count == 0 && live_bytes == 0` at drain, and that the 8 GiB target was
reached.
**Pass criteria:** all three, plus peak RSS recorded from the child process (`os.wait4` analogue: a subprocess test
reading `/proc/self/status` VmHWM).
**Could pass vacuously if:** the zero-drain check reads the test's own counters, which is all it does upstream (§3.1
pattern). Guard: `reached == true` is mandatory, and the *reclaim* conclusion comes only from §6 Layer 1/3, never
from this test.

#### `prefault_steady_state` (from F13)
**Goal of test:** allocation from a prefaulted arena issues no new faults.
**How the test works:** warm the arena; read `ru_minflt`; allocate 1536 × 32 B; read again; free from another thread;
drain in a loop.
**What the test checks:** the fault delta, `granted >= 32` for every block, and each drain batch ≤ 64.
**Pass criteria:** **delta == 0 exactly**, batch bound respected, drain total == 1536 exactly.
**Could pass vacuously if:** the 1536 allocations are elided (`Vec` never touched) so no faults occur for the wrong
reason, or the arena was not actually prefaulted and the delta counts real faults as "expected". Guard: write one
byte per block (so the pages must be committed) and assert the pre-loop `mapped` value matches the expected window
count. Also record the kernel version in the report, since this is the one property that is partly kernel-behaviour.

### 5.5 riscv64-specific additions

#### 5.5.1 `page_size_is_4096_on_this_target`
**Goal of test:** the whole tree geometry is expressed in units of 4096 and nothing upstream asserts that assumption.
**How the test works:** `const PAGE: usize = 4096;` in the crate, with `const _: () = assert!(PAGE == 4096);`, plus a
runtime `assert_eq!(PAGE, sysconf(_SC_PAGESIZE) as usize)`; also assert `FIB_UNITS == 511`, `SHEET_ALIGN_LOG2 == 21`,
and `(SHEET_BYTES - GUARD) / PAGE == 511`.
**What the test checks:** the compile-time geometry matches the running kernel's page size.
**Pass criteria:** all four equalities.
**Could pass vacuously if:** only the `const` assert exists (it can never fail, being a constant). Guard: the
`sysconf` comparison is the real check and must be in the same test. This matters because `__arch.hpp:124` already
assumes 65536 for arm64, so a 16 KiB-page riscv64 kernel is a foreseeable configuration, and mis-rounding grants is
silent.

#### 5.5.2 `riscv_spin_hint_is_not_a_barrier`
**Goal of test:** no correctness may depend on `spin_loop()`, because on riscv64 `pause` is an optional
hint (`Zihintpause`) and upstream's C++ equivalent compiles to *nothing* here (§4.1).
**How the test works:** a two-thread handshake whose waiter is `while !flag.load(Acquire) { spin_loop() }`, with the
hint routed through a crate-internal wrapper. Build the same test twice: hint enabled, and hint replaced by a no-op.
**What the test checks:** the handshake completes in both builds within a bounded step count.
**Pass criteria:** both arms complete; the no-op arm is *required* to run, not optional.
**Could pass vacuously if:** both arms share the same compiled function because the wrapper is `#[inline(always)]`
over the same body. Guard: the two arms must be separate `#[cfg]` functions with an assert that exactly one is
compiled per build, and the test prints which. Note also: `spin_loop()` costs 3.53 ns per iteration here (§5.5.4) while
upstream's `__cpu_pause()` costs **0** on riscv64, so a spin budget must be expressed in calibrated iterations and the
hint-compiled-out arm must be the one that carries the correctness claim.

#### 5.5.3 `region_base_relaxed_load_is_sound`
**Goal of test:** justify (or fix) upstream's `memory_order_relaxed` load of the region base pointer.
**How the test works:** upstream reads `__va_base` relaxed in the hot path (`fib_region.hpp:109`, and `:81` in the
publish loop) while per-granule entries are written `release` (`:58`, `:65`, `:83`) and read `acquire` (`:97`, `:113`).
Reproduce that: a worker calls
`lookup(p)` on blocks it was told about via a release/acquire publish, while a second thread publishes and withdraws
regions. Force overlap with a barrier, as R15 does.
**What the test checks:** for any `p` observed live at a publish event, `lookup(p)` returns the region owning `p` at
that event — never a stale base, never null for a published block.
**Pass criteria:** zero mismatches over ≥ 1e6 lookups, plus a `debug_assert` that the base is never written after
first publication.
**Could pass vacuously if:** publishing always precedes the reader's start, so there is no race to lose. Guard: the
barrier plus an "overlap observed" counter (lookups issued while a publish was in flight), required above a floor.
**If the port ever needs to move the reservation, the relaxed load must become acquire and this test must change.**
Say that in the test's doc comment; on x86-TSO none of this is observable, which is how it would survive upstream.

#### 5.5.4 The measured atomic cost model, and the tests it implies

Measured on this box (UltraRISC CP100, riscv64, rustc 1.102.0-nightly `fb83c26bd`, LLVM 23.1.7, 8×10⁶ iterations
per call, median of 7, `-O -Ccodegen-units=1`, `std::time::Instant`, `taskset`-pinned). Every `emitted` cell below is
read off `objdump -d -Mno-aliases --demangle`, not inferred from the source ordering. Numbers reproduce to ±0.05 ns
between hart 2 and hart 7, so they are hardware costs and not scheduler noise.

**Uncontended, single hart.** The accumulator stays in a register; nothing is stored through `black_box` inside the
timed loop (an earlier version did that, and it inflated the load, fence, and `spin_loop` rows by ~2.5 ns).

| operation | emitted | ns/op | vs relaxed same-kind | note |
|---|---|---|---|---|
| empty loop | *(none — the loop was deleted)* | 0.00 | — | there is no subtractable baseline; raw figures only |
| relaxed load | `ld` | **0.63** | — | effectively free |
| relaxed store | `sd` | **1.05** | +0.42 | a plain store is *more* expensive than a plain load |
| acquire load | `ld` ; `fence r,rw` | **3.53** | +2.90 | the fence goes **after** the load; a leading `fence r,rw` would be a release shape |
| release store | `fence rw,w` ; `sd` | **6.06** | +5.01 | the expensive common case |
| SeqCst load | `fence rw,rw` ; `ld` ; `fence r,rw` | 7.06 | +6.43 | |
| SeqCst store | `fence rw,w` ; `sd` ; `fence rw,rw` | 9.58 | +8.53 | worst single-op cost in the table |
| `fetch_add(…, Relaxed)` | `amoadd.d` | 6.62 | +5.99 | |
| `fetch_add(…, Acquire/Release/AcqRel)` | *inlined into the `aqrl` form* | 6.57 / 6.66 / 6.58 | +5.95 | indistinguishable from the row above and from SeqCst |
| `fetch_add(…, SeqCst)` | `amoadd.d.aqrl` | **6.55** | +5.92 | **the ordering bits are free**: plain vs `.aqrl` differ by 0.07 ns, inside noise |
| `swap(…, AcqRel)` | `amoswap.d.aqrl` | 6.55 | — | same |
| successful `compare_exchange` | `lr.d.aq` ; `sc.d.rl` | **9.57** | +2.95 over an AMO | 1.45× an uncontended AMO |
| `compare_exchange` that always mismatches | `lr.d.aq` ; `sc.d.rl` *not executed* | **3.35** | — | ~one acquire load: cheap to try, expensive to win |
| `spin_loop()` | `pause` = `0100000f` | **3.53** (3.66 with a dependent load) | — | ≈ an acquire load; **not** as costly as a release store |
| `atomic::fence` alone | `fence r,rw` / `rw,w` / `rw,rw` | **not measured** | — | LLVM hoisted the loop's only load out and deleted the fence; a standalone fence has no honest uncontended cost here, so no test threshold may cite one |

Retractions against the draft of this table, kept visible because they are the traps a future port will hit: the
`spin_loop` figure was previously 6.1 ns and that was an artefact of a `black_box` store inside the timed loop; the
acquire-load row had its fence written before the load, which is the wrong RVMMO shape; `fetch_add` "any ordering" was
attributed to `amoadd.d.aqrl` when `Relaxed` in fact emits an unqualified `amoadd.d`; and the 1.0 ns empty-loop
baseline never existed because the compiler removed that loop.

**Contended, one shared counter.** 10⁶ increments per thread, median of 5, `taskset -c 0-7`, on an 8-hart box:

| threads | AMO `fetch_add` | CAS loop | CAS/AMO |
|---|---|---|---|
| 1 | 0.0067 s | 0.0113 s | **1.68** |
| 2 | 0.0638 s | 0.0516 s | **0.81** ← CAS *wins* |
| 4 | 0.1515 s | 0.1752 s | 1.16 |
| 8 | 0.3364 s | 0.9808 s | **2.92** |
| 16 (oversubscribed) | 0.6904 s | 1.8464 s | **2.67** |

So "AMOs beat CAS loops" is true in the saturated regime (≥4 harts, up to ~2.9×) and **false at 2 threads**, where the
CAS loop's single retry path is cheaper than forcing line ownership with an uncontended-looking AMO. Any threshold in
a test must therefore name its thread count, or it will be wrong half the time.

** ISA facts, verified rather than assumed.** `rustc --print cfg --target riscv64gc-unknown-linux-gnu` lists
`a c d f m relax zaamo zalrsc zca zicsr zifencei zmmul`: there is **`Zaamo`/`Zalrsc` but no `zacas`**, and notably
**no `zihintpause`** — yet `pause` is still emitted and runs at 3.53 ns, so hint availability is not gated on that
feature string here. `cfg!(target_has_atomic = "128")` is `false` while `"64"` and `"ptr"` are `true`, and
`std::sync::atomic::AtomicU128` **does not exist as a name on this target at all** (a hard `E0433 cannot find`, and
`-Ctarget-feature=+zacas` does not add it). Separately, `Atomic<T>::is_lock_free` is **absent from this toolchain's
`core`** — neither the method nor the associated item resolves — so no test here may use it as a guard.

The asymmetry that matters most for the port is with §4.1: upstream's `__cpu_pause()` (`micron/src/bits/__pause.hpp`)
has branches only for `__micron_arch_x86_any` and `__micron_arch_arm_any`, so on riscv64 it expands to **nothing**,
and `__spin_backoff` (`micron/src/bits/__backoff.hpp:26`) — `for (unsigned i = 0; i < b; ++i) __cpu_pause();`,
doubling to 64 — degenerates into a pure counted branch loop that delays nothing. In Rust, `spin_loop()` is a real
3.53 ns instruction. **The port's spin loops will back off where upstream's silently do not**, which changes
contention behaviour in exactly the code paths (`mpsc_free.hpp:116`, `:143`, `fib_gate.hpp:44`, `:78`,
`external.hpp:40`, `doctor.hpp:515`) that upstream tuned on x86 with a real `pause` and then shipped here without one.

Derived tests, each with a threshold traceable to a row above:

**`counter_amo_vs_cas_scaling`** — *Goal:* stop an x86-shaped "CAS loop for symmetry" change from landing, without
asserting a ratio that is false at low thread counts.
*How:* N threads hammer one counter for a fixed op count, once with `fetch_add`, once with a CAS loop, medians of 5.
*Checks:* wall time CAS/AMO **at N = 8 and N = 16 only**. *Pass:* ratio ≥ 1.5 at N = 8, printed as a number; the N = 2
point is recorded but **not asserted**, because 0.81 is a real measured behaviour, not noise.
*Vacuity:* both variants can take the same path if the CAS loop is `fetch_add` in disguise, so assert the disassembly
differs (`amoadd.d` present, `lr.d`/`sc.d` present in the other) rather than trusting source; and assert the CAS
variant's retry counter is > 0, or the two threads never actually contended and the ratio measures nothing.

**`hot_path_fence_budget`** — *Goal:* keep the alloc/dealloc fast path from accreting ordering.
*How:* a build-time test that counts `fence` mnemonics in the compiled fast-path symbols (`objdump -d` on the built
cdylib, per symbol), against a named budget.
*Checks:* the emitted `fence` count per fast-path symbol. *Pass:* `fences(alloc_fast_path) <= N` and
`fences(dealloc_fast_path) <= N`, with `N` chosen from the port's real publish/withdraw structure.
*Vacuity:* a source scan can be satisfied by moving the fence behind a macro, and a whole-binary count can be satisfied
by adding fences elsewhere; count per symbol from disassembly, and assert the symbol exists (a renamed or inlined-away
function yields a vacuous zero).

**`spin_budget_bounded`** — *Goal:* a drain that spins must give up in a *time* budget, not an iteration count tuned
for x86, and must not silently depend on a hint upstream does not have.
*How:* hold the consumer, produce, measure how long the producer spins before yielding, in two builds — one with
`spin_loop()` and one with the hint compiled out.
*Checks:* wall-clock bound in both builds, plus iteration counts in both.
*Pass:* within budget in **both** arms, and the no-hint arm must still make progress. Calibration constant to print:
3.53 ns/spin here.
*Vacuity:* if `spin_loop()` were elided the loop would run ~1.7× more iterations for the same time and still pass a
pure wall-clock bound, so assert iteration count too; and because upstream's riscv64 `__cpu_pause()` is already a
no-op, the no-hint arm is the *upstream-equivalent* arm, not a hypothetical one — it is the one that must be asserted
first.

**`per_hart_counters_are_cache_line_isolated`** — *Goal:* catch a `#[repr(align(64))]` slip that changes a struct's
layout relative to the C++ original. *How:* two counters 32 B apart versus 64 B apart, hammered from two threads.
*Checks:* the separated case is materially faster. *Pass:* ratio ≥ 1.3×. Cache geometry here: 64 B lines,
L1d 64 KiB, L2 512 KiB, L3 4 MiB, L4 16 MiB. *Vacuity:* on a 16-hart box with a busy scheduler the effect can drown
in noise, so pin to two harts and repeat, taking the median of 9.

**`no_128bit_atomic_dependency`** — *Goal:* prevent a lock-free `AtomicU128` (tag+pointer ABA fix) from entering the
crate. On x86-64 `cmpxchg16b` makes such a fix look portable; here `AtomicU128` is not merely slow, **it is not a name
that exists** (`cfg!(target_has_atomic = "128")` is `false`, and `-Ctarget-feature=+zacas` does not add it).
*How:* a compile-fail test (`trybuild`-style) that references `std::sync::atomic::AtomicU128` and must fail to build on
this target, paired with a runtime probe proving the ABA fix uses the fallback (lock, epoch, or hazard pointer).
*Checks:* the crate never depends on lock-free 128-bit atomics, and the fallback path is actually taken.
*Pass:* the compile-fail case fails as expected **and** the fallback-path counter is > 0 under the ABA regression.
*Vacuity:* **do not** write this as `assert!(!AtomicU128::is_lock_free())` — that API is absent from this toolchain's
`core` (§5.5.4) so it would not compile at all, and a bare `cfg!` assert is trivially satisfied by an unused constant.
Gate the test on the *feature*, not the target name, so a future `zacas` board still gets coverage instead of skipping
the test.

#### 5.5.5 `alignment_floor_is_arch_honest` (from R02, R04, T02)
**Goal of test:** publish the port's alignment guarantee rather than borrowing x86's, and prove over-alignment round-trips.
**How the test works:** forall `s`, assert `align(p) >= 16` (riscv64 LP64 `max_align_t`, matching
`native_block_alignment == 16` under redzone, `malloc.hpp:359`); forall `a` in {8,16,32,64,…,4096}, `aligned(a, n)`
returns an `a`-aligned pointer **and** `block_of(p)` resolves so `dealloc(p)` works; then a negative control: an
address 16 past a 32-aligned one is *not* 32-aligned.
**What the test checks:** the interior-pointer + hidden-prefix path, which T02 cannot see because it only checks the
user pointer (§4.4).
**Pass criteria:** all alignments round-trip; the negative control fires.
**Could pass vacuously if:** every grant happens to be 64-aligned, so the predicate is always true. Guard: the
negative control is mandatory — this is exactly R02's design point, and upstream's own note says a caller deriving
the bound from `__hdr_offset` or a literal 32 disagrees "at exactly alignment 32, and nowhere else".

#### 5.5.6 `lookup_rejects_non_canonical_address` (replaces D06's crash rig)
**Goal of test:** the outside-VA radix must never fault on an address outside the supported space.
**How the test works:** the radix depth follows from `__fib_top_shift = ((64 - 21 - 1) / 8) * 8 = 40`
(`fib_region.hpp:47`), i.e. an assumed 48-bit space; this box reports `mmu: sv48` in `/proc/cpuinfo`. Walk the lookup
with `0`, `!0`, `0xFFFF_FFFF_0000_0000`, and `0xDEAD_0000_0000_0000` (the value `doctor/wild.cpp` derefs deliberately).
**What the test checks:** each returns `None` without dereferencing, and the depth covers `0..2^47`.
**Pass criteria:** four nulls, no signal.
**Could pass vacuously if:** the lookup returns null for *every* address including valid ones. Guard: assert a known
live base resolves in the same test. Also note riscv64 non-canonical behaviour differs from x86's, so upstream's
"expect SIGSEGV" oracle is the wrong contract here — that is why this is a safe-return test rather than a crash rig.

### 5.6 Structural and metadata tests

#### `fib_tree_oracle` (from F01; all eleven properties of §2.41a)
**Goal of test:** prove the tree is a correct, complete, deterministic interval allocator, independent of the rest.
**How the test works:** port `tests/fib/tree.cpp`: four layouts (15/63/255/511 pages), exhaustive rank sweep (take
each rank to exhaustion, release all in random order), then 50k randomized take/release steps; a shadow `bins[]`, a
`busy[]` unit map, and an independent structural child-link walk maintained alongside; `track()` installed before
`init` on odd layout ids so both construction orders run.
**What the test checks:** properties 1–11 of §2.41a.
**Pass criteria:** every property after **every** step (upstream samples every 503, which is a hole).
**Could pass vacuously if:** the shadow model is computed *from* the tree instead of independently — then properties
2, 4, 6, 7 become tautologies. Guard: the `busy[]` map must be updated only by the test's own take/release decisions,
and a unit test must show the oracle detects a deliberately injected 1-unit overlap.
**Determinism:** RNG fixed at 2654435761 with xorshift32, matching the C++, so sequences are comparable across the
two implementations.

#### `fib_tree_take_matches_structural_walk` (property 7, promoted)
**Goal of test:** pin the *choice*, not just the validity — so the Rust port is bit-comparable with upstream.
**How the test works:** before each `take(r)`, walk child links from the root independently to predict the id; compare
with what the tree returns; also compare `bool(possible)` with `bool(id)`.
**What the test checks:** exact id equality on successful takes, and agreement on exhaustion.
**Pass criteria:** 100% id agreement, 100% bool agreement.
**Could pass vacuously if:** the prediction walk shares the tree's own preorder shortcut, making it the same code.
Guard: the walk must use only `rank`, `links[..].left/right`, and `state`, never `heads[]` or `mask`.

#### `fib_tree_is_not_copyable` (from `tree.cpp:11-12` `static_assert`s)
**Goal of test:** a copied tree would double-own nodes.
**How the test works:** assert the type does not implement `Clone`; a compile-fail case that attempts `clone()`.
**Pass criteria:** the negative case fails to compile.
**Could pass vacuously if:** the compile-fail test silently does not build the crate. Guard: `trybuild` requires the
exact error, and a companion positive case must compile.

#### `tlsf_pool_boundaries` and `buddy_pool_restores_top` (from R05)
**Goal of test:** the two underlying pools are individually correct, below the routing layer.
**How the test works:** a fixed 64 KiB buffer; allocate 64+ blocks at the size-class boundaries; free odd indices,
then even; exhaust and return all; then deliberately overflow and double-free. Buddy variant keeps a `tags[]` array.
**What the test checks:** pairwise non-overlap at handoff; `used() == 0` after drain; full coalesce yields one free
block whose header fields are exactly `{len == pool total, free, correct prev_phys}`; second free reports
`Invalid`; `free_mask == 1 << (max_order-1)` and all `tags[i] == None`.
**Pass criteria:** the exact values above, not `!= 0` (§3.1.11).
**Could pass vacuously if:** the pool never filled, so "full coalesce" is the initial state. Guard: assert
`used()` reached its peak above a floor before draining.

#### `overflow_sizes_reject_without_side_effects` (from R05)
**Goal of test:** a rejected request must be fully inert.
**How the test works:** snapshot every counter; request `usize::MAX`, and `nmemb * size` that overflows; snapshot again.
**What the test checks:** null/`Err` **and unchanged counters** — the half most ports omit.
**Pass criteria:** both halves.
**Could pass vacuously if:** counters are not compiled in. Guard: as in §5.2's failure test, require them to have
advanced earlier in the same test.

#### `hint_table_sizes` (from F03, F05, F08)
**Goal of test:** the page-hint reuse cache is correct at degenerate sizes, where index arithmetic breaks.
**How the test works:** run the routing/reuse scenarios with `RUN_HINT_COUNT` = 1, 256, 1024.
**What the test checks:** slot-boundary validation, window eviction, and that reuse still occurs.
**Pass criteria:** all three sizes pass, and the `== 1` case grants at least one reuse (so it has not degenerated
into a cache that never hits, which would pass any correctness check).
**Could pass vacuously if:** `count == 1` makes the mask 0 and every lookup silently misses; the correctness asserts
then hold trivially. Guard: the "at least one reuse" clause is the non-vacuity condition.

#### `remote_ring_wraparound` and `mpsc_partial_publish_is_invisible` (from F04)
**Goal of test:** the MPSC free queue's counters and publication protocol survive wrap and out-of-order publishing.
**How the test works:** (1) initialise head/tail to `(!usize::MAX >> 1) - 3`, then to `!usize::MAX - 3`; three rounds
of 4 pushes and 4 pops; a 5th push. (2) advance tail manually so cell 1 publishes while cell 0 is unwritten; call
`pop`; then `drain_snapshot` while a concurrent thread fills cell 0 with a release store and the callback itself
pushes during the drain.
**What the test checks:** 4 pushes succeed, the 5th fails, pops are strict FIFO, `maybe_nonempty()` false after drain,
`pop` does **not** skip to a newer sequence number, `drain_snapshot` yields the contiguous prefix in index order and
sees the concurrent item as #2.
**Pass criteria:** exactly that sequence.
**Could pass vacuously if:** the initial counter values are overwritten by an `init()` that resets them, making the
wrap case untested. Guard: assert the counters really started near the maximum, then ended past zero.

#### `inspector_descriptor_offsets` (from F02)
**Goal of test:** the geometry the inspector publishes describes the real structures.
**How the test works:** the C++ table is verified literally in `descriptor.cpp:23` — `field<u16>(layouts, 64)` must
equal `layout.count`, `field<u16>(layouts, 66)` must equal `layout.pages`, `field<u8>(layouts, 68)` must equal
`layout.max_rank`, with `layouts += 70` at `:27` for the stride, guarded by the comment at `:17` *"keep those offsets
and the 70 byte stride intact"*. Those three are the tail of `struct __fib_layout` (`fib_tree.hpp:86-90`:
`u16 roots[15]{}, mask{}, heads[16]{}, count{}, pages{}; u8 max_rank{};`) — `roots` 30 B + `mask` 2 B + `heads` 32 B
puts `count` at 64, `pages` at 66, `max_rank` at 68, and the struct at 70 with no trailing padding past the `u8`.
`__abc_inspect` publishes its own offset set
(`inspect.hpp:27`: `off_windows, off_large, off_region_base, off_region_size, off_owner, off_window_next, off_layout`).
The Rust port publishes its own table via `offset_of!` and a test walks a live window **through raw bytes**, not
through Rust field access.
**What the test checks:** each offset resolves to the expected value; `live_slot` goes 1 → 0 across a dealloc;
`head != 0` iff `mask & (1 << rank)`.
**Pass criteria:** all offsets, both slot states, and all ranks.
**Could pass vacuously if:** the byte-walk falls back to field access, or `live_slot` is always 0 so the 1→0
transition never happens. Guard: require observing both values, and the test must fail if the byte path is disabled.

#### `region_publish_unpublish_low_address` and `reclaim_policy_matrix` (from F16, F06)
**Goal of test:** the out-of-range index works before any real reservation exists, and reclaim policy bits are
honoured in every combination.
**How the test works:** publish a synthetic region at `SHEET_ALIGN` (below the VA base, so the radix is used);
unpublish; then the reclaim fixture: hold an anchor grant, push it to the remote queue, take a large grant and write
through its neighbour, across the `SUBTREE_RECLAIM` × `class_demand[1]` matrix.
**What the test checks:** `lookup(low) == Some(&region)` then `None`; the anchor stays live and byte-identical; the
in-window-versus-new-window outcome matches the policy bits; `anchor_run.cls == 1`.
**Pass criteria:** the full truth table, not one arm.
**Could pass vacuously if:** only one configuration is built, so three arms never run. Guard: the four arms must be
four separate `#[test]`s with the matrix printed, and the reporter counts them (§5.7).

### 5.7 The non-vacuity requirement (new; nothing upstream has it)

Because §3.1 shows a large fraction of the suite cannot fail, every Rust test above must additionally satisfy:

> **INV-NONVACUITY** Each test records a counter of the number of *decisive* checks it executed — a check that
> evaluated a predicate on real allocator state, of which at least one had the opportunity to be false — and asserts
> that count is above a stated floor. Tests that are config-gated must **fail** (not skip) when the configuration they
> need is absent, unless they call `skip()` with a reason that the harness prints and the reporter counts.

Concretely, that means:
- `liveness_predicate_is_exact` must observe `is_present` return both `true` and `false` at least once, or fail.
  (This is R02's `NEGATIVE CONTROL` promoted from a special case to a universal rule.)
- `no_live_blocks_overlap` must count its comparisons (`verifies`) and assert `verifies > 1e6`.
- `strict_2gb_allocation` must assert it actually allocated 2 GiB, i.e. that `usage` rose, rather than trusting
  non-null.
- alignment tests must assert the predicate discriminates: check that an address 16 past a 32-aligned one is **not**
  32-aligned (R02's exact negative control), otherwise "everything is aligned" may be an artifact of a 64-byte-only
  allocator.
- the reporter must print `cases / checks / skips / decisive_checks` so a run that consists of 40 skips is visibly
  different from a run with 40 passes. Upstream's `__global_skips` is incremented but never asserted on; fix that.

---

## 6. Leak / reclaim: how upstream proves it, and how to say the same in Rust

### 6.1 What upstream actually does

Three distinct mechanisms, and only one of them is a real proof.

**(a) `tests/core/abcmalloc_leak.cpp` + `scripts/observe.py` — the only true reclaim proof.** The binary is an
unbounded loop:
```
for ( ;; ) for ( int i = 1; i < 500; i++ ) { a = abc::alloc(1025); abc::dealloc(a); }
```
`check.py:126-127` special-cases it into `stage = "RSS observation"` and calls `observe_leak(exe, stream)`, which
samples `/proc/<pid>/stat` once a second for 12 s, taking fields `[11]+[12]` (utime+stime ticks) and `[21]` (RSS in
pages). The pass rule is:

```python
samples[-1][0] > samples[2][0] and max(r for _, r in samples[3:]) <= samples[2][1] + 256
```

i.e. **the process must still be burning CPU** (so it is not wedged) **and RSS after warmup must never exceed the
3rd-sample RSS by more than 256 pages = 1 MiB.** The verdict is entirely external to the binary; the exit code is not
used. This is the right idea: reclaim is proven by a bounded resident set under unbounded churn.

**(b) `musage()` accounting — an internal proxy, and a coarse one.** `malloc.hpp:569-575` sums
`arena.total_usage()` over all live arenas, and `total_usage()` (`arena.hpp:1163-1166`) is an *acquire* load of
`mapped_bytes` (`arena.hpp:38`, alongside `window_count`, `free_pages`, `tier_bytes[5]`). A per-class variant
`musage<Sz>()` at `malloc.hpp:577-584` is what `core/abcmalloc_info.cpp` prints. It is *mapped capacity*, not live
bytes, and it quantizes at sheet granularity. **`abc_rigor.hpp:27-30`** states the consequence: *"abc sheets are sticky —
musage() never returns to baseline after frees / thread exit. Leak checks must assert bounded growth across cycles,
never return-to-zero."* Upstream therefore uses it only as a **bounded-growth tripwire**: soak requires
`usage <= warm + 1 GiB`; `abcmalloc_c_aligned.cpp:151` requires `after <= before + (1 << 20)` after 10 000 × 8 KiB
pairs with a 1 MiB tolerance; `serial_bulk` uses a 24 GiB soft cap and a 30 GiB hard abort. `tests/doctor` and
R02 both warn that `musage()` cannot see a few hundred leaked bytes at all — R02's negative control exists precisely
because someone tried to use `musage()` there and it "would have passed every case vacuously".

**(c) Identity-based proofs, no measurement at all.**
- `abcmalloc_persistent.cpp` (R10) proves the *opposite* property: freed addresses are **never** regranted, checked by
  a linear `seen_contains` over up to 784 recorded pointers. In persistent mode there is no recycling to leak through,
  so non-return-to-OS is a documented feature, not a leak.
- `tests/fib/spare.cpp` / `retention.cpp` (F09/F10) prove **mapping release** directly: `mincore(page, 4096, &bits)`
  resident bit plus `__fib_lookup(base) == nullptr`. `resident()` aborts on any errno except ENOMEM, so a wrong errno
  is a failure, not a skip. The pair `(lookup, mincore)` distinguishes "still mapped and indexed", "unmapped but
  indexed" (bug), "mapped but unindexed" (trim), and "gone" (reset_page / relinquish / worker exit).
- `tests/leak.cpp` (T06) proves nothing (§3.1).

### 6.2 Expressing the same in Rust, without a GC

Rust has no `__mincore` in std, no `musage()`, and no `is_present`. Keep three layers, ordered from strongest evidence
to weakest, and label each with what it can and cannot see.

**Layer 1 — external RSS bound (port of (a)). Strongest, and independent of the allocator's own bookkeeping.**
`#[test] fn reclaim_bounds_resident_memory()`. Construction: a thread runs an unbounded
`alloc(1025)/dealloc` cycle for a fixed wall-clock window (12 s, matching upstream), or for N = 4 M iterations to keep
CI fast. Sample `/proc/self/stat` field 22 (1-based `rss`, in pages) or better `/proc/self/statm`, from the main thread
once per second; keep samples 3..; assert `max(samples[3..]) <= samples[2] + 256` pages (1 MiB) **and** that CPU time
still advanced (`utime+stime` strictly increasing), so a deadlock cannot masquerade as "no growth". This is exactly
upstream's rule and needs no allocator cooperation.
- *Why it could pass vacuously:* if the loop is optimized away (Rust will not delete a `dealloc`, but a `Vec` of
  zeroed allocations can be elided) or if the allocator's arenas are all *lazily* faulted and never touched, RSS stays
  flat for the wrong reason. Guard: assert the allocation actually happened N times via a counter the test owns, and
  write a byte in each block so pages are touched. Upstream does the touch implicitly; the Rust version must not.
- *Why it could fail spuriously:* glibc's own arenas and this test harness's allocations also grow RSS. Fix: take the
  baseline at sample 2 *after* warmup, exactly as `observe_leak` does, and run only one allocator-using thread.

**Layer 2 — internal accounting with a bounded-growth contract (port of (b)).** Expose
`fib::stats() -> Stats { mapped_bytes, tier_bytes[5], alloc_requests, dealloc_requests }` mirroring
`arena.mapped_bytes`/`tier_bytes` and `stats_t`. Then:
`#[test] fn mapped_capacity_plateaus_under_churn()`: warm up, record `m0 = stats().mapped_bytes`, churn 100 k
random long-tail ops, record `m1`, and assert `m1 <= m0 + BUDGET` with `BUDGET = 1 MiB` for a 8 KiB-class workload
(as `abcmalloc_c_aligned.cpp` does) and `1 GiB` for a full soak (as R13 does). Assert also the *crossing* property
`dealloc_requests <= alloc_requests` and `Σ granted >= Σ req` (C02's self-consistency), and require
`alloc_requests > 0` so a compiled-out counter build fails instead of skipping.
- *Why it could pass vacuously:* mapped capacity quantizes at 2 MiB granules here, so anything smaller than a granule
  is invisible — upstream says this in words (`"a few hundred leaked bytes do not move it at all"`). Mitigation: pair
  every accounting assertion with a Layer-1 or Layer-3 check in the same test, and print both numbers so a reviewer
  sees the granularity.

**Layer 3 — per-granule release, the exact analogue of `mincore` + `lookup` (port of (c)).**
`#[test] fn relinquish_unmaps_granules()`. Construction: force `allocations > RETAIN_BYTES_PER_WORKER`, take a grant,
find its region base (the Rust `FibWindow::base`), call the port's `relinquish`/`reset_page`, then check both facts:
```rust
let base = window.base;
assert!(fib::lookup(base).is_none());                 // unregistered, the __fib_lookup half
assert!(!resident(base));                             // unmapped, the mincore half
```
with `resident()` implemented as `unsafe { libc::mincore(ptr, PAGE, &mut bits) }`, mapping `ENOMEM` to "not resident"
and **panicking on any other errno** — that exact discipline is `spare.cpp:12-18` and `retention.cpp:12-18`, and it is
what keeps the helper from silently reporting false. Also port the two-state distinction: after a plain `pop`, the
region must be *unregistered but still resident* (trim keeps the backing for reuse); only `reset_page` /
worker-exit / `relinquish` makes it non-resident.
- Add the retention-budget rounding test (`FIBMALLOC_RETAIN_BYTES_PER_WORKER / window_bytes` must be a
  `static_assert`-equivalent `const` assertion in Rust, not a runtime surprise) and the count assertion
  `retained_backings == allowed` (not `<=`), which is what `retention.cpp:57` checks.

**Layer 4 — the Rust-native structural proof, which has no C++ analogue.** Because the port owns lifetimes, the
strongest leak statement is *type-level* plus a drop-counting oracle:
- `#[test] fn every_grant_is_accounted_at_teardown()`: wrap the allocator in a `StatsGuard` whose `Drop` asserts
  `live_grants == 0` and `Σ granted_bytes_returned == Σ granted_bytes_issued` for a scoped arena. Use a
  `ManuallyDrop`-free, `Box`-free raw API so the assertion is about the allocator, not about `Vec`.
- `#[test] fn arena_drop_releases_windows()`: dropping the arena (the port's equivalent of worker exit) must make every
  previously-owned base both `lookup == none` and `!resident`, checked for **all** bases the test ever saw, not a
  sample. Upstream can only approximate this by polling a thread; Rust can do it exhaustively at scope exit.
- `#[test] fn no_use_after_free()` replaces `is_present`: instead of a predicate on raw memory, make the port hand
  out an opaque `Grant` token with a generation number, and assert `grant.generation == arena.generation_of(grant.slot)`
  fails loudly after reuse. Then port F03's `quarantined.node` checks and F12's `retire`-vs-`dealloc` distinction as
  generation-inequality assertions, which is the honest translation of "this address is still mine".
- A `Drop`-based double-free guard: `Grant` must not implement `Copy`, `dealloc` must consume it, and the port should
  still keep the raw-API tests, because `reuse.cpp`'s whole point is that the *raw* router rejects interior and
  already-freed addresses. So express that as `#[test] #[should_panic] fn dealloc_rejects_interior_pointer()` on the
  debug/doctor build, and a `null`-returning variant on the C-ABI build — mirroring how upstream keeps both
  behaviours (silent in production, `ABCMALLOC_DOCTOR_HELP` verbose).

**What "returned to the OS" should *not* mean in the port.** `R10` proves persistent mode deliberately never returns
addresses, and `abc_rigor.hpp:27-30` says sheets are sticky. So a Rust test that asserts "after freeing everything, RSS
returns to the pre-test value" would be **wrong against this design**. Write it as: after `relinquish` of every
window, RSS *and* `lookup` both go to the empty state; after plain `dealloc` of every grant, RSS plateaus and
`lookup` still resolves. Those are two different tests (`reclaim_is_explicit`, not `free_returns_memory`), and
separating them is the main conceptual thing the port gains from dropping the GC assumption.

---

## 7. Summary of what to trust

- **Trust as a spec (port faithfully):** F01 (`tests/fib/tree.cpp`, §2.41a), R02 (`abcmalloc_align_predicate.cpp`),
  R05 (`abcmalloc_core_allocators.cpp`), R17 (`abc_overlap_probe.cpp`), R03, R04, R07, F03–F06, F11, F12, F14, F15,
  A01–A07, `core/abcmalloc_arena.cpp`, `core/abcmalloc_vet.cpp`, and `scripts/observe.py`'s RSS rule (§6.1a).
  Plus `compat.py:212-243`'s `checks` list, which is upstream's own English summary of what each fib fixture proves —
  it is the closest thing to a requirements document in the repo and I mapped §1.5 against it.
- **Trust with caution:** R18's `(FAILS)` block (§3.6 — three are real behaviour, one is a harness bug),
  T05 (wrong contract), `musage`-based bounds (granularity), everything with `std::random_device` (§3.4), and
  `tests/leak.cpp`/`shuffle.cpp`'s reclaim claims (they make none).
- **Do not treat as a spec:** C01, C04, T01, T03, T04, T06, T16, D02 as invoked by the gate, the `true`-asserting
  halves of `broad.cpp`, and any config-gated body that reduces to `require_true(true)` (§3.1.8).
- **Net new obligations for the riscv64 port** beyond a line-by-line translation: assert the 4096 page size in code;
  never rely on `spin_loop` for ordering (§5.5.2); justify or upgrade the relaxed `__va_base` load (§5.5.3); pick
  AMOs over CAS loops **above 4 contending harts** and encode the cost budget (§5.5.4); avoid any 128-bit atomic
  dependency, since `AtomicU128` does not exist on this target (§5.5.4); account for the port backing off where
  upstream does not (§4.1, §5.5.4); handle
  non-canonical addresses safely (§5.5.6); and give every test a non-vacuity floor (§5.7).
