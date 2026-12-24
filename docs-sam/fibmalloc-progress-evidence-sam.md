# Progress evidence per capability row

The workspace README capability dashboard scores 14 promises on four gates - mechanism, entry point,
scenario, breadth - and deliberately carries **no citations and no evidence prose**: a README is for how
to use and test the library and what stands where. This file holds the two evidence columns that belong
to each row, moved out verbatim so nothing was rewritten on the way here.

Stamped 2026-12-24 00:27Z from the workspace README as it stood at 167 lines. The scores themselves, and
the arithmetic behind the mean, live in `docs-sam/team-file-status-sam.md` (the per-lane board) and in
`../../STATE-RUST-PORT-sam.md`; this file is the per-promise witness, and it is in the citation screen's
corpus, so every coordinate below is range-checked by `fib-citation-sam`.

- **1 - allocate `n` usable bytes**
  - *Where it surfaces:* `Arena::allocate`; level-1 matrix `tests/uc01_sizes_test.rs` (7 cases: full ladder aligned/disjoint/writable, whole precise tier, edge triples, refusals, extent, spacing, per-arm bucketing) + ALLOC sweep `killed=13 bad=0` <mark>(21:02Z)</mark>
  - *What closes it:* the public entry point; <mark>B was ½ on "no level-1 matrix, no mutation sweep" - both measured false: `uc01_sizes_test.rs` landed 01:57 (`328f220`), before the 05:52 note that cited its absence, and a hand-authored ALLOC round now covers the dispatch arms that no generated round touched (none of `n == 0`, `usize::MAX >> 1`, `!self.boot()`, `small/whole/dedicated`, `CLASSES_BY_SIZE`, `standby`, `cadence & 31` appears in `mutate_rounds.rs`) - so B clears: 14 mutants, 13 killed, the lone survivor is the provable `n == 0` extent equivalence, and the two cases left unlabelled on purpose (boot polarity, rank truncation) both died</mark>
