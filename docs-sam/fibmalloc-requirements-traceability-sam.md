# fibmalloc arena lane: requirements traceability matrix (DRAFT, for review)

Status of this file: **draft, not baselined, not authoritative, not complete.** It is a first population of
the traceability rows so the user can review requirement wording, priority and gaps personally. No row here
carries a sign-off. Nothing in it has been reviewed by anyone but its author. Do not treat a green cell as
proof; treat it as a claim with a coordinate beside it that can be re-checked.

| Field | Value |
|---|---|
| Project | `rs-fibmalloc`, Phase 4 arena lane (`fibmalloc-core/src/arena.rs`) |
| Version | 0.1 draft |
| Date | 2026-12-21 |
| Author | Sam (Jcode), traceability lane |
| Reviewer | David Marceau - pending, this draft is for that review |
| Source of requirements | upstream C++ at `fibmalloc-upstream-sam` (`src/arena.hpp` 1565 lines, `README.md` 404 lines), read as code; **no upstream specification exists** |
| Baseline commit seen | library HEAD `dc34129` plus one uncommitted change to `arena.rs` (that file is held by another agent; every `arena.rs:` coordinate below is a snapshot at that state, not a promise) |

## 1. How to use this

Mechanically, three things already do real work, and this document sits on top of them rather than
replacing them:

1. **The ledger** - `bash scripts/arena-ledger-sam.sh` (run from `rs-fibmalloc/`) prints landed vs remaining
   member names. Measured on this tree: 58 of 74, 16 remaining, gaps `adopt_worker arena consume drain_inbox
   drain_remote freeze launder maybe_drain poll_remote pop_overflow reclaim_subtree release_worker_cache
   remote_drain remote_push reset_page sync_remote`. It counts *names*, not declarations, so an implemented
   overload of `pop` makes the whole name look landed.
2. **The citation and quote gates** - `scripts/run-gates-sam.sh` `citations` stage (runner header
   `scripts/run-gates-sam.sh:390`, stage line `scripts/run-gates-sam.sh:502`) execs `fib-quote-sam --full` from
   `fibmalloc-sam-tools`. The engine is documented at `../fibmalloc-sam-tools/src/citation.rs:1-37` (what it
   proves: out-of-range coordinate, missing file, bad range, anchor identifier absent from the cited line;
   what it cannot prove: that the cited line still supports the *claim*, `:33-37`) and
   `fibmalloc-sam-tools/src/quote.rs:1-11` (the content check, deliberately narrow: one numbered citation and
   one backticked span on a non-table line).
3. **This file's rows.** A row is only as good as its citations. Re-check them with:

```sh
# from the workspace root, davidmarceau-projects-sam/rs-fibmalloc-wrkspc
FIBMALLOC_REPO=$PWD/rs-fibmalloc cargo build --release --manifest-path fibmalloc-sam-tools/Cargo.toml \
  --bin fib-quote-sam --bin fib-citation-sam
FIBMALLOC_REPO=$PWD/rs-fibmalloc UPSTREAM=$PWD/../../fibmalloc-upstream-sam \
  ./target/release/fib-quote-sam --full | tail -5
bash rs-fibmalloc/scripts/arena-ledger-sam.sh
```

Rules for keeping a row honest:

- **Every coordinate must be one the editor opened.** If code moves, repair the coordinate, do not soften the
  claim.
- **`MISSING` is a value, not an embarrassment.** Twelve of the 27 rows carry `MISSING` for at least one half
  of their coverage, and two more are untestable in the shipped profile by construction; those say which
  compensating control (a const assert, a feature-profile build, a marker) stands in for a test.
- **A requirement is "derived from code" unless README says it.** See §2: the upstream prose corpus is one
  README plus one benchmark note, so most rows below cite a C++ line, not a sentence.
- Upstream is read-only and its pass criterion is inverted from Rust's (`scripts/check.py:189`-`:193`, recorded
  at `docs-sam/citation-runs-sam.md:196-201`, section relocated 2026-12-21), so "the C++ test passed" is not a result this matrix can import.

## 2. Where the requirements come from (upstream evidence state)

Upstream fibmalloc has **no design document**. The whole prose corpus is:

| file | lines | what it is |
|---|---|---|
| `fibmalloc-upstream-sam/README.md` | 404 | features (`:22`-`:31`), install (`:39`-`:184`), `##### Design` (`:188`) with `###### Allocation and lifetime` (`:200`), `###### Provisioning a worker` (`:212`), `###### Tuning worker reuse` (`:225`), API (`:240`), benchmarks (`:298`), testing (`:380`) |
| `fibmalloc-upstream-sam/benches/results/fib-tree.md` | 103 | benchmark measurements; mentions "the worker's rank counters" at `:7` and a thread clock at `:17`; no concurrency design |
| `fibmalloc-upstream-sam/LICENSE` | 23 | licence text |

There is no PDF, no texinfo, no `doc/` directory, no man page (verified by a full file listing of the tree).
So the concurrency content of the C++ is: one features bullet (`README.md:26`), one Design paragraph
(`README.md:208`), one build-mode sentence (`README.md:184`), one test-table cell (`README.md:389`), and the
code. In-code documentation is comment-level only, e.g. `src/fib_gate.hpp:13-15` (three lines that are the
entire prose rationale for the gate), `src/mpsc_free.hpp:22-23`, `src/arena.hpp:238`, `:901-902`,
`src/fib_runs.hpp:61-62`, `:177`, `src/tapi.hpp:32`, `:67-77`, `:118-119`, `src/fib_region.hpp:39`.

Two terms used in our own planning language do not exist upstream and must be read as ours:

- **epoch**: zero occurrences in upstream `src/`. The word appears only in a *test* file's comment,
  `tests/rigor/abcmalloc_soak_mt_realloc.cpp:12` and `:215`, where "epoch" means a soak round that migrates
  every block across arenas. It is not a mechanism in the allocator.
