# Implementation status detail (internal view)

Extracted from the README 2026-12-21 06:05, because this level of detail is for whoever is porting or auditing,
not for a user deciding what the library can do. The user-facing progress view is the capability dashboard in the
repo README and in `../../README.md`. This file keeps the phase/unit accounting verbatim from the old README, so
nothing recorded there is lost - only relocated.

## Status

Ported in phases, each gated before it is committed. The phase list is defined
in `docs-sam/fibmalloc-rust-port-design-sam.md` §12.

| Phase | Scope | State |
|---|---|---|
| 1 | `config.rs`, `topology.rs`: compile-time Fibonacci topology, riscv64 config profile | done, byte-parity with upstream confirmed, rlib footprint proven |
| 2 | `tree.rs`: runtime Fibonacci buddy tree (`track`/`insert`/`erase_buddy`/`init`/`take`/`release`) | done, `no_std`, zero `unsafe` |
| 3 | `va.rs`, `region.rs`, `sync.rs`, `runs.rs`: VA reservation, address translation, radix index, runs, windows, direct allocations, cached-slot magazines, size-class table | done: `37aca96` + `444da02`, first `unsafe` in the port |
| 4 | `arena.rs`, `mpsc.rs`, `gate.rs`: guard pages, per-worker arenas, owner inbox, remote free path, reclaim | in progress, see §Phase 4 below |
| 5 | `GlobalAlloc` and the `fibmalloc-abi` C symbols | not started |
| 6 | Invariant test suite, then soak / concurrency / RSS-reclaim | not started |
| 7 | `inspect.rs` with generated offsets | not started |

There is **no working allocator yet**: nothing implements `GlobalAlloc`, and no
`malloc` symbol is defined anywhere in the crate (verified: zero `no_mangle`,
zero `extern "C"`, zero `GlobalAlloc` in `fibmalloc-core/src/`). Phases 1 to 3
are the data structures underneath it; phase 4 is the arena those structures
serve. The arena's own entry points have landed, plus U8a's `pop` and `ts_pop`,
U8b's queue primitives, and U9's foreign/const queries; what remains of phase 4
is the queue drain, the inbox path, and the remote side.

The phase 4 lane splits `U8` the same way `U7` split, and for the same reason: some bodies are realizable now
and some call into U12. U8a took the six `pop`/`ts_pop` declarations, which delegate straight to `release`.
U8b took `push` and its four helpers: each reaches a run via `run_at(range, p)` (`arena.hpp:666`), composable
from `window_of` (`arena.rs:6275`) plus `run_at` (`arena.rs:4683`).
Only `launder` (`sync_remote`) and `__maybe_drain` (`__remote_drain`) wait on U12, and neither was stubbed.

`va.rs` sits in Phase 3 rather than 4 because region lookup cannot be separated from it: `__fib_lookup`
(`fib_region.hpp:112`) reads the reservation base on every pointer, so the address map needs the reservation
to exist before any region can be published.

`runs.rs` is one file, not the three the plan named. Upstream's `fib_runs.hpp` is one header because the types
mutually reference each other's storage - a run points at its window, a window contains an array of runs, a
magazine points at a run - so splitting them would force `pub(crate)` onto fields that should stay private.

## Phase 4: what is landed and what is not

Phase 4 is tracked as units because `arena.hpp` is 1,565 lines and lands in pieces. Each unit is ported,
tested, and mutation-swept before the next.

**Landed:**

* `gate.rs` (515 lines) - `fib_gate.hpp`: the owner/borrower gate, `Owner`, `Exclusive`.
* `mpsc.rs` (596 lines) - `mpsc_free.hpp` in full: the bounded multi-producer / single-consumer free ring,
  `push`/`pop`/`ready_at`/`maybe_nonempty`/`drain`/`drain_snapshot`. Wired into the arena as
  `ArenaState::inbox` (`arena.rs:941`, a `MpscFreeQueue<64>`, size proven to be 4,224 bytes by an
  assertion at `arena.rs:7161`).
* The arena state and its window machinery: `ArenaState` with the full declared field set, `prepare_window`,
  `advance_window`, `sync_ranks`, `untrack_window`, `discard_window`, `evict`.
* The free queue's address side: `Arena::push`, `ArenaState::hot_pop`, `ArenaState::hint_pop`,
  `ArenaState::pop_known`, `ArenaState::containing_block`, landing in `912bb8b`. `push` takes the hot slot or a
  `recent[]` magazine before falling back to `allocate`, and `hint_pop` hits a grant through the page-to-run hint
  table. The inbox is still inert: no landed function pushes to or drains it, because the remote driver (`consume`,
  `drain_inbox`, `sync_remote`, `pop_overflow`, `__remote_push`) is not here.
* The const/foreign queries: `ArenaState::size_of_alloc`, `shared_size_of_alloc`, `present`, `is_valid_block`,
  `has_provenance`, `total_usage`, `total_usage_of_class`, `available_buffer`, plus the private `const_owner` helper,
  landing in `7918341`. All take `&self` and use their pointer argument as an address only (owner identity, page
  division, range subtraction), which is what lets a foreign thread read a shared arena through them without an
  `Owner` token.
* The allocator entry points: `Arena::allocate`, `Arena::release`, `Arena::boot`, `Arena::release_spare`,
  landing in `e19f148` and `6d822ad`.
* Run list and reclaim machinery: `unlink_run`, `list_run`, `can_reclaim`, `reclaim_for`, `reserve_run`,
  `take_parked`, `park`, `spill_hot`, `store_slot`, `vacate_slot`, `release_run`, `release_run_for`,
  `publish_run`, `new_small`, `drop_spare`, `purge`, plus `take_slot`, `cache_slot`, `cache_whole`, `small`.
