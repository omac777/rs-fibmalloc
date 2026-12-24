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
  - *Where it surfaces:* ~~metadata zeroing only~~ `Arena::push_zeroed` (`fibmalloc-core/src/arena.rs:7516`, zeroing pass at `:7547` on the slice form, was `:7543` on the raw `write_bytes`) reached from `alloc_zeroed_in` (`fibmalloc/src/lib.rs:325`), which the `Allocator::alloc_zeroed` (`fibmalloc/src/lib.rs:606`) and `Heap::alloc_zeroed` (`fibmalloc/src/lib.rs:775`) entries both delegate to, so `calloc` inherits it <mark>(`7d5f6c3`, `42884ea`)</mark>; level-0 scenario `uc10_zeroed_grant_is_cleared_across_its_committed_extent` in `fibmalloc-core/tests/uc_slice_test.rs:399`, which enters at `Arena::push_zeroed` with no facade in the path, plus `fibmalloc/tests/uc10_calloc_sam.rs` <mark>(`c1aa505`)</mark> <mark>[16:47Z, dromedary: that facade file proves `E`, not `S`; this dashboard's own rule is that a facade test does not become a level-0 scenario, so an earlier stamping of this row credited `S` to the wrong altitude. The core test is the one that carries it, and it arrived after that stamping.]</mark> + level-1 `fibmalloc/tests/uc10_calloc_matrix_sam.rs` (6 cases, measured 6 passed 0 failed) <mark>(`bcb6843`)</mark> + six ZEROED sweeps <mark>(19:45Z, both profiles, on library commit `aaa1afe`. dev: 24 judgments, 24 kills, 0 survivors - zeroed 5/0, facade 5/0, edge 2/0, scenario 5/0, width-core 2/0, core-matrix 5/0, bad=0, restored=yes each. release: 20/4, and the four survivors are two judgments through four batteries with a stated mechanism each, not four test gaps: the null guard survives because std gates `check_language_ub` on `ub_checks()`, which follows debug assertions, and `grant extent assertion reversed` sits inside a `debug_assert!` that a release build does not contain. miri round `zeroed-miri`: 1/0 through the Rust driver `fibmalloc-sam-tools/src/bin/fib-miri-sam.rs`, and the same mutant aborts under miri built with `--release` too.)</mark>
  - *What closes it:* ~~zeroed-grant path + entry~~ both exist, so B is what remains: <mark>B **cleared to ✓ at 19:45Z**. What held it at ½ was one real survivor, `null guard dropped`, invisible to every functional oracle because the raw `core::ptr::write_bytes(null, 0, 0)` the mutant reached stated an obligation nothing had to discharge. That is now closed as a code decision, not as an equivalence: the zeroing forms a `&mut [u8]` over the grant, which carries the non-null obligation, so the same mutant aborts in the debug runtime batteries (all 24 dev judgments kill, including the three rounds that sweep the guard) and aborts under miri with `constructing invalid value of type &mut [u8]: encountered a null reference`, run in the harness as round `zeroed-miri` through a Rust driver rather than by hand. Release runtime still survives it, for a stated reason - std gates the precondition on `ub_checks()`, which follows debug assertions - and miri covers that profile: the same mutant under `cargo +nightly miri test --release` aborts with the identical diagnostic, because the interpreter's reference validation is its own and does not depend on the build profile. That is recorded as a profile property, not re-scored away: `survived=4` in release is not converted into `Mutant::count_equiv`, which stays 0 across every round. The earlier withdrawal on this line (a miri probe credited with rejecting `write_bytes(null, 0, 0)`, which was really rustc's compile-time `invalid_null_arguments` lint) stays withdrawn; see `docs-sam/fibmalloc-test-harness-sam.md`, both row 5 sections. The honest limit on the credit: the kill was obtained by rewriting the code under test, so it evidences that the *shipped* shape is checkable, not that the old raw form was ever caught by anything. Scope: breadth now exists at core altitude - `fibmalloc-core/tests/uc10_zeroed_test.rs`, 7 cases - correcting the earlier note that the core had only a unit witness and a scenario, and it is measured in dev and release, not dev only. Re-measured with each round pinned to a single test target, the core scenario kills `clear one page of the grant` and `clear one byte past the grant` on its own (`zeroed-width-core`, 2/2 in both profiles), and the crust matrix does the same independently (`zeroed-edge`, 2/2, three named cases). A first pass at both rounds reported kills from the wrong battery: `cargo test` stops at the first failing *target*, so an unqualified filter let a lib witness fail first and the integration binary never ran. The tell is the `tests::` and `arena::arena_test::` prefixes in the kill names</mark>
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
  - *Where it surfaces:* `unsafe impl GlobalAlloc for Allocator` in `fibmalloc/src/lib.rs` (the four methods:
    `alloc`, `dealloc`, `realloc`, `alloc_zeroed`), with the inherent `Allocator::*` forms below them and an
    installed-for-real test plus a preload-verified test in `fibmalloc/tests/`. Was "nothing" before `24f562a`.
  - *What closes it:* a level-0 scenario definition for UC-11 (the spec has no process-allocator slice yet) and a
    systematic crust sweep across the four methods; `B` is ½ on the measured facade equivalences, not on a sweep