- **borrower** is real: `src/fib_gate.hpp:13-14`, `:19`, `:61`.

## 3. Priority legend (MoSCoW, our reading, to be confirmed by the user)

Must Have = correctness or freedom from data race in the shipped profile. Should Have = faithfulness to
upstream semantics, or the verification depth behind a Must. Could Have = inspection and tooling surface. Won't
Have = not in scope while the switch that needs it is pinned false.

## 4. Fit legend

- **Full fit** - the Rust port reproduces the behaviour and the claim is checked in this tree.
- **Partial fit** - the behaviour is represented, but by a narrowed design, a non-race check, or a build-only
  gate rather than the verification the requirement implies.
- **Gap** - no Rust implementation exists at the cited coordinate.
- **Not applicable in profile** - upstream's own build turns this off; the branch cannot execute here.

## 5. RTM: arena-lane requirements

"Design" coordinates name `arena.rs`, `gate.rs`, `mpsc.rs`, `region.rs` or `runs.rs` symbols.
"Upstream" coordinates are `fibmalloc-upstream-sam/src/...` unless a filename says otherwise.
Test names are the actual `fn` names in `fibmalloc-core/src/arena_test.rs` unless the row says otherwise.
Every "landed" status was checked by grep in this tree on 2026-12-21.

### 5.1 Concurrency: gate, ownership, exclusion

| ID | Requirement (derived) | Prio | Fit | Upstream source | Design | Config dep | Test | Status |
|---|---|---|---|---|---|---|---|---|
| ARENA-01 | Each arena has exactly one owner thread at a time; a borrowing thread (freeze/relinquish path) excludes the owner | Must | Partial fit - no prose spec upstream, derived from code | `fib_gate.hpp:13-16`; `arena.hpp:859` (`__fib_gate __gate;`); no README mention | `Arena` holds `pub gate: Gate` (`arena.rs:6376` struct, `:6380` field); module note `arena.rs:55-70` | `MULTITHREAD_SAFE = true` (`config.rs:155`) | **MISSING at arena level** - no owner/exclusion test in `arena_test.rs`. Only coverage is in another module: `gate.rs:483` `owner_reentry_performs_no_store`; `fibmalloc-core/tests/gate_test.rs:93` `owner_single_acquisition_sets_and_clears_active`, `:189` `exclusive_fails_to_acquire_while_an_outer_owner_is_held`, `:283` `outer_owner_and_exclusive_are_mutually_exclusive` | in progress; U11/U12 blocked |
| ARENA-02 | Owner acquisition is re-entrant and cheap: an inner acquisition performs no store, so nested gated calls cannot deadlock or clear the outer claim | Must | Partial fit - Rust narrows some scopes (row ARENA-03) | `fib_gate.hpp:30-59` (early return at `:33`, `outer` flag, `~owner` at `:49-53`) | `gate.rs:215` `Gate::acquire` -> `Owner<'g>` (`gate.rs:312`); six `gate.acquire()` sites in arena snapshot: `arena.rs:6458` (`boot`), `:6636` (`release_spare`), `:6765` (`push`), `:6962` (`pop`), `:7011` (`ts_pop`), `:7152` (`resize`) | `MULTITHREAD_SAFE` (`config.rs:155`) | `fibmalloc-core/tests/gate_test.rs:108` `inner_owner_reentry_stores_nothing`, `:130` `inner_owner_drop_does_not_release_a_waiting_borrower`, `:432` `owner_backs_off_while_a_borrower_holds_the_claim`; arena-level re-entry: `arena_test.rs:10111` `push_reenters_the_gate_it_narrowed` | code landed for U1-U10 bodies; §9.5 not built as written |
| ARENA-03 | A gate scope covers the same region of work it covers upstream (RAII scope fidelity) | Should | **Partial fit - deliberate deviation** | `arena.hpp:957` (`push` holds one owner across the whole body, including `allocate(n)` at `:985`) | `arena.rs:6765` takes the token for the queue arms only; `arena.rs:6560` `allocate` acquires its own (documented at `arena.rs:6764` "Deviation 2", `:6696`, `:7143-7152`) | `HOT_ENABLED` (`config.rs:352`) | `arena_test.rs:10111` `push_reenters_the_gate_it_narrowed` (no deadlock, grant returned) | **deviation, documented, unreviewed** - see §9 |
| ARENA-04 | Borrower-side ordering: a fence on both sides if `membarrier` registration fails; the borrower pays for the hardware fence when it works | Should | **Partial fit - deliberate deviation** | `fib_gate.hpp:21` (`expedited = ... membarrier(register_expedited...)`), `:37-40`, `:72-78` | `gate.rs:88` `const PRODUCTION_MEMBARRIER: bool = false`; `gate.rs:255-276` (register + issue helpers); `gate.rs:424` (seam) | none (module-level const, not in `config.rs`) | `gate.rs` tests + `fibmalloc-core/tests/gate_test.rs:401` `expedited_is_stable_across_repeated_construction`, `:370` `failed_exclusive_still_clears_requested`, `:388` `failed_exclusive_leaves_the_gate_usable`; overlap probe `probes-sam/gate-detect-sam.rs` | in progress; deviation story in `docs-sam/fibmalloc-gate-strength-sam.md` not re-verified by this row |
| ARENA-05 | The owner/borrow tokens are non-copyable and non-movable | Must | Full fit | `fib_gate.hpp:55-58`, `:90-93` | `Owner<'g>` / `Exclusive<'g>` (`gate.rs:312`, `:389`), borrow-based lifetime in the type | n/a | `fibmalloc-core/tests/gate_test.rs:85` `gate_and_tokens_are_send_and_sync` (type-level) | landed |
| ARENA-06 | `freeze_sheet` / `relinquish` semantics: a borrower may act on an arena whose owner is live, and must fail closed when it cannot get the gate | Must | Gap (U11 not landed) | `arena.hpp:1259-1282` (`freeze`, `exclusive` at `:1261`, `if (!access) return false` at `:1262`), `:1297-1303` (`reset_page`, `fail_state()` on refusal) | `freeze` / `reset_page`: **absent** from `arena.rs` snapshot (only prose mentions at `arena.rs:6366`, `:6630`); `Gate::try_acquire_exclusive` (`gate.rs:224`) exists and has **no consumer outside `gate.rs`** (measured: 0 hits for `Exclusive<` elsewhere in `fibmalloc-core/src`) | `PERSISTENT_MODE = false` (`config.rs:265`), asserted `config.rs:458` | `arena_test.rs`: **MISSING**; planned §9.8 (plan `:875`); `arena_test.rs:7549` `purge_forgets_refs_debits_tier_bytes_and_discards_the_window` covers `purge` only | not started |
| ARENA-07 | Worker hand-off: adopting a worker clears stale temporal memos, releasing a worker's cache drains its inbox; the last worker's grants may still be live | Must | Gap (U7 remainder) | `arena.hpp:898-910` (`__adopt_worker`; warning comment `:901-902`; gate `:904`; `__maybe_drain` `:909`), `:912-933` (`__release_worker_cache`, gate `:915`, `sync_remote` `:916`), `:935-952` (`boot`, gate `:938`) | `arena.rs:6455` `boot` (landed); `adopt_worker` / `release_worker_cache`: **absent** | no const of its own: the memo array is sized by `FIB_CLASSES` (`config.rs:167`) from `arena.hpp:37`, and `LAUNDER = false` (`config.rs:269`, asserted `:459`) keeps the temporal path off the hot route | `arena_test.rs`: **MISSING**; `arena_test.rs:9270` `boot_provisions_one_window_leaves_the_demand_loop_at_the_end` covers `boot` | not started |