* Addressing, classification and grants: `bin`, `whole`, `temporal_key`, `run_at`, `run_at_shared`, `extent`,
  `hint_index`, `remember_hint`, `window_of`/`direct_of` region narrowing, `account`, `dedicated`, `drop_direct`.
* `arena_test.rs` (10,300 lines) as a separate module, rather than a `#[cfg(test)] mod tests` inside
  `arena.rs`.

**Not landed**, measured by name-matching upstream's member functions against `arena.rs`: **57 of the 74**
non-diagnostic functions in `arena.hpp` exist here. Reproduce with `scripts/arena-ledger-sam.sh`, which prints
the denominator, the landed count and every gap name. (93 two-space-indented top-level lines carry a paren, 6 of
them data or deleted operators (`:34`, `:39`, `:61`, `:83`, `:862`, `:864`); 87 lines give 78 distinct names once
the `pop`, `ts_pop` and `freeze` overloads collapse, and 74 after the 4 in `#if defined(ABCMALLOC_DOCTOR_HELP)`.
The denominator counts *names*, not declarations: the collapsed overloads are separate upstream functions, so
the real gap is larger than 17 by however many overload sets what remains still lacks.
The 17 remaining names, in full: `resize` (U10); `freeze`, `reset_page` (U11); `consume`, `drain_inbox`,
`drain_remote`, `sync_remote`, `pop_overflow`, `__remote_push`, `__remote_drain`, `__poll_remote` (U12);
`launder`, `__maybe_drain` (the two U8 members whose bodies reach `sync_remote` / `__remote_drain`);
`__adopt_worker`, `__release_worker_cache` (U7 tail); `reclaim_subtree` (U3b, `SUBTREE_RECLAIM` is off);
and `__arena()`, which is upstream-`= default` and needs no body. U9's eight const/foreign queries are off this
list: they landed in `7918341`. The allocator entry points are also not in it: `allocate`, `release` and `boot`
landed in `e19f148` and `6d822ad`, U8a's `pop`/`ts_pop` took the 42 to 44, U8b took the 44 to 49, and U9 took
the 49 to 57.

U8b took five names off that list, `push`, `__hot_pop`, `__hint_pop`, `__pop_known` and `__containing_block`, and
all five were single declarations upstream (`arena.hpp:955`, `:989`, `:1010`, `:1027`, `:1048`), so unlike the
`pop` set there is no overload set still hiding behind a landed name. Two adjacent queue functions are still gaps
because they reach U12 rather than because they were forgotten: `launder` calls `sync_remote` and `__maybe_drain`
calls `__remote_drain`, and both are left unbuilt rather than stubbed, so `push` carries a `LAUNDER` arm that is
compile-time dead under the pinned `config.rs:459` and debug-asserts if that pin ever flips. `freeze` stays a gap
for a related reason: hand-setting `frozen` in a test violates `release_run`'s tracked-state invariant, so it
needs the reclaim path that owns that state before it can be tested honestly.

The anchor on this section deserves a note, because it had gone stale before this correction, and the way it
went stale is worth recording. `12ceefc` wrote "Current state as of `9deb4c3`" at a time when the page also read
"29 of the 74" and listed `cache_slot`, `take_slot`, `small` and friends among the *gaps*. That was true: at
`9deb4c3` those functions did not exist anywhere in the crate, and the measured ledger there is 29. Later
commits moved each one from gaps to landed and raised the count, 29 to 33 at `a9494d5`, 34 at `e6976f6`, 36 at
`be96679`, and no commit moved the anchor with them. So by `76a6167` the header named a commit that did not
contain work the same page listed as landed. The ledger and the Landed list were kept current; only the anchor
went stale, which is the failure mode of naming a commit in prose: it asserts that the commit *is* the state
described, and nothing checked it. `scripts/arena-ledger-sam.sh` is the partial remedy: the ledger number is now
reproducible, so a stale count can be caught by running it. The anchor is still hand-maintained.

Note what that list is *not*: `large`, `idle_direct`, `retired_direct` and `direct_cache` are data members, not
functions, and they did land as part of `ArenaState`. Reading `__fib_direct *large{}` as an entry point would
make the gap look smaller than it is, so the function ledger deliberately counts declarations only.

The ordering consequence, re-read from the call graph now that U8b and U9 have landed: **`mpsc.rs` being done
is not the same as the remote free path being done, but the reason is not missing primitives any more.** The
arena-side drain starts at `consume` (`arena.hpp:1381`), and every one of its callees - `__hot_pop`, `__hint_pop`,
`__pop_known`, `release` - is now here. What keeps the remote batch (U12) unbuilt is a set of design couplings, not
a dependency the primitives cannot satisfy. First, the coupling runs *both* ways: no U12 body calls a U11 member,
but `reset_page` (U11, `arena.hpp:1297`) calls `sync_remote` (U12) at `arena.hpp:1308`, so U12 cannot be exercised
through the freeze lane until U11 lands, and the plan sequences `U12 after U11` for that reason. Second, U12's
done-when is a two-thread stress (§9.9) that asserts `pending` returns to zero and the `overflow_head`/`overflow_tail`
list drains self-consistently, so `__remote_push` and `drain_inbox` have to land together with that test or not at
all. Third, `launder` and `__maybe_drain` reach `sync_remote` / `__remote_drain` and are left absent rather than
stubbed. So a reader must not take "mpsc landed, primitives landed" as "handoff works": the queue and the free
path exist, the remote driver does not, and none of the remaining names was fake-filled to close the count.
