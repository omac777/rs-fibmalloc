# Phase 4 arena lane: the porting plan for `arena.rs`

Purpose: turn `fibmalloc-upstream-sam/src/arena.hpp` (1565 lines, verified with
`wc -l`) into `fibmalloc-core/src/arena.rs`. This document is the executable brief for that
lane. It is a plan, not an implementation: no `.rs` file is created or edited here, and nothing
here was written from memory. Every C++ coordinate comes from a `grep`/`sed`/`awk` pass run in
this session against `arena.hpp`, and every Rust coordinate comes from a `grep` against the real
committed source in the worktree named beside it.

> **Coordinator citation audit (2026-12-16, at master `f288603`).** Two gate/mpsc documents this
> phase turned out to contain coordinates that were false against the tree they described, so the
> whole plan was re-checked mechanically before any implementation was committed to it. Result:
> **the plan holds.** Every `arena.hpp` field-table row (24 of 24 sampled: 26, 27, 28, 29, 30, 31,
> 32, 33, 34, 35, 36, 37, 38, 39, 40–41, 42, 43–44, 45, 46, 48–53, 55–58, 61, 78, 79–83, 84, 85,
> 86, 87, 89–95) matches the header on disk; §2.3's config-gap claims are exact (34 `pub` items in
> `config.rs`, zero matches for `PROVISIONED`/`BYTES_PER_WORKER`/`RETAIN_BYTES`/`HINT_COUNT`/
> `CLASS_DEMAND`, and 10 of the 12 `hot_enabled` switches absent — only `DOCTOR` and `REDZONE`
> exist); the §4 counter verdict agrees with the ordering audit (three `AtomicUsize`, `window_count`
> plain). All 23 our-side `file.rs:NNN` citations were checked against the merged tree: 22 exact,
> 1 two-line drift (`mpsc.rs:173` for the queue struct, corrected to `:175` in §2.2 row 84). No
> out-of-range citation exists in this document. The only staleness found was in this reading list
> itself (items 3–4, fixed above); it pointed at lane worktrees that merge then containment removed.

Read these first, in this order:

1. `docs-sam/fibmalloc-rust-port-design-sam.md` §7.1, §7.2 (measured riscv64 atomic costs and
   toolchain limits), §9 (de-unsafe order), §12 (phasing).
2. `docs-sam/fibmalloc-micron-dependency-sam.md` §4 (hazards H1–H9; H1–H5 bind this lane).
3. `docs-sam/fibmalloc-phase4-ordering-sam.md` §"What this changes for the arena phase" and
   §"Lane process notes". It is on `master` here at `docs-sam/fibmalloc-phase4-ordering-sam.md`.
4. The two sibling lane write-ups, now merged into this tree: `docs-sam/fibmalloc-gate-lane-sam.md`
   and `docs-sam/fibmalloc-mpsc-lane-sam.md`. (Their old worktrees `gate-lane-sam/` and
   `mpsc-lane-sam/` were removed after merge; the branches `phase4-gate` and `phase4-mpsc` remain.)

Working tree state (updated at the citation audit; the original table listed the three lane worktrees, which
containment has since removed):

| path | branch | HEAD | relevance |
|---|---|---|---|
| `davidmarceau-projects-sam/rs-fibmalloc-sam` | `master` | `f288603` | **all three lanes merged; this is the arena lane's base and the only remaining worktree** |
| — removed — | `phase4-gate` | `f1411f6` | merged: `gate.rs`, 515 lines, **fence decision applied** |
| — removed — | `phase4-mpsc` | `d216dde` | merged: `mpsc.rs`, 594 lines at that commit, 596 on master after doc fixes |
| — removed — | `phase4-arena-plan` | `9267d5f` | this plan; merged at `bc22a73` |

Branches `phase4-gate`, `phase4-mpsc`, `phase4-arena-plan` still exist; only their mutable worktrees were deleted,
so no stopped worker can write into a merged lane. Branch tips remain the authority for lane provenance.

**Written before the merges; the following supersedes the plan's own next two paragraphs.** Both siblings landed on
master and the full gate pipeline passed on the merge (`102` lib + `11` gate + `11` mpsc tests, `--all-features`
`101`, cold clippy 0, `cargo doc` 0 warnings, rustfmt clean, clang-driver/wild-backend evidence, footprint ok). The
lane worktrees are now stale relative to master and should not be used as bases; branch `phase4-arena` from
`f288603` (or later master) in the main repo or a fresh worktree.

One thing that changed under this plan while it was being written, and it affects section 4: the borrower no longer
issues `membarrier` in production. See `PRODUCTION_MEMBARRIER` in `gate.rs` and section 10 of
`fibmalloc-gate-lane-sam.md`. The `Owner`/`Exclusive` shapes, the re-entry behaviour, and every `gate.rs:NNN`
coordinate cited below have been re-checked against the merged 515-line file, not the 479-line one this plan was
drafted against.

The `pub mod gate;` / `pub mod mpsc;` lines already exist in `lib.rs` at `75ce0d4` (confirmed by
reading it), which is what keeps the three lanes off each other's files.

---

## 1. What the arena is, and the three things that make this lane hard

`__arena` (`arena.hpp:23`) is one thread's allocator. Everything below it is per-arena state:
windows, runs, magazines, a hint table, a spare region, and a cross-thread inbox.

Three properties of it do not survive translation intact, and they are the reason this file is a
plan rather than a mechanical rewrite.

**(a) `this` leaks to other threads.** `Region::owner` is `Option<NonNull<...>>` pointing at the
arena (`region.rs:71`), and `arena.hpp:1341` compares `range->owner != this` *on a thread that is
not the owner*. So methods that look like ordinary member calls (`__remote_push`,
`__containing_block`, `extent`) execute concurrently with the owner's own writes. This is hazard
H1/H3 in the dependency doc and it decides which fields must be atomic storage.

**(b) RAII is the lock discipline.** `arena.hpp` has 12 owner acquisitions and 2 exclusive
acquisitions of `__gate`, all of them stack objects whose destructor is the release. In Rust the
same effect comes from the `Owner<'g>` / `Exclusive<'g>` tokens the gate lane already shipped, so
the translation is mostly mechanical, *except* where the C++ relies on a destructor running after
a `return` in the middle of a function body. Section 4 is the site-by-site table.

**(c) The counters are a deliberate data race upstream.** `mapped_bytes`, `free_pages`,
`tier_bytes[5]` are plain `usize` (`arena.hpp:38`) written by `account()` with
`atom::store(release)` (`:109`) and read with `atom::load(acquire)` from a foreign thread at
`:1165`, `:1174`, `:1181`. Rust has no spelling for a plain field reached atomically, so those
fields become `AtomicUsize` and every `account(x, x + n)` becomes a load then a release store.
That is the single biggest finding the ordering doc tells this lane to carry forward
(`fibmalloc-phase4-ordering-sam.md:199-202`), and it is restated in §3 below.

---

## 2. File map: `arena.hpp` → `arena.rs`

The function/range table below was produced by an `awk` brace matcher run over `arena.hpp` in
this session (namespace and class bodies put member functions at brace depth 2; the matcher closes
a function when depth returns to 2). Ranges are declaration line through closing brace, inclusive.
Re-run it rather than trusting this table; the command is in §11.

### 2.1 Complete inventory (85 rows)