### 5.2 Cross-thread free path and retirement

| ID | Requirement | Prio | Fit | Upstream source | Design | Config dep | Test | Status |
|---|---|---|---|---|---|---|---|---|
| ARENA-08 | A remote free posts into a 64-entry inbox; overflow uses per-run or per-mapping bitmaps; the owner processes at most 64 items per drain | Must | Partial fit - the README sentence is the whole spec and it disagrees with the code (see ARENA-11) | **prose** `README.md:26`, `:208`; code `arena.hpp:84` (`__mpsc_free_queue<64> inbox{}`), `:1335-1340` (`__remote_push`, spill at `:1340`), `:1394-1398` (`__remote_drain` -> `drain_remote<64>`), `:1448-1471` (`drain_inbox`, `Budget / 2` at `:1455`) | `arena.rs:941` `pub inbox: MpscFreeQueue<64>`, `:950` `pub pending: AtomicUsize`, `:959` `pub overflow_lock: SpinLock`; `mpsc.rs:175` `MpscFreeQueue<const N>`, `:183` `CAPACITY` | `MULTITHREAD_SAFE` (`config.rs:155`) | `arena.rs:7249` const block, `:7365` asserts `size_of::<MpscFreeQueue<64>>() == 4224`; queue semantics: `fibmalloc-core/tests/mpsc_test.rs:190` `many_producers_one_consumer_no_loss_no_duplicates`, `:96` `full_ring_reports_full_and_consumes_no_reservation`, `:148` `ready_at_only_reports_published_positions`, `:262` `drain_snapshot_completes_over_gaps`, `:167` `drain_counts_match_payload_delivered`. Arena path (`remote_push`/`consume`/drain): **MISSING** | queue landed (U8b), arena wiring not (U12) |
| ARENA-09 | Retirement is a quarantine and delayed-reclaim path, not an epoch scheme: a retired run is held back from reuse, and its slots stay live until the owner drains them | Must | Partial fit - wording correction, see §9 | `arena.hpp:21` (`__remote_tombstone_size`), `:815-818` (quarantine decision incl. `__tombstone_large`/`__tombstone_huge`), `:789-803` (`retired` accounting), `:756-762` (`retired_direct`), `:238` (comment: "a remote free stays live until the owner drains it"), `fib_runs.hpp:95` (`ready[2]`, `retire[2]`), `:177` | `arena.rs:5028` `quarantine_run`; `runs.rs` `Deferred` (`fib_runs.hpp:92`); `region.rs:60` `Owner` alias (see `arena.rs:615`) | `TOMBSTONE_LARGE` (`config.rs:329`), `TOMBSTONE_HUGE` (`config.rs:336`), `PERSISTENT_MODE` (`config.rs:265`) | `arena_test.rs:8511` `quarantine_run_makes_the_run_the_head_of_its_rank`, `:8540` `quarantine_run_releases_the_displaced_head_and_undoes_its_reclaim_block`, `:8582` `quarantine_run_refuses_a_rank_outside_the_array`, `:8611` `quarantine_run_does_not_release_a_run_it_already_holds`, `:8942` `release_retiring_a_whole_grant_quarantines_it`, `:9075` `release_retiring_every_slot_of_a_classed_run_quarantines_it`, `:8737` `release_retiring_a_direct_parks_it_aside_and_displaces_the_previous_one`, `:4748` `vacate_slot_skips_the_release_for_a_retired_run` | landed for the single-thread quarantine path; remote/retirement drain not |
| ARENA-10 | Per-run liveness and requested-size state are atomic: one byte per slot changes on grant, neighbours stay independently readable, so a foreign reader can observe a slot without tearing | Must | Full fit | `README.md:210` (65,408 live-flag bytes; "Each grant changes one byte and leaves the neighboring slots independently readable"); code `fib_runs.hpp:158-162` (`has` acquire load), `:296-299` (`set` release store), `:118-128` (`__fib_lengths<true>` accessors) | `runs.rs:415` `Run::set`, `runs.rs:505` `start: [AtomicU16; FIB_UNITS]`, `runs.rs:576` `Direct::live: AtomicBool`, `runs.rs:217` `Lengths`, `runs.rs:255` `Claims` | `REDZONE` (`config.rs:140`, assert `:402`), `ZERO_ON_FREE`/`POISON_ON_FREE`/`FULL_ON_FREE` (`config.rs:281`, `:287`, `:304`, asserts `:461-463`) | `arena_test.rs:6012` `whole_marks_slot_zero_live_and_counts_used`, `:7779` `small_grants_the_first_slot_of_a_new_run_and_lists_it`, `:7805` `take_slot_hands_out_every_slot_and_unlinks_the_run_when_none_remain`, `:7893` `cache_slot_returns_a_slot_to_its_run_without_touching_the_window`, `:5028` `publish_run_marks_the_span_with_start_plus_one` | landed (U4/U5/U6) |
| ARENA-11 | Drain budget is 64 per owner drain | Must | **Gap in evidence - upstream contradicts itself** | prose `README.md:208` ("at most 64 items per drain"); code `arena.hpp:1398` (`drain_remote<64>`) vs `arena.hpp:1488-1494` (`__poll_remote` calls `drain_remote<2>` at `:1491`, cadence `remote_polls`, `idle_poll_interval = 8` at `:45`) | `arena.rs`: drain unported (U12) | `MULTITHREAD_SAFE` (`config.rs:155`) | planned §9.9 (plan `:885`, rows `:889-892` for `Budget == 2`): **MISSING** | open question for the user; not a Rust defect |