- **2 - free it**
  - *Where it surfaces:* `Arena::pop` / `ts_pop`; level-0 scenario `tests/uc_slice_test.rs` (`4a3306c`, 13 pop/ts_pop assertions across 8 UC cases: double-free, foreign-free, null polarity, churn) + 47 `release_`/58 `pop_`-substring unit tests + FREE sweep `killed=31 survived=4 bad=0` <mark>(23:33Z, and re-run under `FIBMALLOC_MUTATE_PROFILE=release`, finished 02:08Z: identical verdicts on all 35 mutants, so the result is not profile-specific; the one kill annotated as a dev-only OOB panic was measured false, the array bounds check fires in both profiles - this confirms row 2's breadth, it does not raise the score)</mark>
  - *What closes it:* entry point, drop discipline; <mark>B was ½ on "no level-1 matrix, no mutation sweep". Auditing each half: the *matrix* claim is still TRUE - `uc_slice_test.rs` is level-0 (its own header: "thin and tall"), and there is no free-specific level-1 file (correcting the earlier summary, which had wrongly called it level-1); the *sweep* claim was true and is now closed. B clears on the sweep plus 7 new unit tests, the same basis as row 4, which cleared B with no level-1 matrix: 35 mutants over `release`/`pop`/`ts_pop`, four provable equivalences (`scrub value dropped`, `size source flipped`, `ts_pop null guard dropped`, `huge tombstone dropped`), seven gaps each killed by a dedicated new test</mark>
- **3 - grow a block, keep its bytes**
  - *Where it surfaces:* `Arena::resize` (committed `4cdd788`); level-1 matrix `uc02_realloc_test.rs` (6 `keep` values incl. above-`old`, `usize::MAX`; neighbour isolation `growing_one_block_never_tramples_another`) + 16 unit cases + <mark>`tests/resize_exhaustion_sam.rs` (degradation)</mark> + RESIZE sweep `killed=9 bad=0` <mark>(19:24Z)</mark>
  - *What closes it:* entry point; <mark>B was ½ on "no test for a grant *failing* from real window exhaustion" - measured false, so B now cleared: a drained reservation does not fail a grow, `region::back` degrades to an out-of-reservation map (`region.rs:420`-`:457`, the `carve_reserved` leg returning null) and `WINDOW_LIMIT` (9) only gates discarding (`arena.rs:2313`), so `resize_exhaustion_sam.rs` pins the real branch at region and grow altitude</mark>
- **4 - shrink a block in place**
  - *Where it surfaces:* same, in-place arm; `every_class_edge_shrinks_in_place_and_keeps_its_prefix` is 22 tier edges, the 43-step up/down `boundary_walk_...` covers shrink with `keep == usize::MAX`, and `resize_at_exact_old_...` pins the `n == old` boundary the sweep needed
  - *What closes it:* entry point; B cleared 14:52Z - the arm is the only shrink exit and every guard exit has a named test, `shrink: n < old` is killed in dev *and* release, and the frozen/redzone rewrite is const-folded dead (`config.rs:402` asserts `!REDZONE`) so no reachable path is untested. Upstream `arena.hpp:1185`-`:1217` has seven `return`s and this port exits six ways (five `return`s plus the tail expression), the missing one being `arena.hpp:1202` inside the dead `if constexpr`
- **5 - zeroed allocation (`calloc`)**
  - *Where it surfaces:* metadata zeroing only
  - *What closes it:* zeroed-grant path + entry
- **6 - aligned allocation (the 5 C entry points)**
  - *Where it surfaces:* emergent from class grants (UC-07)
  - *What closes it:* aligned family + release pair
- **7 - heap introspection (`musage`-style)**
  - *Where it surfaces:* `ArenaState` queries
  - *What closes it:* snapshot-diff rewrite of UC-06 (RTM: false green), per-class parity, free-function entry
- **8 - pre-warm a worker before a hot loop**
  - *Where it surfaces:* `Arena::boot` only
  - *What closes it:* budgeted provisioning
- **9 - hand the memory back (teardown)**
  - *Where it surfaces:* `Arena::teardown` plus `impl Drop for Arena`; UC-09 asserts the memory comes back. The mechanism ledger stays 58 of 74 after this, because it matches `fn name(` and upstream's `~__arena()` normalises to the name `arena`, which a Rust `impl Drop` does not produce
  - *What closes it:* an advertised entry point, then a case matrix and mutation sweep
- **10 - free from another thread**
  - *Where it surfaces:* inbox field, 0 call sites
  - *What closes it:* remote driver + concurrency contract
- **11 - be the process allocator (`GlobalAlloc`)**
  - *Where it surfaces:* nothing
  - *What closes it:* product decisions below
- **12 - replace `libc` symbols for C programs**
  - *Where it surfaces:* nothing
  - *What closes it:* the C ABI decision
- **13 - batch allocate (`balloc` family)**
  - *Where it surfaces:* `Arena::push` primitive
  - *What closes it:* batch family + profile coverage
- **14 - hardening (redzones, laundering)**
  - *Where it surfaces:* nothing
  - *What closes it:* descope-or-port decision
| Layer | Progress | Reproduce |
|---|---|---|
| Mechanism (internals ported) | **78 %** | `bash rs-fibmalloc/scripts/arena-ledger-sam.sh` -> 58/74 names |
| Capability (promises half-shipped) | <mark>**33 %**</mark> | mean of the rows above <mark>(exact 33.04)</mark>; re-scored 11:40Z for rows 3-4 after the level-1 matrix and the RESIZE sweep, from 27 %; row 4's B cleared 14:52Z to 75 (mean 29.46 to 30.36); row 3's B cleared 19:24Z to 75 after the exhaustion claim was measured false (mean 30.36 to 31.25); row 1's B cleared 21:02Z to 75 after both halves of its recorded reason were measured false (mean 31.25 to 32.14); <mark>row 2's B cleared 23:33Z to 75 on the FREE sweep + 7 unit tests (no level-1 matrix, like row 4): the sweep claim was true and is closed, the matrix claim was and remains true (mean 32.14 to 33.04)</mark> |
| Product (a usable allocator) | **0 %** | `grep -rn "no_mangle\|GlobalAlloc" rs-fibmalloc/fibmalloc-core/src/` -> comment only |

The scenario column is real, not aspirational: `rs-fibmalloc/fibmalloc-core/tests/uc_slice_test.rs` runs 8
green user-level slices (allocate / grow / shrink / foreign-refusal / zero-null / usage / alignment / churn)
as measured 05:51. The three layers disagree because phases 1-4 built the machine under the API; the product
decisions that convert it live in `API-SPEC-sam.md` §3.2 (C ABI scope, per-thread arena resolution,
`Send`/`Sync` contract, descoped capabilities) and they are the owner's to make.