- **12 - replace `libc` symbols for C programs**
  - *Where it surfaces:* `fibmalloc-abi` as `cdylib` + `staticlib`, 13 `pub unsafe extern "C"` entries, the export
    manifest cross-checked against the definitions by test, and `LD_PRELOAD` interposition verified in
    `fibmalloc/tests/abi_interpose_sam.rs`. Was "nothing" before `24f562a`/`57248ca`.
  - *What closes it:* the same two gaps as row 11 at the C boundary: a level-0 scenario definition and a crust
    sweep across the remaining entries (four are killed, two are documented equivalences)
- **13 - batch allocate (`balloc` family)**
  - *Where it surfaces:* `Arena::push` primitive
  - *What closes it:* batch family + profile coverage
- **14 - hardening (redzones, laundering)**
  - *Where it surfaces:* nothing
  - *What closes it:* descope-or-port decision

**Entry points landed 05:06Z (facade/ABI pass).** The per-row lines above keep their pre-pass wording as history:
"what closes it: entry point" for rows 1-9 is closed, and it closed *at the crust*, which is why the scores moved
without any core promise changing. The spellings, measured at HEAD: `Allocator::alloc` / `alloc_in` and the
`malloc`/`calloc` ABI entries for row 1; `Allocator::dealloc` / `dealloc_in`, `free`/`cfree`, and `Drop` for row
2; `Allocator::realloc` / `realloc_in`, `Arena::resize` via `Heap::realloc` and the `realloc` ABI for rows 3-4, with
the in-place arm at `fibmalloc/src/lib.rs:402` and a same-address test on the public entry;
`alloc_zeroed` (`write_bytes` at `fibmalloc/src/lib.rs:560`, payload-all-zero asserted at `fibmalloc/src/lib.rs:984`)
plus `calloc` for row 5 **[16:24Z, dromedary: kept as the 05:06Z record of *where the entry points landed*, which is
what this paragraph is for; the coordinates inside it describe that build and are no longer accurate. The zero-fill
is now the core's, at `fibmalloc-core/src/arena.rs:7547` inside `Arena::push_zeroed` (`:7516`), reached through
`alloc_zeroed_in` (`fibmalloc/src/lib.rs:325`); `fibmalloc/src/lib.rs:560` is a blank line between the
`unsafe impl Sync for GlobalArena` (`:559`) and the `static GLOBAL_ARENA` declaration (`:561`), not a zeroing site,
and the all-zero assertion is at `fibmalloc/src/lib.rs:1066` in `alloc_zeroed_arrives_zeroed`, with the wider
whole-grant check at `:1029`/`:1052`. Row 5 above carries the current state.]**; `Allocator::alloc` with a layout (alignment is emergent: `grant_bytes` reserves
`size + TAG_SIZE + align` and `tag` rounds the payload up, so there is no `allocate_aligned` to name) and all
five C alignment entries for row 6; `Allocator::total_usage` (`fibmalloc/src/lib.rs:646`), `available_buffer` and
`malloc_usable_size` for row 7; `Heap::boot` for row 8 (`Allocator` deliberately maps nothing until first use, so
its E is the caller-visible pre-warm, not a hidden warm-up); `Arena::teardown` plus `impl Drop for Arena` for row 9
(`Heap` holds an `Arena` field so it returns memory by the same route - there is no `impl Drop for Heap`), and
`malloc_trim` at the C boundary - the last being partial, since it calls `Allocator::release_spare` and cannot
unmap a live reservation.