### 5.3 Ordering, atomics, and per-worker provisioning

| ID | Requirement | Prio | Fit | Upstream source | Design | Config dep | Test | Status |
|---|---|---|---|---|---|---|---|---|
| ARENA-12 | Every one of the twelve `micron::atom::` sites keeps its ordering (`release` stores, `acquire` loads) | Must | Full fit for the eight sites in this file; four live in `runs.rs` | exact site list, verified count 12: `arena.hpp:109`, `:347`, `:419`, `:627`, `:670`, `:679`, `:756`, `:1053`, `:1165`, `:1174`, `:1181`, `:1347`; our inventory `docs-sam/fibmalloc-arena-plan-sam.md:506` (heading), table rows from `:510` | `arena.rs:1051` (Release, `account`), `:2245` (Release, run release), `:3508` (Release, publish span), `:4575` (Release, direct live), `:4692` and `:4734` (Acquire, `run_at`), `:4825`, `:5223`, `:5978` (Acquire, `extent`/`containing_block`), `:5274` (Release), `:6186` (Acquire, `total_usage`), `:6213` (Acquire, `total_usage_of_class`), `:6225` (Acquire, `available_buffer`) | `MULTITHREAD_SAFE` (`config.rs:155`) | `arena_test.rs:708` `account_stores_the_value_it_is_given`, `:6153` `extent_direct_live_base_returns_capacity`, `:7273` `extent_direct_not_live_is_zero`, `:9967` `containing_block_on_a_direct_region_tracks_live`, `:10237` `total_usage_reads_the_mapped_bytes_of_this_arena`, `:10252` `available_buffer_is_free_pages_scaled_to_bytes`, `:10271` `total_usage_of_class_matches_the_position_in_upstream_s_table`, `:5028`/`:5052` publish spans. **No two-thread test exists**: `thread::spawn` count in `arena_test.rs` is 0 | landed as single-threaded value checks; race behaviour untested (§9.6 gap) |
| ARENA-13 | `pending` tolerates foreign writes: producers `fetch_add(1, release)`, the owner takes a snapshot then subtracts or zeroes, so a spill can wait for the next drain | Must | Gap (U12) | `arena.hpp:85` (`pending`), `:1376` (`fetch_add`), `:1424-1436` (`sync_remote`, snapshot comment `:1429-1430`, reset `:1433`), `:1454-1471` (`drain_inbox`, `sub_fetch` `:1461`), `:1402` (comment: hold `overflow_lock` until the descriptor is off the list) | `arena.rs:950` `pub pending: AtomicUsize`, `:959` `pub overflow_lock: SpinLock`; `sync_remote`/`drain_inbox`/`pop_overflow`: **absent** | `MULTITHREAD_SAFE` (`config.rs:155`) | **MISSING**; planned §9.9 (plan `:887`-`:888` asks for `pending` back to 0 after drain) | not started |
| ARENA-14 | Worker provisioning is a compile-time budget: an inline worker pool sized by `FIBMALLOC_WORKERS`, a byte budget and class-demand counts selecting window sizes | Should | Partial fit - the port is a library with no worker pool yet | `README.md:212`-`:223`; `arena.hpp:30` (`__fib_provisioned ? 3u : 0u`), `:39` (`initial_windows`), `:40` (`retain_budget`), `:939`-`:949` (boot loops over `__fib_class_demand`); `config_fib.hpp:75-79` (`__max_arenas`) | `arena.rs:6455` `boot`; `config.rs:204` `BYTES_PER_WORKER`, `:213` `RETAIN_BYTES`, `:219` `HINT_COUNT`, `:225` `CLASS_DEMAND`, `:232` `PROVISIONED`, `:372` `INITIAL_WINDOWS`, `:376` `RETAIN_BUDGET`, `:387` `WINDOW_LIMIT` | same consts; `assert!(HOT_ENABLED)` at `config.rs:469` | `arena_test.rs:9270` `boot_provisions_one_window_and_leaves_the_demand_loop_at_the_end`, `:824` `prepare_window_full_success_links_and_accounts_the_window`, `:1159` `mapped_bytes_returns_to_start_over_a_provision_discard_cycle`, `:391-394` values in `arena_test.rs:368` `profile_gates_this_unit_depends_on`; pool sizing (`__max_arenas`, `FIBMALLOC_WORKERS`): **MISSING**, belongs to the unstarted worker layer | in progress |
| ARENA-15 | Single-threaded freestanding is a supported profile: the gate's spin loops and fences compile out when threading is off | Should | **Not applicable in this port** - documented decision, not an oversight | `README.md:184` ("Freestanding builds default to single-threaded operation. Define `MICRON_ABC_MT` when supplying the threading runtime."); `config_amd64.hpp:24` (`#define MICRON_ABC_MT 1`), `:84-89` (the `if constexpr` arms); the arms themselves are `fib_gate.hpp:32`, `:51`, `:70` | `arena.rs` has **zero** occurrences of `MULTITHREAD_SAFE` (measured), so no arena body can compile a guard out; the const reaches `gate.rs:45` and is only *asserted* at `gate.rs:52`, and the gate always runs its synchronising path | `MULTITHREAD_SAFE` (`config.rs:155`, rationale `config.rs:148-154`) | no `#[test]`; the compile-time `assert!` at `gate.rs:52` is the only screen | **deliberate deviation** - see §9 |
| ARENA-16 | The public API may be called from a thread that does not own the block | Must | Partial fit - routed correctly in `malloc.hpp` upstream; our equivalent layer is phase 5 | `malloc.hpp:46` (comment "the calling thread need not own the block"), `:487-501` (`__default_multithread_safe` branch for foreign-owner resize), `:561-566` (foreign `__shared_size_of_alloc`), `:658` (`__fib_gate::owner access{ me->__gate }`) | `arena.rs:6108` `size_of_alloc`, `:6137` `shared_size_of_alloc`, `:6147` `present`, `:6155` `is_valid_block`; arena-external dispatch: **absent** (phase 5) | `config.rs:155` | `arena_test.rs:10182` `size_of_alloc_refuses_a_pointer_that_is_not_this_arena_s`, `:10217` `the_const_queries_read_a_null_and_an_unmapped_pointer_as_not_ours`, `:9540` `pop_and_ts_pop_disagree_on_null_in_the_upstream_direction`, `:9579` `ts_pop_retires_an_owned_grant_and_rejects_a_foreign_pointer`; no cross-thread case (0 `thread::spawn`) | in progress |