| lines | name | sub-unit | disposition |
|---|---|---|---|
| 61 | `alignas(64) run_hint hints[]` | U1 | field decl, not a body |
| 64–69 | `hint_index` | U1 | port, pure, testable |
| 72–76 | `remember_hint` | U1 | port |
| 91–95 | `metadata<T>` | U1 | port as `fn metadata<T>()` over `va::carve` + `ptr::write` |
| 98–104 | `drop_spare` | U2 | port |
| 107–110 | `account` | U2 | replace with `AtomicUsize` helpers, §3 |
| 113–133 | `sync_ranks` | U2 | port |
| 136–204 | `prepare_window` | U2 | port; largest single body in U2 |
| 207–217 | `unlink_run` | U3 | port |
| 220–226 | `list_run` | U3 | port |
| 229–244 | `can_reclaim` | U3 | port |
| 247–273 | `reclaim_subtree` | U3b | skip: `SUBTREE_RECLAIM` false (`config.rs:321`, asserted `:468`), upstream `if constexpr` no-op |
| 276–293 | `reclaim_for` | U3 | port |
| 296–339 | `reserve_run` | U3 | port |
| 342–348 | `publish_run` | U4 | port; `start[]` release writes |
| 351–366 | `advance_window` | U2 | port |
| 369–374 | `untrack_window` | U2 | port |
| 377–398 | `discard_window` | U2 | port |
| 401–431 | `release_run` | U3 | port; hint + `start[]` clears (pulled forward, see lane §2) |
| 434–458 | `new_small` | U4 | port |
| 462–467 | `spill_hot` | U3b | port (pulled forward with `take_parked`, lane §2 item 4) |
| 470–481 | `vacate_slot` | U3b | port (pulled forward; `release_run`+`list_run` are its floor) |
| 484–491 | `cache_slot` | U4 | port |
| 494–497 | `store_slot` | U3b | port (pulled forward; bottoms out in `Magazine::put`, `runs.rs:677`) |
| 500–525 | `take_slot` | U4 | port |
| 528–533 | `small` | U4 | port |
| 536–549 | `take_parked` | U3b | port; with `spill_hot`->`store_slot`->`vacate_slot` as one chain |
| 552–559 | `park` | U3 | port |
| 562–573 | `cache_whole` | U5 | port |
| 576–595 | `whole` | U5 | port |
| 598–601 | `bin` | U5 | port; pure (`log2_floor`), testable |
| 604–617 | `drop_direct` | U5 | port |
| 620–663 | `dedicated` | U5 | port |
| 666–672 | `run_at` | U6 | port; `start[]` acquire read |
| 675–685 | `extent` | U6 | port; `live` acquire read |
| 688–694 | `temporal_key` | U6 | port; pure, testable |
| 697–705 | `forget_temporal` | U6 | port |
| 708–713 | `quarantine_run` | U6 | port |
| 716–822 | `release` | U6 | port; 107 lines, the core free path |
| 825–856 | `allocate` | U7 | port; the core alloc path |
| 866–887 | `~__arena` | U7 | becomes `Drop for Arena` |
| 890–896 | `__release_spare` | U7 | port |
| 899–910 | `__adopt_worker` | U7 | port |
| 913–933 | `__release_worker_cache` | U7 | port |
| 936–952 | `boot` | U7 | port |
| 955–986 | `push` | U8 | port |
| 989–1007 | `__hot_pop` | U8 | port |
| 1010–1024 | `__hint_pop` | U8 | port |
| 1027–1045 | `__pop_known` | U8 | port |
| 1048–1065 | `__containing_block` | U8 | port |
| 1068–1088 | `launder` | U8 | port |
| 1091–1095 | `pop(byte*)` | U8 | port |
| 1098–1102 | `pop(chunk)` | U8 | port |
| 1105–1108 | `pop(byte*, usize)` | U8 | port |
| 1111–1115 | `ts_pop(byte*)` | U8 | port |
| 1118–1122 | `ts_pop(chunk)` | U8 | port |
| 1125–1128 | `ts_pop(byte*, usize)` | U8 | port |
| 1131–1135 | `__size_of_alloc` | U9 | port |
| 1138–1141 | `__shared_size_of_alloc` | U9 | port |
| 1144–1147 | `present` | U9 | port |
| 1150–1153 | `is_valid_block` | U9 | port |
| 1156–1160 | `has_provenance` | U9 | port |
| 1163–1166 | `total_usage` | U9 | atomics, §3 |
| 1170–1176 | `total_usage_of_class<Sz>` | U9 | atomics, §3 |
| 1179–1182 | `__available_buffer` | U9 | atomics, §3 |
| 1185–1217 | `resize` | U10 | port; owns a gate for the whole body |
| 1221–1256 | `evict` | U3 | port (pulled forward; `reclaim_for` calls it at `arena.rs:2859`) |
| 1259–1282 | `freeze(byte*)` | U11 | port; takes `Exclusive` |
| 1285–1288 | `freeze(chunk)` | U11 | port |
| 1291–1294 | `freeze(byte*, usize)` | U11 | port |
| 1297–1322 | `reset_page` | U11 | port |
| 1325–1332 | `purge` | U11 | port |
| 1335–1378 | `__remote_push` | U12 | port; foreign-thread, takes `overflow_lock` |
| 1381–1393 | `consume` | U12 | port |
| 1396–1399 | `__remote_drain` | U12 | port |
| 1404–1421 | `pop_overflow` | U12 | port; caller must hold the lock |
| 1424–1436 | `sync_remote` | U12 | port |
| 1440–1444 | `drain_remote<Budget>` | U12 | port |
| 1448–1478 | `drain_inbox<Budget>` | U12 | port |
| 1482–1496 | `__poll_remote` | U12 | port |
| 1499–1504 | `__maybe_drain` | U8 | port |
| 1508–1515 | `__doctor_tier_kind` | — | skip: `ABCMALLOC_DOCTOR_HELP` only (`:1506`), `config::DOCTOR == false` (`config.rs:135`) |
| 1518–1525 | `__is_cached` | — | skip: same guard |
| 1529–1547 | `__doctor_check_struct` | — | skip: same guard |
| 1551–1561 | `__doctor_walk_blocks` | — | skip: same guard |

So: 85 rows emitted by the matcher, reconciled one-to-one against its output (`comm` shows no
difference between the matcher's 85 start lines and this table's 85 rows). Of those, 1 is a false
positive (line 61, a field declaration whose `alignas(..)` looks like a call), and 4 are
doctor-only bodies that get skipped. Net port targets: **80**.

### 2.2 Member fields (lines 23–88), and where each lands

| line | C++ member | Rust in `arena.rs` | why |
|---|---|---|---|
| 26 | `windows`, `standby` | `Option<NonNull<Window>>` | nullable head + standby slot |
| 27 | `ranks[__fib_rank_count]` | `[Option<NonNull<Window>>; RANK_COUNT]` | `topology::RANK_COUNT` (`topology.rs:218`), 13 |
| 28 | `inventory[__fib_rank_count]` | `tree::Inventory` | `tree.rs:41` is exactly `[usize; RANK_COUNT]` |
| 29 | `rank_mask` | `u16` | matches `FibTree::mask()` returning `u16` (`tree.rs:111`) |
| 30 | `next_layout` | `usize` | seeded from `PROVISIONED`, §2.3 |
| 31 | `parked_limit = 256` | `const PARKED_LIMIT: usize = 256` | |
| 32 | `parked_count[__fib_rank_count]` | `[usize; RANK_COUNT]` | |
| 33 | `active[]`, `vacant[]`, `parked[]`, `quarantined[]` | run-head arrays | sizes `FIB_CLASSES` (`config.rs:167` = 129) / `RANK_COUNT` |
| 34 | `large`, `idle_direct`, `retired_direct`, `direct_cache[]` | `Option<NonNull<Direct>>`, `[..; usize::BITS as usize]` | `direct_cache` is 64 bins on riscv64 |
| 35 | `idle_window` | `Option<NonNull<Window>>` | |
| 36 | `spare` | `Region` | written at `:157`, `:389`, cleared at `:102`, `:158`; `unback` at `:101` |
| 37 | `last_temporal[]` | `[chunk; FIB_CLASSES + RANK_COUNT + 1]` | keyed by `temporal_key` (`:688`) |
| 38 | `window_count`, `free_pages`, `mapped_bytes`, `tier_bytes[5]` | **`AtomicUsize`**, `tier_bytes: [AtomicUsize; 5]` | foreign acquire reads at `:1165`/`:1174`/`:1181`; §3 |
| 39 | `initial_windows` | `const` computed from `config::BYTES_PER_WORKER` equivalent | needs the config value, §2.3 |
| 40–41 | `retain_budget`, `retained_bytes` | `usize` | `retained_bytes` is owner-only: sites `:152`, `:198`, `:394` are all under an owner gate. **There is a fourth `retain_budget` read at `:918`** (arena lane, `75c2d02`; verified), inside `__release_worker_cache` (`:913`, which §8 places in U7, not U2): `if constexpr (hot_enabled)` at `:917` nested with `if constexpr (retain_budget)` at `:918`, so the same guard as the other three but spelled as nesting. That block calls `purge` (U11) and re-points `standby`/`idle_window` via `__fib_unback`, so at `RETAIN_BYTES = 0` the whole `:918`–`:929` body compiles out and `__release_worker_cache` reduces to `sync_remote()` + `drop_spare()`. The `retained_bytes` field itself is still only read/written at `:152`/`:198`/`:394`. |
| 42 | `provisioned`, `populate_write{true}`, `temporal_used` | `bool` | plain: owner-only |
| 43–44 | `hint_class{1}`, `hint_filled{}` | `u32`/`usize` | boot only (`:942`–`:948`) |
| 45 | `idle_poll_interval = 8` | `const IDLE_POLL_INTERVAL: usize = 8` | passed to `MpscFreeQueue::ready_at` (`:1470`) |
| 46 | `cadence`, `remote_polls{1}` | `u32` | polling cadence, §12 sub-unit U12 |
| 48–53 | `struct last_slot { ptr, run, slot, available } hot` | `HotSlot` struct field | `hot{}` is value-initialised |
| 55–58 | `struct run_hint { tag, run }` | `RunHint { tag: usize, run: Option<NonNull<Run>> }` | tag 0 = empty (`:56` comment) |
| 61 | `alignas(64) hints[hint_count]` | aligned array field | sites `:75`, `:412`, `:1014` |
| 78 | `recent[__fib_classes_by_size.count]` | `[Magazine; CLASS_MAGAZINES]` | `runs::CLASS_MAGAZINES` (`runs.rs:102`), `runs::Magazine` alias (`runs.rs:649`/`:652`) |
| 79–83 | `hot_enabled`, `window_limit` | `const bool` / `const usize` | needs 10 new config switches, §2.3 |
| 84 | `__mpsc_free_queue<64> inbox` | `MpscFreeQueue<64>` | `mpsc.rs:175`; the lane doc notes capacity 64 comes from here |
| 85 | `atomic_token<usize> pending` | `AtomicUsize` | §5 thread-role table |
| 86 | `atomic_flag overflow_lock` | `sync::SpinLock` | `sync.rs:31`; pairs with `free_guard<>` at `:1359`, `:1431`, `:1457` |
| 87 | `overflow_head`, `overflow_tail` | `Option<NonNull<Deferred>>` | `runs::Deferred` (`runs.rs:236`); lock-protected |
| 89–95 | `metadata<T>()` | free generic fn | uses `va::carve` + `prot_read|prot_write` |

`arena.hpp:859` declares `__fib_gate __gate;` — the lane's `Gate`, i.e. `gate::Gate::new()`.

### 2.3 Config gaps to close before U1 compiles

`arena.hpp:30`, `:39`, `:40`, `:60`, `:83` and `:942` reference `__fib_provisioned`,
`__fib_bytes_per_worker`, `__fib_retain_bytes`, `__fib_hint_count` and `__fib_class_demand`. The
port has `FIB_CLASSES` (`config.rs:167`), `CLASS_SMALL/MEDIUM/LARGE` (`:160`–`:164`),
`RUN_SLOTS` (`:172`), `CLASS_TABLE_ENTRIES` (`:177`), `MAGAZINE_DEPTH` (`:180`) and
`MULTITHREAD_SAFE` (`:155`), but a `grep -nE "^pub "` over `config.rs` in the master worktree
returns 34 items and none of them are `PROVISIONED`, `BYTES_PER_WORKER`, `RETAIN_BYTES`,
`HINT_COUNT`, or `CLASS_DEMAND`.

There is a second, larger gap on the same list. `hot_enabled` (`arena.hpp:79-82`) conjoins **twelve**
switches, and only two of them exist in Rust. Verified by reading `arena.hpp:79-83` and then
`sed -n '126,147p' config.rs`:

| C++ switch (`arena.hpp:79-82`) | in `config.rs`? | port name to add |
|---|---|---|
| `__fib_doctor` | yes, `DOCTOR` (`:128`) | reuse |
| `__default_collect_stats` | **no** | `COLLECT_STATS` |
| `__default_per_class_free_cache` | **no** | `PER_CLASS_FREE_CACHE` |
| `__default_persistent_mode` | **no** | `PERSISTENT_MODE` |
| `__default_launder` | **no** | `LAUNDER` |
| `__default_redzone` | yes, `REDZONE` (`:135`) | reuse |
| `__default_zero_on_alloc` | **no** | `ZERO_ON_ALLOC` |
| `__default_zero_on_free` | **no** | `ZERO_ON_FREE` |
| `__default_poison_on_free` | **no** | `POISON_ON_FREE` |
| `__default_full_on_free` | **no** | `FULL_ON_FREE` |
| `__default_sanitize` | **no** | `SANITIZE` |
| `__default_oom_enable` | **no** | `OOM_ENABLE` |

So ten of the twelve. `hot_enabled` gates `window_limit` (`:83`) and therefore the whole
retention/spill policy, so it cannot be approximated: a wrong `hot_enabled` silently changes how
many windows the arena keeps. Read each switch's `#if` block in `config_amd64.hpp` / `config_fib.hpp`
and port it with the same form the two existing ones use (`DOCTOR` cites `config_fib.hpp:108-112`,
`REDZONE` cites `config_amd64.hpp:228-232`). Follow `RUN_BATCH`'s precedent (`config.rs:142-146`)
where the upstream switch is a preprocessor define that changes behaviour but not layout: a `pub
const` is enough, and only switches that change struct layouts need to be cargo features.

First action of sub-unit U1, then: read the upstream definition for each missing constant and
either add the `pub const` to `config.rs` or, where the value is a shape table, take it from
`topology::LAYOUTS` / `runs::classes_by_size()`. Do not invent a number. `__fib_class_demand` is a
129-entry array (`config_fib.hpp:87`) and will need a `pub const CLASS_DEMAND: [usize; FIB_CLASSES]`.
Do not add these to `config.rs` from memory of this table; open the header and cite the line range
in the doc comment the way the existing entries do.

---

## 3. `account()`: the one API change that touches fourteen call sites

`arena.hpp:107-110` is the whole function:

```
  static void
  account(usize &counter, usize value) noexcept
  {
    micron::atom::store(&counter, value, micron::atomic_release);
  }
```

It takes the *new* value, already computed by the caller as `x + n` or `x - n`. So it is a release
store of a value the caller computed from a plain read of the same field. Upstream gets away with
that because x86-TSO orders the read and store and because the reader on the other side only wants
a roughly-right number. In Rust the field is an `AtomicUsize`, so the pattern must be spelled out.

Recommended shape (this is a proposal to the lane, not a committed API):

```rust
/// Stands in for `account(counter, value)` (`arena.hpp:107-110`): a release store of a
/// caller-computed value into an `AtomicUsize` that foreign threads read with `Acquire`.
fn account(counter: &AtomicUsize, value: usize) {
    counter.store(value, Ordering::Release);
}
```

and callers write `self.account(&self.free_pages, self.free_pages.load(Ordering::Relaxed) + units)`.

The load order matters and deserves a decision with a comment, not a default. The C++ read is a
plain load, i.e. relaxed. Two options:

| option | spelling | consequence |
|---|---|---|
| keep C++ fidelity | `load(Relaxed)` then `store(Release)` | identical semantics to upstream; not atomic as a compound update, so a lost update is possible if a second writer existed. Only owner threads write, so none does. |
| make it atomic | `fetch_add`/`fetch_update` | stronger than upstream, and costs an AMO per site where the C++ costs a `sd` plus a fence-free store. |

Pick the first, and say so in the module doc: these counters are owner-written, foreign-read,
and a torn counter is a diagnostic wart not a soundness bug. `fetch_add(Relaxed)` costs a plain
`amoadd.d` on this board (§7.1 of the design doc), which is a change of instruction, not just of
order, on a path that runs once per window operation.

The complete, verified set of call sites — 14, obtained with
`grep -n "account(" arena.hpp` and excluding the definition at `:107`:

| line | call | field | enclosing function |
|---|---|---|---|
| 199 | `free_pages + units` | `free_pages` | `prepare_window` (136–204) |
| 201 | `mapped_bytes + w.bytes` | `mapped_bytes` | `prepare_window` |
| 335 | `free_pages - units` | `free_pages` | `reserve_run` (296–339) |
| 373 | `free_pages - (w.bytes / unit - w.pages_in_use)` | `free_pages` | `untrack_window` (369–374) |
| 395 | `mapped_bytes - w.bytes` | `mapped_bytes` | `discard_window` (377–398) |
| 424 | `free_pages + units` | `free_pages` | `release_run` (401–431) |
| 428 | `tier_bytes[r.tier] - units*unit` | `tier_bytes` | `release_run` |
| 453 | `tier_bytes[r->tier] + bytes` | `tier_bytes` | `new_small` (434–458) |
| 585 | `tier_bytes[r->tier] + bytes` | `tier_bytes` | `whole` (576–595) |
| 612 | `mapped_bytes - d.bytes` | `mapped_bytes` | `drop_direct` (604–617) |
| 613 | `tier_bytes[4] - d.bytes` | `tier_bytes` | `drop_direct` |
| 660 | `mapped_bytes + bytes` | `mapped_bytes` | `dedicated` (620–663) |
| 661 | `tier_bytes[4] + bytes` | `tier_bytes` | `dedicated` |
| 1330 | `tier_bytes[run.tier] - sizes[...] * unit` | `tier_bytes` | `purge` (1325–1332) |

Note `:613` and `:661` hard-code tier 4; `tier_bytes` has exactly 5 entries (`:38`), so 4 is the
top tier. Do not generalise those two sites without checking `runs::tier()` (`runs.rs:194`) — the
literal is the upstream intent.

---

## 4. RAII → tokens: every gate acquisition, and the traps

`arena.hpp` has 14 gate acquisitions. All 12 owner sites and both exclusive sites are listed here;
verified with `grep -n "__gate" arena.hpp` (15 hits, one of which is the declaration at `:859`).

| line | C++ | enclosing function | Rust |
|---|---|---|---|
| 893 | `owner access{ __gate }` | `__release_spare` (890–896) | `let _access = self.gate.acquire();` |
| 904 | `owner access{ __gate }` | `__adopt_worker` (899–910) | same |
| 915 | `owner access{ __gate }` | `__release_worker_cache` (913–933) | same |
| 938 | `owner access{ __gate }` | `boot` (936–952) | same |
| 957 | `owner access{ __gate }` | `push` (955–986) | same |
| 1070 | `owner access{ __gate }` | `launder` (1068–1088) | same |
| 1093 | `owner access{ __gate }` | `pop(byte*)` (1091–1095) | same |
| 1100 | `owner access{ __gate }` | `pop(chunk)` (1098–1102) | same |
| 1113 | `owner access{ __gate }` | `ts_pop(byte*)` (1111–1115) | same |
| 1120 | `owner access{ __gate }` | `ts_pop(chunk)` (1118–1122) | same |
| 1187 | `owner access{ __gate }` | `resize` (1185–1217) | same |
| 1442 | `owner access{ __gate }` | `drain_remote<Budget>` (1440–1444) | same |
| 1261 | `exclusive access{ __gate }` | `freeze(byte*)` (1259–1282) | `let Some(_access) = self.gate.try_acquire_exclusive() else { ... }` |
| 1299 | `exclusive access{ __gate }` | `reset_page` (1297–1322) | same |

Six things to get right, plus a seventh site-specific note, each with its evidence:

**(i) Re-entrancy is real, but only on a few paths, and they are now enumerated exactly.**
`grep -n "__gate" arena.hpp` returns 15 hits (1 declaration + 14 acquisitions), which is a
complete list. Cross-referencing it against every call to a gate-owning function
(`grep -nE "(^|[^_A-Za-z.])(push|pop|launder|resize|boot|drain_remote|__release_spare|__adopt_worker|__release_worker_cache)\(" arena.hpp`,
then discarding `inbox.push`/`inbox.pop`, which are the mpsc queue's own methods at `:1337`/`:1473`,
and each function's declaration line) leaves nine call sites. Six are genuine nesting, where the
caller already holds an owner token (`:830`, `:958`, `:1188`, `:1192`, `:1211`, `:1215`). Three are
reached from a caller that takes no gate, so they are first acquisitions rather than re-entries
(`:871` `__release_spare()` from `~__arena`; `:1107` `pop(byte*, usize)` and `:1127`
`ts_pop(byte*, usize)`, both thin forwarding overloads). The same pattern appears for `freeze`:
`:1287` and `:1293` are `freeze(chunk)` and `freeze(byte*, usize)` delegating to
`freeze(byte*)` (`:1259`), and only the last takes the `exclusive`. The nesting sites are:

| chain | depth | evidence |
|---|---|---|
| `resize` (`:1187`) → `push` (`:957`) → `launder` (`:1070`) | 3 | `:1188`/`:1211` call `push`; `push` at `:958` calls `launder` when `__default_launder` |
| `resize` (`:1187`) → `push` (`:957`) → `allocate` → `boot` (`:938`) | 3 | `:985` calls `allocate`; `allocate` at `:830` calls `boot()` when `!provisioned` |
| `resize` (`:1187`) → `pop` (`:1093` / `:1100`) | 2 | `:1192`, `:1215` |
| `push` (`:957`) → `allocate` → `boot` (`:938`) | 2 | `:958`/`:985` → `:830` |

For completeness, the other two gated functions never nest: `drain_remote` (`:1442`) calls
`drain_inbox` → `consume` → `release`, and none of `drain_inbox`, `consume`, or `release` takes a
gate; and `__adopt_worker` (`:904`) / `__release_worker_cache` (`:915`) / `boot` (`:938`) / `pop`
(`:1093`, `:1100`) / `ts_pop` (`:1113`, `:1120`) are leaves, reached only from the sites above or
from outside the class.

Upstream's `owner` constructor returns early when `active` is already set, leaving its `outer` flag
false so `~owner` performs no store. The shipped `gate.rs` reproduces this exactly: `Owner::new`
does a `Relaxed` load of `active`, and on re-entry returns `Self { gate, outer: false }` with *no
store at all*, and `Drop` stores only `if self.outer`. Its own test `owner_reentry_performs_no_store`
(`gate.rs:483`) pins that. So the chains above are legal and cheap, and the Rust port must not try
to "optimise" them away with an `is_outer()` check at call sites — the token already does it.

**(ii) Most of the arena takes no gate, so "caller must hold the gate" is an untyped invariant.**
This is the structural finding of this section and it directly constrains §4(iii). The functions
below all mutate arena state and none of them acquires `__gate`:

| lines | function | reached while gated by |
|---|---|---|
| 716–822 | `release` | every `pop`/`ts_pop` (`:1094`, `:1101`, `:1114`, `:1121`), `consume` (`:1392`), `__pop_known` (`:1044`) |
| 825–856 | `allocate` | `push` (`:985`), `launder` (`:1077`) |
| 136–204 | `prepare_window` | `push` → `allocate` → here |
| 296–339 | `reserve_run` | same chain |
| 1381–1393 | `consume` | `sync_remote` (`:1427`), `drain_inbox` (`:1465`, `:1474`) |
| 1448–1478 | `drain_inbox` | `drain_remote` (`:1443`), `__remote_drain` (`:1398`) |
| 1325–1332 | `purge` | `cache_slot` (`:487`), `cache_whole` (`:567`), `release` (`:784`), `__release_worker_cache` (`:921`), `__hot_pop` (`:1000`), `reset_page` (`:1321`) |
| 1221–1256 | `evict` | `reclaim_for` (`:287`), `freeze` (`:1272`), `purge` (`:1327`) |

Measured against the source, because this table had two of the six wrong. `vacate_slot` is `469–481` and
does not call `purge` at all; `:487` falls inside `cache_slot` (`483–491`). `reset_page` (`1298–1322`,
calling at `:1321`) was missing from this row while §8 and the function table both already put `purge` in
U11 beside it. The row is also the one place the caller list is written out, and a caller list decides
whether a pulled-forward unit is load-bearing: five of these six are gated and `__release_worker_cache`
is not, which is why `purge` itself is a U11 unit rather than something that can be skipped.

`sync_remote` (`:1424`) is also gate-free and is reached from three gated callers: `__release_worker_cache`
(`:915`→`:916`), `launder` (`:1070`→`:1075`), and `reset_page` (`:1299`→`:1308`). And `__poll_remote`
(`:1482`) is `public`, takes no gate itself, and calls the gated `drain_remote<2>()` at `:1491`; its
caller is outside this file entirely (`tapi.hpp:222`, verified by grep across `src/`), so it is an
entry point rather than a nesting site.

In C++ this is held together by convention and by the fact that all callers happen to take an
`owner`. In Rust with `&mut self` methods, `fn release(&mut self, ...)` is callable by *anyone* who
has `&mut Arena`, with nothing in the type system requiring an `Owner` to exist. Recommended
translation: give the interior functions a proof-of-acquisition parameter, e.g.
`fn release(&mut self, _owner: &Owner<'_>, p: *mut u8, claimed: usize, retire: bool) -> bool`.
The `Owner<'g>` is `!Send`-ish in effect (it borrows the gate) and cannot be conjured without
calling `acquire()`, so the parameter makes the invariant checkable and self-documenting. The
parameter is otherwise unused, which is why `_owner` and a doc comment naming the upstream
convention; do not `mem::forget` or clone tokens to satisfy it. Flag the six functions above in the
module doc as "requires the caller to hold the owner gate", because a future contributor will add a
call path that does not.

**(iii) `&mut self` vs. `&self` is the central design decision of this file, and the plan is to
take the honest route.** The gate API is all `&self` (`gate.rs:215` `pub fn acquire(&self) ->
Owner<'_>`), and a foreign thread legitimately calls into an arena. But `Owner<'g>` borrows the
gate for `'g`, so with `&self` fields you cannot mutate arena state while holding it: every list
splice would need `UnsafeCell<...>`, which is a wall of unsafe that hides the parts that genuinely
need it. The alternative, `&mut self`, keeps the interior mutability at zero and forces foreign
access through an explicit raw-pointer discipline, but `gate.acquire()` is then only reachable by
the owner, which is exactly upstream's semantics (the borrower uses `Exclusive`, not `Owner`).

Recommended: **`fn ...(&mut self)` for every owner-gated method**, `Owner`/`Exclusive` held as a
local `_access` binding, and a single `ArenaRef`-style raw handle for the foreign-entry points
(`__remote_push`, and the `range->owner != this` comparison at `:1341`) that casts back to `&mut
Arena` inside one `unsafe` block with a comment naming the invariant. That keeps the design doc §9
"de-unsafe in this order" goal intact: unsafe gets *concentrated*, not spread. Record the choice
and the reason in the module doc; a later reviewer cannot tell the two designs apart from the code.

**(iv) Early returns inside a gated function.** `resize` (`:1188`, `:1190`, `:1193`, `:1202`,
`:1209`, `:1213`, `:1216`) returns seven times with the gate held. That is fine in both languages
(destructor / `Drop`), but a Rust version must not `mem::forget` or restructure any arm to release
the gate early. Keep the token at the top of the function and return normally.

**(v) `exclusive` failure is now `Option`.** Upstream's `exclusive` has `operator bool` and the
caller writes `if ( e )`; `freeze` (`:1259`) and `reset_page` (`:1297`) both depend on the failure
path still clearing `requested`, which the gate lane handled by having the early exit perform the
destructor's store itself (`gate.rs:420` `Exclusive::new`, the `if !ok` arm). So the arena code must
use `try_acquire_exclusive()` and handle `None`; it must never assume success. Do not call the
`#[doc(hidden)]` `exclusive_with_barrier_result` seam from `arena.rs` — it asserts an outcome the gate did not
produce, and the gate module doc says so explicitly.

**(vi) Owner-then-exclusive on one thread self-deadlocks, in C++ and in Rust alike.** This is not a
porting bug, it is an existing constraint the Rust port must not accidentally make reachable. If a
thread holds an `Owner` (so `active == true`) and then builds an `Exclusive`, the borrower spins
forever on `active` (`gate.rs`, `Exclusive::new`'s `while gate.active.load(Acquire)`) waiting for an
owner that is itself. Independently, `Exclusive` also takes `gate.borrowers`, which is
`sync::SpinLock`, and `SpinLock::acquire` (`sync.rs:40-53`) is a plain test-and-test-and-set with no
owner tracking, so a second claim from the same thread spins forever too. Two layers of the same
deadlock.

Upstream is safe only because no gated function calls another gate-acquiring function: verified
above, `freeze`'s body (`:1263`–`:1276`) reaches `forget_temporal`, `evict`, `untrack_window`,
`release_run`, and none of them takes a gate; `reset_page` (`:1299`) reaches `sync_remote` (`:1308`),
`drop_direct` (`:1318`), and `purge` (`:1321`, which itself reaches `evict` at `:1327` and
`discard_window` at `:1331`), likewise gate-free. So the invariant is "never acquire `Exclusive` while
any `Owner` or `Exclusive` is held on this thread". In Rust with `&mut self` that invariant *is*
partly enforceable, and worth enforcing: `freeze`/`reset_page` should take `&mut self` and no
`_owner` parameter, so calling them from inside a gated function is a double borrow. Add a
debug-only `debug_assert!(!self.gate.is_active(), "exclusive while owner")` at the top of both,
since `is_active()` (`gate.rs:188`) is a cheap `Acquire` load and the failure mode is otherwise a
hang that `test_lock` will not save it from. Say in the module doc that the assertion is a belt for
a constraint upstream leaves implicit.

**(vii) The two `exclusive` sites handle failure differently, so they get different Rust shapes.**
`freeze(byte*)` treats a failed acquisition as a normal outcome: `if ( !access ) return false;`
(`:1262`). `reset_page` treats it as corruption: `if ( !access ) { fail_state(); return; }`
(`:1299`–`:1302`), and it then has a second unconditional `fail_state()` for
`__default_persistent_mode` (`:1304`). So `freeze` maps to `let Some(a) = ... else { return false }`
while `reset_page` maps to `let Some(a) = ... else { self.fail_state(); return }`. Do not share one
helper between them and do not soften `reset_page`'s to a `false` return: upstream considers an
unable-to-borrow gate here a state failure, and that distinction is the caller's signal.

---

## 5. The 12 `micron::atom::` sites, and `pending`'s foreign writes

`grep -n "micron::atom::" arena.hpp` returns exactly 12 hits. Verified list:

| line | access | field | function | Rust |
|---|---|---|---|---|
| 109 | store, `release` | `usize&` counter | `account` | `AtomicUsize::store(Release)`, §3 |
| 347 | store, `release` | `w->start[i]` (`u16`) | `publish_run` | `AtomicU16::store(Release)`; `runs.rs:505` declares `start: [AtomicU16; FIB_UNITS]` already |
| 419 | store, `release` | `w.start[i]` (`u16` = 0) | `release_run` | same |
| 627 | store, `release` | `d->live` (`bool`) | `dedicated` | `Direct::live: AtomicBool` (`runs.rs:576`), `store(Release)` |
| 670 | load, `acquire` | `w->start[page]` | `run_at` | `AtomicU16::load(Acquire)` |
| 679 | load, `acquire` | `d->live` | `extent` | `load(Acquire)` |
| 756 | store, `release` | `d.live` = false | `release` | `store(Release)` |
| 1053 | load, `acquire` | `d->live` | `__containing_block` | `load(Acquire)` — foreign thread |
| 1165 | load, `acquire` | `mapped_bytes` | `total_usage` | `AtomicUsize::load(Acquire)` |
| 1174 | load, `acquire` | `tier_bytes + i` | `total_usage_of_class` | same, on the array element |
| 1181 | load, `acquire` | `free_pages` | `__available_buffer` | same |
| 1347 | load, `acquire` | `direct->live` | `__remote_push` | `load(Acquire)` — foreign thread |

The three fields at `:1165`, `:1174`, `:1181` are precisely what §1(c) is about, and those three
functions are the reason the counters cannot be plain. The ordering doc says `arena.rs` "must
expose `total_usage`, `total_usage_of_class` and `__available_buffer` as reads of `AtomicUsize`
from a foreign thread" (`fibmalloc-phase4-ordering-sam.md:199-201`).

**`pending`** is not in the 12 (it is an `atomic_token<usize>`, i.e. already an atomic), but its
thread roles are the thing most likely to be ported wrong. From `grep -n "pending" arena.hpp`:

| line | op | order | thread |
|---|---|---|---|
| 1376 | `fetch_add(1)` | `release` | **foreign** (inside `__remote_push`, 1335–1378) |
| 1428 | `get()` | `acquire` | owner (`sync_remote`) |
| 1433 | `store(0)` | `release` | owner (`sync_remote`) |
| 1454 | `get()` | `acquire` | owner (`drain_inbox`) |
| 1461 | `sub_fetch(count)` | `release` | owner (`drain_inbox`, under `overflow_lock`) |
| 1490 | `get()` | `relaxed` | owner (`__poll_remote`) |
| 1502 | `get()` | `relaxed` | owner (`__maybe_drain`) |

This matches `fibmalloc-phase4-ordering-sam.md:204-208` line for line, including that `:1376` is
the only foreign *write*. Note the asymmetry the C++ relies on: `:1461` subtracts a count while
`:1433` zeroes the whole thing. Keep both; do not "unify" them. `AtomicUsize` covers `fetch_add`,
`fetch_update` (the closest thing to `sub_fetch`), and `store`, all with the orders above.

**One correctness note to carry into U12:** `drain_inbox` (`:1448`) reads `pending` with `acquire`
at `:1454` *before* taking `overflow_lock` at `:1457`, and subtracts with `release` *inside* the
lock at `:1461` while `:1376` adds with `release` outside it. The list head/tail at `:1364-1368`
are only ever touched under the lock (`:1359`, `:1431`, `:1457`). So `pending` is a hint and the
lock is the synchronisation; if the Rust version makes `pending` an `AtomicUsize` and the list a
plain field behind the `SpinLock`, the roles are preserved. Do not move the `sub_fetch` outside
the guard — `:1456`–`:1462` is a block so the lock is released before the `consume` loop at
`:1463`–`:1466` runs.

---

## 6. The loops that must make progress (and the spin-loop rule that does *not* apply here)

Correction to an earlier draft of this section, recorded because the wrong version would have misled
the lane. I wrote that `arena.hpp` has spin/poll loops governed by the `spin_loop()`-is-not-a-compiler-barrier
rule. That is false, and the grep is cheap: `grep -nE "pause|spin|yield" arena.hpp` matches only
line 357, which is `__fib_yields.entries[...]` — a table name, not a hint. `arena.hpp` contains **no**
`__cpu_pause()` and no spin loop. `launder` (`:1068`) and `__poll_remote` (`:1482`) contain no loop at
all; `__poll_remote` is a straight-line `if constexpr` chain that adjusts `remote_polls` and
occasionally calls `drain_remote<2>()`. The spin-barrier rule stays important, but it belongs to the
gate lane (`Owner`'s back-off at `gate.rs`, `Exclusive`'s spin on `active`), and the arena inherits it
only by calling `Gate`. Do not go looking for it in this file.

What `arena.hpp` does have is 14 `while` loops, and several of them terminate only because of an
invariant maintained *elsewhere*. Those are the porting hazards, because a Rust version that
faithfully transcribes the loop body but drops the invariant turns a silent OOB read into a panic, or
an unlikely stall into a hang. `grep -n "while (" arena.hpp` gives the set; the five that matter:

| line | loop | progress depends on | hazard when ported |
|---|---|---|---|
| 147 | `while ( __fib_layouts[next_layout].max_rank < minimum_rank ) ++next_layout;` | `LAYOUTS` having a shape wide enough for `minimum_rank` | **unguarded scan off the end of a 4-element array.** C++ reads past `__fib_layouts` silently. In Rust `LAYOUTS[4]` panics. Measured bound: `topology_test.rs:293` pins `LAYOUTS` `max_rank` at `5, 8, 11, 12`, and ranks are capped at 12 by `fib_tree.hpp:63` (ported as `topology.rs:468`), so index 3 always satisfies the test and the scan cannot leave the array *as long as `minimum_rank <= 12` holds*. Add `debug_assert!(minimum_rank as usize <= topology::MAX_RANK as usize)` at `prepare_window`'s top rather than a `min(next_layout, 3)` clamp — a clamp hides the bug, the assert names it. |
| 315 | `while ( !possible ) { if ( !prepare_window(__fib_units, rank) ) return nullptr; possible = rank_mask & (~0u << rank); }` | `prepare_window` either failing or making rank available | bounded by the `return nullptr` on failure, but the loop body recomputes `possible` from `rank_mask`, so it assumes `prepare_window` updated `rank_mask`. It does, through `sync_ranks` (`:195`). Keep that call; dropping it makes this loop spin forever. |
| 940 | `while ( window_count < initial_windows ) if ( !prepare_window(__fib_units) ) return false;` | `prepare_window` incrementing `window_count` (`:196`) on **every** success path | this is the one to check. If any early-return path in `prepare_window` returns true without reaching `:196`, `boot` hangs. Read `:136`–`:204` and confirm `++window_count` is unconditional on success before porting; then mirror it by returning `Result`/`Option` so "success without increment" is not representable. |
| 943 | `while ( hint_filled < __fib_class_demand[hint_class] ) { new_small(...); hint_filled += min(demand - hint_filled, run->slots); }` | `run->slots > 0` | a zero-`slots` run makes `min(...)` zero and hangs. `new_small` returning null exits (`:945 return false`), but a *successful* zero-slot run does not. Guard with `if run.slots == 0 { return false }` rather than trusting `new_small`. |
| 1244 | `while ( *link != &r ) link = &(*link)->next;` (in `evict`) | `r.parked` implying `r` is actually in `parked[rank]` | **the worst one.** No null check: if `r` is not in the list, C++ walks off into a null `next` and dereferences it. In Rust the same code is `while *link != Some(r) { link = &link.as_ref().unwrap().next }`, which panics instead of faulting — better, but still a crash on a corrupted invariant, and it is reached from `purge`/`release` on the hot free path. Guard it: `debug_assert!` membership first, and on release build either `?` out of the loop on `None` or treat "not found" as "not parked" and clear the flag. Whichever is chosen, comment the invariant at `:1243` (`if ( r.parked )`) that the loop relies on. |

The remaining loops are plainly bounded and need no special handling: `:254` (`reclaim_subtree`, walks
`id < root_end`), `:868`–`:882` (the destructor's four drain loops — each pops the head of a list it
owns, and `while (__remote_drain()) {}` at `:868` terminates because `drain_inbox` returns 0 once the
inbox and overflow list are empty), `:1432`, `:1458`, `:1473` (all bounded by `count < limit` or by
list length).

One ordering subtlety in the destructor worth keeping: it drains the remote inbox **first** (`:868`),
before discarding windows (`:870`). That order is load-bearing, because a block still in the inbox is
part of a window, and discarding the window with the block unacknowledged leaves a foreign thread's
`free()` pointing at unmapped memory. `~__arena` (`:866`) takes no gate of its own but calls
`__remote_drain` → `drain_remote<64>` which does (`:1442`), and `__release_spare` at `:871` also takes
one (`:893`). So the destructor is a sequence of separately-gated operations rather than one critical
section, and a Rust `Drop` must not try to hoist a single `Owner` over the whole body — `Drop` gets
`&mut self` and can call gated methods, but the upstream per-step acquire/release points are visible
to a borrower waiting in between, which is the behaviour to reproduce.

---

## 7. Codegen correction to hazard H5 (measured this session; the audit's premise is partly wrong)

This is a finding, not an opinion, and it changes what this lane should build.

Provenance of the binary I inspected: the riscv64 debug `libfibmalloc_core` build output, objects
extracted with `llvm-ar x` into `$JCODE_SCRATCH_DIR/rlib-inspect-sam` (34 `.o` files, each
`readelf -h` → `Class: ELF64`, `Machine: RISC-V`). The specific rlib path is gone from disk (scratch
is disposable), so the numbers below are reproducible from any current riscv64 build of this crate:

```sh
SC="$JCODE_SCRATCH_DIR/rlib-inspect-sam"; mkdir -p "$SC" && cd "$SC"
# 1. build the core crate for riscv64 in a throwaway target dir (build lane only, not this plan lane)
#    cargo +nightly build --target riscv64gc-unknown-linux-gnu
# 2. locate the rlib and extract its objects
R=$(find <target-dir> -name 'libfibmalloc_core*.rlib' | head -1)
llvm-ar x "$R"                      # -> *.o
# 3. the census that matters
for o in *.o; do objdump -d --no-show-raw-insn "$o"; done \
  | grep -cE $'\tlr\.w|\tsc\.w'      # observed: 0
for o in *.o; do objdump -d --no-show-raw-insn "$o"; done \
  | grep -cE $'\tlr\.d|\tsc\.d'      # observed: 30 (all in full-width u32 CAS helpers)
readelf -h <one>.o | grep -E "Class|Machine"   # ELF64 / RISC-V
rustc --print cfg --target riscv64gc-unknown-linux-gnu | grep target_has_atomic
```

Observed, from that disassembly of `libfibmalloc_core` for `riscv64gc-unknown-linux-gnu`:

1. **`rustc --print cfg` reports `target_has_atomic = "8"` and `target_has_atomic = "16"`.** So
   `AtomicU8` and `AtomicU16` are available names on this target; the port does not need the
   "alias a plain array as an atomic" workaround at all.
2. **Sub-word loads and stores are single instructions plus a fence, not CAS loops.**
   `atomic_loadh`/`atomic_storeh` (u8) emit `lb`/`lbu`/`sb`; `atomic_loady`/`atomic_storey` (u16)
   emit `lh`/`lhu`/`sh`. Across the *entire* rlib there are **zero `lr.w`/`sc.w`**. Ordering shows
   up only as fences: acquire = `fence r,rw`, release = `fence rw,w` / `fence rw,rw`. The
   `Atomicb` `load`/`store` disassembly is literally `lb`/`sb` + `fence`.
3. **Sub-word read-modify-write is cheaper than the audit predicts, too.** `AtomicBool::swap` and
   `AtomicBool::compare_exchange` lower to **word AMOs with a shift/mask**, not `lr.w`/`sc.w`
   loops: the instruction census over the whole rlib is `5 amoand.w`, `10 amoor.w`, and the
   `Atomicb compare_exchange` disassembly contains the word-aligning `andi a2,a0,-4`, the
   bit-offsetting `slliw a1,a0,0x3`, an `amoor.w.aqrl`, and a `srlw` to extract the byte back. The
   crate's only LR/SC user is `atomic_compare_exchange_weakj` (the `u32` helper): **all 30
   `lr.d`/`sc.d` are inside that one function**, verified by attributing every `lr.d` to its
   enclosing `Disassembly of section .text.*` symbol. So the loops that do exist are full-width CAS,
   not the sub-word loops H5 predicts.

Against that, the H5 text at `docs-sam/fibmalloc-micron-dependency-sam.md:330-338` says LLVM
"lowers each sub-word atomic to an `lr.w`/`sc.w` load-reserve/store-conditional CAS loop over the
enclosing aligned word", and repeats it as a parenthetical: "LLVM still uses word CAS loops without
`zabha`, so this buys correctness not speed". **On this toolchain and target that is wrong for
load/store (plain instruction + fence) and wrong for RMW (word AMO + mask/shift).** The
`zabha`/`zacas` probe itself is fine — the board ISA line in §5 of that doc does list `zaamo` and
`zalrsc` without `zabha` — but the conclusion drawn from it does not match the emitted code.

Consequences for this lane, in priority order:

- **Keep the per-entry atomics.** H5's "or remove the per-entry atomics in favour of one Release
  word per run/window" becomes a bad trade: it would buy nearly nothing and it would require both
  sides to agree on a shared word, which is the harder bug. `runs.rs` already ships
  `[AtomicU8; RUN_SLOTS]` and `[AtomicU16; FIB_UNITS]`; `arena.rs` uses them as-is.
- **False sharing is the residual cost, not CAS overhead.** A word AMO still reserves the enclosing
  word, so neighbouring entries in the same 4-byte group are in one atomic step. `Run::live` is
  `[AtomicU8; 128]` = 128 contiguous bytes = 2 cache lines; that is the real thing to measure, and
  it is a layout question (`runs.rs`'s problem, and its `evict`/`refill` batching already limits
  how many slots move at once), not a lowering question.
- **The H5 fix already applied is still correct and still required.** Declaring `start` as
  `[AtomicU16; FIB_UNITS]` instead of plain `u16` reached through an atomic intrinsic is a
  soundness fix independent of codegen: aliasing a plain array as an atomic type is UB in Rust no
  matter what instructions come out. Keep the test in `runs_test` that pins it.

Verification gap, stated honestly rather than papered over: this evidence is *disassembly of
already-emitted code* on this host, which is exactly what the design doc §7.1 demands ("every
emitted instruction read off `objdump` rather than inferred"), but it is **not** a timing
measurement. The claim "fence + plain load is cheaper than an `lr.w/sc.w` loop" is a structural
claim (fewer instructions, no retry loop), not a nanosecond figure. Before this lane relies on it
for a performance decision, one microbenchmark is warranted. The existing invariants harness
already has a place for it: the cost model lives in
`docs-sam/fibmalloc-test-invariants-sam.md` §5.5.4 and the pinned-binary, median-of-7, two-harts
methodology described at `fibmalloc-rust-port-design-sam.md:224-225` is the one to reuse. Also
respect §7.2's measured caveat that AMO-vs-CAS is thread-count dependent (CAS wins at 2 threads,
0.81 ns vs 1.68 ns), so benchmark at 1, 2, and 8 harts, not one number.

Corrections are due to the audit doc as the author of record; this plan does not edit it. Two
other docs need the same fix and were checked: `grep -n "lr\.w"` over the master and this
worktree's `docs-sam/` hits **only** `fibmalloc-micron-dependency-sam.md:333`; the design doc and
the ordering doc do not repeat the claim, and neither lane doc (`gate-lane-sam`,
`mpsc-lane-sam`) mentions `lr.w`/`sc.w`/`zabha` at all. So the correction lands in exactly one
file, and `docs-sam/fibmalloc-micron-dependency-sam.md:316-328` (H4, the Dekker pair) is
unaffected — that analysis is about ordering, not lowering, and the gate lane built on it
correctly.

---

## 8. Sub-unit order (the answer to "what do I build first")

### 8.0 Layout-affecting switch inventory (settled, do not reopen)

Every `template<bool>` in `fibmalloc-upstream-sam/src`, found with `grep -rn "template<bool\|template <bool"`,
which returns exactly five sites. Three change a struct's size; two are function templates with no storage:

| site | selected by | changes layout? | how the port handles it |
|---|---|---|---|
| `fib_runs.hpp:63` `__fib_claims<Scrub>` | `zero_on_free \|\| poison_on_free \|\| full_on_free` at `:97` | yes: `usize sizes[128]` at `:77`, in the `<true>` specialisation opening at `:76` | zero-sized `runs::Claims` (`runs.rs:255`); the flags are `pub const` in `config.rs`, all false |
| `fib_runs.hpp:102` `__fib_lengths<Enabled>` | `__default_redzone` at `:143` | yes: `u16 requested[128]` at `:116` | zero-sized `runs::Lengths` (`runs.rs:217`); `REDZONE` is a `pub const` |
| `fib_runs.hpp:185` `__fib_magazine<Batch>` | `__fib_run_batch` at `arena.hpp:78` | yes: ~1160 B stack form vs 24 B batch form | **cargo feature `run-batch`** (`fibmalloc-core/Cargo.toml:23-29`), surfaced as the `runs::Magazine` alias (`runs.rs:648-652`); `config::RUN_BATCH` (`config.rs:146`) just reports which one resolved |
| `arena.hpp:1219` `template<bool Whole = true>` (`evict`) | call site, not config | no | ordinary generic fn parameter |
| `malloc.hpp:401` `template<bool Temporal>` (`__aligned_grant`) | call site, not config | no | not a switch; no arena state depends on it |

Two different precedents, and the distinction is which question the switch answers. A false-in-this-profile
switch becomes a `pub const` plus a zero-sized stand-in member, because the enabled branch cannot execute and
modelling it would cost 256/1024 bytes per run to represent dead code (`runs.rs:36-41`). A switch that selects
between two forms **both of which a build might legitimately want** becomes a cargo feature, because the choice
changes a type's size and so has to happen before compilation (`fibmalloc-core/Cargo.toml:27-28` says exactly this). The enum
that would let a const pick at runtime was tried and rejected for the magazine: it forces both arms to the
larger size, a 48x difference in a cache structure, and clippy's `large_enum_variant` is what caught it
(`runs.rs:642-647`).

For `arena.rs` this means: `lengths` and `claimed` are zero-sized members following `runs.rs`, and
`recent[CLASS_MAGAZINES]` uses `runs::Magazine`, which is already the feature-resolved alias. There is nothing
for U1 to decide here, and no third case hiding: the list above is exhaustive over the upstream tree.

Sequenced so each sub-unit compiles and is testable before the next starts. **The claim that no sub-unit
needs a function from a later one is FALSE for U3** (found by the arena lane, `75c2d02`, verified against the
call graph here): `reclaim_subtree` calls `evict` (`arena.hpp:264`) and `release_run` (`:266`), `reclaim_for`
calls `evict` (`:287`) and `release_run` (`:289`), and `reserve_run` calls `release_run` (`:308`) — all four are
inside U3's own `207–339` range, yet `evict` is planned for U10 and `release_run` for U4. So U3 cannot compile or
be tested as scoped. Section 2 of `fibmalloc-arena-lane-sam.md` keeps the ordering property by promoting the two
callees into U3 and splitting U3 at the leaf/pure boundary; the table below still shows the original scoping for
provenance. Sizes are C++ lines, from the §2.1 table.

| # | sub-unit | C++ lines | ~lines | depends on | done when |
|---|---|---|---|---|---|
| U1 | Types, layout, hint table: `Arena` struct skeleton, all fields from §2.2, `RunHint`, `HotSlot`, `hint_index`, `remember_hint`, `metadata<T>`, consts | 23–95 | 220 | config gap (§2.3) | layout test passes; `hint_index` golden test |
| U2 | Accounting + window provisioning: `account`, `sync_ranks`, `prepare_window`, `advance_window`, `untrack_window`, `discard_window`, `drop_spare` | 98–204, 351–398 | 330 | U1, `region::back/publish/unback`, `tree::*` | counters balance test (§9.1) |
| U3 | Run lists and reclaim: `unlink_run`, `list_run`, `can_reclaim`, `reclaim_subtree`, `reclaim_for`, `reserve_run`, `take_parked`, `park` **(+ `evict` and `release_run`, pulled forward from U10/U4 — see the note above; the row's original scoping was wrong)** | 207–339, 536–559 | 260 | U2 | list-invariant test (§9.2) |
| U4 | Publish + small-allocation path: `publish_run`, `release_run`, `new_small`, `spill_hot`, `vacate_slot`, `cache_slot`, `store_slot`, `take_slot`, `small` | 342–348, 401–431, 434–533 | 300 | U3, `runs::Magazine` | alloc-small round trip (§9.3) |
| U5 | Whole and direct: `cache_whole`, `whole`, `bin`, `drop_direct`, `dedicated` | 562–663 | 190 | U4 | direct/whole test + `bin` goldens |
| U6 | Free path: `run_at`, `extent`, `temporal_key`, `forget_temporal`, `quarantine_run`, `release` | 666–822 | 260 | U4, U5 | free round trip; `run_at`/`extent`/`release` |
| U7 | Alloc entry, lifecycle: `allocate`, `Drop for Arena`, `__release_spare`, `__adopt_worker`, `__release_worker_cache`, `boot` | 825–952 | 220 | U2–U6 | alloc/free stress (§9.4) |
| U8 | Public alloc/free surface: `push`, `__hot_pop`, `__hint_pop`, `__pop_known`, `__containing_block`, `launder`, `pop`×3, `ts_pop`×3, `__maybe_drain` | 955–1128, 1499–1504 | 280 | U6, U7, `gate::Owner` | re-entrancy test (§9.5) |
| U9 | Foreign/const queries: `__size_of_alloc`, `__shared_size_of_alloc`, `present`, `is_valid_block`, `has_provenance`, `total_usage`, `total_usage_of_class`, `__available_buffer` | 1131–1182 | 110 | U8 | concurrent-read test (§9.6) |
| U10 | Resize: `resize` (`evict` landed early as U3b, `arena.rs:2410`; see this table's `:172`) | 1185–1256 | 150 | U8 | realloc matrix (§9.7) |
| U11 | Freeze/purge: `freeze`×3, `reset_page`, `purge` | 1259–1332 | 160 | U9, U10, `gate::Exclusive` | freeze/`Exclusive`-failure test (§9.8) |
| U12 | Cross-thread inbox: `__remote_push`, `consume`, `__remote_drain`, `pop_overflow`, `sync_remote`, `drain_remote`, `drain_inbox`, `__poll_remote` | 1335–1504 | 290 | U11, `mpsc::*`, `sync::SpinLock` | two-thread stress (§9.9) |

**Status as of `7918341` (supersedes the rows above for U1–U9).** U1–U9 have landed; the ledger
(`scripts/arena-ledger-sam.sh`) reports **57 of 74** names, 17 remaining. The remaining 17 are
`adopt_worker arena consume drain_inbox drain_remote freeze launder maybe_drain poll_remote
pop_overflow reclaim_subtree release_worker_cache remote_drain remote_push reset_page resize
sync_remote`: U10 (`resize`), U11 (`freeze`/`reset_page`/`purge` and the `adopt_worker`/
`release_worker_cache` bodies that need them), and U12 (the eight remote names). `reclaim_subtree`
is a permanent skip (`SUBTREE_RECLAIM = false`, §2.1). Two corrections to this table's dependency
reading, both from the actual upstream call graph and both recorded in the lane doc §31:

* U9 is landed, but §9.6's concurrent-read test was not built as written. §9.6 predicted two threads
  racing `total_usage()`/`is_valid_block(p)`/`present(p)`. U9 instead shipped six single-threaded
  value tests plus the two refusal cases (a foreign arena's pointer, and null/out-of-reservation).
  No `thread::spawn` appears anywhere in `arena_test.rs`, so the concurrency half of U9's done-when is
  deferred; the `&self` atomic-read property §9.6 was protecting is exercised only through the
  owner-mismatch and fail-closed tests, not a race. This is honest incompleteness, not a passed gate.
* U12 is not blocked on absent callees the way §10 item 6 framed U7. `consume` (`arena.hpp:1381`) calls
  only landed functions now (`__hot_pop`, `__hint_pop`, `__pop_known`, `release`). U12's real blocker is
  the U11->U12 edge running the other way: `reset_page` (U11) calls `sync_remote` (U12) at
  `arena.hpp:1308`, and U12's done-when is a two-thread stress test (§9.9), so it is sequenced last and
  deliberately not stubbed. `sync_remote` is reached from landed code at `arena.hpp:1075` (inside
  `launder`) and `__remote_drain` at `:1503` (inside `__maybe_drain`); both stay compile-time dead.

Total ≈ 2770 Rust lines against 1565 C++ lines, which is the expected ratio here: field docs,
ordering comments at each of the 12 atomic sites, and `Option`/`NonNull` handling that C++ does
with bare pointers. The `runs.rs` precedent is 842 lines for a 400-line C++ header.

**First thing to build: U1.** It is the only sub-unit with no dependencies beyond `config`, and it
forces the §2.3 config gaps and the §4(iii) `&self`/`&mut self` decision to be settled before a
single line of logic exists. Those two decisions change every later sub-unit, so making them early
and writing them down is the whole value of U1.

Landing order vs. merge order: U12 last, because it is the only sub-unit that needs both sibling
lanes' APIs and the only one with a genuinely concurrent test. U1–U11 only need `region`, `runs`,
`tree`, `sync`, `va`, `topology`, which are already on `master`. So the lane can proceed from
`75ce0d4`+stubs through U11 and only rebase for U12, if waiting on the merge would otherwise stall
it.

---

## 9. Test plan

Place tests in `arena_test.rs` (the crate's existing convention: `runs.rs`+`runs_test.rs`,
`tree.rs`+`tree_test.rs`, `region.rs`+`region_test.rs`), with unit tests inline only where they
need private access. Reuse `test_lock.rs`, which exists precisely so cross-thread tests serialise
(`lib.rs`, `#[cfg(test)] mod test_lock`). The crate is `#![cfg_attr(not(test), no_std)]` and
`#![deny(unsafe_op_in_unsafe_fn)]`, `#![warn(unsafe_code)]`, so every test that touches a raw
arena pointer needs a visible `unsafe` block and the shipped artifact must stay std-free.

### 9.1 Counter balance, split 9.1a (U2) and 9.1b (U3)

Split by *which counter*, not by which function, because one owner should not be asked to defend an
accounting change it did not make. Both halves assert the same shape - a balance that must return to its
start - over the sites each unit actually writes.

**9.1a, U2, `mapped_bytes` only.** Drive `prepare_window` and `discard_window`, then assert `mapped_bytes`
returns to its start value after a full provision/discard cycle, and that it never goes negative or above
the mapped extent. This is the test that catches a dropped or doubled `account()` site on the mapping path,
which is the most likely mechanical error given there are 14 of them.

The guard that makes the split safe: 9.1a also asserts that `reserve_run`/`release_run` leave `mapped_bytes`
**untouched**. Run() provisioning moves pages between the free list and the run, not between mapped and
unmapped, so it must not move this counter. If U3 ever makes `reserve_run` move `mapped_bytes`, U2's test
fails loudly instead of silently agreeing with a changed invariant. Without that assertion the two halves
could each pass while the total drifted.

**9.1b, U3, `free_pages` and `tier_bytes`.** Drive `reserve_run` and `release_run`, then assert
`free_pages + (in-use pages) == constant` and that `tier_bytes` returns to its start after a
reserve/release cycle. U3 owns these because run list membership is what changes them.

**Both units, from U2.** Assert each of the three foreign reads (`total_usage`,
`total_usage_of_class::<Sz>`, `available_buffer`) equals a plain load of the same field, so the atomicity
change is behaviour-preserving.

### 9.2 Run-list invariants (U3)
After arbitrary `list_run`/`unlink_run`/`park` sequences, walk `active`, `vacant`, `parked`,
`quarantined` and assert: no run appears in two lists; `listed` matches membership; per-rank list
length equals `parked_count`/inventory for that rank; forward walk then backward walk returns to
head. Upstream has no such assertion anywhere; this lane's version of "verification without a
reference binary" (design doc §8) is invariant checking, so lean on it.

### 9.3 Small allocation round trip (U4)
Allocate/free through `small`/`take_slot`/`cache_slot` for every class in `config::CLASS_DEMAND`,
assert `Run::has(slot)` flips with `Run::set`, and that `Window::live_objects` returns to 0.
`runs.rs:415` `pub fn set(&self, slot: usize, on: bool, window: &Window) -> bool` already updates
`live_objects`, so the assertion is cheap and it is the one that proves the publish path agrees with
the tree.

### 9.4 Alloc/free stress (U7)
Deterministic PRNG, 100k operations over mixed sizes, then assert `total_usage() == 0` and every
window is either fully free or on a list. Then run it a second time with one of the `hot_enabled`
switches flipped so `hot_enabled` is false (`arena.hpp:79-82`), because that flips `window_limit`
(`:83`) and disables the `spare`/`retained` fast paths at `:156`, `:388` and `:430`. `hot_enabled`
is a `const`, so this needs a cfg-gated test build rather than a runtime toggle, and ten of the
twelve switches are not in `config.rs` yet (§2.3). Of the ones that already exist, `REDZONE`
(`config.rs:140`) is the cheapest way to exercise the non-hot path.

### 9.5 Gate re-entrancy (U8)
The important one, and it must use the chains §4(i) actually found, not a plausible-looking one.
`resize` (`:1187`) is the only triple-nesting site: `resize` → `push` (`:1188` or `:1211`) →
`boot` (`:830` via `allocate`). Test (a) it does not deadlock, (b) `gate.is_active()` stays true
from the outermost `acquire()` until the outermost token drops, (c) after that drop
`is_active()` is false. Add the `__default_launder` variant, which is the other way to nest
(`push` at `:958` → `launder` at `:1070`). Then the negative test: an inner-only acquisition must
leave the gate held by the outer, i.e. dropping the inner token must **not** clear `active` — this
is `gate.rs:483` `owner_reentry_performs_no_store` restated through the arena rather than through
`Gate` directly, and it catches a port that hand-rolls its own refcount instead of using the
shipped token.

Also assert §4(ii) structurally: with `_owner: &Owner<'_>` parameters, a test that tries to call
`release`/`allocate`/`prepare_window`/`consume` without an `Owner` in scope must fail to compile.
That is a compile-fail test, so record it as a `trybuild`-style case or, if the crate takes no such
dependency, as a commented-out block in `arena_test.rs` plus a note that the invariant is enforced
by the signature. Also note that `release` at `:815`–`:818` is where quarantine happens
(`quarantine_run(*r)` at `:817`), and that path runs with no gate of its own — it depends entirely
on `pop`/`ts_pop` having taken one.

### 9.6 Foreign-thread queries (U9)
One thread allocates in a loop, another spins on `total_usage()`/`is_valid_block(p)`/`present(p)`.
No assertion about values is possible; assert absence of UB-shaped behaviour and keep the test
under `test_lock`. This is the test that would, in principle, catch a `&bool`-instead-of-`AtomicBool`
mistake under a sanitizer, and the reason those three fields must not be plain.

### 9.7 Resize matrix (U10)
`resize` has 7 return paths (`:1188`, `:1190`, `:1193`, `:1202`, `:1209`, `:1213`, `:1216`) and a
`keep` default of `~usize{}` (`:1185`). Table-test: `p == null`, `n == 0`, `n <= old`, `n > old`,
with/without redzone, and content preservation across `min(keep, old, n)` (`:1214`). Assert
`old` is reported correctly via `__size_of_alloc` for each case, since `:1189` returns 0 for a
pointer the arena does not own.

### 9.8 Freeze and the `Exclusive` failure path (U11)
`freeze(byte*)` (`:1259`) has three early returns (`:1265` already-frozen, `:1275` sets
`frozen = true`). Test: double-freeze is idempotent; `Region::frozen` (`region.rs:83`,
`AtomicBool`) is observable from another thread after freeze; and `reset_page` (`:1297`) behaves
when `try_acquire_exclusive()` returns `None`. That `None` case cannot be forced honestly on this
board (gate registration succeeds, per the dependency doc §5 membarrier probe), so use
`Gate::exclusive_with_barrier_result` **only inside the gate lane's own tests** and, in the arena
test, simulate contention by holding an `Exclusive` on the arena from a second thread while the
owner is active. Record which approach was taken.

### 9.9 Cross-thread stress (U12)
N producer threads pushing frees into one arena's inbox via `__remote_push`, one consumer running
`drain_inbox::<64>` and `drain_remote::<Budget>`. Assert `pending` returns to 0 (`:1433` store /
`:1461` sub_fetch), every pushed block is eventually consumed, and the `overflow_head`/`overflow_tail`
list is empty and self-consistent after drain. Exercise the overflow path specifically by pushing
more than `Budget/2` items so `saved[Budget / 2]` (`:1455`) is at capacity — with `Budget == 2` that
means one item, and `:1471` `if ( !count && !inbox.ready_at(idle_poll_interval) ) limit = 1;` is a
separate branch that needs its own case.

### 9.10 Loop-progress and unbounded-walk tests (§6's five hazards)
Each of the five loops in §6 gets a case, because a transcription error in any of them is a hang or a
panic on a path the other tests never reach.
- `:147`: call `prepare_window` with `minimum_rank = topology::MAX_RANK` and with `MAX_RANK + 1`;
  the first must select `LAYOUTS[3]`, the second must hit the new `debug_assert` (so the test is
  `#[should_panic]` under a debug build). This is the test that proves the OOB scan is unreachable.
- `:940`: assert `boot()` terminates and `window_count == initial_windows` afterwards, and that a
  stubbed `prepare_window` failure makes `boot` return `false` rather than loop.
- `:943`: force `CLASS_DEMAND[hint_class] > 0` with a run whose `slots` is at the minimum, and assert
  `hint_filled` strictly increases each iteration. A one-line `assert!(run.slots > 0)` in the port is
  what the test is really checking for.
- `:1244`: park a run, corrupt `parked` membership out from under `r.parked`, then call `evict` and
  assert it takes the guarded path (returns without walking off the list) rather than panicking. This
  is the highest-value case of the five because `evict` runs on the free path.
- `:315`: allocate a rank larger than any current window can satisfy, so the loop must provision, and
  assert it returns a run (i.e. `sync_ranks` at `:195` did update `rank_mask`). Removing that call is
  exactly the mutation this test should catch.

### 9.11 Skipped bodies: leave a marker
The 4 doctor-only bodies (`:1508`, `:1518`, `:1529`, `:1551`) are skipped because `config::DOCTOR
== false` (`config.rs:135`). Put a comment at the end of `arena.rs` naming all four ranges and the
guard at `arena.hpp:1506`, so the omission is auditable rather than looking like an oversight. The
same reasoning applies to the `ABCMALLOC_DOCTOR`-wrapped statements *inside* ported bodies
(e.g. `:854`, `:1209`): drop them, and say so once in the module doc.

---

## 10. Errors and gaps found in the existing audit docs

Each item was verified this session; disagreement is stated with its evidence, per the lane rule.

1. **H5's lowering claim is wrong, in both places it appears.**
   `fibmalloc-micron-dependency-sam.md:333-335` ("lowers each sub-word atomic to an `lr.w`/`sc.w`
   ... CAS loop") and `:338-339` ("LLVM still uses word CAS loops without `zabha`, so this buys
   correctness not speed"). Measured: zero `lr.w`/`sc.w` in the crate's riscv64 rlib; u8/u16
   load/store are `lb`/`lbu`/`lh`/`lhu`/`sb`/`sh` plus a fence; sub-word RMW is a word AMO
   (`amoand.w`/`amoor.w`, `.aqrl` variants) plus mask/shift. `target_has_atomic = "8"` and `"16"`
   are both true, so the types are not even unstable. See §7. Impact: H5's recommended fix (declare
   real atomic arrays) is right; its stated cost rationale and its alternative (collapse to one
   word) are wrong. One file to correct; the design doc, the ordering doc, and both lane docs do
   not repeat the claim.
2. **Filename drift.** The ordering audit is `docs-sam/fibmalloc-phase4-ordering-sam.md`, not
   `...-ordering-audit-sam.md`, and it is absent from `arena-plan-sam` (this worktree's `docs-sam`
   has only buddy-tree-and-runs, micron-dependency, rust-port-design, test-invariants). Anyone
   working from the summary will hit a missing file; read it in the master worktree or rebase.
3. **Config constants the arena needs are not yet in `config.rs`.** `PROVISIONED`,
   `BYTES_PER_WORKER`, `RETAIN_BYTES`, `HINT_COUNT`, `CLASS_DEMAND`, and ten of the twelve switches
   `hot_enabled` conjoins (`arena.hpp:79-82`) — see §2.3. Not an audit error, a gap the audit could
   not have seen, and it blocks U1's const evaluation and §9.4's second stress run.
4. **The audit's `account()` guidance is correct but incomplete on the read side.**
   `fibmalloc-phase4-ordering-sam.md:200-202` says "every `account(x, x + n)` site becomes an
   explicit relaxed load plus a release store", which is right, but it does not say what happens to
   the *plain* reads of these fields elsewhere in the same function (e.g. `:152` reads
   `retain_budget - retained_bytes`, `:198`/`:394` mutate `retained_bytes` plainly). Those stay
   plain because `retained_bytes` has no foreign reader (its three sites are all under an owner
   gate, verified by the §2.2 range check), so `retained_bytes` should *not* be an `AtomicUsize`
   while its neighbours `mapped_bytes`/`free_pages`/`tier_bytes` must be. Worth stating so the lane
   does not atomify all of `:38`–`:41` uniformly.
5. **Minor range correction.** A first brace-matching pass reported `resize` as `1185–1185`. The
   true range is `1185–1217`, confirmed by reading `:1183`–`:1220`; the corrected table is in §2.1.
   This is the §228–236 warning from the ordering doc ("Every coordinate in this audit is worth
   re-deriving before it is quoted") applying to this plan's own tooling, so it is recorded rather
   than quietly fixed.
6. **The same defect applies to U7.** The §8 sub-unit table row `U7` gives `825–952` against `U2–U6`, and that
   dependency claim is FALSE for U7 in the same way item 1 above makes it FALSE for U3: three of the six bodies in
   that span call a function a later unit ports. `__adopt_worker` calls `__maybe_drain` (U8); `~__arena` and
   `__release_worker_cache` call `__remote_drain` and `sync_remote` (both U12). Those three cannot be written from
   `U2–U6` alone without inventing a callee, so U7 was landed in two parts: the alloc entry, `boot` and the spare
   release first, then the lifecycle bodies with the units that unblock them. The reasoning, the measured evidence
   and the mutation results are lane §25. Unlike U3, this one cannot be repaired by re-scoping the row, because the
   missing callees are genuinely later work rather than a misplaced leaf. The §8 table keeps its original scoping
   for the reason its own preamble states: the table records what was planned, and the lane records what shipped.

---

## 11. Non-negotiables for this lane

- `arena.rs` is `no_std`. `#![cfg_attr(not(test), no_std)]` is already at the crate level; do not
  add a `std` dependency to reach `thread_local!` or `Rc`. The `ts_pop` family (`:1111`–`:1128`) is
  *not* thread-local storage — it is the thread-safe variant that takes an owner gate; there is no
  `thread_local`/`__thread` anywhere in `arena.hpp` (verified by grep). Do not introduce TLS to
  "help".
- No `Send`/`Sync` markers on `Run`/`Window`/`Direct`. `runs.rs` explains at length that phase 4
  (this lane) owns that decision because it depends on who may hold what under which lock. Add the
  impls in `arena.rs` with a comment, or add none, but do not go back and edit `runs.rs` for it.
- Do not build or run cargo. This is a planning lane. When U1 starts in a build lane, use the
  `mitts` skill (`/mitts-build`) with the per-lane `CARGO_TARGET_DIR` and `MITTS_CACHE_DIR`, per
  `fibmalloc-phase4-ordering-sam.md:212-217` — two agents sharing a target directory serialise on
  its lock regardless of `-j`.
- Commit with the project's identity: `git -c user.name="David Marceau" -c user.email="uticdmarceau2007@yahoo.ca" commit`.
- Every line number quoted into `arena.rs` comments must be re-verified against
  `fibmalloc-upstream-sam/src/arena.hpp` (1565 lines), not copied from this table. The tables here
  are a starting point produced by one `awk` pass; §10 item 5 is what happens when they are not. To
  reproduce the inventory yourself, from `fibmalloc-upstream-sam/src`:

  ```sh
  awk '{line=$0; s=line; sub(/\/\/.*/,"",s); t=s; gsub(/[ \t]+/,"",t)
    if (d==2 && t ~ /^[A-Za-z_~][A-Za-z0-9_]*\(/) { nm=t; sub(/\(.*/,"",nm); pend=1; pstart=NR; pname=nm }
    o=gsub(/\{/,"{",s); c=gsub(/\}/,"}",s)
    if (pend && o>0) { fstart=pstart; fname=pname; fin=1; pend=0 } else if (pend && NR-pstart>1) { pend=0 }
    d+=o-c; if (fin && d==2) { printf "%d-%d\t%s\n", fstart, NR, fname; fin=0 } }' arena.hpp
  ```

  Expect 85 rows. The depth-2 condition is what makes this work: `namespace abc` (`:18`) and
  `class __arena` (`:23`) each open one level, so a member function's body runs from depth 3 back to
  2, and its closing brace is the line where depth returns to 2.

- Comment edits in `arena.rs` no longer have to be line-neutral. The corpus cites `arena.rs` as deep as line 4158
  of 4530, so any net insertion invalidates later coordinates, and lane §17 responded by keeping a fix a 2-for-2
  line swap so `drifted=0` could survive. That was a workaround for a missing tool feature and it is obsolete:
  commit the insertion, then `../target/release/fib-citation-sam --shift fibmalloc-core/src/arena.rs` from inside
  the repository plans the renumbering and `--apply` writes it. The cut and the delta come from the target's own
  diff against the baseline, and a target that was rewritten rather than purely grown is refused. Write it down
  here because the constraint reads, in the lane doc, like a property of the code rather than of the tooling.
- Two ways that repair produces a confident wrong answer. A citation written after the insertion is already correct
  and must not be moved, so only coordinates on lines the baseline agrees with are shifted; and shifting is
  arithmetic, so a range that named the wrong construct before still names the wrong construct after, one place
  needing a hand repoint from prose to fence. Read the sentence against the target. Method is section 12 of
  `fibmalloc-tools-workspace-sam.md`.