| Layer | Progress | Reproduce |
|---|---|---|
| Mechanism (internals ported) | **78 %** | `bash rs-fibmalloc/scripts/arena-ledger-sam.sh` -> 58/74 names |
| Capability (promises shipped, scored at the level of the promise) | <mark>**63 %**</mark> | mean of the 14 dashboard rows; history of the stamps, oldest first: 27 % at 05:52, 29 % at 06:01, re-scored 11:40Z for rows 3-4 after the level-1 matrix and the RESIZE sweep; row 4's B cleared 14:52Z to 75 (mean 29.46 to 30.36); row 3's B cleared 19:24Z to 75 after the exhaustion claim was measured false (mean 30.36 to 31.25); row 1's B cleared 21:02Z to 75 after both halves of its recorded reason were measured false (mean 31.25 to 32.14); row 2's B cleared 23:33Z to 75 on the FREE sweep + 7 unit tests (no level-1 matrix, like row 4): the sweep claim was true and is closed, the matrix claim was and remains true (mean 32.14 to 33.04, the last stamp this file carried); row 9 then scored `M✓ E✗ S✓ B✗` = 50 in the README, taking the mean to 36.8 (515 over 14, 20.5 of 56 exact) without this file being re-stamped, <mark>re-scored 05:06Z for the facade/ABI pass: entry point `✗→✓` on rows 1-6, 8, 9 and `½→✓` on row 7, rows 11-12 off 0, breadth `✗→½` on rows 5, 6, 11, 12 (mean 36.8 to 62.5 exact, 35.0 of 56; displayed 63 %)</mark> |
| Product (a usable allocator) | **50 %** | the surface exists and is verified as an artifact: `grep -rln "no_mangle" rs-fibmalloc/fibmalloc-abi/src/` and `grep -rln "impl GlobalAlloc" rs-fibmalloc/fibmalloc/src/` both hit, proven by execution (installed-for-real, LD_PRELOAD interposition). Held at half by measured non-consumption: scanning every `Cargo.toml` in the tree, the only dependency edge onto these crates is internal (`fibmalloc-abi` -> `fibmalloc`), so no binary builds against the facade and nothing preloads the ABI library. `API-SPEC-sam.md` D1-D3 stay open owner decisions |

The scenario column is real, not aspirational: `rs-fibmalloc/fibmalloc-core/tests/uc_slice_test.rs` runs 9
green user-level slices (allocate / grow / shrink / foreign-refusal / zero-null / usage / alignment / churn /
teardown), re-measured 05:14Z, workspace total 520 passed 0 failed. The 8/1-ignored figure stamped 05:51 below and
in the harness doc is history: `d36fcf3` un-ignored UC-09 along with its absence-sentinel. The three layers
disagree because phases 1-4 built the machine under the API; the product
decisions that convert it live in `API-SPEC-sam.md` §3.2 (C ABI scope, per-thread arena resolution,
`Send`/`Sync` contract, descoped capabilities) and they are the owner's to make.