### 5.4 Profile switches, features, and structural non-negotiables

| ID | Requirement | Prio | Fit | Upstream source | Design | Config dep | Test | Status |
|---|---|---|---|---|---|---|---|---|
| ARENA-17 | The shipped profile is pinned at compile time: `REDZONE`, `LAUNDER`, `OOM_ENABLE`, `DOCTOR` are false and must not silently change | Must | Full fit | `config_amd64.hpp:228-232` (redzone), `:78-79` (launder), `:158` (oom), `config_fib.hpp:108-112` (doctor) | `config.rs:140` (`REDZONE`), `:269` (`LAUNDER`), `:312` (`OOM_ENABLE`), `:135` (`DOCTOR`); `arena.rs:6569-6572` (OOM arm unreachable) | as listed; asserts at `config.rs:402` (`!REDZONE`), `:459` (`!LAUNDER`), `:465` (`!OOM_ENABLE`), `:401` (`!DOCTOR`) | `arena_test.rs:368` `profile_gates_this_unit_depends_on` (const block at `:380-390`) + the const asserts themselves | landed |
| ARENA-18 | `hot_enabled` is the conjunction of exactly twelve switches; the shipped profile takes the hot path | Must | Full fit | `arena.hpp:79-82`; `window_limit` at `:83` | `config.rs:352` `HOT_ENABLED`, `:387` `WINDOW_LIMIT`; `arena.rs:79-83` (comment), `arena.rs:6763` (`if const { HOT_ENABLED }`) | the twelve at `config.rs:252`, `:265`, `:269`, `:281`, `:287`, `:304`, `:308`, `:312`, `:352` | `arena_test.rs:381` (inside `profile_gates_this_unit_depends_on`), `:394`; `config.rs:455-465` pins each term individually | landed |
| ARENA-19 | The run-batch switch selects a magazine **type**, so it is a cargo feature, not a runtime option | Should | Full fit | `config_fib.hpp:56-58` (define defaults 0), `:66` (0-or-1 assert), `:84` (`__fib_run_batch`); `arena.hpp:78` (`__fib_magazine<__fib_run_batch> recent[...]`); `README.md:230` (feature sentence) | `fibmalloc-core/Cargo.toml:23-29` (`run-batch = []`); `runs.rs:648-652` `runs::Magazine` alias; `config.rs:146` `RUN_BATCH = cfg!(feature = "run-batch")` | feature `run-batch`; `config.rs:146` | `arena_test.rs:385-389` (alias resolves to the concrete type in whichever profile - added so the `--all-features` stage compiles); gate stage `scripts/run-gates-sam.sh:327` (`cargo test --all-features`) | landed |
| ARENA-20 | Subtree reclaim is off in this profile, so `reclaim_subtree` is permanently unported; `reclaim_for` stays whole-window | Must | **Not applicable in profile** (permanent skip) | `config_fib.hpp:59-61` (default 0), `:67` (0-or-1 assert), `:85` (`__fib_subtree_reclaim`); `arena.hpp:283` (`if constexpr`), `:266` (the `release_run` call inside it); `README.md:231` | no `reclaim_subtree` in `arena.rs` (only doc mentions, e.g. `arena.rs:2328-2329`); `arena.rs` `reclaim_for` present with the arm absent | `config.rs:321` `SUBTREE_RECLAIM`, asserted `config.rs:468` | `arena_test.rs:3457` `reclaim_for_empty_window_list_is_false`, `:3613` `reclaim_for_walks_the_whole_list_when_every_window_is_rejected`, `:3504` `reclaim_for_skips_a_frozen_window`, `:3465` `reclaim_for_releases_the_whole_of_an_eligible_window` (whole-window form); plus **marker test requirement** below | permanent skip, with compensating control |
| ARENA-21 | Every permanently unported body is marked, so the omission is auditable rather than an oversight | Must | Gap | `arena.hpp:1506` (`#if defined(ABCMALLOC_DOCTOR_HELP)`), bodies at `:1507-1515`, `:1517-1525`, `:1527-1547`, `:1549-1560`; `README.md:231` (subtree) | skip marker: **absent** from the `arena.rs` snapshot (the file ends with the `:7249` const layout block, then `mod arena_test` at `:7382`) | `config.rs:135` (`DOCTOR`), `:321` (`SUBTREE_RECLAIM`) | planned §9.11 (plan `:912`-`:917`): **MISSING** | open action - cheapest Must-have gap in this table |
| ARENA-22 | `arena.rs` stays `no_std`; `ts_pop` is the thread-safe owner-gated variant, **not** thread-local storage | Must | Full fit | verified: zero `thread_local`/`__thread` in `arena.hpp`; `arena.hpp:1111-1128` (the `ts_pop` family takes owner scopes at `:1113`, `:1120`); our rule `docs-sam/fibmalloc-arena-plan-sam.md:969-975` | `lib.rs:15` (crate is `no_std` outside tests, no `GlobalAlloc` yet); `arena.rs:6962` (`pop`), `:7011` (`ts_pop`) | crate-level `#![cfg_attr(not(test), no_std)]` | `arena_test.rs:9540` `pop_and_ts_pop_disagree_on_null_in_the_upstream_direction`, `:9579` `ts_pop_retires_an_owned_grant_and_rejects_a_foreign_pointer` | landed |
| ARENA-23 | A `Run`/`Window`/`Direct` carries no `Send`/`Sync` impl unless this lane justifies who may hold it under which token | Should | Partial fit - decision still open | no upstream analogue (C++ has no such type system rule); our constraint `docs-sam/fibmalloc-arena-plan-sam.md:976-978` | `runs.rs` (no `unsafe impl Send/Sync` found there); `fibmalloc-core/tests/gate_test.rs:85` marks only the gate types | n/a | `fibmalloc-core/tests/gate_test.rs:85` `gate_and_tokens_are_send_and_sync` | open design question, not a defect |
| ARENA-24 | `resize` is the single triple-nesting site and its seven return paths behave as upstream, including `keep` defaulting to the widest preserve | Must | Partial fit - code present, uncommitted at this snapshot; the deepest chain is not the one the plan names | `arena.hpp:1185` (`keep = ~usize{}`), gate `:1187`, returns `:1188`, `:1190`, `:1193`, `:1202`, `:1209`, `:1213`, `:1216`; `:1188`->`:957`->`:985`->`:830`->`:938` chain; `arena.hpp:958` is the other way to nest | `arena.rs:7142` `pub fn resize` (**uncommitted**, `git status` shows `M fibmalloc-core/src/arena.rs`), `arena.rs:7151-7152` (disjoint-field destructuring), `:6753` `push`, `:6560` `allocate`, `:6455` `boot` | `REDZONE = false` (`config.rs:140`, assert `:402`) - the `:1195` conjunct const-folds away, documented at `arena.rs:7167-7171`; `LAUNDER` (`config.rs:269`) | `arena_test.rs`: **MISSING**; planned §9.7 (plan `:868`-`:873`) | in flight; row is stale by design until the U10 commit lands |
| ARENA-25 | The heap-inspection surface stays truthful: a read-only version-2 `FIBI` descriptor in `.micron.fibmalloc` plus a relocated `.micron.fibmalloc.roots` section | Could | Gap (deferred, by design) | `README.md:208`; `src/inspect.hpp:120` (`.micron.fibmalloc`, `gnu::used, gnu::retain, gnu::section`), `:122` (`.micron.fibmalloc.roots`); `__ins_probe` friendship `arena.hpp` / `mpsc_free.hpp:47` | no `inspect.rs`; local phase table `README.md:37` ("7 `inspect.rs` with generated offsets - not started") | n/a | **MISSING** (no inspection-offset test exists to run) | deferred; **our docs overstate it**, see §9 |
| ARENA-26 | ABI surface: weak C entry points (`malloc`, `free`, aligned family) and the `__boot_abcmalloc` worker hook exist and interpose | Could | Gap (phase 5, not started) | `README.md:30` (features bullet), `:296` (the weak export list), `:287` (`extern "C" void __boot_abcmalloc()`); `src/malloc-c.hpp:32-33` ("weak definitions let all translation units share the same entry points", `__attribute__((weak, used, retain))`), `:35-36` | none: verified zero `no_mangle`, zero `extern "C"` definition, zero `GlobalAlloc` in `fibmalloc-core/src/`; local statement `README.md:39-41` | n/a | `tests/abi/` upstream fixtures have no Rust counterpart; **MISSING** | not started |
| ARENA-27 | Concurrent soak coverage: multi-worker churn where every live block migrates across arenas (the property `abcmalloc_soak_mt_realloc` targets) | Should | Gap | no prose spec; `README.md:388` ("both 16-worker tests"), `:389` ("The single-thread soak uses the operation cap"), `:386` (`ninja abi` covers "provisioning and remote free"); test source `tests/rigor/abcmalloc_soak_mt_realloc.cpp:12-16`, `:215` | none; local phase table `README.md:36` (phase 6: "soak / concurrency / RSS-reclaim - not started") | `MULTITHREAD_SAFE` (`config.rs:155`) | **MISSING** (and unbuildable as a race test until U12 lands) | planned phase 6 |

## 6. Coverage summary (this draft, 2026-12-21)

Counts are mechanical, from §5: `awk '/^## 5\./,/^## 6\./' docs-sam/fibmalloc-requirements-traceability-sam.md | grep -c '^| ARENA-'`.

| Metric | Count | Notes |
|---|---|---|
| Rows | 27 | arena lane only; not the whole crate |
| Must / Should / Could | 18 / 7 / 2 | our reading; the user has not confirmed a priority yet |
| Rows with a requirement source coordinate | 27 | each points at an upstream line or README line the author opened |
| Rows naming an absent Rust symbol | 8 | ARENA-06, 07, 11, 13, 21, 25, 26, 27. ARENA-24's `resize` exists but is uncommitted |
| Rows naming at least one `arena_test.rs` test with a line number | 14 | ARENA-02, 03, 06, 07, 09, 10, 12, 14, 16, 17, 18, 19, 20, 22. The other 13 (ARENA-01, 04, 05, 08, 11, 13, 15, 21, 23, 24, 25, 26, 27) name none there; of those, 06 and 07 name a test that covers a different function |
| Rows whose only coverage is another module's test or a const assert | 7 | ARENA-01, 04, 05, 08 (layout), 15, 19, 23 - `gate.rs`, `tests/gate_test.rs`, `tests/mpsc_test.rs`, or a `const _: ()` block |
| Rows carrying `MISSING` for an untested half | 12 | ARENA-01, 06, 07, 08, 11, 13, 14, 21, 24, 25, 26, 27 |
| Rows with no two-thread test anywhere | 10 | ARENA-01, 02 (arena level), 04, 06, 08, 11, 13, 16, 27 plus ARENA-12's race half; `thread::spawn` occurrences in `arena_test.rs` = 0 (measured) |
| Permanent profile skips | 2 | ARENA-20 (`reclaim_subtree`), ARENA-15 (single-thread profile). ARENA-21 is what would make them auditable, and ARENA-21 is MISSING |
| Rows sign-off complete | 0 | nothing here has been reviewed |
| Rows the user must rule on | 5 | ARENA-03, 04, 11, 15, 25 (see §9) |

## 7. What this matrix is not

- **Not a unit ledger.** `scripts/arena-ledger-sam.sh` and the U1-U12 tables
  (`docs-sam/fibmalloc-arena-plan-sam.md:731`-`:744`) answer "has this name landed"; this answers "is this
  requirement designed, configured, tested".
- **Not test-authored.** Test names were read out of `arena_test.rs` as they exist today; the planned tests in
  plan §9 (`:785` onward) are cited as plan sections, not as results.
- **Not stable against the working tree.** `arena.rs` is held by another agent. `arena.rs:6696`, `:7142`, and
  the six `gate.acquire()` coordinates were read once from a snapshot at HEAD `dc34129` plus uncommitted work,
  and they will move.
- **Not upstream's vocabulary.** U1-U12 exist only in our plan; `grep -rInoE '\bU(1[0-2]|[1-9])\b'` over
  upstream returns 0 hits (`docs-sam/fibmalloc-unit-map-sam.md:115`). The `ARENA-nn` IDs are new here; the
  single-letter `A/B/C/D/F/R/T-nn` IDs already mean *C++ test files* in
  `docs-sam/fibmalloc-test-invariants-sam.md` (heading `:114`, table from `:118`) and are deliberately not
  reused.

## 8. Fit-gap sketch (effort, for the same review)

Sized against the substrate that already exists, not from scratch.

| ID | Resolution | Effort | Risk | Owner |
|---|---|---|---|---|
| ARENA-21 | Write the §9.11 skip marker in `arena.rs`; add a test that greps for it | S | Low | arena lane |
| ARENA-06, 07 | Land U11 (`freeze`, `reset_page`) then the two worker lifecycle bodies; build §9.8 | L | Medium: needs the `Exclusive` refusal path simulated, per plan `:879`-`:883` | arena lane |
| ARENA-08, 11, 13 | Land U12 (eight names) plus §9.9, including the `Budget == 2` case; settle the 64-vs-2 question with the user first | L | High: this is where the only genuine races live | arena lane |
| ARENA-01, 02, 12, 16, 27 | Add real `thread::spawn` coverage under `test_lock`, then a soak shape | M-10 | Medium: flake risk on 2-cpu guard hosts | test lane |
| ARENA-24 | Finish U10 commit and the §9.7 matrix | M | Low | wolf |
| ARENA-25 | Phase 7 `inspect.rs` with generated offsets | L | Medium: offsets must survive `repr(C)` audit | later phase |
| ARENA-26 | Phase 5 `fibmalloc-abi` weak symbols + `GlobalAlloc` | M | Low | later phase |
| ARENA-03, 04, 15 | No build: these need a *decision* (accept the deviation and record it in `PORTING` notes, or restore upstream's scope/arms) | S | High if left implicit | user |

## 9. Open disagreements this draft records rather than resolves

1. **`at most 64 items per drain`** (`README.md:208`) vs `drain_remote<2>` on the poll path
   (`arena.hpp:1491`, cadence at `arena.hpp:45`, `:1489-1494`). Both are upstream. This draft treats the
   README as the intent and the `<2>` as a scoped poll budget, and says so instead of picking silently.
2. **No upstream epoch mechanism.** The word appears nowhere in upstream `src/` (verified: `grep -rn -i epoch src/`
   is empty, and `arena.hpp` has 15 `__gate` references with 0 `epoch`); retirement is quarantine plus the
   `retire` bitmap (`arena.hpp:21`, `:815-818`; `fib_runs.hpp:95`). Where our docs say "epoch/retirement"
   (`../STATE-RUST-PORT-sam.md:436`, the row headed "Retirement"), the upstream half is `retire`, and "epoch" is a
   soak-test term
   (`tests/rigor/abcmalloc_soak_mt_realloc.cpp:12`).
3. **Gate scope narrowing.** `arena.hpp:957` holds one owner across `push` including its `allocate` tail
   (`:985`); `arena.rs:6765` releases before `allocate`, which re-acquires (`arena.rs:6560`, comment
   `:6764`). Documented in code, not yet signed off, and the reason (a token cannot straddle `&mut state` and
   `&gate` without the destructuring shown at `arena.rs:7151`) belongs in the porting notes, not only in a
   line comment.
4. **Concurrency-line counts are method-dependent, so they should carry their pattern.**
   `../STATE-RUST-PORT-sam.md:412`-`:413` says "counts to treat as approximate: `arena.hpp` ~69 concurrency-related
   lines by keyword, `fib_runs.hpp` ~5, `malloc.hpp` ~4", and the table at `:400`-`:407` repeats ~4 and ~5. My
   greps of the same files: `arena.hpp` 139 lines on a broad term list / 90 on a narrow one (the `atom::`+`__gate`
   marker set gives 29); `fib_runs.hpp` 6 (marker set 4); `malloc.hpp` 26 on the narrow list (marker set 1). The
   `malloc.hpp` gap is the largest, because owner-lookup dispatch sits on nearly every entry point
   (`malloc.hpp:47`, `:70`, `:91`, `:111`, `:282`, `:343`, `:487`, `:561`, `:658`). The table at `:401` also lists
   owner scopes as `:893`, `:904`, `:915`, `:938`, which is 4 of 12 (`arena.hpp:893`, `:904`, `:915`, `:938`,
   `:957`, `:1070`, `:1093`, `:1100`, `:1113`, `:1120`, `:1187`, `:1442` - verified 12; plus `exclusive` at
   `:1261`, `:1299`, declaration `:859`, total `__gate` hits 15). Either drop the counts or state the grep
   alongside them. Note also that `STATE-RUST-PORT-sam.md` is an untracked file at workspace level that was
   being rewritten while I worked: its line numbers for these claims moved twice (they were `:235`/`:242`/`:249`
   earlier, `:316`/`:323`/`:330` mid-session, `:405`/`:412`/`:419` at the time of writing), so cite its section
   heading (`### 6.1`/`### 6.2`) rather than trusting these numbers a day later.
5. **The non-hot path has no variant build.** Plan `:838`-`:840` proposes `REDZONE` (`config.rs:140`) as the
   cheapest switch to flip for §9.4's second run. Nothing of the kind exists: `arena_test.rs:368`
   `profile_gates_this_unit_depends_on` asserts `HOT_ENABLED` (`arena_test.rs:381`) and no test builds the
   false arm. The same test's comment (`arena_test.rs:375-379`) also explains why it cannot pin `!RUN_BATCH`,
   because the `--all-features` stage (`scripts/run-gates-sam.sh:327`, comment at `scripts/run-gates-sam.sh:322-325`) must compile the
   batch magazine. So both halves of that plan note are still intentions.
6. **Ledger drift.** Plan `:746`-`:747` records "57 of 74" at 7918341; `docs-sam/fibmalloc-unit-map-sam.md:260`
   records 58 on the working tree; `scripts/arena-ledger-sam.sh` on this tree prints **58 of 74, 16
   remaining** with `resize` absent. The plan figure is a commit-time snapshot and `resize` exists only as an
   uncommitted change.
7. **The inspector is deferred honestly in one place and not in another.** The local phase table is correct:
   `README.md:37` says phase 7 `inspect.rs` is "not started", and
   `docs-sam/fibmalloc-rust-port-design-sam.md:104` is titled "Decision: defer the ELF inspector, and never
   hardcode its offsets". But `docs-sam/fibmalloc-buddy-tree-and-runs-sam.md:1361`-`:1363` states `#[repr(C)]`
   obligations in the present tense for "the `FIBI` descriptor and the shared-memory inspector" when no
   descriptor exists, and `docs-sam/fibmalloc-test-invariants-sam.md:854` already promises a ported test named
   `inspector_descriptor_offsets`. Nothing has been built or run for it, and no versioned `FIBI` v2 layout has
   been chosen for Rust (upstream's is `inspect.hpp:120`-`:124`). See ARENA-25.
8. **A requirement-ID measurement quoted for the "no RTM" finding is wrong.**
   `../STATE-RUST-PORT-sam.md:419` says `REQ-nn`, `FR-nn`, `R-nn` appear 0 times across the 17 docs. Two of the
   three are true: no `REQ-`/`FR-` form exists anywhere in the local docs (the only regex hits machine-wide are
   `UTF-8`, `ABC-11`, `BCP-47`, `AVX-512`, `N-15`). But `R01`-`R18` do exist, as rigor *test-file* labels in
   `docs-sam/fibmalloc-test-invariants-sam.md` (heading `:114`, table `:118`), alongside `C01`-`C06`,
   `F01`-`F18`, `T01`-`T16`, `A01`-`A10`, `B01`-`B14`, `D01`-`D05`. They are not requirement IDs, so the
   conclusion ("no RTM") stands, but the evidence line does not. That is why this draft uses `ARENA-nn`.
9. **The plan's "remaining 17" list enumerates 16 names.** `docs-sam/fibmalloc-arena-plan-sam.md:746`-`:750`
   states "57 of 74 names, 17 remaining" and lists them: `adopt_worker arena consume drain_inbox drain_remote
   freeze launder maybe_drain poll_remote pop_overflow reclaim_subtree release_worker_cache remote_drain
   remote_push reset_page sync_remote` = 16 entries, while `resize` is named **inside** that list (`:749`) and
   again **outside** it (`:750`, "U10 (`resize`)"). Measured: HEAD `dc34129` has no `fn resize`
   (`git show HEAD:fibmalloc-core/src/arena.rs | grep -c 'fn resize'` = 0), and the ledger on this working tree
   prints 58 of 74 with `resize` in the gap list. So the count 17 is right and the enumeration is the row that
   is off by one.
10. **`resize`'s nesting depth is described two ways.** Plan `:844`-`:847` calls `resize` (`arena.hpp:1187`)
    "the only triple-nesting site" and gives the chain `resize` -> `push` (`:1188`/`:1211`) -> `boot`
    (`:830` via `allocate`). Read against the code, `:1188` is the null-pointer arm, which calls `push` **before**
    `resize`'s own owner scope opens at `:1187` - so that call is a first acquisition, not a nesting. The chain
    that does nest three deep is `:1187` -> `:1211` (`push`, gate at `:957`) -> `:985` (`allocate`) -> `:830`
    (`boot`, gate at `:938`). Both statements can be found in our docs; this row cites the second. Flagged
    because it is the exact claim ARENA-24 rests on, and because the Rust `push` releases its token before
    `allocate` (ARENA-03), which makes the question a live one rather than a historical note.
