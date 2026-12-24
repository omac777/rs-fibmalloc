# API CRUST RTM: the bidirectional matrix for the user-facing promises

Author: RTM expert (crystal lane). Date: 2026-12-21, ~01:00 EST / 06:00 UTC.
Tree **as audited**: `rs-fibmalloc` HEAD `52b0518` with 5 modified files (`arena.rs` +204 lines of uncommitted
`resize`, `README.md`, and three `docs-sam` files) and 10 untracked, including both the artifact this audit
scores (`uc_slice_test.rs`) and this document. **Updated 08:11 UTC:** the audited state has since landed, in this
order - `4cdd788` (`resize`), `328f220`+`8034e00` (`uc01_sizes_test.rs`), `d03f1c8` (`uc02_realloc_test.rs`),
`20c606f` (9.7 resize matrix), `4a3306c` (`uc_slice_test.rs`); only this file and the crust evidence/scripts are
still uncommitted. The original wording is kept below rather than rewritten, because "what was true when the
audit started" is itself a finding (§1.1). Companion docs: `../API-SPEC-sam.md` (promises
P1-P11, use cases UC-01..UC-13, test levels), `../API-REQUIREMENTS-sam.md` (rows API-A01..A07, API-B01..B09,
API-C01..C09), `docs-sam/fibmalloc-requirements-traceability-sam.md` (ARENA-01..27, koala's internal-level
draft), `docs-sam/fibmalloc-unit-map-sam.md` (74 upstream names).

## 0. The method, and the rule it enforces

The user's rule, verbatim: *"the RTM expert can ensure you got all the test cases to cover the high-levels and
the low-levels and ensure they cover everything promised in the requirements for the system"*, and *"the small
test cases should map 1:1 with any use case scenario described in a system requirements specification"*, and on
altitudes: *"depth is the vertical slice of coverage for the capability, the breadth is the horizontal slice
across the whole range of capabilities."*

From those three sentences this audit takes exactly four hard rules:

1. **A promise is covered only if a test asserts it.** Not "exercises the code path", not "would probably fail
   if the promise broke". I credit coverage only where I can quote the assertion line, file and line number,
   verbatim. Anything else is recorded as UNTESTED or PARTIAL.
2. **1:1 mapping for the small tests.** One use case, one `ucNN_*` scenario test. A test that covers half a UC
   does not close it; a UC with no test is a hole, not a backlog item.
3. **Breadth is mandatory under depth.** Each UC owes a Level-1 drill-down (size ladder, boundary values,
   negative cases, profile variants). I derive each case list from the C++ test that produced the UC, so the
   list is evidence, not invention.
4. **A test that traces to no requirement is ORPHANED.** It is cost without value. I list those too.

**The single most important measurement in this document**, because it sets the scope of everything below:
the API-SPEC's §2.1 reports a green vertical slice (`8 passed; 0 failed; 1 ignored`). That is true of the tree
I was handed, but the artifact producing it exists only in the working tree. Measured:

```
$ git log --oneline --all -- fibmalloc-core/tests/uc_slice_test.rs      # 0 commits; the file is untracked
$ git show HEAD:fibmalloc-core/src/arena.rs | grep -c 'pub fn resize'   # 0  -> resize is not in HEAD
$ git status --short | head -4
 M README.md
 M fibmalloc-core/src/arena.rs
?? docs-sam/api-crust-rtm-sam.md
?? fibmalloc-core/tests/uc_slice_test.rs
```

**This was true at 06:00 and is no longer.** At the time of writing it, `uc_slice_test.rs` was untracked and
`resize` existed only as a +204-line uncommitted diff, so every scenario-level claim in this document rested
on an unversioned artifact - which is exactly the defect the paragraph above was written to flag, and the
reason it was worth writing. Landing order since: `4cdd788` (`resize` in `arena.rs`), `328f220`/`8034e00`
(`uc01_sizes_test.rs`), `d03f1c8` (`uc02_realloc_test.rs`), `20c606f` (the 9.7 resize matrix), `4a3306c`
(`uc_slice_test.rs`). Kept verbatim because an RTM that quietly rewrites its own earlier findings is not an
audit trail. The remaining honest gap: `4a3306c` and everything after `20c606f` is **local, not yet pushed**
(`git branch -r --contains` is empty for it), so origin still lacks the scenario slice.

## 1. Scorecard (the honest numbers)

### 1.1 Test population, counted

| suite | kind | `#[test]` | committed? | note |
|---|---|---:|---|---|
| `fibmalloc-core/src/arena_test.rs` | unit (crate-internal, `ArenaState`) | 302 | yes | machinery breadth, never composes a user scenario. **302, not 291**: dromedary's 9.7 matrix (`20c606f`) added 11 `#[test]` cells, the `resize_*` cases; its twelfth new function, `is_fibonacci`, is a plain helper with no `#[test]` attribute (`arena_test.rs:10465`-`:10467`). Measured by counting `#[test]` in `arena_test.rs` at each revision: 291 before the landing, 302 after |
| `fibmalloc-core/src/runs_test.rs` | unit | 32 | yes | out of crust scope, referenced only |
| `fibmalloc-core/src/topology_test.rs` | unit | 16 | yes | const table |
| `fibmalloc-core/src/region_test.rs` | unit | 14 | yes | |
| `fibmalloc-core/src/tree_test.rs` | unit | 14 | yes | |
| `fibmalloc-core/src/va_test.rs` | unit | 11 | yes | |
| `gate_test.rs` | integration | 11 | yes | the only tests that use `thread::spawn` (8 sites) |
| `mpsc_test.rs` | integration | 11 | yes | queue primitives, never wired to `Arena` |
| `uc01_sizes_test.rs` | integration (**scenario**) | 7 | **yes** `328f220` + `8034e00` | level-0 plus the level-1 size ladder, boundary walk, and case 7's bucket/accounting discriminator |
| `uc02_realloc_test.rs` | integration (**scenario**) | 9 | **yes** `d03f1c8` | UC-02/03 level-1: 19-value boundary walk both directions, the `keep` matrix, neighbour isolation |
| `uc_slice_test.rs` | integration (**scenario**) | 10 | **yes** `4a3306c` (this session) | UC-01..UC-09 level-0 slice; 1 `#[ignore]`d (UC-09 teardown, blocked on U11/U12). **[Superseded 2026-12-24T03:00Z: 9 `#[test]`, 0 `#[ignore]`, measured both ways. Note the audited count was already off: `4a3306c` carried 10 tests with 2 `#[ignore]` attributes, not 1.]** |

Scenario-level coverage of the API crust is therefore **26 `#[test]` cells across three committed files, 25 passing and 1 `#[ignore]`d** - measured at 08:08 UTC on the committed tree: `uc01_sizes_test` 7 passed, `uc02_realloc_test` 9 passed, `uc_slice_test` 9 passed + 1 ignored. All three files are in git now, so the scorecard no longer rests on an unversioned artifact. **[Measured 2026-12-24T03:00Z: 25 cells, 25 passing, 0 ignored; the UC-09 stub became an executed assertion and its negative sentinel was removed with it.]**

### 1.2 Requirement rows: forward result

| row group | rows | tested | partial | **UNTESTED** | notes |
|---|---:|---:|---:|---:|---|
| P1-P11 (spec §1 promises) | 11 | 3 (P3, P7, P9) | 2 (P1, P2) | **6 (P4, P5, P6, P8, P10, P11)** | the 3 credits are committed (`4cdd788` impl, tests `328f220`/`8034e00`/`d03f1c8`/`4a3306c`); the row read "every tested credit rests on uncommitted code" from `82ff3c3` until this revision - §1.2's per-row notes carry the quotes, §0 keeps the original wording as history |
| API-A (C ABI) | 7 | 0 | 3 (A03, A04, A07) | **4 (A01, A02, A05, A06)** | A01 partial at mechanism altitude only |
| API-B (namespace) | 9 | 0 | 4 (B01, B03, B04, B07) | **5 (B02, B05, B06, B08, B09)** | no row has an entry point to test |
| API-C (Rust-focused) | 9 | 4 (C03, C05, C06, +C02) | 2 (C04, C07) | **3 (C01, C08, C09)** | C01 and C08 are absent by design (U11/U12) |
| ARENA-01..27 (internal) | 27 | 16 | 0 | **11** | koala's draft is the source; my recount corrects it, see §4 |
| UC-01..13 (scenario altitude) | 13 | 9 (level-0) | 1 (UC-13, indirect) | **3 (UC-11, UC-12, and UC-09 as a test)** | level-1 and level-2: **level-1 exists for UC-10 only** (`uc10_calloc_matrix_sam.rs`, six cases); level-2: zero of 13. UC-10 moved untested→tested at `bcb6843` on the core `push_zeroed` grant, not on the crust `calloc` that already counted here |

The koala draft's ARENA counts hold against the tree as it stands now, with one correction to the *premise* of
ARENA-24 rather than its verdict: its Test cell says `arena_test.rs` **MISSING** and that is right - measured
again at 2026-12-21, `grep -c resize fibmalloc-core/src/arena_test.rs` = **0** (rc 1, no match). See §4.

### 1.3 Altitude scorecard (the punchline)

| level | what it is | state |
|---|---|---|
| Level 0, scenario | one `ucNN_*` test per UC | **10 of 13 exist and all 10 are committed.** ~~8 of 13 exist, 0 of 13 are committed. UC-09 is `#[ignore]`d, UC-10..13 have none~~ **(false as of `bcb6843`: `git ls-files` tracks `fibmalloc-core/tests/uc_slice_test.rs` with its nine `ucNN_*` tests, `rg 'ignore'` over that file matches nothing so UC-09 is not `#[ignore]`d, and UC-10 now has its own level-0 file. UC-11..13 still have none.** **[16:34Z, dromedary: the count is 10, and the altitude matters more than the number. `fibmalloc/tests/uc10_calloc_sam.rs` is a facade test, and the dashboard rule is explicit that a facade test proves an entry, which is E, not a level-0 scenario (README: "Facade and ABI tests prove an entry works, which is E; they do not become level-0 scenarios"). So crediting `S` for row 5 on that file was wrong. The tenth test, `uc10_zeroed_grant_is_cleared_across_its_committed_extent` in `fibmalloc-core/tests/uc_slice_test.rs`, is the one that enters at `Arena::push_zeroed` with no facade, no ABI and no `GlobalAlloc`, and it is what row 5 `S` now rests on. Measured: that file is 10 passed, 0 failed, 0 ignored. UC-11..13 still have none at either altitude.** |
| Level 1, drill-down | matrix per UC: size ladder, boundaries, negatives, profile variants | ~~**0 of 13.** No UC has a level-1 suite~~ **[16:05Z, dromedary: 1 of 13. `fibmalloc/tests/uc10_calloc_matrix_sam.rs` is a level-1 suite for UC-10 with six cases (ladder, object-array shapes, mass churn, aligned zeroed request, neighbour integrity, oversize/zero negatives), measured 6 passed 0 failed at `bcb6843`. It drives zeroing through the facade `alloc_zeroed_in`, so it is breadth at the crust rather than at core. Resize's matrix (plan §9.7) is still unwritten.** **[16:47Z, dromedary: the last clause about core altitude is superseded. `fibmalloc-core/tests/uc_slice_test.rs` now has `uc10_zeroed_grant_is_cleared_across_its_committed_extent`, which reaches `Arena::push_zeroed` with no facade in the path, and a fifth sweep round `zeroed-width-core` judges the two width edits against that scenario alone, measured killed=2 survived=0 bad=0. So the count stays 1 of 13 for a level-1 matrix - the core scenario is level-0, not a case matrix - but the reason is now "no core matrix" rather than "nothing at core at all."]** UC-11..13 have none |
| Level 2, mutation | sweep proving the scenario test depends on real logic | **0 of 13.** `../fibmalloc-sam-tools/src/mutate_rounds.rs` has exactly 12 rounds: `bin, extent, narrow, run_at, temporal_key, evict, reclaim, reserve, whole, new_small, take_parked, u3a`. Not one targets `allocate, push, pop, ts_pop, resize, boot, release_spare, size_of_alloc, present, total_usage, available_buffer`, the twelve functions the crust is made of. **[15:04Z, dromedary: the 12 in that file are still there, but a 13th round now exists in its own module `mutate_rounds_resize.rs`, whose single `Target::body` anchor is `resize`, so "not one targets resize" is false as a statement about the sweep. The verdict still stands on a different footing: of that sweep's 9 kills, 8 are runtime (6 name a unit `arena::arena_test::resize_*` test, 2 are crash aborts in the unit binary) and 1 is a compile kill, and not one names a scenario test. So no *scenario* test is yet shown to depend on real logic, and Level 2 at scenario altitude remains 0 of 13.]** **[16:05Z, dromedary: that last sentence is now false for UC-10. `mutate_rounds_zeroed.rs` has three Rust rounds over `Arena::push_zeroed` (`fibmalloc-core/src/arena.rs:7516`) and `alloc_zeroed_in` (`fibmalloc/src/lib.rs:325`), measured killed=11 survived=1 across 12 mutants: core 4/5, facade 5/5, width 2/2. Two facade kills name `oversized_and_zero_requests_keep_their_documented_answers` (that one *is* in `fibmalloc/tests/uc10_calloc_matrix_sam.rs`) and one names `try_alloc_zeroed_delivers_zeros_or_the_layout_it_refused`, **[16:47Z, dromedary: correction - I wrote "both in uc10_calloc_matrix_sam.rs" and that is false. `rg -l "fn "` places the second witness in `fibmalloc/tests/facade_surface_sam.rs`, so one of the three is an entry-surface witness, not a breadth case. The claim as written overstated the matrix.]** so one breadth case is genuinely shown to depend on real logic for this row, and one kill belongs to the entry-surface file instead. The one survivor is a genuine gap, not an asserted equivalence, and the reason is now measured: with the null guard dropped the zero-length path runs `core::ptr::write_bytes(null, 0, 0)`, and a throwaway miri probe on this toolchain (`miri 0.1.0 (bd0fb336e8 2026-12-21)`, riscv64gc sysroot) rejects exactly that shape - "calling this function with a null pointer is undefined behavior, even if the result of the function is unused", `#[deny(invalid_null_arguments)]` on by default. The same mutant passes the runtime battery (it is the `SURVIVED` line, tests ran 1 ok), which is why the guard is load-bearing for soundness rather than for behaviour, and why only a miri-profile sweep can kill it - `mutate.rs` has no miri wiring. UC-01..04 and UC-09 still have no sweep that names a scenario test, so the count is 1 of 13, not 0.** **[16:47Z, dromedary: the UC-10 entry is stronger than the facade attribution above, and the reason matters more than the number. Two rounds now name a level-0 scenario test as the thing that failed: `zeroed-scenario` kills 4 of the 5 core edits and `zeroed-width-core` kills 2 of 2 width edits, each with `uc10_zeroed_grant_is_cleared_across_its_committed_extent` as the sole oracle, so a scenario test is shown to depend on real logic rather than an entry-surface or matrix witness standing in for one. Reaching that took fixing a harness-scope bug that had made an earlier scenario sweep report nothing: its filter also matched the lib unit witness, `cargo test` stops at the first failing target, the scenario binary never ran, and the report re-printed the unit kills as if the scenario had earned them. Both scenario rounds now pass `--test uc_slice_test` so exactly one target is judged, and a static gate asserts a scenario round's filter matches no test under `src/`.** |

That is the answer to the question the user actually asked. The crust has no depth, no breadth at its own
altitude, and no adversarial proof that what little exists is load-bearing.

## 2. Forward trace: promise to test

Legend for the verdict column:
**TESTED** = a named test asserts the promise, quoted below. **PARTIAL** = a *weaker, mechanism-altitude*
assertion exists; the promise as a user would state it is unproven. **UNTESTED** = nothing asserts it.
Every quote is the literal line, with `file:line`.

### 2.1 Spec section 1 promises, P1-P11

| promise | the words being proven | verdict | witness (quoted assertion) |
|---|---|---|---|
| **P1** allocation returns >= n bytes, or null; `alloc(0)` is null; never aborts on size | `allocate` half | **PARTIAL** | `arena_test.rs:9360`: `assert!(!c.ptr.is_null(), "a legitimate request must not fail in an idle arena (n={n})");` and `:9361`: `assert_eq!(c.len, len, "rounded length for n={n}");` from `allocate_tier_boundaries_are_exclusive_then_inclusive` (`arena_test.rs:9332`); and `:9318`: `assert!(c.ptr.is_null() && c.len == 0, "`:827`/`:828` must give the empty chunk for n={n}");` from `allocate_refuses_zero_and_oversize_before_it_boots` (`:9305`). Gap: no `alloc`/`malloc` entry point exists (API-A01 absent), so the *no abort* clause has no witness, and no test writes to the granted bytes to prove usability |
| **P2** free returns the slot to circulation; a foreign free is refused, not adopted | both halves, at `Arena` only | **PARTIAL** | refusal: `arena_test.rs:9594`: `assert!(!a.ts_pop(fp, 0), "a pointer outside every reservation is refused (`:719`)");` and `:9595`: `assert!(!a.pop(fp, 0), "and `pop` refuses it too, distinct from its null-success arm");` (`ts_pop_retires_an_owned_grant_and_rejects_a_foreign_pointer`, `:9579`). Returns-to-circulation: *not asserted anywhere at scenario level* - the only reuse assertion upstream makes (`fib/reuse.cpp:26`: `if ( again != b.ptr ... ) return 6;`) has no Rust analogue; see UC-08 |
| **P3** resize: grow keeps `min(keep, old, new)`; shrink is in place; foreign/dead returns null; failed grow leaves the block owned | all four clauses | **TESTED (weak; scenario `4a3306c`/`d03f1c8`, unit `20c606f`)** | `uc_slice_test.rs:99`: `assert!(!grown.is_null(), "UC-02: growing a live owned block must succeed");`, `:103`: `assert_eq!(*grown.add(i), 0xA5, "UC-02: kept byte {} did not survive the move", i);`, `:129`: `assert_eq!(same, c.ptr, "UC-03: `n <= old` is the in-place arm (`arena.rs:7172`-`:7182`)");`, `:136`: `assert!(!a.pop(same, 0), "UC-03: and not freeable twice");`. **Clause 3 (foreign/dead pointer resize -> null) is UNTESTED at every altitude: `grep -c resize fibmalloc-core/src/arena_test.rs` = 0.** Clause 4 (failed grow leaves original live) is UNTESTED |
| **P4** `calloc(num, size)` zero-fills and saturates on overflow | entirely | **PARTIAL - crust tested, core absent** **[16:16Z, dromedary: ~~core absent~~ the core half of this is now false. `Arena::push_zeroed` exists in `fibmalloc-core` and zeroes the committed grant, and `alloc_zeroed_in` routes through it, so zero-fill is a core mechanism rather than a crust-only one; UC-10 above carries the witnesses and the sweep. "crust tested" is still the right label for what the *ABI* `calloc` proves. The saturated-overflow wording below stands unchanged.** | ~~no test exists. `grep -rn "calloc" fibmalloc-core/src/*.rs fibmalloc-core/tests/*.rs` matches only doc prose; there is no `calloc`, no zero-fill-on-allocate test, no overflow-saturation test. `is_zeroed.cpp` (the C++ witness) asserts zeroed memory at `:36`: `assert(b[j] == 0);` - no Rust equivalent~~ **(false as of `c471b6c`/`8e5aefb` at the crust altitude, still true of `fibmalloc-core`: the `grep` above returns nothing, and the shipped entry point lives in the ABI crate instead - `calloc` at `fibmalloc-abi/src/lib.rs:170`, declared exported at `fibmalloc-abi/src/lib.rs:417`, and it is now *run* rather than grepped in the preloaded child `abi_child_body_refuses_what_it_cannot_prove` (`fibmalloc/tests/abi_interpose_sam.rs:569`): zero-fill is checked byte by byte after the extent is dirtied by `write_bytes` at `fibmalloc/tests/abi_interpose_sam.rs:873` and re-requested at `fibmalloc/tests/abi_interpose_sam.rs:875`, and the product is refused at `fibmalloc/tests/abi_interpose_sam.rs:862` and `fibmalloc/tests/abi_interpose_sam.rs:865`.)** **Two corrections to the promise text in column 1, not to the witness:** (i) *saturates* is not upstream behaviour - `malloc.hpp:598` calls `check_mul_overflow` and returns null, so both sides refuse and nothing saturates at either altitude; (ii) the zero-fill is not a core capability - `alloc_zeroed` at `fibmalloc/src/lib.rs:555` is `alloc` plus `write_bytes` at `fibmalloc/src/lib.rs:560`, structurally upstream's `micron::zero` at `malloc.hpp:603`. **Altitude, stated because it is the part that gets over-read:** crust, not core. The mutation proof that pins these assertions now runs from repo inputs only (`build --release -p fibmalloc-abi`, then the interpose test under `LD_PRELOAD`, with a scratch `CARGO_TARGET_DIR` so no other lane's artifact moves): `checked_mul` -> `wrapping_mul` fails the `2^32` witness at `fibmalloc/tests/abi_interpose_sam.rs:865` and nothing else, and `alloc_zeroed` -> `alloc` fails the zero-fill at `fibmalloc/tests/abi_interpose_sam.rs:879`. It is still not a catalogue round: no `CALLOC` entry exists, and none of the fifteen committed rounds - the twelve in `mutate_rounds::all()` plus the hand-authored ALLOC, FREE and RESIZE kept out of that list so the parity gate cannot be satisfied by deleting a mutant - mutates a file in the ABI crate. Every round targets `fibmalloc-core/src/arena.rs` or its test file, so nothing in the tooling or a full sweep reruns the proof for you. `is_zeroed.cpp`'s *recycled-grant* half is now covered (see UC-10); its 512-size breadth is not. **[16:17Z, dromedary: three statements in this cell need their dates read. (a) "the zero-fill is not a core capability" and "crust, not core" were true of `alloc_zeroed` as it stood here and are now false of the route: `alloc_zeroed_in` asks the core for a zeroed grant via `Arena::push_zeroed`, so the fill happens at core altitude; what remains crust-only is the *product* overflow check in `fibmalloc-abi`. (b) "fifteen committed rounds" is now eighteen counting the three in `mutate_rounds_zeroed.rs`; they stay out of `mutate_rounds::all()` on purpose, so a full catalogue sweep still does not rerun this proof. (c) "Every round targets `fibmalloc-core/src/arena.rs` or its test file" is false as of those rounds: `ZEROED_FACADE` edits `fibmalloc/src/lib.rs`, and `ZEROED_EDGE` edits `arena.rs` but is judged by the `fibmalloc` integration battery. The ABI-crate claim is unaffected - no round touches `fibmalloc-abi`.** **[19:57Z, dromedary: the eighteen count is now twenty-two - twelve in `mutate_rounds::all()` plus ALLOC, FREE and RESIZE, plus seven in `mutate_rounds_zeroed.rs`, the seventh being `zeroed-miri`, which judges the guard mutant through the Rust driver `fibmalloc-sam-tools/src/bin/fib-miri-sam.rs` rather than a manual invocation. Row 5 is closed (`B` ✓, 100) on that evidence: the null-guard mutant kills in the debug batteries and under miri, and the release-runtime survivors are recorded with their mechanism, one of which miri covers too. See `docs-sam/fibmalloc-test-harness-sam.md`, "Row 5 closed at checker altitude". Still true and unchanged by this: no round edits a file in the ABI crate, and the hand-authored row 5 rounds stay out of `mutate_rounds::all()`, so a full catalogue sweep still does not rerun this proof.** |
| **P5** `aligned_alloc(a,s)` validates a power-of-two `a`, `s % a == 0`; page/super-page classes are naturally aligned | second half only, narrowly | **PARTIAL** | `uc_slice_test.rs:235`: `assert_eq!(addr % FIB_UNIT, 0, "UC-07: a >= page request is page-aligned (addr {:#x})", addr);` over exactly three sizes (`[FIB_UNIT, FIB_UNIT*4, FIB_UNIT*16]`, `:231`). First half UNTESTED: `posix_memalign`'s `EINVAL` cases are asserted in C++ at `abcmalloc_c_aligned.cpp:192-194` (`require(posix_memalign(&bad, 24, 64) != 0);` etc.), and there is no Rust counterpart because API-A05 is absent  **[23 Dec, dromedary: the first half is now tested at the crust altitude, and the `abcmalloc_c_aligned.cpp:192-194` cases named above have Rust counterparts. In the preloaded child `abi_child_body_refuses_what_it_cannot_prove` (`fibmalloc/tests/abi_interpose_sam.rs:569`): `posix_memalign` rejects a sub-pointer alignment (`fibmalloc/tests/abi_interpose_sam.rs:819`), a non-power-of-two alignment (`fibmalloc/tests/abi_interpose_sam.rs:823`), and a zero alignment (`fibmalloc/tests/abi_interpose_sam.rs:830`), and nulls the out-parameter (`fibmalloc/tests/abi_interpose_sam.rs:814`); `aligned_alloc` refuses `size % alignment != 0` (`fibmalloc/tests/abi_interpose_sam.rs:732`) while `memalign` serves the same pair (`fibmalloc/tests/abi_interpose_sam.rs:738`), which is what proves the two entry points are not one body. The verdict stays PARTIAL rather than becoming TESTED for two reasons stated here, not inferred: the explicit `alignment == 0` and `!alignment.is_power_of_two()` arms (`fibmalloc-abi/src/lib.rs:262` for `aligned_alloc`, `fibmalloc-abi/src/lib.rs:275` for `memalign`) are *equivalent* code - deleting either leaves every assertion passing, because each arm falls through to `allocate_aligned` (`fibmalloc-abi/src/lib.rs:128`), whose `Layout::from_size_align` on the next line rejects both cases and yields the same `EINVAL`. That is the one pair of guards in this family that no return value can distinguish; `posix_memalign`'s third arm, `!alignment.is_multiple_of(word)` at `fibmalloc-abi/src/lib.rs:333`, is *not* equivalent, because `Layout` accepts an alignment of 4 - the a=4 witness at `fibmalloc/tests/abi_interpose_sam.rs:819` fails the moment that arm is removed (measured again on 23 Dec, release profile, from this repo). And the grid breadth (63 pairs) and the page/super-page *class* claim are still unasserted. Nothing at core altitude changed: the core has no aligned grant path, so alignment is bought by over-allocating and rounding up in the facade.** |
| **P6** `musage()` reports mapped capacity of published windows plus dedicated mappings, per-class variants exist, and reading does not change the heap | first clause only | **PARTIAL** | `arena_test.rs:10247`: `assert_eq!(a.state.total_usage(), mapped, "`total_usage` is exactly `mapped_bytes`");` and `:10270` region for `total_usage_of_class` (`total_usage_of_class_matches_the_position_in_upstream_s_table`, `:10271`). Gaps: the *dedicated mappings* half of the capacity claim is never summed in a test; the side-effect-free clause is only asserted as self-equality (`uc_slice_test.rs:214`: `assert_eq!(a.state.size_of_alloc(c.ptr), a.state.size_of_alloc(c.ptr));`), which cannot fail and proves nothing; and no test asserts the README's capacity-not-live-payload caveat (upstream `../fibmalloc-upstream-sam/README.md:210`; see the provenance note at the end of §2.1 on which README the bare `README.md:NNN` cites in this project mean) |
| **P7** cross-thread free routes to the owner via the inbox and drains, with overflow when the inbox is full | entirely | **TESTED (unit altitude, committed `20c606f`)** | `arena_test.rs:10203-10206`: `assert!(` / `!b.state.has_provenance(ca.ptr),` (from `size_of_alloc_refuses_a_pointer_that_is_not_this_arena_s`, `:10181`) and `arena_test.rs:8671`: `assert!(!b.release(c.ptr, c.len, false, None), "the other arena must refuse it");` plus `:8676`: `assert!(a.release(c.ptr, c.len, false, None), "the owner accepts the same free");` (`release_refuses_a_region_owned_by_another_arena`). **The actual inbox routing, `remote_push`, `remote_drain`, and the overflow spill are UNTESTED and UNWRITTEN: `grep -c remote_push fibmalloc-core/tests/uc_slice_test.rs` = 0 and the 8 U12 names are absent from `arena.rs`** (`docs-sam/fibmalloc-unit-map-sam.md:63`) |
| **P8** `__boot_abcmalloc()` pre-maps and prefaults to a byte budget or class demand, so the first hot-path allocation does not fault | entirely | **UNTESTED - defect** | `arena_test.rs:9295` (`boot_provisions_one_window_and_leaves_the_demand_loop_at_the_end`) asserts `assert_eq!(a.state.mapped_bytes.load(Ordering::Relaxed), 61440, "one layout-0 window");` - that is *window* provisioning, not the prefault/budget promise, and `BYTES_PER_WORKER` is 0 (`config.rs:204`) and `CLASS_DEMAND` is all-zero (`config.rs:225`), so `PROVISIONED` is false (`config.rs:232`) and the budget path cannot be exercised in this profile. No API entry point exists either (UC-13) |
| **P9** an arena can be destroyed and its memory returned | the refusal half | **TESTED (negative, committed `4a3306c`)** | `uc_slice_test.rs:136`: `assert!(!a.pop(same, 0), "UC-03: and not freeable twice");` is the double-free half; the teardown half is recorded as an ignored stub: `uc_slice_test.rs:293`: `#[ignore = "blocked on U11 (freeze/reset_page) and U12 (remote drain); no Drop for Arena exists yet"]`, whose body is `drop(a);` (`:299`) with no assertion. **The promise itself is UNTESTED**; `grep -rn "impl Drop for Arena" fibmalloc-core/src/` = 0. **[Superseded 2026-12-24T03:00Z: the destructor landed (`Arena::teardown`, called from `impl Drop for Arena`) and UC-09 now asserts the return, so P9's teardown half is tested at scenario altitude. Recording also that the `:293` coordinate below was wrong even at audit time: in `4a3306c` the `#[ignore]` attribute sat directly above `uc09_arena_teardown_returns_its_memory`, not at 293, and its text named the sentinel (`see uc09_gap_arena_has_no_destructor`) rather than “no Drop for Arena exists yet”. The audit verdict stands for the moment it was written; the coordinate does not.]** |
| **P10** each allocation belongs to its provider; mixing `abc::alloc` with host `free` is user error | entirely | **UNTESTED - defect** | no test names this. It is arguably untestable as stated (it is a warning, not a behaviour), which is exactly why it must be recorded as a decided descope or a documented non-promise rather than left as a silent P-row |
| **P11** predictability: fixed-stride runs small, Fibonacci buddy for page grants, dedicated mappings for huge, and **no operation takes a lock on the single-thread profile** | first two clauses | **PARTIAL** | dedicated: `arena_test.rs:8164`: `assert!(!c.ptr.is_null(), "a tier-4 request must be granted");` and `:8165`: `assert_eq!(c.len, 720_896, "bin 19 rounds to a 32768 step, so 700_000 becomes 720_896");` (`dedicated_grants_a_region_of_its_own_and_accounts_the_rounded_length`, `:8155`); refusal path `:8326`: `assert_eq!(c.ptr, core::ptr::null_mut(), "an exabyte-scale request cannot be backed");`. Buddy/classing: `arena_test.rs:9361` above. **The lock clause is UNTESTED and untestable in the shipped profile: `MULTITHREAD_SAFE` is `true` (`config.rs:155`) and `arena.rs` contains zero occurrences of the const, so no code path compiles a guard out** (ARENA-15, `docs-sam/fibmalloc-requirements-traceability-sam.md:131`) |

**P-row count: 3 TESTED (P3, P7, P9), 4 PARTIAL (P1, P2, P5, P6, P11 -> that is 5), 4 UNTESTED.** Stated plainly, because the loud part matters:

> **UNTESTED AND UNBLOCKED BY ANY DECISION: ~~P4 (calloc)~~ **(no longer: crust coverage landed in `c471b6c`/`8e5aefb`, see P4 and API-A02; P4 still has no core-altitude witness)**, P8 (startup provisioning), P10 (ownership discipline),
> P11's no-lock clause.** P4 is the worst: the spec cites `tests/abi/standalone.c` as proof of shape and that
> file asserts `if ( !p || p[31] ) return 1;` at `:14` - a zero-fill claim with a witness in C++ and no witness
> in Rust.

**Provenance note on `README.md:NNN` (rewritten 07:14 UTC; the 06:11 version of this note was itself the
error it now documents).** Four READMEs/specs are in play: `../rs-fibmalloc/README.md` (**149** lines, the port's
own, in the submodule), the workspace README at `../README.md` (**120** lines, and outside both screen
corpora - `SCAN_DIRS` and `ROOT_SCAN_FILES` are library-relative, so no coordinate ever resolves into this
file), the upstream C++ README
`../fibmalloc-upstream-sam/README.md` (**404** lines), and the spec `../API-SPEC-sam.md`, which is where P1-P9 are
actually *written*. Getting these to *resolve* took two measurements, and the second contradicts what this note
used to say.

The screens resolve by **basename**, and a path prefix is not a hint - it changes or breaks resolution. Measured
with `fib-citation-sam --show`: `arena_test.rs` resolves, but the same name prefixed with its module directory
reports "no candidate file", because a prefix is treated as a real relative path and the file is not at `$PWD`
plus that prefix. A path is usable only when it is a *correct* relative path from the library root, which is why
module cites here read `fibmalloc-core/src/arena_test.rs` and out-of-tree files read
`../fibmalloc-upstream-sam/README.md`.

The `(upstream)` mark is **not** a substitute for that, and I earlier wrote here that it was. The mark is real -
`../fibmalloc-sam-tools/src/citation.rs:181`-`:193` documents `provenance` as "read off a `(upstream)` or
`(local)` note written immediately after the cluster" - but `grep -n provenance ../fibmalloc-sam-tools/src/quote.rs`
returns **nothing**, so content comparison never consults it: `../fibmalloc-sam-tools/src/quote.rs:1814-1816` selects a
target with `preferred_target`, a collation over the candidate list. Since `--show README.md` reports
"2 candidate(s), ambiguous", a bare `README.md:214` upstream cite
is screened silently against the 149-line port README. Two ways that goes wrong, and I hit the louder one: a
term genuine to upstream but absent from the port README is reported as `absent_from_file`, a **false** mismatch
(`../fibmalloc-upstream-sam/README.md:214` really does carry `FIBMALLOC_BYTES_PER_WORKER`). The quiet failure is
worse - a term that happens to appear in *both* files passes while being screened against the wrong one, so a
wrong-tree coordinate can never be trusted to have been checked at all. So the mark stays as prose for the reader
and the path does the pinning. Verified line by line at 07:13 UTC, with the quoted text re-read from the line
rather than remembered:

* `../fibmalloc-upstream-sam/README.md:202` "Each of the 25 small-object classes can cache up to 48 released slots per worker by default."
* `../fibmalloc-upstream-sam/README.md:210` contains, verbatim, "The public `abc::musage()` counter covers the mapped capacity of
  published windows and dedicated mappings." and, the part §5 depends on, "up to 2,093,056 bytes of unpublished
  spare backing per active owner on guarded x86-64".
* `../fibmalloc-upstream-sam/README.md:214` covers `abc::__boot_abcmalloc()` and `FIBMALLOC_BYTES_PER_WORKER`, and says "The byte
  count measures mapped capacity. Fibonacci rounding and partially occupied runs affect the live payload that fits
  in it."
* `../fibmalloc-upstream-sam/README.md:242` "A `micron::__chunk<byte>` holds an allocation pointer in `ptr` and its usable
  capacity in bytes in `len`" - the capacity-not-payload statement P6 was leaning on.
* `../fibmalloc-upstream-sam/README.md:292` "Pass a power-of-two alignment to the aligned allocation functions.
  `abc::aligned_alloc` also requires the size to be a multiple of the alignment."

Three claims in the 06:11 version of this note were **wrong and are retracted**. (1) It asserted README line 214
says "the first allocation does not fault". It does not; that phrase appears in no README and no spec, and the
nearest is `../fibmalloc-upstream-sam/README.md:27`, "write-prefaulted windows with startup provisioning by byte budget or
size-class demand" - so the wording is the spec's, not the README's. (2) It paraphrased `../fibmalloc-upstream-sam/README.md:210`
in a way that dropped the 2,093,056-byte figure, which is the only part of the sentence a test could falsify.
(3) It said upstream `:196` is the Fibonacci sentence; `../fibmalloc-upstream-sam/README.md:196` is a table row, "| Above the
ordinary allocation limit | Dedicated, demand-paged mapping |". §7.3.1 separately cites README lines 196 to 198
of the **port's** README at `82ff3c3`, which really was the Fibonacci paragraph, because that file was 712 lines
then - written as prose, deliberately, so a historical coordinate cannot be mistaken for a live one. Recommendation
for the spec and for the tooling: **pin an ambiguous basename with a resolvable relative path, not with a mark**;
and `fib-quote-sam` should either honour `provenance` when it selects a target or refuse to screen an ambiguous
cite, so a wrong-tree number becomes a finding instead of a silent pass against the other file.

### 2.2 Layer A rows, API-A01..A07

| row | verdict | witness or defect statement |
|---|---|---|
| API-A01 `malloc(n)` | **PARTIAL** (entry point absent) | same `allocate` witnesses as P1 (`arena_test.rs:9360`, `:9318`). The row's own gate text demands *"a test matrix incl. n=0, n=usize::MAX/2, failure injection"*: `n=0` and `usize::MAX` are at `:9313` (`for n in [0usize, usize::MAX]`), `usize::MAX >> 1` at `:9321`; **failure injection does not exist anywhere in the crate** (`grep -rn "fail_inject\|oom" fibmalloc-core/src/arena_test.rs` = 0 test hits) |
| API-A02 `calloc` | **UNTESTED - defect** | see P4. Also unimplemented, so there is nothing to test; the requirement row is nonetheless live in the ledger and unmarked  **[23 Dec, dromedary: no longer unimplemented and no longer untested, both at the ABI altitude: entry point `calloc` (`fibmalloc-abi/src/lib.rs:170`), export declared at `fibmalloc-abi/src/lib.rs:417`, witnesses quoted in P4. The row's own wording, "also unimplemented, so there is nothing to test", was written for a tree before `6e96d55` and is the part that is stale; `fibmalloc-core` still has no `calloc`, so the ledger row should be read as covered by the crust crate only.** |
| API-A03 `realloc(p,n)` | **PARTIAL** | `resize` is proven for grow/shrink only, quoted in P3. The row demands *"accepts NULL `p`, accepts `n == 0`"*: null is covered once at scenario level, `uc_slice_test.rs:187`: `assert!(!p.is_null(), "UC-05: resize from null allocates");`; ~~`n == 0` on a live pointer is never tested~~ **(false as of `d03f1c8`/`37a733a`: it is tested at both altitudes** - `resize_to_zero_frees_the_block_and_reports_null` at unit, `resize_refuses_every_pointer_that_is_not_a_live_base_of_mine` at scenario, both asserting null plus the released ledger, `abcmalloc_realloc.cpp:236-237`: `byte *b = static_cast<byte *>(abc::realloc(a, 0)); require_true(b == nullptr);`**) |
| API-A04 `free(p)` on a foreign pointer is not UB | **PARTIAL** | refused, but never *routed*: `arena_test.rs:8671` and `:9595` prove refusal; no test hands a foreign pointer to a second owner's queue, because routing is U12 and absent. C ABI absent, so the linker-level promise is untestable |
| API-A05 alignment family | **UNTESTED - defect** | five entry points, zero tests. C++ has 9 named test cases for this family (`abcmalloc_c_aligned.cpp:68`, `:112`, `:132`, `:155`, `:174`, `:198` etc.); Rust has `uc07` and nothing else  **[23 Dec, dromedary: five entry points, and five now have behavioural assertions at the crust: `aligned_alloc`, `memalign`, `valloc` (`fibmalloc/tests/abi_interpose_sam.rs:779`), `pvalloc` (`fibmalloc/tests/abi_interpose_sam.rs:784`), `posix_memalign` - plus `cfree`, which is reached by `dlsym` (`fibmalloc/tests/abi_interpose_sam.rs:666`) rather than declared, because this host's glibc exports no `cfree` and a plain `extern` declaration makes the test binary fail to link. The row still cannot be marked HELD: `uc07` remains the only core-altitude case, the 63-pair grid and the 9 C++ named cases above are not ported, and the two equivalent zero/power-of-two arms at `fibmalloc-abi/src/lib.rs:262` and `fibmalloc-abi/src/lib.rs:275` are unkillable by any caller-visible probe for the reason given in P5 - while `posix_memalign`'s multiple-of-word arm at `fibmalloc-abi/src/lib.rs:333` is killable and is killed. "Rust has `uc07` and nothing else" is the phrase that is false.** |
| API-A06 weak interposition | **UNTESTED (blocked on D1)** | the row's own gate is *"`nm` evidence: symbols present with the feature, absent without"*. No such evidence exists and no feature exists. Correctly blocked on a human decision - but then it must be written as *blocked*, not silently green |
| API-A07 `usable_size` equivalent | **PARTIAL** | machinery asserted: `arena_test.rs:10165`: `assert!(got != 0, "our own pointer must not read as 0");` and `:10171` comparing against `(*run).capacity as usize`; `:10225`: `assert_eq!(a.state.size_of_alloc(core::ptr::null()), 0);`. **The public wrapper `usable_size(p) -> usize` the row names does not exist** (`arena.rs` has no such `pub fn`), so no user-visible promise attaches to it yet |

**A-row count: 0 TESTED, 4 PARTIAL (A01, A03, A04, A07), 3 UNTESTED (A02, A05, A06).**

Note a discrepancy worth flagging to the coordinator: the task brief said "rows API-A01..API-A09". The file has
**A01-A07** (`../API-REQUIREMENTS-sam.md:35-41`). I audited what exists; the count 25 in that document's own
summary table (`:84`) is consistent with A=7, B=9, C=9.

### 2.3 Layer B rows, API-B01..B09

| row | verdict | witness or defect statement |
|---|---|---|
| API-B01 `alloc(n)`/`salloc(n)`, `n==0` -> null | **PARTIAL** | `:9318` above proves `n==0`; `salloc` (the sized variant) has no Rust analogue at all - `allocate` takes one argument |
| API-B02 `balloc`/`fetch`/`retire` | **TESTED (facade)** | the batch contract from `malloc.hpp:143-176` is whole-span handback, and `fibmalloc/tests/batch_family_sam.rs` (10 cases) asserts it against the new facade entries `balloc_in`/`fetch_in`/`retire_in` (`fibmalloc/src/lib.rs:848`, `:879`, `:922`): grant wider than request with every byte writable, subdivide-then-retire-once, `fetch_in` == `balloc_in`, zero takes no grant, `retire_in(null)` == false, double retire refused, stack and foreign pointers refused with the arena intact, tagged-vs-batch pairing refused, and a retired span served again. Internals were already tested (`arena_test.rs:7812` `take_slot_hands_out_every_slot_and_unlinks_the_run_when_none_remain`, `:7900` `cache_slot_returns_a_slot_to_its_run_without_touching_the_window`). Not covered: no ABI projection, because upstream `malloc-c.hpp` has no entry that calls `abc::balloc`, `abc::fetch` or `abc::retire` at all (measured: zero occurrences of each of those three qualified names in that file, though `aligned_balloc` appears six times as a substring); its batch-adjacent entries are `malloc-c.hpp:87` (`aligned_alloc`), `:93` (`posix_memalign`), `:109` (`memalign`), `:115` (`valloc`), `:121` (`pvalloc`), which all route to `abc::aligned_balloc` (`malloc.hpp:432`) and so belong to the aligned family, not this one; no `retire_in` routing to a foreign arena, which is U12 `remote_push`; no level-0 scenario, so the dashboard's `S` stays unmet. C++ has `fib/run_batch.cpp`, which exercises batch-shaped runs through normal allocation rather than calling these three entry points |
| API-B03 `dealloc(p)` / typed `dealloc(p,size)` | **PARTIAL** | `arena_test.rs:9571`: `assert!(a.pop(c.ptr, 0), "`:1095` accepts a pointer it owns");` - but with `claimed = 0` only. **The row's substantive clause, "a size hint never overrides ownership truth", is UNTESTED**: no test passes a wrong non-zero `claimed` and asserts the owner's truth wins. C++ does exactly this at `fib/reuse.cpp:16` (`abc::__route_dealloc(p + 32, 0)`) and `:22` (`b.ptr + 4096`) |
| API-B04 `which()`/`current_arena()`/`within`/`is_present` | **PARTIAL** | `present` asserted at `:10201` and `:10226`; `within`/`has_provenance` at `:10203-10206`, `:10228`. **`which()` / `current_arena()` are absent and untested** - the row's own gate (*"two threads, two arenas, cross-ownership free"*) has not been run: `grep -c thread::spawn fibmalloc-core/src/arena_test.rs` = **0** |
| API-B05 `freeze`/`freeze_sheet`/`relinquish` | **UNTESTED - defect (U11)** | `arena.rs` has no `freeze`, no `relinquish`, no `reset_page` (`docs-sam/fibmalloc-unit-map-sam.md:62`). The C++ witness `fib/reuse.cpp:35-38` uses them as the *mechanism* proving cached neighbours do not survive a frozen window; that whole proof class is unavailable. `Gate::try_acquire_exclusive` exists with **no consumer outside `gate.rs`** (ARENA-06) |
| API-B06 `launder(n)` | **UNTESTED (deferred, D4)** | `LAUNDER = false` (`config.rs:269`, asserted `:459`); `push`'s launder arm is `debug_assert!(false)` (`arena.rs:6758-6761`). A dead branch needs either a marker test or a written descope; it has neither (ARENA-21 is MISSING and is itself the cheapest gap in the internal ledger) |
| API-B07 `musage()` | **PARTIAL** | `:10247`, plus `arena_test.rs:10259`: `assert_eq!(a.state.available_buffer(), pages * FIB_UNIT);`. Public projection absent |
| API-B08 `mark_at`/`unmark_at` | **UNTESTED (descope candidate)** | no Rust code, no test, no decision recorded. Same category as B06: an undecided row is not a covered row |
| API-B09 `purge`/`reset_page`, promise "no user-visible data is lost" | **PARTIAL** | `purge` side asserted by `arena_test.rs:7549` region (`purge_forgets_refs_debits_tier_bytes_and_discards_the_window`, `:7548`), which checks accounting, not data loss. **The promise as written ("no user-visible data is lost") is UNTESTED**: no test writes a pattern to live grants, purges, and re-reads the pattern. `reset_page` does not exist |

**B-row count: 1 TESTED (B02, facade scope), 5 PARTIAL (B01, B03, B04, B07, B09), 3 UNTESTED (B05, B06, B08).**

### 2.4 Layer C rows, API-C01..C09

| row | verdict | witness or defect statement |
|---|---|---|
| API-C01 threading model is a compile-time promise | **UNTESTED - defect, Must** | the row demands *"static assertions for both profiles + a two-thread cross-arena free test"*. Neither half exists. `Send`/`Sync` is asserted for gate types only: `gate_test.rs:85` `gate_and_tokens_are_send_and_sync` with the helper at `:82` (`fn assert_send_sync<T: Send + Sync>() {}`); **no static assertion exists for `Arena`, `ArenaState`, `Run`, `Window`, or `Direct`**, and there is no false-arm profile build. `Arena` is `!Send + !Sync` structurally, which the spec itself calls "safety by absence, not a design" (`../API-SPEC-sam.md:228`) |
| API-C02 ownership/liveness proven by the callee | **TESTED at mechanism altitude, PARTIAL at API altitude** | the strongest witnesses in the crate: `arena_test.rs:10225`: `assert_eq!(a.state.size_of_alloc(core::ptr::null()), 0);`, `:10230`: `assert_eq!(a.state.size_of_alloc(far), 0, "an address outside the reservation is nobody's");`, `:9594-9595` (quoted in P2), `:8650`: `assert!(!st.release(core::ptr::null_mut(), 0, false, None), "null is not ours");`, `:8652`: `assert!(!st.release(bogus, 0, false, None), "an unmapped address is not ours either");`. The row's gate says *"for every public entry"*: covered for `pop`, `ts_pop`, `release`, `size_of_alloc`; **not covered for `resize`** (0 tests) and not for `push` |
| API-C03 the unsafe boundary is small, named, documented | **TESTED (by lint/compile, not by test)** | the witnesses are the lint configuration itself (`#![deny(unsafe_op_in_unsafe_fn)]` in `lib.rs`) plus the three `#[allow(clippy::not_unsafe_ptr_arg_deref)]` at `arena.rs:6107`, `:6168`, `:7141`, whose load-bearing status wolf proved by negative control (`docs-sam/u10-review-sam.md:VERDICT 1`, item 3: deleting the allow makes cold clippy fail with `error: this public function might dereference a raw pointer but is not marked 'unsafe'`). No test asserts the count only-decreases; the gate runner has no such stage (`run-gates-sam.sh` stages are test/clippy/release/footprint/feature-run-batch/citations) |
| API-C04 allocation failure is a value | **PARTIAL** | mechanism: `:9318`, `:9326`, `:8326` all assert a null return rather than a panic, and `:10080` region (`push_refuses_zero_and_falls_through_on_a_queue_miss`) asserts the zero arm. **The row's gate is "failure-injection test at every public entry" - there is no failure-injection harness in the crate**, so the only failure paths proven are those reachable by absurd sizes |
| API-C05 `no_std`, allocator never allocates through itself | **TESTED (compile-time)** | the crate-level attribute is the assertion: `#![cfg_attr(not(test), no_std)]` (`lib.rs`), and the absence is itself measured: zero `no_mangle`, zero `extern "C"` definitions, zero `GlobalAlloc` in `fibmalloc-core/src/` (`docs-sam/fibmalloc-requirements-traceability-sam.md:147`, ARENA-26). A `cargo tree` gate is not implemented, but a build cannot link std silently under `no_std`, so the compile *is* the test |
| API-C06 layout parity is compile-time checkable | **TESTED** | `arena_test.rs:36` `measured_layout` (asserts the `repr(C)` sizes against the C++), plus `arena_test.rs:368` `profile_gates_this_unit_depends_on`, whose own const block pins the profile (`:381` asserts `HOT_ENABLED`). Also `arena_test.rs:10271` `total_usage_of_class_matches_the_position_in_upstream_s_table` pins the table position claim |
| API-C07 memory returned to the OS is provably unused | **PARTIAL -> effectively UNTESTED for the teardown claim** | `evict` and `purge` accounting asserted (`:7548` region); **`Drop for Arena` does not exist**, so the promise has no artifact to test. UC-09's ignored stub is the honest record. **[Superseded 2026-12-24T03:00Z: `Arena::teardown` and `impl Drop for Arena` exist, so the promise now has an artifact and UC-09 executes it. Still PARTIAL, not cleared: no level-1 case matrix and no level-2 sweep covers teardown, and the row's OS-level “provably unused” claim is asserted only by the reuse-address proof in UC-09.]** |
| API-C08 cross-thread free is a first-class path | **UNTESTED - defect, 0 of 8 names** | the row's gate (*"two-thread mpsc free test"*) has not been written; `mpsc.rs` primitives are tested in isolation (`mpsc_test.rs:190` `many_producers_one_consumer_no_loss_no_duplicates`) but nothing wires the queue to `Arena::pop`/`ts_pop` |
| API-C09 introspection is safe from any thread | **UNTESTED - defect** | plan §9.6's concurrent-read test was never built (`docs-sam/fibmalloc-unit-map-sam.md:60`: "**test not built as written**: no `thread::spawn` in `arena_test.rs` (measured 0)"). Self-equality assertions (`uc_slice_test.rs:214`) are tautologies and I do not credit them |

**C-row count: 3 TESTED (C03, C05, C06), 3 PARTIAL (C02, C04, C07), 3 UNTESTED (C01, C08, C09).**

## 3. Backward trace: test to promise

### 3.1 Every test in `uc_slice_test.rs` (9 of 9)

| test | maps to | orphaned? |
|---|---|---|
| `uc01_alloc_write_read_free` (`:60`) | P1, P2, API-A01, API-B01, API-B03, API-C02, API-C04 | no |
| `uc02_grow_preserves_content` (`:90`) | P3, API-A03, API-C02 | no |
| `uc03_shrink_is_in_place_and_keeps_the_block_live` (`:119`) | P3, API-A03 | no |
| `uc04_second_arena_refuses_a_foreign_block` (`:149`) | P2, API-A04, API-C02 | no |
| `uc05_zero_and_null_are_not_errors` (`:175`) | P1, API-A01, API-C04 | no |
| `uc06_usage_is_reported_and_queries_are_side_effect_free` (`:199`) | P6, API-B07; **its second clause is a tautology** (`:205` compares `available_buffer()` with itself, `:214` compares `size_of_alloc` with itself), so the promise it claims is not the promise it tests | no, but **weak** |
| `uc07_page_class_grants_are_page_aligned` (`:227`) | P5, API-A05, API-C06 | no |
| `uc08_churn_alloc_and_free_without_aliasing` (`:251`) | P2, API-B03, API-C07 | no |
| `uc09_arena_teardown_returns_its_memory` (`:294`) | P9, API-B09, API-C07 | **ORPHANED AS A TEST**: body is `let a = Arena::new(); drop(a);` with no assertion. It is honest (the ignore reason is explicit) but it contributes zero proof, and by RTM rules a test with no assertion is not coverage. It is correct *documentation*, wrong as a *test* |

The 1:1 rule holds for UC-01..UC-08 (eight scenarios, eight tests, each with real assertions). It fails for
UC-09 (no assertion) and is absent for UC-10..UC-13 (no test). Note also that **UC-04 and UC-08 have no
spec-row problem but a naming problem**: `uc04_second_arena_refuses_a_foreign_block` is listed against
`doctor/wild.cpp`, which is a fault-injection/signal test, not a two-arena test; the actual scenario matches
`core/abcmalloc_arena.cpp`'s cross-arena arms better. The C++ evidence column for UC-04 should be corrected in
the spec, not the test.

### 3.2 `arena_test.rs`: tests that carry a user-visible promise

These 18 of 291 tests are the only ones a user-visible promise can rest on. The other 273 are machinery
(neither orphaned nor crust-tracing - they satisfy the internal ledger rows in §4) and I list only the
count, not the names, for them.

| test (`arena_test.rs`) | traces to | verdict |
|---|---|---|
| `allocate_refuses_zero_and_oversize_before_it_boots` (`:9305`) | P1, API-A01, API-C04 | valid |
| `allocate_tier_boundaries_are_exclusive_then_inclusive` (`:9332`) | P1, P11, API-A01, API-B01 | valid |
| `boot_provisions_one_window_and_leaves_the_demand_loop_at_the_end` (`:9269`) | P8 (partly), API-C06 | valid but does **not** prove P8 (see §2.1) |
| `pop_returns_an_owned_grant_and_reports_it_back_as_not_ours` (`:9559`) | P2, API-B03, API-C02 | valid |
| `pop_and_ts_pop_disagree_on_null_in_the_upstream_direction` (`:9539`) | API-B03, API-C02, ARENA-22 | valid |
| `ts_pop_retires_an_owned_grant_and_rejects_a_foreign_pointer` (`:9578`) | P2, API-C02 | valid |
| `release_refuses_a_pointer_in_no_reservation` (`:8646`) | API-C02 | valid |
| `release_refuses_a_region_owned_by_another_arena` (`:8663`) | P7, API-C02 | valid at mechanism altitude |
| `size_of_alloc_reports_the_grant_this_arena_made` (`:10154`) | API-A07, P6 | valid |
| `size_of_alloc_refuses_a_pointer_that_is_not_this_arena_s` (`:10181`) | P2, P7, API-C02 | valid |
| `the_const_queries_read_a_null_and_an_unmapped_pointer_as_not_ours` (`:10216`) | API-C02 | valid |
| `total_usage_reads_the_mapped_bytes_of_this_arena` (`:10236`) | P6, API-B07 | valid |
| `available_buffer_is_free_pages_scaled_to_bytes` (`:10251`) | P6, API-B07 | valid |
| `total_usage_of_class_matches_the_position_in_upstream_s_table` (`:10270`) | P6, API-C06 | valid |
| `dedicated_grants_a_region_of_its_own_and_accounts_the_rounded_length` (`:8155`) | P11, P6 (dedicated capacity half) | valid |
| `dedicated_refuses_an_unmappable_request_and_parks_the_descriptor` (`:8317`) | API-C04, P11 | valid |
| `purge_forgets_refs_debits_tier_bytes_and_discards_the_window` (`:7548`) | API-B09 (accounting half) | valid, wrong altitude for the promise |
| `push_reenters_the_gate_it_narrowed` (`:10110`) | API-C01-adjacent, ARENA-02/03 | valid |

**ORPHANED at the crust altitude: 273 of 291 `arena_test.rs` tests.** That is not a defect and the distinction
matters for the verdict: they are not "cost without value" because they trace to ARENA rows (§4), but they are
cost with **no user-facing value** - none of them can be cited in a release note as proof that the library does
what a caller would ask of it. The one genuinely wasted-looking cluster is the `#[cfg_attr(debug_assertions,
should_panic(...))]` family (e.g. `:1122`, `:1721`, `:1774`, `:2243`, `:2299`, `:2316`, `:2366`, `:4240`,
`:6219`, `:6691`, `:8105`, `:8299`, and 6 in the `run_at`/`narrow` block): 19 of 291 assert only that a debug
build panics on a bad internal argument, which no user can trigger through a public entry, since the public
entries check first. They earn their keep only as mutation-sweep bait (and §1.3 shows the sweep never targets
those functions).

No test in `gate_test.rs` or `mpsc_test.rs` is orphaned either: they trace to ARENA-01/02/04/05 and ARENA-08
respectively. But both suites trace to **zero P-rows and zero API-rows**, which is the structural finding: the
committed test body of this crate does not touch the user-visible contract at all.

### 3.3 One orphan found in the other direction: an assertion that cannot fail

`gate_test.rs:85` `gate_and_tokens_are_send_and_sync` is cited by koala's **ARENA-05** as the whole test
for *"the owner/borrow tokens are non-copyable and non-movable"*. Quoting its body (`:86-88`):

```rust
    assert_send_sync::<Gate>();
    assert_send_sync::<Owner<'_>>();
    assert_send_sync::<Exclusive<'_>>();
```

with the helper at `:82`: `fn assert_send_sync<T: Send + Sync>() {}`. That asserts **`Send + Sync`**, which is a
different property from **not `Copy` / not movable**. The requirement is in fact held, but by the type design,
not by this test: `gate.rs:308-309` states it ("Copy and move are deleted upstream (`:55-58`); in Rust that is
the default, since implementing `Drop` rules out `Copy`/`Clone`"). A test is only a witness when it asserts the
claim; ARENA-05 is therefore **HELD-BY-DESIGN, NOT-BY-ASSERTION**. The honest witness is a `compile_fail` case
(`fn _no_copy(o: Owner<'_>) { let a = o; let b = o; }` must not build) and none exists:
`grep -rn "compile_fail\|trybuild" fibmalloc-core/` returns **0 hits**, which also means plan §9.5's required
compile-fail case for `Owner`-less calls (`docs-sam/fibmalloc-arena-plan-sam.md:860-864`) is unwritten.

## 4. The internal level: ARENA-01..27, audited rather than inherited

koala's draft (`docs-sam/fibmalloc-requirements-traceability-sam.md`) is the only prior RTM. I re-checked every
cell that could be checked mechanically. All 45 `arena_test.rs`/`gate_test.rs`/`mpsc_test.rs` name-plus-line
pairs in its §5 tables resolve: each function name exists within +/-3 lines of the quoted number (zero
mismatches; two are off by exactly one: `boot_provisions_...` is at `:9269` not `:9270`,
`reclaim_for_empty_window_list_is_false` at `:3456` not `:3457`), and
`owner_reentry_performs_no_store` is in `gate.rs:483` as stated. The coordinates hold. These are the defects that
survive that check.

| row | koala's Test cell | my verdict | witness or why it fails |
|---|---|---|---|
| ARENA-01 one owner per arena; borrower excludes | MISSING at arena level | **UNTESTED at the claimed level** | `arena_test.rs` has no owner/exclusion test. `gate_test.rs:98`: `assert!(gate.is_active());` proves the `Gate` type, not the `Arena` invariant |
| ARENA-02 re-entrant acquisition is cheap | `gate_test.rs:108/:130/:432`, `arena_test.rs:10111` | **TESTED** | `gate_test.rs:116`: `assert!(gate.is_active(), "an inner drop made a store it was not allowed to make");`; `arena_test.rs:10122`: `assert!(!q.ptr.is_null(), "a queue miss re-acquires the gate for allocate");` |
| ARENA-03 gate scope fidelity (deliberate deviation) | `arena_test.rs:10111` | **TESTED for no-deadlock only** | same witness. The fidelity half cannot be "passed" by a test; it needs the user ruling the draft already asks for |
| ARENA-04 borrower-side ordering / membarrier | `gate_test.rs:401/:370/:388` | **PARTIAL** | `gate.rs:88`: `const PRODUCTION_MEMBARRIER: bool = false;` means the real-fence arm never runs in this build; only the fallback shape is witnessed |
| ARENA-05 tokens non-copyable, non-movable | `gate_test.rs:85` | **NOT ASSERTED** | see §3.3: the cited test proves `Send + Sync`, a different claim |
| ARENA-06 `freeze_sheet`/`relinquish` fail closed | MISSING | **UNTESTED** | `Gate::try_acquire_exclusive` (`arena.rs`-side consumer count: 0 outside `gate.rs`) has no arena-level witness |
| ARENA-07 worker hand-off | MISSING | **UNTESTED** | `adopt_worker`, `release_worker_cache` absent from `arena.rs` |
| ARENA-08 64-entry inbox, overflow spill | layout const + `mpsc_test.rs` | **PARTIAL** | real: `arena.rs:7365`: `assert!(size_of::<MpscFreeQueue<64>>() == 4224, "64 slots * 64 + two padded counters");` and `mpsc_test.rs:190`; but "the owner processes at most 64 per drain" has no witness because `drain_inbox` is unported |
| ARENA-09 retirement is quarantine | 8 named tests | **TESTED** | `arena_test.rs:8510`, `:8941`, `:4747` verified at those lines (`quarantine_run_makes_the_run_the_head_of_its_rank`, `release_retiring_a_whole_grant_quarantines_it`, `vacate_slot_skips_the_release_for_a_retired_run`) |
| ARENA-10 per-run liveness is atomic, neighbours stay readable | `:6011/:7779/:7805/:7893/:5028` | **TESTED single-threaded** | all five verified (`:6011`, `:7778`, `:7804`, `:7892`, `:5027`). The tearing half is untestable here: 0 `thread::spawn` |
| ARENA-11 drain budget 64 vs 2 | MISSING | **UNTESTED** | open upstream contradiction; needs a user ruling before a test can be written |
| ARENA-12 twelve `micron::atom::` sites keep their ordering | 8 tests + "no two-thread test" | **PARTIAL** | `arena_test.rs:707` `account_stores_the_value_it_is_given` and `:10247` verify *value identity*; ordering is unobservable single-threaded. Koala's caveat is correct |
| ARENA-13 `pending` tolerates foreign writes | MISSING | **UNTESTED** | `sync_remote`/`drain_inbox`/`pop_overflow` absent |
| ARENA-14 provisioning is a compile-time budget | `:9270/:824/:1159/:368` | **PARTIAL** | verified `:9269`, `:823`, `:1158`, `:367`. But `config.rs:204`: `pub const BYTES_PER_WORKER: usize = 0;` and `:225`: `pub const CLASS_DEMAND: [usize; FIB_CLASSES] = [0; FIB_CLASSES];` make `:232`: `pub const PROVISIONED: bool = BYTES_PER_WORKER != 0 \|\| const_any_nonzero(&CLASS_DEMAND);` false, so the budget clause cannot execute |
| ARENA-15 single-thread freestanding is a supported profile | "no `#[test]`; the const assert is the only screen" | **NOT APPLICABLE / BLOCKED** | `gate.rs:51-52` pins `MULTITHREAD_SAFE` **true**, so the profile the promise describes cannot be built at all. Honest deviation, but it is what makes P11's lock clause untestable |
| ARENA-16 public API callable by a non-owner | 4 tests, no cross-thread case | **PARTIAL** | `arena_test.rs:10181/:10216/:9540/:9579` verified. The routing half of the claim is unported |
| ARENA-17 profile pinned at compile time | `:368` + const asserts | **TESTED** | `arena_test.rs:380-383` const block: `assert!(HOT_ENABLED, ...)`, `assert!(!SUBTREE_RECLAIM, ...)`, `assert!(!PERSISTENT_MODE, ...)`; `config.rs:401/402/459/465/468/469` const asserts, all verified |
| ARENA-18 `hot_enabled` is a conjunction of twelve | `:381`, `:394` | **TESTED** | `arena_test.rs:381` and `:394`: `assert_eq!(WINDOW_LIMIT, 9);` |
| ARENA-19 `run-batch` selects a type, so it is a feature | `:385-389` + gate stage | **TESTED** | `:385-388` compares `size_of::<Magazine>()` against the concrete `BatchMagazine`/`StackMagazine`; stage at `run-gates-sam.sh:327` |
| ARENA-20 subtree reclaim off, whole-window reclaim | 4 `reclaim_for_*` + marker | **TESTED for the tests; marker MISSING** | `arena_test.rs:3456/:3503/:3612/:3464` verified |
| ARENA-21 every unported body is marked | MISSING | **UNTESTED** | measured `grep -cE '1508\|1518\|1529\|1551' fibmalloc-core/src/arena.rs` = **0**. One comment plus one grep-test closes it |
| ARENA-22 `no_std`, and `ts_pop` is owner-gated not TLS | `:9540/:9579` | **TESTED** | `:9594-9596` quoted in P2, plus `#![cfg_attr(not(test), no_std)]` |
| ARENA-23 no `Send`/`Sync` on `Run`/`Window`/`Direct` without justification | `gate_test.rs:85` | **UNTESTED / UNDECIDED** | the cited test concerns gate tokens, not the three named types. No assertion either way exists |
| ARENA-24 `resize`'s seven return paths behave as upstream | **MISSING at the time of koala's audit** | **PARTIAL at unit altitude as of `20c606f`, premise still wrong** | `grep -c resize fibmalloc-core/src/arena_test.rs` was 0, so koala was right for the unit file as audited; dromedary's 9.7 matrix (`20c606f`) now puts 11 `resize_` cases there and 20 scenario sites exist (`uc02_realloc_test.rs`, `uc_slice_test.rs`), covering six of seven paths of `arena.hpp:1185`-`:1217` (the seventh, `:1202`, is compile-time dead under `assert!(!REDZONE)` at `config.rs:402`). The correction: because `push` drops its token before `allocate` (`arena.rs:6764` deviation 2, restated at `arena_test.rs:10115-10120`), the triple-nesting chain the row is built on **is not observable through the gate**, so the planned §9.7 matrix cannot witness that claim without a new instrumentation seam |
| ARENA-25 version-2 `FIBI` descriptor + relocated roots section | MISSING | **UNTESTED (deferred)** | no inspect tool exists in `../fibmalloc-sam-tools/src/` agreed, and the draft's note that our docs overstate it stands |
| ARENA-26 weak C entry points + `__boot_abcmalloc` | MISSING | **UNTESTED (phase 5)** | verified: zero `no_mangle`, zero `extern "C"` definition, zero `GlobalAlloc` in `fibmalloc-core/src/` |
| ARENA-27 concurrent soak across arenas | MISSING | **UNTESTED (phase 6)** | agreed; also unbuildable as a race test until U12 |

**ARENA recount: 8 TESTED (02, 03, 09, 10, 17, 18, 19, 20, 22 = 9 counting ARENA-03's narrower claim, so 8 with
ARENA-03 downgraded to partial), 5 PARTIAL (04, 08, 12, 14, 16), 2 HELD-BUT-NOT-ASSERTED (05, 23),
1 PROFILE-BLOCKED (15), and 11 UNTESTED (01, 06, 07, 11, 13, 21, 24, 25, 26, 27 plus ARENA-20's marker half).**
The draft's §6 claim of "rows carrying MISSING for an untested half = 12" is consistent with this recount within
the ARENA-20/24 rounding.

## 5. Depth and breadth per UC: level 0, then the level-1 case list

Every case list below is **derived from the C++ test named in the spec's evidence column**, quoted with its line
so the derivation is auditable. Markers: **[L0]** = asserted by the level-0 scenario test; **[U]** = asserted by
a named `arena_test.rs` unit test (right claim, wrong altitude); **[X]** = no assertion anywhere = the missing
breadth, with every constant at its own coordinate in `fibmalloc-core/src/config.rs`:
`FIB_UNIT` = 4096 (`fibmalloc-core/src/config.rs:22`),
`CLASS_PRECISE` = 256 (`fibmalloc-core/src/config.rs:90`),
`CLASS_SMALL` = 512 (`fibmalloc-core/src/config.rs:160`),
`CLASS_MEDIUM` = 4096 (`fibmalloc-core/src/config.rs:162`),
`CLASS_LARGE` = 32768 (`fibmalloc-core/src/config.rs:164`),
`CLASS_HUGE` = 262144 (`fibmalloc-core/src/config.rs:94`),
`FIB_DIRECT_LIMIT` = 262144 (`fibmalloc-core/src/config.rs:120`),
`SHEET_ALIGN` = 2097152, the super-page (`fibmalloc-core/src/config.rs:28`),
and `FIB_UNITS` = 511 pages per window (`fibmalloc-core/src/config.rs:46`).
The constants are written as shifts, e.g. `pub const CLASS_PRECISE: usize = 1 << 8;`, so the decimal value is the
screened claim and the shift is the source.

**[X-CRUST]** is a fourth marker added by the 23 Dec annotations, deliberately kept distinct from the three above: it marks
a case whose assertion exists in `fibmalloc/tests/abi_interpose_sam.rs`, i.e. in a real process driving the published
shared object. It is not spelled **[L0]** because no `uc_slice_test.rs` case asserts it, and not **[U]** because no
`arena_test.rs` test names it; the claim it proves is a C promise, so a preloaded process is the right altitude for it
even though the core entry point may not exist. Where a row keeps **[X]** and gains an annotation anyway, the annotation is
a *divergence or a reason*, not coverage - the interior-pointer row in UC-11 is the clearest instance of that.

### UC-01 allocate, fill, read back, free

- **Level 0**: `uc01_alloc_write_read_free` (`uc_slice_test.rs:60`). Exists, **passes**, and is committed
  (landed in the crust slice commit this document names in §7.4.3). Assertions:
  `:66` `assert!(c.len >= SIZE, "UC-01: grant {} must be at least the request {}", c.len, SIZE);`, `:73`
  `assert_eq!(*c.ptr.add(i), (i & 0xFF) as u8, "UC-01: byte {} did not read back", i);`, `:77`
  `assert!(a.pop(c.ptr, 0), "UC-01: freeing a pointer it owns must be accepted");`
- **Provenance**: `tests/simple.cpp:13-22` - `void *ptr = abc::malloc(SIZE);` / `assert(ptr != nullptr);` (`:14`),
  `assert(mem[i] == static_cast<unsigned char>(i & 0xFF));` (`:19`), `abc::free(ptr);` (`:22`). Also
  `core/abcmalloc_arena.cpp:46-57`: `require_true(mem.len >= 1000);` (`:52`), `require_true(arena.pop(mem));`
  (`:56`). The Rust test is a faithful 1:1 port of `simple.cpp`. **Good.**
- **Level-1 case list** (from `abcmalloc_core_allocators.cpp:90` size array, `broad.cpp:329` boundary array,
  `abcmalloc.cpp:73-133` per-tier cases):

| case | value(s) | C++ source | today |
|---|---|---|---|
| size ladder, sub-page | 1, 2, 4, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4095 | `alignment.cpp:15` (`sizes = {1,2,4,...,4096}`); `broad.cpp:329` | **[U]** partially: `arena_test.rs:9349-9351` pins `(1,32)`, `(32,32)`, `(4095,4096)` lengths, but **never writes to the grant**; **[X]** for 64/128/256/512/1024/2048 fill-and-read |
| class edges | 255/256/257 (`CLASS_PRECISE`), 511/512/513, 4095/4096/4097, 32767/32768/32769, 262143/262144/262145 | `abcmalloc_realloc.cpp:60-66` (`kBoundaries`), `abcmalloc.cpp:93` ("small tier: 513B"), `:113` ("large tier: 32 KiB"), `:125` ("huge tier: 256 KiB") | **[X]** for fill/read. `arena_test.rs:9348-9357` has only 8 of these 18 values and asserts lengths, never writability |
| page / super-page / huge | 4096, 2097152 (`SHEET_ALIGN`), 1<<20, 1<<25 | `abcmalloc_sizes.cpp:80` (`for (int shift = 12; shift <= 31; ++shift)`) with `sb::require(spot_write_verify(p, S, 0xAA));` (`:95`); `abcmalloc_huge_boundary.cpp:71-80` (order-8 cliff `2^25-32`, `2^25-31`, `2^25`) | **[X]** nothing above `1 << 20` is filled-and-read at any altitude; `abcmalloc_sizes.cpp:49-60`'s `spot_write_verify` (head/mid/tail) has no Rust counterpart |
| write every byte, read every byte | as `simple.cpp:17-20` | same | **[L0]** for one size (1024) only |
| negative: null / zero | 0 | `broad.cpp:137-151` (`test_zero_allocation`; `void *p = abc::malloc(0);` then the `ptr1 == nullptr \|\| ptr1 != ptr2` check) | **[U]** `arena_test.rs:9318`; **[L0]** via UC-05. But `broad.cpp`'s *distinctness* clause for `malloc(0)` results is **[X]** |
| negative: free a wild / dead pointer | stack address, freed pointer, `0x10`, non-canonical | `doctor/wild.cpp:37-43`; `fib/reuse.cpp:16` (`abc::__route_dealloc(p + 32, 0)`) and `:18` (`if ( abc::__route_dealloc(p, 0) ) return 3;`) | **[U]** `arena_test.rs:9594-9595`, `:8650-8652`; **[X]** interior-pointer free (`p + 32`, `p + 699`) is never tried on `pop`/`ts_pop` at any altitude - that is the single most valuable missing case in this UC |
| profile variants | default, `run-batch`, LAUNDER, REDZONE | `fib/run_batch.cpp`; `abcmalloc_harden.cpp:196` (redzone alignment case) | **[X]** UC-01 is not cfg-gated at all; `arena_test.rs` gates 7 tests with `#[cfg(not(feature = "run-batch"))]` (`:7777`, `:7803`, `:7840`, `:7856`, `:7891`, `:7921`, `:9380`) and none of them is a scenario test. LAUNDER/REDZONE arms are const-folded (`config.rs:402`, `:459`), so they need a *documented descope*, not a test |

### UC-02 grow a block, keep the leading bytes

- **Level 0**: `uc02_grow_preserves_content` (`:90`). Exists, **passes**, committed at `4a3306c`. `:99`
  `assert!(!grown.is_null(), "UC-02: growing a live owned block must succeed");`, `:100`
  `assert_ne!(grown, old.ptr, ...)`, `:103` byte-identity over 64 bytes.
- **Provenance**: `tests/realloc.cpp:20-27` (grow loop, `new_size = 16 + (i % 64)`, `std::memcpy(new_block,
  blocks[i], 16)`) - note honestly: **`realloc.cpp` does not call `realloc` at all**; it allocates, memcpys, and
  frees. The real semantic source is `rigor/abcmalloc_realloc.cpp:115-145`, whose assertions are
  `require_true(q1 >= n1);` (`:131`) and `require_true(full_check(c, keep, 0xAA, static_cast<u32>(it)));` (`:136`)
  with `keep = mn(n0, n1)`. Also `abi/standalone.c:16-21`: `unsigned char *q = realloc(p, 8192);` then
  `if ( q[31] != 42 ) return 3;`.
- **Spec defect to fix in words, not code**: the spec's §2 evidence cell for UC-02 says
  "`tests/realloc.cpp` step 2". That file proves nothing about resize. Cite `abcmalloc_realloc.cpp:115` and
  `standalone.c:16` instead.
- **Level-1 case list** (from `abcmalloc_realloc.cpp:60-66`, `:118`, `:203-245`):

| case | value(s) | C++ source | today |
|---|---|---|---|
| grow ladder | 64 -> {65, 128, 512, 4096, 32768, 262144, 1<<20} | `abcmalloc_realloc.cpp:127-131` (`n1 = sample_size_longtail(r)`, tiers via `SZ_PRECISE..SZ_HUGE` in `support/abc_rigor.hpp:163-167`) | **[X]** one case only (64 -> 4096) |
| `keep` clamping | `keep` < old, == old, > old, == `usize::MAX` (upstream default `~usize{}`, `arena.hpp:1185`) | `abcmalloc_realloc.cpp:135` ("realloc preserves min(keep, old, n)") | **[X]** `uc02` passes `keep=64` only. **The default-widest case, which is what C++ callers get, is never passed** |
| tier-crossing walk | every boundary in `kBoundaries` (22 values, `abcmalloc_realloc.cpp:60-66`), ascending and descending | `abcmalloc_realloc.cpp:203-226` (`for start...for j...`) with `require_true(full_check(b, surviving, ...))` (`:221`) | **[X]** 0 of 22 |
| identity: `n == old` | request == usable size | `abcmalloc_realloc.cpp:242` (`byte *d = static_cast<byte *>(abc::realloc(c, qc));`) | **[X]** |
| `n == 0` on a live block -> null + free | `resize(p, 0, keep)` | `abcmalloc_realloc.cpp:236-237` (`byte *b = abc::realloc(a, 0); require_true(b == nullptr);`) | **[X]** and this is API-A03's stated clause |
| neighbour isolation after grow | fill dense field, grow random members, re-verify *all* blocks | `abcmalloc_realloc.cpp:147-200` ("growing one block never tramples another"; `require_true(full_check(p[i], qs[i], i, gen[i]));` at `:183`, `:194`) | **[X]** **the highest-value gap in the whole document**: the C++ comment (`:10-17`) says this test exists because of a real 2026-05-22 realloc bug where an over-reported size trampled an adjacent live block. Rust has no analogue |
| negative: foreign / dead pointer | `resize(foreign, n, keep)` | `arena.hpp:1189` returns 0 for a non-owned pointer | **[U]** 11 resize cases in `arena_test.rs` as of `20c606f`; scenario coverage is in `uc02_realloc_test.rs` |
| profile variants | `run-batch`, `--all-features` run of the resize cases | `fib/run_batch.cpp:35-38` | **[X]** |

### UC-03 shrink in place

- **Level 0**: `uc03_shrink_is_in_place_and_keeps_the_block_live` (`:119`). Exists, passes, committed at `4a3306c`, and is
  the strongest of the nine: `:129` `assert_eq!(same, c.ptr, ...)` (pointer identity), `:131-132` first and last
  byte intact, `:134` `assert!(a.state.present(same), "UC-03: an in-place shrink must not free anything");`,
  `:136` `assert!(!a.pop(same, 0), "UC-03: and not freeable twice");` (double-free refusal).
- **Provenance**: `tests/realloc.cpp:30-37` (again a manual memcpy, not `realloc`); the semantic source is
  `arena.hpp:1195-1209` and `abcmalloc_realloc.cpp:211-222` (shrink leg of the boundary walk).
- **Level-1 case list**:

| case | value(s) | C++ source | today |
|---|---|---|---|
| shrink ladder | old -> {old-1, old/2, 1, 0} | `abcmalloc_realloc.cpp:215-221` (`surviving = mn(surviving, kBoundaries[j])`) | **[X]** one ratio (1/2) |
| in-place across every class edge | 262144 -> 4096, 4096 -> 256, 512 -> 32 | `abcmalloc_realloc.cpp:60-66` | **[X]** |
| usable-size honesty after shrink | `query_size(c) >= n` and the region stays writable | `abcmalloc_realloc.cpp:218` (`require_true(abc::query_size(c) >= kBoundaries[j]);`), `:139-140` ("the whole new usable region must be writable") | **[X]** - no Rust test checks that a shrunk block is still writable to its new length |
| content preservation = `min(keep, old, n)` | see keep-clamping in UC-02 | `abcmalloc_realloc.cpp:135` | **[X]** |
| double-free after shrink | **[L0]** `:136` | `fib/reuse.cpp:18` | **[L0]** + **[U]** `arena_test.rs:9573` |
| profile variants | `run-batch` | `fib/run_batch.cpp:27-30` | **[X]** |

### UC-04 refuse a pointer that is not mine

- **Level 0**: `uc04_second_arena_refuses_a_foreign_block` (`:149`). Exists, passes, committed at `4a3306c`. `:158`
  `assert_eq!(b.state.size_of_alloc(ca.ptr), 0, "UC-04: foreign block reports no length");`, `:160`
  `assert!(!b.pop(ca.ptr, 0), "UC-04: foreign free is refused, not accepted");`, `:163`
  `assert!(a.pop(ca.ptr, 0), "UC-04: the owner can still free it");` - the last one is what makes this a
  no-side-effect test, not just a boolean test. **This is the best-constructed test in the suite.**
- **Provenance**: claimed `tests/doctor/wild.cpp`; actually `wild.cpp` is a signal/fault test (`:35`
  `micron::syscall(SYS_tgkill, ...)`), and the real provenance is `core/abcmalloc_arena.cpp` plus
  `abcmalloc_harden.cpp:152` (`test_case("zero-on-free: foreign pointer is not written through")`) and
  `rigor/abcmalloc_cross_sized.cpp:115` (`test_case("cross-thread sized free (VA resident)")`). Spec fix again.
- **Level-1 case list**:

| case | value(s) | C++ source | today |
|---|---|---|---|
| foreign, live, other arena | **[L0]** `:158-163` | `abcmalloc_harden.cpp:152-160` | **[L0]** **[U]** `arena_test.rs:10196-10206`, `:8671-8676` |
| dead pointer (freed once) | **[L0-partial]** `uc03:136` | `fib/reuse.cpp:18` | **[L0]**, **[U]** `arena_test.rs:9573` |
| interior pointer into own block | `p+32`, `p+699` (700-byte grant spanning two pages) | `fib/reuse.cpp:16`: `if ( abc::__route_dealloc(p + 32, 0) \|\| abc::__route_dealloc(p + 699, 0) \|\| abc::query_size(p) < 700 ) return 2;` | **[X]** for `pop`; **[U]** only via `extent` internals (`arena_test.rs:7293` `extent_direct_interior_address_is_zero`, `:8716` `release_refuses_an_interior_pointer_into_a_direct`) - never through a public free |
| pointer outside any reservation | `0x10`, `0xdead000000000000`, non-canonical | `doctor/wild.cpp:38`, `:42` | **[U]** `arena_test.rs:10229-10230`; **[X]** at scenario altitude |
| null free | **[L0]** `uc05:182` | `broad.cpp:117` | **[L0]** |
| `mprotect`-guard / unmapped-after-free | `faults.cpp`, `overflow.cpp` | `doctor/faults.cpp`, `doctor/overflow.cpp` | **[X]** (needs U11's unmapping to be expressible) |
| cross-thread foreign | two threads, one grant | `abcmalloc_cross_sized.cpp:115`, `:126` | **[X]** blocked on API-C01/C08 |
| profile variants | `run-batch`, `persistent` (no-resurrection) | `abcmalloc_persistent.cpp:145` (`test_case("persistent: re-free of a tombstoned block is terminal (no resurrection)")`) | **[X]** |

### UC-05 zero-size and null are handled, not errors

- **Level 0**: `uc05_zero_and_null_are_not_errors` (`:175`). Exists, passes, committed at `4a3306c`, and covers more than
  its own UC: `:180` null chunk, `:181` `assert_eq!(c.len, 0, ...)`, `:182`
  `assert!(a.pop(core::ptr::null_mut(), 0), "UC-05: `pop(null)` is success (`:1095`)");`, `:183`
  `assert!(!a.ts_pop(core::ptr::null_mut(), 0), "UC-05: `ts_pop(null)` is not (`:1122`)");`, `:184`
  `assert!(!a.gate.is_active(), "UC-05: no path here leaks the owner scope");`, `:187` resize-from-null.
- **Provenance**: `malloc.hpp:199-205` (`size == 0` -> null), `broad.cpp:137-151` (`test_zero_allocation`),
  `broad.cpp:164-165` (`test_case` equivalent for `realloc(NULL, 100)`).
- **Level-1 case list**:

| case | value(s) | C++ source | today |
|---|---|---|---|
| `allocate(0)` -> empty | **[L0]** | `broad.cpp:143` | **[L0]** **[U]** `arena_test.rs:9318` |
| `allocate(usize::MAX)`, `MAX/2`, `MAX-1` | guard order proof | `abcmalloc_sizes.cpp:80-98` (shift ladder with the `__alloc_limit` guard at `:85-87`) | **[U]** `arena_test.rs:9319`-`:9328` (asserts `provisioned`/`window_count` stayed false/0 for MAX and became true/1 for `MAX >> 1`; the test comment at `:9312`-`:9313` says the side effect is the only thing separating the two guard orderings, which is exactly the right witness). **[X]** at scenario altitude |
| `pop(null)` succeeds vs `ts_pop(null)` fails | **[L0]** `:182-183` | `arena.hpp:1095` vs `:1122` | **[L0]** **[U]** `arena_test.rs:9540` |
| two zero allocations are distinct / both freeable | `broad.cpp:137-151` | same | **[X]** |
| `realloc(NULL, n)` -> allocation, then freeable | **[L0]** `:187-188` | `broad.cpp:164-165` | **[L0]** |
| `realloc(p, 0)` -> null and frees | `abcmalloc_realloc.cpp:236-237` | same | **[X]** (also UC-02)  **[23 Dec, dromedary: ~~**[X]**~~ **is now [X-CRUST]**: pinned by `fibmalloc/tests/abi_interpose_sam.rs:898` - null returned (`fibmalloc/tests/abi_interpose_sam.rs:899`) *and* the original released, which is the half that makes the null meaningful (`fibmalloc/tests/abi_interpose_sam.rs:903`). Recorded as a decision, not an accident, at `fibmalloc-abi/src/lib.rs:21`, because glibc instead returns a fresh minimum block. Core altitude unchanged: this is the crust's `realloc`, and the UC-02/03 `resize` battery still does not exercise `n == 0` through `Arena::resize`.** |
| alignment edge: `posix_memalign(out=NULL)`, `a=24`, `a=2` | `abcmalloc_c_aligned.cpp:192-194`: `require(posix_memalign(&bad, 24, 64) != 0);` / `require(posix_memalign(&bad, 2, 64) != 0);` / `require(posix_memalign(nullptr, 64, 64) != 0);` | same | **[X]** and belongs to UC-11 |

### UC-06 ask how much the heap holds, without disturbing it

- **Level 0**: `uc06_usage_is_reported_and_queries_are_side_effect_free` (`uc_slice_test.rs:207`). Exists and
  passes, committed at `4a3306c`. **It used to be a false PASS** (§7.1 defect 2): an earlier revision proved the
  side-effect-free clause with self-equality - comparing `available_buffer()` with itself, and `size_of_alloc(p)`
  with itself - assertions no implementation could fail. The current body asserts things that can fail: an
  eight-field snapshot of usage, `available_buffer`, both `size_of_alloc` variants, `shared_size_of_alloc`,
  `present`, `has_provenance` and `gate.is_active()` (`:223`-`:234`), compared against itself only after **nine
  further rounds** of every query (`:237`-`:243`), the wrapper identity `assert_eq!(first.3, first.2, ...)` at
  `:247` which compares **two different functions**, a null-pointer read of 0 at `:251`, and post-release
  inertness at `:256`-`:262`. Weaker by design: `assert!(after >= before, ...)` at `:217` cannot fail because the
  intervening operation is an allocation. The unit-altitude precedent is `arena_test.rs:10172`, which compares the
  shared query against the ordinary one for the same pointer and names the forwarding line in its message, rather
  than comparing a value with itself.
- **How to fix it (concrete, not a complaint)**: capture a *before* snapshot of every introspection field
  (`mapped_bytes`, `free_pages`, `window_count`, `tier_bytes[..]`, `live_objects`), call each query twice, and
  assert the snapshot is unchanged, plus assert `total_usage()` *decreases* after `release_spare()` so the
  monotonicity claim becomes falsifiable.
- **Provenance**: `core/abcmalloc_info.cpp:13-18` - and read it honestly: it is a *printer* with **no assertion
  at all** and `return 1;` (`:19`). It cannot seed a test. The assertion-bearing introspection witnesses are
  `abcmalloc_c_aligned.cpp:139` (`require(after <= before + (1ULL << 20));` over 10,000 alloc/free pairs) and
  `fib/reuse.cpp:26`/`:38` (`is_present` checks).
- **Level-1 case list**:

| case | value(s) | C++ source | today |
|---|---|---|---|
| usage nonzero after boot | **[L0-partial]** | `abcmalloc_info.cpp:13` (no assert) | **[L0]** `:204`, **[U]** `arena_test.rs:10247` |
| usage is capacity, not live payload | document + assert that freeing does not reduce it | `../fibmalloc-upstream-sam/README.md:210` (upstream) | **[X]** - and this is a *polarity* claim: a test asserting `after_free < before_free` would be wrong |
| per-class variants | all five (`precise, small, medium, large, huge`) | `abcmalloc_info.cpp:14-18` | **[U]** `arena_test.rs:10271` only (positional table check); **[X]** for values after real grants |
| query is pure | snapshot-diff over 6 fields, called 3x | no C++ witness; Rust-specific | **[X]** (tautologies do not count) |
| no growth over a churn loop | 10,000 pairs, `musage` delta <= 1 MiB | `abcmalloc_c_aligned.cpp:132-153` | **[X]** - `uc08` churns 256 pairs and never looks at usage |
| dedicated mappings counted | grant 700_000, then `total_usage` includes it | `../fibmalloc-upstream-sam/README.md:210` (verbatim: "the mapped capacity of published windows and dedicated mappings") | **[X]** `arena_test.rs:10236` covers `mapped_bytes` equality only |
| `run-batch` variant | same numbers in both magazine shapes | `arena_test.rs:9367-9369` comment says `mapped_bytes` separates `small` from `whole` "identically under default and `--all-features`" | **[U]** (for that one pair), **[X]** for the scenario |

### UC-07 trust the alignment for the size class

- **Level 0**: `uc07_page_class_grants_are_page_aligned` (`:227`). Exists, passes, committed at `4a3306c`: `:235`
  `assert_eq!(addr % FIB_UNIT, 0, "UC-07: a >= page request is page-aligned (addr {:#x})", addr);` over
  `[FIB_UNIT, FIB_UNIT*4, FIB_UNIT*16]` (`:231`).
- **Provenance**: `tests/alignment.cpp:15-26` - ladder `{1,2,4,8,...,4096}` (`:15`) and
  `assert(is_aligned(p, alignof(std::max_align_t)));` (`:25`); `rigor/abcmalloc_c_aligned.cpp:27-28`
  (`alignments[] = {8,...,4096}`, `sizes[] = {1,7,32,100,333,4096,65536}`) with `require(is_aligned(p, a));`
  (`:75`, `:82`, `:89`); `rigor/abcmalloc.cpp:84` ("precise tier: 256B - pointer naturally aligned");
  `abcmalign_sizes.cpp:94` (`sb::require(ptr_is_aligned(p, 8));`).
- **Note the altitude gap**: `alignment.cpp` asserts the *platform minimum* (16-byte `max_align_t`) for every
  size; `uc07` asserts the *page* alignment for three page-and-above sizes. Neither asserts the sub-page class
  alignment ladder, which is what a Rust caller of `alloc(48)` actually relies on.
- **Level-1 case list**:

| case | value(s) | C++ source | today |
|---|---|---|---|
| sub-page ladder + min-align | sizes 1,2,4..4096, assert `% alignof(std::max_align_t) == 0` | `alignment.cpp:15`, `:25` | **[X]** - no Rust test asserts 8/16-byte alignment for small grants |
| class-edge alignment | 32 -> 32, 255/256/257, 511/512/513 | `abcmalloc.cpp:84`, `:93`; `abcmalloc_core_allocators.cpp:90` size array | **[U]** geometry only: `arena_test.rs:5373` `new_small_geometry_matches_the_upstream_formulas_for_every_class`; **[X]** for observed addresses |
| page and super-page natural alignment | 4096, 2097152 | `../fibmalloc-upstream-sam/README.md:292`; `uc07` | **[L0]** for 4096/16384/65536; **[X]** for `SHEET_ALIGN` |
| huge tier alignment | 262144, 1<<25 | `abcmalloc_sizes.cpp:80-98`; `abcmalloc_huge_boundary.cpp:71-80` | **[X]** |
| explicit alignment API | `a` in {8..4096} x `s` in {1,7,32,100,333,4096,65536} = 63 pairs | `abcmalloc_c_aligned.cpp:70-93` | **[X]** (no API; UC-11) |
| negative: non-power-of-two `a`, `s % a != 0`, null out-param | 24, 2, `nullptr` | `abcmalloc_c_aligned.cpp:192-194` | **[X]** |
| interior over-aligned pointer resolves to base | `block_of(p)` != `p` at least once: `require(over_aligned != 0);` | `abcmalloc_c_aligned.cpp:112-130` (`:127`) | **[X]** |
| profile variants | LAUNDER/`harden` (redzone keeps natural alignment) | `abcmalloc_harden.cpp:196-206` | **[X]**, and const-folded off: needs a D4 ruling |

### UC-08 churn without aliasing or exhaustion

- **Level 0**: `uc08_churn_alloc_and_free_without_aliasing` (`:251`). Exists, passes, committed at `4a3306c`, and is the
  second-best test here: `:266` `assert_ne!(live[i], live[j], "UC-08: round {round} aliased slots {i} and {j}");`
  (O(N^2) distinctness over N=64, 4 rounds), `:270`
  `assert!(a.pop(*slot, 0), "UC-08: round {round} refused a pointer it just handed out");`, `:276`
  `assert!(!c.ptr.is_null(), "UC-08: arena still serves after churn");`.
- **Provenance**: `fib/reuse.cpp:10-19` (48 slots of 700 bytes, then per-slot refuse-then-free-then-refuse) and
  `core/abcmalloc_leak.cpp:22-26` (unbounded `alloc(1025)`/`dealloc` loop). Both are stronger than the Rust
  version in one respect: `reuse.cpp` asserts *reincarnation* (`:26`: `if ( again != b.ptr || !abc::is_present(a.ptr
  ) ) return 6;`) - a freed block must come back - and `:18` asserts a second free is refused.
- **Level-1 case list**:

| case | value(s) | C++ source | today |
|---|---|---|---|
| exact reuse of a freed slot | alloc A, alloc B, free B, alloc => B's address | `fib/reuse.cpp:25-26` | **[X]** - deliberately omitted per the test's own comment (`uc_slice_test.rs:247-249`). Defensible for a stress test, **not** defensible as the only churn proof: without it, a `release` that forgets to relist a run still passes UC-08 |
| stride ladder | 32 (run of 128 slots), 96, 700 (spans two pages), 1025, 4096 | `abcmalloc_arena.cpp:60` ("push/pop round-trips over a mixed-size run and recycles"), `fib/run_batch.cpp:11` (256 x 32), `core/abcmalloc_leak.cpp:24` (1025), `fib/reuse.cpp:12` (700) | **[L0]** for 96 only; **[U]** `arena_test.rs:7804` (all slots of one run), `:5373` |
| boundary sizes | 768-byte slot spanning two pages, `p+699` tail | `fib/reuse.cpp:8-9` (comment) and `:16` | **[X]** |
| capacity exhaustion | allocate until null, then free one, then succeed | `abcmalloc_huge_boundary.cpp:83-100` (bracket walk to cap); `abcmalloc_sizes.cpp:22-23` ("tier-exhaust tests at 2^18 .. 2^24 push past the 64-sheet huge-tier cap") | **[X]** |
| double-free inside churn | free twice, assert second refused, keep going | `fib/reuse.cpp:18` | **[X]** (only once, in UC-03) |
| free-half-shuffle | 1000 allocs, shuffle, free in random order | `core/abcmalloc_leak.cpp:20-29` | **[X]**; UC-08 frees in allocation order every round |
| usage stays flat | 10,000 pairs, `musage` delta bounded | `abcmalloc_c_aligned.cpp:132-153` | **[X]** |
| poison/zero-on-free visibility | freed slot reads as poison/zero | `abcmalloc_harden.cpp:165` (`test_case("poison-on-free: freed block carries the poison byte")`) | **[X]** - `POISON_ON_FREE`/`ZERO_ON_FREE` exist (`config.rs:281/287`, asserted at `:461-463`) and no test observes their effect |
| profile variants | `run-batch` (128-slot run, batched magazine), LAUNDER | `fib/run_batch.cpp:20` (`if ( r.slots != 128 \|\| !r.has(0) \|\| r.used != (cached ? 64 : 1) ...) return 2;`) | **[X]** for the scenario; **[U]** `arena_test.rs:7856` (`take_slot_refuses_a_run_that_has_no_vacancy`) is the only cfg-gated grant test and it is not a churn test |

### UC-09 destroy the arena, return its memory

- **Level 0**: **none.** `uc09_arena_teardown_returns_its_memory` (`:294`) is `#[ignore]`d and its body has no
  assertion (`:298-299`: `let a = Arena::new(); drop(a);`). I record it as **UNTESTED**, not "stubbed", because
  the RTM rule is about proof. The `#[ignore]` text is itself accurate and honest (`:293`).
- **Provenance**: `fib/teardown.cpp:27-44` - 4096 live blocks over sizes `{64, 384, 1500, 8192}` (`:12`), each
  filled with a keyed pattern (`:30`), then freed in xorshift-random order with a full pattern re-verify before
  each free (`:40-41`: `if ( block.p[j] != pattern(block.id, j) ) return 2;`). Plus `fib/spare.cpp:33`
  (`if ( abc::__fib_lookup(backing) \|\| !resident(backing) ) return 3;`) and `:39`
  (`if ( abc::__fib_lookup(backing) \|\| resident(backing) ) return 5;`) which use `mincore` to prove the mapping
  really went away, and `arena.hpp:866-868` (`~__arena()` opens with `while ( __remote_drain() )`).
- **Level-1 case list** (blocked on U11/U12, but the list is still required so the eventual test is designed
  now):

| case | value(s) | C++ source | today |
|---|---|---|---|
| teardown with live payload across all 4 tiers | sizes {64, 384, 1500, 8192} x 4096 blocks, random free order | `fib/teardown.cpp:12`, `:27-44` | **[X]** |
| unmapped really disappears | `mincore`-equivalent: `VA_OFFSET`/granule table shows the range free again | `fib/spare.cpp:33`, `:39`, `:62` | **[X]** - and it *is* observable in Rust without U11: `va.rs` owns the reservation table, so a test can assert the granules come back after `release_spare`. `arena_test.rs:1158` (`mapped_bytes_returns_to_start_over_a_provision_discard_cycle`) gets closest and never re-acquires the same VA |
| drained inbox before unmap | `remote_drain` loop first | `arena.hpp:868` | **[X]** (needs U12) |
| fresh arena re-acquires the same VA range | two-sided check | `teardown.cpp` shape + `spare.cpp:62` | **[X]** |
| `purge` loses no live data | write patterns, purge a trimming window, re-read survivors | `abcmalloc_persistent.cpp:127` ("explicit relinquish() does not unmap (sheet stays mapped + intact)") | **[X]** - `arena_test.rs:7548` asserts accounting only |
| leak-equivalent: total_usage -> 0 after teardown | `abcmalloc_arena.cpp` / `rigor` leak checks | plan §9.4 (`docs-sam/fibmalloc-arena-plan-sam.md:839`: "assert `total_usage() == 0`") | **[X]** |

### UC-10 `calloc`: zeroed memory for an object array

- **Level 0**: ~~**none.**~~ **[16:06Z, dromedary: one exists and is committed. `fibmalloc/tests/uc10_calloc_sam.rs` (`c1aa505`) is the level-0 scenario, and it runs against the core zeroed grant rather than the ABI `calloc`, which is why the entry point here moved from crust-only to core. **[16:47Z, dromedary: that first clause was wrong, and it was wrong in the way this row's own dashboard rule warns about. `uc10_calloc_sam.rs` enters at the facade `Allocator::alloc_zeroed`, and a facade test proves an entry, which is `E`; the rule is written out at README: "Facade and ABI tests prove an entry works, which is E; they do not become level-0 scenarios". So as of this stamp row 5 had no level-0 scenario and `S` was over-credited. The test that satisfies it is the core one: `uc10_zeroed_grant_is_cleared_across_its_committed_extent` in `fibmalloc-core/tests/uc_slice_test.rs:399`, calling `Arena::push_zeroed` with no facade, no ABI and no `GlobalAlloc` in the path. The facade file stays useful, as `E` and as the entry-path witness.]** Level 1 now exists too - `fibmalloc/tests/uc10_calloc_matrix_sam.rs` (`bcb6843`), six cases, measured 6 passed 0 failed. Status in the spec is still "absent - needs the top layer (§3.2)" and that is a spec text that has not been rerun, not a live block.** Status in the spec is "absent - needs the top layer (§3.2)", i.e. blocked on D2. **[23 Dec, dromedary: the block is gone as a block, not as a record. `calloc` exists at the ABI layer and is driven by a real preloaded process, so a UC-10 scenario is now writable; `uc_slice_test.rs` has the case now (`uc10_zeroed_grant_is_cleared_across_its_committed_extent`), which is what moved row 5's `S` onto evidence rather than on the facade file. The letter cited here for the entry point also does not name it: D2 is thread identity (§7.2 of `../docs-sam/api-crust-rust-expert-sam.md`), and the ABI scope decision is D1. UC-10 is blocked on a written decision, not on absent code.**]
- **But two thirds of this promise is not blocked.** Zeroed-on-demand behaviour is a property of freshly mapped
  windows, reachable today through `Arena::allocate`. And the C++ witness is tiny: `abi/standalone.c:13-14`
  (`unsigned char *p = calloc(32, 1); if ( !p \|\| p[31] ) return 1;`).
- **Provenance**: `abi/standalone.c:13-14`; `is_zeroed.cpp:24-38`, which is 512 iterations drawing sizes in
  1..1024 (the two counts are the `constexpr`s at `:14-15`, the draws at `:21-22`),
  each fully scanned: `assert(b[j] == 0);` (`:36`). Note `is_zeroed.cpp:26` shows upstream itself swapped the
  `calloc` line for `abc::malloc` (`//void *p = abc::calloc(sz, 1);`), which means the test proves *fresh memory
  arrives zeroed*, not that `calloc` zeroes - an important distinction for how the Rust test should be written.
  `abcmalloc_sizes.cpp:123-140` ("calloc-direct test specifically exercises the path that surfaced the
  silent-null bug", `:19-21`) with `__abc_allocator<uint8_t>::calloc(n)` (`:67`).
- **Level-1 case list**:

| case | value(s) | C++ source | today |
|---|---|---|---|
| fresh grant reads as zero, every byte | 512 sizes in 1..1024 | `is_zeroed.cpp:24-38` | **[X]** **[16:06Z, dromedary: partially closed, at a shape the C++ witness does not use. `mass_calloc_shaped_blocks_stay_zero_and_writable` holds 512 simultaneous 1 KiB zeroed blocks and scans every byte (`:24-38` draws *sizes* in 1..1024; this holds *count* at 512 and fixes size at 1024, so it matches upstream case 24 rather than `is_zeroed`'s ladder). The ladder half is `every_rung_clears_the_committed_extent_after_reuse` over `[1, 8, 64, 200, 400, 1024, 4096, 8192, 65536]`, which also covers the recycled case below. Still not [X] on `is_zeroed`'s own terms: no case draws 512 random sizes in 1..1024.** - **and this one is buildable today** with `allocate(n)` + a read loop. `grep -c write_bytes arena_test.rs` = 0, so no unit test even writes a pattern |
| recycled grant is *not* guaranteed zero (or is, under `ZERO_ON_FREE`) | same size twice, after free | `abcmalloc_harden.cpp:97-119` ("zero-on-free: sized same-thread free actually zeroes", "SIZE-LESS free scrubs too") | **[X]** - pinned config exists (`config.rs:281`, asserted `:461-463`), observed behaviour: none  **[23 Dec, dromedary: the crust now observes the *opposite* half of this row: `fibmalloc/tests/abi_interpose_sam.rs:875` re-requests the exact extent dirtied at `fibmalloc/tests/abi_interpose_sam.rs:873` and asserts every byte reads zero, which is what a `calloc` promise needs to mean something even though `ZERO_ON_FREE` is `false` (`fibmalloc-core/src/config.rs:281`) - the zeroing is done on allocation, not on release, identical in shape to upstream's `micron::zero` at `malloc.hpp:603`. The row's own claim, that a recycled grant is not *guaranteed* zero for a plain `allocate`, is still unobserved at core altitude, so the row stays **[X]** for that claim and gains a crust witness for the calloc-facing one.** |
| overflow saturates, never wraps | `calloc(usize::MAX, 2)`, `calloc(1<<32, 1<<32)` | `malloc.hpp:593` | **[X]**  **[23 Dec, dromedary: ~~**[X]**~~ **now [X-CRUST]**: `fibmalloc/tests/abi_interpose_sam.rs:862` and `fibmalloc/tests/abi_interpose_sam.rs:865` both assert a null return. The case name is wrong on its own terms - upstream refuses rather than saturating (`malloc.hpp:598` uses `check_mul_overflow`), so a saturating implementation would *fail* this witness and the C++ contract. Only the second input discriminates: `usize::MAX * 2` wraps to `MAX - 1`, which no implementation can serve, so it passes vacuously; `2^32 * 2^32` wraps to `0`, which `size.max(1)` turns into a live block, so that is the probe that separates `checked_mul` from any other arithmetic (`fibmalloc-abi/src/lib.rs:171`). Mutation-proven twice: the earlier scratch driver, and again on 23 Dec from repo commands in the release profile, where `wrapping_mul` fails here and nowhere else in the file. Both assertions go through a `dlsym`-resolved `calloc` pointer rather than a direct extern, because a direct `calloc(..).is_null()` is constant-folded away by LLVM at `-O` and the witness would not exist at all in the profile the gate runs.** |
| `calloc(0, n)` and `calloc(n, 0)` | null | `malloc.hpp:199-205` | **[X]**  **[23 Dec, dromedary: ~~**[X]**~~ **still open, and it is a divergence, not a missing test.** Measured on the built artifact (`nm` shows the export, `fibmalloc-abi/src/lib.rs:417`): `calloc(0, 64)` and `calloc(64, 0)` both return a *live* block reporting 16 usable bytes, where the C++ returns null at `malloc.hpp:595` (`if ( num == 0 or size == 0 ) return nullptr;`). The cause is structural: `calloc` computes a product that is legitimately zero and passes it to `c_layout`, which clamps with `size.max(1)` (`fibmalloc-abi/src/lib.rs:107`), and no zero-arm guard sits in between. Note the citation above is imprecise as written: `malloc.hpp:199-205` is `alloc`, whose own zero guard is at `malloc.hpp:201-202`; `calloc`'s is the separate line just named. Whether this is a defect or a deliberate port decision is not recorded anywhere - the same `max(1)` clamping also makes `malloc(0)`, `valloc(0)`, `pvalloc(0)` and `aligned_alloc(64, 0)` hand back live blocks, which is UC-05's "zero and null are not errors" stance rather than an oversight, but `calloc` is the one entry point where the C++ explicitly refuses. Needs a decision, then a witness either way.** |
| tier coverage | 1, 256, 512, 4096, 32768, 262144, 1<<20 | `abcmalloc_sizes.cpp:80-98` | **[X]** **[16:07Z, dromedary: 3 of the 7 appear as a zeroed request, counted from the committed files, not inferred: 1 (LADDER, `:51`), 512 (the neighbour-integrity grant, `:177`), 4096 (LADDER, and the held block in `uc10_calloc_sam.rs:57`). 256, 32768, 262144 and 1<<20 are absent. The other sizes the suite requests zeroed are extras rather than upstream rungs: 8, 64, 200, 400, 1024, 8192, 65536 from the ladder, 32, 128 and 8192 from the object-array products (`:90`), and 5500 from the scenario (`uc10_calloc_sam.rs:64`). Not upstream's rungs, so the row stays [X]: it is a ladder over what this port's grants look like rather than a reproduction of `abcmalloc_sizes.cpp:80-98`.** |

### UC-11 aligned allocation for SIMD / page structures

- **Level 0**: **none**; blocked on API-A05 (D1). **[23 Dec, dromedary: still none at scenario altitude - `uc_slice_test.rs` has no UC-11 case - but "blocked" is stale: the five entry points exist and are exercised by the preloaded child `abi_child_body_refuses_what_it_cannot_prove` (`fibmalloc/tests/abi_interpose_sam.rs:569`), which is scenario-shaped evidence one altitude up, driving a real process through the shared object rather than making a library call. The 63-pair grid below is still owed.**]
- **Provenance**: `abcmalloc_align_predicate.cpp:127-214` (9 named cases: `:127` routing constant, `:139`/`:147`
  32- and 64-aligned nodes, `:169` "NEGATIVE CONTROL: the alignment predicate discriminates", `:206`
  "NEGATIVE CONTROL: is_present() discriminates live from freed"); `abcmalloc_c_aligned.cpp:68-220` (6 cases,
  quoted in UC-07); `abi/standalone.c:24-26` (`if ( posix_memalign(&aligned, 4096, 513) \|\| !aligned \|
  (uintptr_t)aligned % 4096 ) return 4;`).
- **Level-1 case list** (the 63-pair grid at `abcmalloc_c_aligned.cpp:70-71`, plus negatives):

| case | value(s) | C++ source | today |
|---|---|---|---|
| alignment x size grid | `a` in {8,16,32,64,128,256,512,1024,4096} x `s` in {1,7,32,100,333,4096,65536} | `abcmalloc_c_aligned.cpp:27-28`, `:68-95` | **[X]** (63 cases) **[23 Dec, dromedary: still open, and the reason is now altitude rather than absence - no grid is asserted at either layer. What landed is one probe per distinguishing rule, not a sweep: 64-aligned accept (`fibmalloc/tests/abi_interpose_sam.rs:735`), sub-floor raise (`fibmalloc/tests/abi_interpose_sam.rs:761`), non-power-of-two reject (`fibmalloc/tests/abi_interpose_sam.rs:751`). Keeping the gate honest about what such a grid would prove: an over-page alignment is satisfied by the facade over-allocating and rounding the payload up (`grant_bytes` at `fibmalloc/src/lib.rs:134`, `tag` at `fibmalloc/src/lib.rs:139`), not by a core aligned grant, so 63 cells would measure padding arithmetic rather than a buddy-tree property.**] |
| stamp + verify after alignment | `require(is_aligned(p, a));` / `require(stamped(p, n, 0x11u));` | `abcmalloc_c_aligned.cpp:75`, `:77` | **[X]** |
| `valloc`/`pvalloc` page alignment | `require(is_aligned(v, abc::__system_pagesize));` | `abcmalloc_c_aligned.cpp:98` | ~~**[X]**~~ **[X-CRUST]** **[23 Dec, dromedary: covered at the ABI layer. Both pointers are asserted page-aligned (`fibmalloc/tests/abi_interpose_sam.rs:781` and `fibmalloc/tests/abi_interpose_sam.rs:786`), and the only documented difference between the two entry points is pinned as a strict inequality on usable size (`fibmalloc/tests/abi_interpose_sam.rs:789`), measured on this build at 4096 versus 8192 for a 1025-byte request. Why the inequality is there: an earlier draft asserted "at least a page" and passed for both functions, so it could not fail. `pvalloc`'s overflow arm is pinned at the top of the address space (`fibmalloc/tests/abi_interpose_sam.rs:804`) - with `wrapping_add` the round-up folds to 0, the `max(1)` clamp turns that into a live page, and this assertion is the only thing that catches the silent fold.**] |
| negative `posix_memalign` returns `EINVAL` | a=24, a=2, out=nullptr | `abcmalloc_c_aligned.cpp:192-194` | ~~**[X]**~~ **[X-CRUST]** **[23 Dec, dromedary: covered at the ABI layer, three arms with separate witnesses - null out-parameter (`fibmalloc/tests/abi_interpose_sam.rs:814`), sub-pointer alignment (`fibmalloc/tests/abi_interpose_sam.rs:819`), non-power-of-two (`fibmalloc/tests/abi_interpose_sam.rs:823`) - each asserting the code 22. One correction to this row's own case column: a=8 appeared in an early version of the test and passed for the wrong reason, because 8 equals `sizeof(void *)` on this host and is legal; the rejecting probe is a=4. The C++ trio is matched, not exceeded.**] |
| interior-pointer free releases the base | `require(abc::is_present(base));` then `require(!abc::is_present(base));` | `abcmalloc_c_aligned.cpp:121`, `:123` | **[X]** **[23 Dec, dromedary: still open, and this is the row in UC-11 where the safety claim bites. Nothing landed, and a scratch probe confirmed rather than assumed why it cannot be ported as written: a forged tag word in the 8 bytes below an interior pointer, naming an earlier live base, makes ownership read true and a non-zero usable size come back, so such a pointer is freeable through the crust; tags left behind by freed blocks are rejected. The existing caveat on `is_ours` and `usable_size` is therefore a reachability limit and not a false alarm, which means this C++ witness can only be ported as a documented non-promise. No Rust test asserts either half.**] |
| heap does not grow under 10k aligned pairs | `require(after <= before + (1ULL << 20));` | `abcmalloc_c_aligned.cpp:151` | **[X]** |
| realloc of an aligned block keeps contents | `require(stamped(grown, 400, 0x66u));` | `abcmalloc_c_aligned.cpp:164` | ~~**[X]**~~ **[X-CRUST]** **[23 Dec, dromedary: covered at the ABI layer, including the alignment half this row does not name. `posix_memalign(&wide, 64, 32)` followed by `realloc(wide, 65536)` - well past the tier, so it cannot succeed in place - is asserted to stay 64-aligned (`fibmalloc/tests/abi_interpose_sam.rs:922`) and to keep its payload byte (`fibmalloc/tests/abi_interpose_sam.rs:927`). The ABI keeps no per-block alignment record, so the guarantee is derived from the pointer's own low zero bits (`preserved_align` at `fibmalloc-abi/src/lib.rs:117`), which is a lower bound: a block that merely landed on a 64-aligned address is indistinguishable from one requested that way. That is stated as a limit rather than a proof, because the derivation is the thing a reader will otherwise over-trust.**] |
| negative: `__aligned_base_of` refuses stack/static/null/plain | 5 negatives | `abcmalloc_c_aligned.cpp:174-181` | **[X]** |

### UC-12 free from a different thread than the allocator

- **Level 0**: **none**; blocked on U12 and on D3/API-C01.
- **Provenance (all four artifacts exist, so the case list is not invention)**:
  `fib/remote_poll.cpp:11-23` - post `count` items via `owner.__remote_push(items[i], 0)` (`:16`), poll, then
  `if ( owner.present(...items[0]) ) return false;` (`:19`), the overflow case `if ( count == 65 &&
  owner.present(...items[64]) ) return false;` (`:22`), and the budget check `return owner.__remote_drain() ==
  count - expected;` (`:23`). Driven with `(owner, 2, 1)`, `(owner, 12, 2)`, `(owner, 65, 2)` (`:31-33`) - so
  **the C++ already pins the Budget==2 question** that ARENA-11 leaves open.
  `fib/queue.cpp:36-53` (ring wrap, `if ( queue.push(items, 0) ) return 2;` at `:47`), `:9-32` (delayed producer
  via `std::thread`).
  `abcmalloc_cross_sized.cpp:115` and `:126`; `abcmalloc_soak_mt_realloc.cpp:12-16`, `:215`; `threading.cpp:25-46`.
  `fib/spare.cpp:59` (`std::thread worker([&] { result = exercise(*abc::__current_arena(), false, backing); })`).
- **Level-1 case list**:

| case | value(s) | C++ source | today |
|---|---|---|---|
| post 2, drain, expect 1 served | `poll(owner, 2, 1)` | `fib/remote_poll.cpp:31` | **[X]** |
| post 12, drain, expect 2 per poll | `poll(owner, 12, 2)` | `:32` | **[X]** (this is the `Budget == 2` witness ARENA-11 needs) |
| post 65, spill into overflow, oldest served | `poll(owner, 65, 2)` + `items[64]` not present | `:20-22`, `:33` | **[X]** |
| `pending` returns to 0 after full drain | loop until `__remote_drain()` is false | `arena.hpp:1433`, `:1461`; plan §9.9 (`docs-sam/fibmalloc-arena-plan-sam.md:887-888`) | **[X]** |
| ring wrap at both unsigned boundaries | `start = (~usize{} >> 1) - 3` and `~usize{} - 3` | `fib/queue.cpp:61-62` | **[U]** `mpsc_test.rs:46` (`fifo_order_survives_repeated_wraparound`), `:118` (`stale_reservation_cannot_claim_a_live_slot`) - **the only place in the repo with real cross-thread coverage**; never wired to `Arena` |
| full ring refuses and consumes no reservation | `if ( queue.push(items, 0) ) return 2;` | `fib/queue.cpp:47` | **[U]** `mpsc_test.rs:96` |
| delayed producer under `drain_snapshot` | publish into a gap while consumer walks | `fib/queue.cpp:9-32` | **[U]** `mpsc_test.rs:262` (`drain_snapshot_completes_over_gaps`) |
| two threads, two arenas, cross-ownership free | the API-B04 gate | `abcmalloc_cross_sized.cpp:115`, `:126` | **[X]** |
| soak: every live block migrates across arenas | 16-worker churn | `abcmalloc_soak_mt_realloc.cpp:12-16`, `:215` | **[X]** (ARENA-27) |

### UC-13 pre-warm a worker's arena before a latency-critical loop

- **Level 0**: **none at API level.** The spec says "partly, as `boot()` machinery"; I record the machinery
  credit as real and the promise as unproven, since `boot()`'s test never measures a fault.
- **Provenance**: `../fibmalloc-upstream-sam/README.md:214` (provisioning a worker; `FIBMALLOC_BYTES_PER_WORKER`; "The byte count measures mapped capacity. Fibonacci rounding and partially occupied runs affect the live payload that fits in it."). No README or spec contains the phrase "the first allocation does not fault"; nearest is `:27` "write-prefaulted windows with startup provisioning by byte budget or size-class demand". `arena.hpp:30`
  (`__fib_provisioned ? 3u : 0u`), `:39` (`initial_windows`), `:40` (`retain_budget`), `:939-949` (boot loop over
  `__fib_class_demand`); `abi/standalone.c:12` (`__boot_abcmalloc();`); `fib/workers.cpp`, `fib/retention.cpp`,
  `fib/reclaim.cpp`.
- **Level-1 case list**:

| case | value(s) | C++ source | today |
|---|---|---|---|
| boot provisions exactly `INITIAL_WINDOWS` | 1, `window_count == 1`, `mapped_bytes == 61440` | `arena.hpp:39`; `arena_test.rs:9297` | **[U]** `arena_test.rs:9287`: `assert_eq!(a.state.window_count, 1, "`INITIAL_WINDOWS` is 1 (`config.rs:372`)");` (verified: `boot_provisions_one_window_and_leaves_the_demand_loop_at_the_end` at `:9269`) |
| second boot is idempotent | no new backing | same test, `assert!(a.boot(), "a second boot is true, not a failure");` | **[U]** |
| byte budget honoured | `BYTES_PER_WORKER = 2 MiB` variant build | `../fibmalloc-upstream-sam/README.md:214` | **[X]** and **untestable in the pinned profile**: `config.rs:204` is 0, `:232` `PROVISIONED` is false |
| class-demand loop completes | `hint_filled` strictly increases per iteration | plan §9.10 (`docs-sam/fibmalloc-arena-plan-sam.md:901`); `arena.hpp:943` | **[X]** |
| no fault on first hot allocation | a first-touch counter (page-fault delta) | `../API-SPEC-sam.md` P8; `../fibmalloc-upstream-sam/README.md:214` (prefaults windows) - **the "does not fault" wording is the spec's, not the README's** | **[X]** - the promise is stated in the spec's P8 and no artifact measures faults. Either build the measurement or re-word P8 |
| `advance_window` batch bounds | floor 2, cap 64 | `arena.hpp:147` region | **[U]** `arena_test.rs:1505` (`advance_window_floors_the_batch_at_two`), `:1548` (`advance_window_caps_the_batch_at_sixty_four`) |
| profile variants | `PERSISTENT_MODE` (retain budget non-zero) | `config.rs:265`, asserted false `:458` | **[X]**, needs a D4 ruling |

## 6. The crust surface: every public entry, and what asserts it today

The audit's unit of coverage is an entry point a caller can reach. `lib.rs:28`-`:37` exports ten modules; the
allocator crust is 8 `pub fn` on `Arena` (`:6390`-`:7142`) plus 8 `pub fn` on `ArenaState` in the const-query
and accounting block (`:6108`-`:6223`), plus the public items of `gate.rs`/`mpsc.rs`. The counts are **real
call sites in test code only** - a `.name(` occurrence or an `Arena::name(`/`ArenaState::name(` on a line that
is not a comment, in `fibmalloc-core/src/arena_test.rs` or in `mpsc_test.rs`, `gate_test.rs`, `uc01_sizes_test.rs`, `uc02_realloc_test.rs`, `uc_slice_test.rs`. `mpsc_test.rs` is
**excluded**: its `.push(`/`.pop(` are `MpscFreeQueue` methods (`mpsc_test.rs:13`, `:47`), not crust calls, and
counting them would inflate the scenario coverage of `push`/`pop` by 38 sites.

The table is the state at 06:42 UTC, i.e. **after** `uc01_sizes_test.rs` and `uc02_realloc_test.rs` landed in
this working tree. The baseline this remediation was planned against was measured at 06:07 with only the slice
present, and the entries that made the audit worth doing both moved: `resize` went from 3 scenario sites to 20,
and `allocate` from 9 to 36. Three entries did not move and are the remaining crust holes: **`release_spare`,
`is_valid_block` and `total_usage_of_class` have zero scenario sites**, and `resize`'s unit column only reached
11 sites at `20c606f` - previously **zero unit sites**, which is the correct altitude for a crust promise rather
than an omission, because the scenario battery exists and reaches six of `arena.hpp:1185`-`:1217`'s seven return
paths (only the `nullptr` arm at `:1202` is unreached, and it is unreached because it is compile-time dead: it
sits inside `if constexpr ( __default_redzone )`, and `config.rs:402` asserts `!REDZONE`). Reaching a path is not
the same as asserting it: `resize-keep` survives at unit altitude across all six reachable paths, §7.4.3.

| entry (`arena.rs`) | line | unit sites | scenario sites | crust verdict |
|---|---:|---:|---:|---|
| `Arena::new` | 6390 | 261 | 29 | exercised everywhere; asserts nothing by itself (`uc01` 9, `uc02` 10, `uc_slice` 10) |
| `Arena::boot` | 6455 | 14 | 10 | 1 asserting unit test (`arena_test.rs:9270`) + `uc01`'s setup 3 + `uc_slice` 7 - UC-13, partial |
| `Arena::allocate` | 6560 | 24 | 37 | 2 asserting unit tests (`:9305`, `:9332`); now `uc01_sizes` 12 (the whole ladder + all 4095 precise requests), `uc02_realloc` 16, `uc_slice` 9 - UC-01, **has breadth at scenario level as of this tree** |
| `Arena::push` | 6753 | 21 | **0** | the only `push`-as-subject test is still `push_reenters_the_gate_it_narrowed` (`:10111`); a re-entry aid, not a user promise, so the zero scenario count is correct, not a gap. **Corrected 07:23 UTC: an earlier draft said 24 unit / 7 scenario. Both were inflated by `Vec::push`.** Receiver-split at `20c606f`: 21 crust receivers = 12 pre-existing (`arena_test.rs:9651`, `:9664`, `:9694`, `:10016`, `:10025`, `:10035`, `:10067`, `:10087`, `:10093`, `:10101`, `:10121`, `:10125`) + 9 inside the 9.7 matrix, where `push` is only how a resize case obtains an `old` block, so it is not `push` coverage. Excluded non-`Arena` receivers: `ws.push(` 5, `out.push(` 2, `pages.push(` 2, `objs.push(` 1, `trims.push(` 1, `seen.push(` 1. In the scenario tests: `live`/`held`/`got`/`seen`/`ptrs`/`lens` = 6 `Vec` sites and **no** `Arena::push` at all |
| `Arena::pop` | 6960 | 30 | 44 | 17 pre-existing unit + 13 from the 9.7 matrix (resize-arm bookkeeping) + `uc02_realloc` 23 (double-free and refusal arms), `uc01_sizes` 9, `uc_slice` 12 - UC-01/03/04/08. All 44 are `a.pop(`/`b.pop(` on an `Arena`, verified receiver-by-receiver |
| `Arena::ts_pop` | 7009 | 3 | 1 | 2 unit (`:9539`, `:9578`) + `uc05:183` - API-C02, ok-ish, and still the crust's thinnest entry |
| `Arena::resize` | 7142 | **20** | **20** | The unit column went 0 to **11** at `20c606f`, dromedary's 9.7 matrix, to **20** at `37a733a` (measured `grep -c "\.resize(" arena_test.rs` = 20; sites `:10364`, `:10384`, `:10408`, `:10438`, `:10458`, `:10484`, `:10512`, `:10542`, `:10581`, `:10615`, `:10657`, `:10688`, `:10719`, `:10752`, `:10782`, and `:10796`/`:10808`/`:10814`/`:10820`/`:10824`, the last five one consecutive-resize test). Scenario **20** (`uc02_realloc_test.rs` 17, `uc_slice` 3) covering six of the seven return paths of `arena.hpp:1185`-`:1217`, mapped case by case (`:1188` via `uc02_realloc:408` and `uc_slice:186`; `:1190` via six refusals (`uc02_realloc:361` foreign, `:376`/`:380` interior, `:390` dead, `:399` wild, `:404` stack); `:1193` via `uc02_realloc:350`; `:1209` in-place via `uc02_realloc:130`/`:451`/`:463` and `uc_slice:128`; `:1213` OOM via `uc02_realloc:423`; `:1216` grow via `uc02_realloc:221`/`:488`/`:536` and `uc_slice:98`; `:1202` is compile-time dead under `assert!(!REDZONE)`, `config.rs:402`), §6. Unit altitude now kills both of the mutants round 2d found surviving: the RESIZE re-run at 13:36Z measures `killed=9 survived=3 bad=0` on a 16-test baseline, with `grow: null fresh unchecked` killed by `:10752` and `grow: off-by-one request` killed by `:10782`. The two claims that had kept them open were about the tests rather than the inputs, `docs-sam/api-crust-rtm-sam.md` §7.4.3 and `fibmalloc-sam-tools/src/mutate_rounds_resize.rs` |
| `Arena::release_spare` | 6632 | 2 | **0** | `arena_test.rs:9481` (`release_spare_drops_the_retained_mapping`, `:9520`/`:9524`) is the only caller in the tree. Measured here: on a booted arena with an empty spare, `release_spare()` leaves `total_usage()` unchanged (2154496 -> 2154496) and is idempotent, so there is **no scenario-visible effect to assert** until a spare exists. UC-09 stays HELD, and the sentinel below is what covers it |
| `ArenaState::size_of_alloc` | 6108 | 18 | 23 | 4 pre-existing unit (`:10164`, `:10197`, `:10225`, `:10230`) + 14 from the matrix (the post-resize extent checks, e.g. `:10542`'s neighbour lens) + `uc02_realloc` 18 + `uc01_sizes` 1 + `uc_slice` 4 - API-A07, ok |
| `ArenaState::shared_size_of_alloc` | 6137 | 1 | 1 | 1 unit (`:10216`) + `uc06`'s wrapper identity (`uc_slice:243`), which is now a real comparison of two functions rather than `x == x` - API-B07, thin but honest |
| `ArenaState::present` | 6147 | 7 | 15 | 3 pre-existing unit (`:10173`, `:10201`, `:10226`) + 4 from the matrix + `uc02_realloc` 8 + `uc01_sizes` 1 + `uc_slice` 6 - API-B07, ok |
| `ArenaState::is_valid_block` | 6155 | 3 | **0** | 1 unit (`:10216`) - API-C02, thin, and still unreachable from a scenario |
| `ArenaState::has_provenance` | 6169 | 5 | 1 | 1 unit (`:10216`) + `uc06`'s snapshot tuple (`uc_slice:231`) - API-C02, now observed across repeated queries, not just once. **Corrected: an earlier draft said 2; the only scenario site is the one inside `snap()`, which runs many times but appears once in the source** |
| `ArenaState::total_usage` | 6184 | 4 | 12 | 2 pre-existing unit (`:10243`, `:10247`) + 2 from the matrix + `uc01_sizes` 5 (the no-side-effect-on-refusal claim) + `uc02_realloc` 3 (the failed-grow claim) + `uc06` 4 - API-B07 |
| `ArenaState::total_usage_of_class` | 6202 | 8 | **1** | 1 unit (`:10271`), positional only. **Moved to 1 scenario site at 07:23 UTC**: `uc01_sizes_test.rs:539`, case 7's bucket readout. It was the largest unexercised crust entry and is no longer, but one site is not breadth: there is still no case that walks the whole class table after grants of many sizes |
| `ArenaState::available_buffer` | 6223 | 2 | 1 | 1 unit (`:10251`) + `uc06`'s snapshot diff. The tautological `uc06:205` self-equality is **gone**: the value is now one field of an 8-field before/after snapshot, so a query that moved it would fail (`uc_slice:240`) - API-B07, ok |

Method note, so a later recount is comparable to this one: the counts above come from
`scripts/crust-census-sam.py` (added with this commit; run `python3 scripts/crust-census-sam.py .` from the crate
dir), which strips full-line comments and trailing line comments, matches each entry by name, and then applies
**receiver classification**: only a variable bound by `let x = Arena::`, `let x = ArenaState::`, or a `&mut Arena`
parameter, or a path containing `state` or `gate`, counts as a crust site. `mpsc_test.rs` is excluded
wholesale. Two mistakes the earlier prose-only description of the method failed to prevent were both made in drafts
of this table, and both are now rules in the script rather than one-off corrections.

1. *A name in a doc comment is not a call site.* That is how an earlier draft came to say `release_spare` had
   sites at arena-dot-rs rows 7548 and 1158 - the form committed HEAD d03f1c8 printed in this section's
   `release_spare` row, written as prose so the screen cannot mistake a retraction for a live cite - where
   neither line exists in `arena.rs`, which is 7382 lines, and the intended referents were arena-test rows
   7548 and 1158, test-declaration lines quoted under the wrong filename.
   second mistake then compounded the first: an earlier pass of the edit that was writing *this* paragraph
   "corrected" 7548 to 7383, a number produced by reading a line count and adding one - off by one, inside a file
   that never contained the citation at all. That substitution is retracted here. The actual sites are recorded in
   the row: `release_spare` is called at `arena_test.rs:9520` and `:9524`, inside
   `release_spare_drops_the_retained_mapping` (fn at `:9481`), and those arena-test rows do not mention
   `release_spare` - measured as 0 occurrences in each function body - so the row was wrong on the merits, not
   merely mis-cited. This was found by `../target/release/fib-citation-sam`, which flags the 7383 form as
   OutOfRange; the throwaway python bounds check I wrote before running it did *not* find it, because it trusted
   the substitution above it. The operational lesson, which belongs in the doc and not just in my memory: use the
   Rust screens, not a one-off script.
2. *A `Vec::push` is not an `Arena::push`.* Receiver classification exists because the same inflation that made
   `mpsc_test.rs` a documented exclusion also put 7 phantom scenario sites on `Arena::push` and 12 phantom
   unit sites in `arena_test.rs`, where `ws.push` / `pages.push` / `out.push` / `trims.push` / `seen.push` /
   `objs.push` sit beside the 12 real `a.push` calls.

There is **no public `calloc`, no aligned allocation, no `posix_memalign`, no `usable_size`, and no
`impl Drop for Arena`**. **[Superseded 2026-12-24T03:00Z: the destructor is written, as `Arena::teardown` plus `impl Drop for Arena`; the other four absences in this sentence still hold.]** The citation for the last one is two different statements and they should not be
quoted interchangeably: `arena.rs:6366` is inside the `Arena` type's own doc block and says a teardown
*must write* `impl Drop for Arena` because it has to reach both `self.gate` and `self.state`;
`:6629`-`:6630` is the tail of the `release_spare` doc and says "Neither is ported yet: the destructor is
`impl Drop for Arena` and `__release_worker_cache` calls `sync_remote` (U12). So this is the leaf, waiting on
its two callers." The first is a design requirement, the second is a dependency statement about a caller, and
neither is about `resize` (an earlier draft of §7.1 asserted the pair "named `resize` missing" and had them
"fixed" by `resize` landing; measured `git diff -U0` on `arena.rs` is a single hunk
`@@ -7017,0 +7018,204 @@`, purely additive, so no pre-existing line was ever edited). So
UC-10, UC-11, UC-12 and half of UC-09 are not "untested": they are **unaddressable**. The matrix records them
as HELD with the blocking row named (D1, D2, D3, U11, U12). The distinction is load-bearing for the plan: no
test can be written for them, only a gate can be designed.

## 7. Remediation: what to write, in the order that pays

### 7.1 Blocking-order defects, cheapest first (highest value per line of test code)

Status as of 06:44 UTC, updated 08:12 UTC after the landings. **Five of the six are now closed in git**; one (U2)
remains open, and it is a hand-off rather than a task. They are still listed at full length because the *reason*
each was a defect is the finding.

1. **U1 - commit `uc_slice_test.rs` and `resize` together** (`git status`: `??` plus `M`). Cost: 1 commit.
   Without it, 8 of 13 level-0 scenarios and every PARTIAL credit in §1.2 rest on an artifact `git log` cannot
   see (§0's measurement). **Closed as of 08:05 UTC**, in the dependency order this section recommended: `resize`
   first (`4cdd788`), then the suites that need it (`328f220`, `8034e00`, `d03f1c8`, `20c606f`), then the slice
   (`4a3306c`). The measurements below are what proved it open, kept as the baseline the rest of the document is
   scored against. Measured at 06:47 with
   `git log -S"pub fn resize" -- fibmalloc-core/src/arena.rs` -> empty, and
   `git show HEAD:fibmalloc-core/src/arena.rs | grep -c "pub fn resize"` -> **0**: `Arena::resize` existed only
   in this worktree's +204-line `arena.rs` diff, which landed as `4cdd788`; it was owned by dromedary's claim
   (`locks-sam.sh board`: `claims=1`, holder dromedary, note "U10+sentinel+rtm-ingestion held for gate"). So
   implementation *and* evidence were both invisible to `git log`: the tests were `??`, this file was `M`, and
   nothing about UC-02 was committed on either side.
   (A previous draft of this bullet cited commits `e5e40e0` and `273272b` for the `resize` landing. Neither
   exists - `git log -1 e5e40e0` is `fatal: ambiguous argument`. That is the third invented citation today and
   it is mine, in the file whose entire subject is not to invent citations. Recorded, not deleted.)
2. **U3 - UC-06 is mislabelled.** **Fixed at 06:40.** The name is unchanged (renaming would break the row's
   citation), but the body no longer reports a PASS for an unasserted promise: `uc_slice_test.rs:195-256` now
   snapshots 8 observable fields, runs 6 rounds of all six queries, and asserts the 64-element diff is empty, so
   "no side effect" is a real post-condition. The `assert_eq!(x, x)` forms are gone from the file
   (`grep -n 'assert_eq!(.*, *)' ` finds none where both sides are the same call). One genuine cross-function
   assertion replaces the weakest tautology: `shared_size_of_alloc(p) == size_of_alloc(p)` at `uc_slice:243`.
   The UC-09 row inside the same test was corrected in the same edit - dromedary's draft asserted
   `a.total_pages()`, which is not a method on `Arena` (no such symbol in the crate), and `drop(a)`, which is a
   no-op because `Arena: !Drop` (`arena.rs:6366`, `:6630`); the live version compares `a.boot()` against
   `a.state.total_usage()` and carries the executed gap sentinel instead (§4.1). **[Both clauses were true as
   written; U7 has since landed the destructor and replaced the sentinel with a real teardown assertion.]**
3. **U4 - add the neighbour-isolation case to UC-02.** **Fixed at 06:17**, in a new file rather than in the
   slice: `uc02_realloc_test.rs`. `growing_one_block_never_tramples_another` (`:258`-`:337`) is the field
   version of `abcmalloc_realloc.cpp:147-200`: 256 live grants at mixed strides `{96, 700, 1025, 4096}` (`:267`, so
   neighbours land run-resident, page-straddling, class-crossing and page-exact together), each pre-keyed with its
   own pattern; 4 rounds where a xorshift picks ~1/4 of them for a doubling grow (`:282-308`); after every round all
   256 blocks are re-checked against their own valid prefix (`:309-311`) **and** every unordered pair is asserted
   disjoint - 32640 overlap checks per round (`:316-325`), which is the assertion that catches an over-reported
   usable length even when the copy itself lands inside the destination, because `arena.rs:7202`'s
   `debug_assert!(fresh.len >= n)` guards the copy and not the capacity the caller is handed. The grow arm is
   asserted to *move* (`assert_ne!(g, ptrs[i])`, `:294`) since `n = 2 * len` exceeds every in-place arm. It ends
   with the double-owner check: each block must free exactly once, `freed == N` (`:329`-`:336`). The ascending and
   descending boundary walk is a separate case, `boundary_walk_ascending_and_descending_preserves_only_the_running_min`
   (`:167`-`:202`), the port of `abcmalloc_realloc.cpp:203-226` (`surviving = mn(surviving, kBoundaries[j])`).
   Arm coverage is spread over three cases rather than one: `every_class_edge_shrinks_in_place_and_keeps_its_prefix`
   (`:111`-`:158`) pins the in-place arm (`assert_eq!(same, c.ptr)` at `:136`, and `after <= old` at `:145` so a
   shrink cannot invent capacity); `grow_clamps_keep_to_min_of_keep_old_and_n` (`:208`-`:250`) walks `keep` over
   `{0, 1, 8, 64, 4096, usize::MAX}` (`:214`) for three source requests `{64, 512, 4096}` (`:210`) asserting
   `want = keep.min(old).min(new_req)` (`:227`) and that the source block is no longer freeable (`:244`);
   `resizing_to_the_current_usable_length_is_the_in_place_identity` (`:444`-`:473`) pins `keep == old`. The
   saturating arm is `keep = usize::MAX` inside the clamp case; the refusal arms are `:343`-`:411` (foreign
   pointers) and `:416`-`:438` (a grow that fails leaves the original owned). Cost paid: 80 lines for the
   neighbour case alone. `resize` now has 20 scenario sites (see §6).
4. **U6 - delete `uc09`'s `#[ignore]` stub or assert it.** **Resolved 2026-12-24: the sentinel fired as designed.**
   It was written to "fail loudly the day someone adds `impl Drop for Arena`"; that day came, and U7 landed the
   destructor in `fibmalloc-core/src/arena.rs` (`Arena::teardown`, called by `impl Drop for Arena`). UC-09 is no
   longer a **BLOCKED** row: the `#[ignore]` stub and the negative sentinel are both gone, replaced by
   `uc09_arena_teardown_returns_its_memory`, which asserts `needs_drop::<Arena>()`, that `total_usage()` reaches
   zero with every list empty, that a second pass is inert, and that a scope-exit drop frees the range.
5. **U2 - fix the spec's C++ evidence column** for UC-02 and UC-03 (`realloc.cpp` calls no `realloc`), UC-04
   (`doctor/wild.cpp` is a fault-injection test, `:35`), UC-06 (`abcmalloc_info.cpp:19` is `return 1;` with no
   assertion). Cost: 4 cells, no code. **Open, and it is upstream's file** - upstream's requirements doc (named in
   koala's §1.3 note, and **not present** in this checkout: `find` over the workspace returns only
   `fibmalloc-requirements-traceability-sam.md` here and `../API-REQUIREMENTS-sam.md` at the workspace root) is
   not writable from this worktree (§1.3, E2), so this is a hand-off, not a task. The corrected evidence for
   UC-02/03 is `abcmalloc_realloc.cpp`, cited in §5/UC-02 and in the Rust file's header.
6. **U5 - the `is_zeroed.cpp:24-36` citation needed no change, but the *reading* of it did.** §5/UC-10 now says
   explicitly that 512 and 1024 are the constexpr loop bounds at `:13`-`:14` and that the file is 46 lines, so
   nobody re-derives "512 allocations" from the range.

### 7.2 The level-0 gaps (the 1:1 rule), 4 tests

| new test | file | UC | blocked by, and the writable part | C++ witness |
|---|---|---|---|---|
| `uc10_calloc_gives_zeroed_object_arrays` | `uc_slice_test.rs` | UC-10 | D2 for the entry point; the zeroed-fresh-memory half is writable today via `allocate` | `is_zeroed.cpp:36` |
| `uc11_aligned_allocation_for_page_structures` | `uc_slice_test.rs` | UC-11 | D1 for the API; the natural-alignment ladder is writable today | `standalone.c:24-26` |
| `uc12_cross_thread_free_is_served` | new file uc-mt | UC-12 | D3/API-C01/U12 for `Arena`; the ring half is writable today (`mpsc.rs`, `gate_test.rs`) | `remote_poll.cpp:19`, `:23` |
| `uc13_prewarm_leaves_no_first_fault` | `uc_slice_test.rs` | UC-13 | a first-touch counter, or re-word P8 | `arena.hpp:939-949` |

### 7.3 The level-1 suites (breadth), 7 files, ~170 new cases

Each §5 table row becomes one `#[test]` or one loop arm, and each file reuses the `serialise()` guard shape of
`uc_slice_test.rs:42` because the VA globals are one per process (`lib.rs:15`, `va.rs:45`-`:68`).


**2 of 7 written** at 06:45 UTC - 15 cases, not the ~80 these two rows planned, because writing them measured
three things that made the plan wrong (§6.1 below). Files still owed: `uc04_foreign`, `uc06_usage`,
| new file | UC | cases | first rows, with the exact literals |
|---|---|---:|---|
| `uc01_sizes_test.rs` | 01 | **6** (written) | whole ladder `{1,2,4,...,262145,1<<20,1<<21}` held **live simultaneously** and pairwise byte-disjoint (562037 cross cells), not fill+verify+free one at a time; all 4095 precise-tier requests written end-byte-first; the five `n-1/n/n+1` edge triples; both refusals (`0`, `usize::MAX >> 1` + 1); the page/direct tail; consecutive-same-size spacing == reported capacity |
| `uc02_realloc_test.rs` | 02, 03 | **9** (written) | 19-value boundary walk ascending **and** descending (`abcmalloc_realloc.cpp:203-226`); `keep` over `{0,1,old-1,old,old+1,usize::MAX,2*old,old/2,3,300}` on six tier lengths; the neighbour-isolation port of `:147-200`; the invalid-pointer battery from `:34-35`; the failed-grow witness from `:250-255`; the freed-slot reuse from `:266-270`; the end-sentinel case added in review |
| uc04-foreign (planned) | 04 | ~24 (owed) | `0x10`, `0xdead000000000000`, non-canonical, a stack address, a freed pointer, `p+32`, `p+699`; each `false` from `pop` **and** `ts_pop`, with `present` checked separately for its different null polarity. `uc02_realloc_test.rs:343`-`:411` already does the `resize` arm of this battery |
| uc06-usage (planned) | 06 | ~14 | snapshot-diff of `{mapped_bytes, free_pages, window_count, tier_bytes[..], live_objects}` over 3 calls of each query; `total_usage()` falls after `release_spare()`; no growth over 10,000 pairs within the C++ bound `+ (1ULL << 20)` (`abcmalloc_c_aligned.cpp:151`) |
| uc07-align (planned) | 07 | ~26 | the 9x7 grid `{8,16,32,64,128,256,512,1024,4096}` x `{1,7,32,100,333,4096,65536}` (`abcmalloc_c_aligned.cpp:27-28`) against the natural floor 32, then 4096 / 65536 / 2097152 |
| uc08-churn (planned) | 08 | ~18 | strides `{32,96,700,768,1025,4096}`; exact reuse of a freed slot (`fib/reuse.cpp:25-26`); double-free inside churn (`:18`); shuffled free order over 1000 blocks (xorshift, the `teardown.cpp:35-39` shape); exhaustion then recovery |
| uc10-zeroed (planned) | 10 | ~10 (owed) | 512 sizes over 1..1024 with every byte read (`is_zeroed.cpp:24-36`, bounds at `:13`-`:14`); a recycled grant after `pop`; saturating multiply at `usize::MAX` x 2 (`malloc.hpp:593`). **API-blocked** for the calloc arm (D2); writable against `allocate` alone |

### 7.3.1 Three measured findings that invalidated rows above

Writing the two suites was itself a verification pass, and the audit's own §0 lesson repeated: profile facts
copied from upstream do not transfer. Three claims were in the plan as written; two were right, one was mine and
was wrong (item 1), which is why it is kept here with its retraction rather than deleted.

1. **`FIB_UNIT` is 4096 here, and that is NOT a divergence from upstream - the earlier draft of this section said
   "not upstream's 2048 default" and that claim is retracted.** Verified 07:16 UTC: `fibmalloc-core/src/config.rs:22`
   reads `pub const FIB_UNIT: usize = PAGE_SIZE;` with `PAGE_SIZE: usize = 4096` at `:21`, and upstream reads
   `inline constexpr usize __fib_unit = 4096;` at `fib_tree.hpp:15` (upstream) - **the same value**.
   The "2048" came from `__default_arena_page_buf = 2048` at `config_enterprise.hpp:63` (upstream),
   a different constant (an arena page-buffer size, not the Fibonacci unit), and there is no
   upstream's config.h at all (`ls` = no such file; the configs are `src/config{,_amd64,_embed,_fib,_enterprise}.hpp`).
   So the profile fact that *does* bite is not the unit but the **window tier**: `__fib_units =
   (__fib_window_bytes - __fib_guard) / __fib_unit` (`fib_tree.hpp:17`) = 511 units = 2,093,056 bytes published per
   window, against `FIB_DIRECT_LIMIT` = 262,144. Consequence for the tests, which is why this stays as a finding:
   the ladder is derived from the Rust constants (`(FIB_UNIT/4)*3`, `FIB_DIRECT_LIMIT ± 1`,
   `FIB_DIRECT_LIMIT + FIB_UNIT`) rather than frozen literals, so it tracks a reconfigured profile.
2. **There is no `FIB_CHUNK_ALIGN` in the Rust tree at all** - grep over `*.rs` and `*.h` returns 0 hits - and
   the natural floor is **32**, not 64: `CLASSES_BY_SIZE[1] == 1` (`arena.rs:315`) and `TOPOLOGY.sizes` is
   `[32,64,96,...]` (`arena.rs:272`), so `stride_for(1) == 32`. The plan's 64 came from upstream. Measured over
   the whole precise range `1..=4095`: **124 grant addresses and 256 reported capacities are not 64-aligned**.
   This is a live contradiction inside the existing suite, not a hypothetical - `arena_test.rs:9305` asserts the
   64 property for `n = 1` and passes at unit altitude, while the crust hands out 32. Both new files therefore
   assert the **exact oracle** (`capacity == stride_for(CLASSES_BY_SIZE[n])` and `addr % capacity == 0`), which
   is strictly stronger than either alignment claim and does not care which constant is canonical.
3. **Reported *grant length* is not monotone in the request across `FIB_DIRECT_LIMIT`, and that falsifies a
   one-line summary but neither P1 nor P6.** Measured triple: 262143 -> 364544, 262144 -> 364544,
   262145 -> **278528**. The `whole` and `dedicated` arms reduce size differently: `self.state.whole(units)` at `arena.rs:6596` and `self.state.dedicated(n)` at `:6602` (the `if n < FIB_UNIT` precise test is `:6588`).
   `arena_test.rs:9349`-`:9356` already pins both figures, so this is documented existing behaviour, not a
   regression. Working through which promise each row touches, after dromedary corrected an unverified claim of
   theirs and I re-verified the correction rather than inheriting it:
   - **P1 survives.** Every measured capacity is >= its request (4095 -> 4096, 262145 -> 278528, 1 MiB ->
     1048576); non-monotone across a boundary is not the same as under-allocating at one.
   - **P6 survives as written**, which is the part I got wrong in the 06:58 message: I wrote "the casualty is
     P6, because `total_usage()` == `mapped_bytes` so the introspection promise inherits the non-monotonicity".
     That is a *category error*, mine, not just dromedary's. The dip is in `c.len` (extent) versus `n`
     (request) - a function's return value at different arguments. `mapped_bytes` is a counter over time
     (`arena.rs:846`). Comparing the two is comparing a curve to a running total. dromedary's source-check
     holds: the four `account(&self.mapped_bytes, ...)` sites are `:1528` (`prepare_window`, +`backed`),
     `:1789` (window unback, -bytes), `:4429` (`drop_direct`, saturating -), `:4639` (`dedicated`, saturating
     +), and `:4636`-`:4637`'s own comment says the header accounts the *rounded* length, which is exactly the
     364544/278528 figure, so a dedicated grant is reported by `total_usage()` truthfully. I verified the two
     facts the P6 rescue depends on: `total_usage` is a single load of `mapped_bytes` (`arena.rs:6184`-`:6187`),
     and `resize` cannot move it non-monotonically - its shrink arm returns in place (`:7172`-`:7182`), its
     `n == 0` arm goes through `release` (`:7164`), and its grow arm frees the old block via `self.pop(p, 0)`
     at `:7219`, which is the *run* path, not `:1789`/`:4429`, the only two debit sites.
   - **The one-line summary was the casualty, and it is already fixed upstream.** 278528 / 4096 = **68**, and
     68 is not a Fibonacci number (neighbours 55, 89), while 364544/4096 = 89, 86016/4096 = 21, 53248/4096 = 13
     and 139264/4096 = 34 all are - so a flat round-up-to-Fibonacci sentence is false at exactly the measured
     dip. The tree I audited (`82ff3c3`) did say it flatly: the port README at that commit, lines 196 to 198, "block sizes are Fibonacci
     numbers (`1, 2, 3, 5, 8, 13, ...` pages) instead of powers of two", no qualification anywhere. dromedary's
     hub rewrite `a8f39ac` (07:07:06Z) deleted that paragraph and replaced it with "so **windowed** requests
     round up to Fibonacci numbers ... **(requests past the window tier round by bin step instead,
     measured)**", and the commit message cites the same 68-pages figure. Verified by `git show`: the phrase
     "round up to" does not exist in `82ff3c3:README.md` or `4cdd788:README.md`. So the finding was real
     against the tree measured and closed by a parallel lane before I wrote it down - recorded as closed, with
     the fixer named, rather than as "the README already said so".
   Level-1 case 7 (`uc01_sizes_test.rs:531`-`:602`) now pins which arm served each grant by its bucket
   signature, so the dip is *recorded* by an assertion rather than smoothed over by prose.

### 7.3.2 Near-misses that did not reach disk (recorded because they were one commit away from being data)

* While drafting the UC-02 header I wrote a comment claiming the C++ ladder's top value was `fib(24) - 1` = 4095
  "in a profile whose unit is 2048, so 65536 = fib(28)". `fib(24) - 1` is **75024**, and **65536 is not a Fibonacci
  number** (the rungs are 46341, 75025). The claim was invented, not mis-transcribed. It was caught by re-deriving
  the arithmetic and is absent from `uc02_realloc_test.rs:57-60`, which lists the ladder without justifying it
  numerically. The real reason 65536 is in `kBoundaries` is that upstream labels it the start of the "huge edge"
  group (`abcmalloc_realloc.cpp:60-65`), a class boundary and not a Fibonacci rung - which is also why 4095/4097 are
  there. Had the invented comment shipped, a later reader would have "corrected" the ladder to values that are not
  boundaries of this profile at all.
* `FIB_UNIT` exists nowhere in the upstream tree under that name, yet three revisions of this document cited
  "upstream config-h line 42, 1 MiB" (backticks removed deliberately: the string is a retraction, and the screen
  parses any `name.ext:number` token as a live cite) and before that "upstream's 2048 (README line 147)" for it.
  Both the file and the divergence were wrong: upstream has no config-h path at all (`ls` = no such file; the
  configs are
  `src/config{,_amd64,_embed,_fib,_enterprise}.hpp`), and its unit is **4096** at `fib_tree.hpp:15` (upstream),
  identical to
  the port. The 2048 is `__default_arena_page_buf`, a different constant,
  at `src/config_enterprise.hpp:63`. See §7.3.1 item 1.
* The §2.1 provenance note asserted, with a verification timestamp, that README line 214 says "the first allocation
  does not fault". It does not; no README or spec contains that phrase. It also attributed the `musage()` capacity
  sentence to `:210` as a paraphrase that dropped the concrete figure the sentence is actually about ("up to
  2,093,056 bytes of unpublished spare backing per active owner"). Rewritten; see §2.1.

**One error of this class did ship, in `ff8b7a8`, and is corrected here rather than amended away.** Its §7.4.3
bullet said the matrix *replaced* the killer set on `resize-size-overreport`. It extended it. The evidence field
`unit_killers` held exactly three names because the driver caps that list at three
(`unit_killers=un[:3]`, `scripts/mutate-crust-round2d-sam.py:66`), while the sibling field `unit_panic` held two
lines and one of them, `:10167`, is the pre-existing killer. Three separate defects composed into one false claim:
trusting a truncated list as a complete one, not cross-reading the parallel field that was not truncated, and
writing "replaced" from a set difference without checking the intersection. The same commit also carried
`arena.hpp:1187`-`:1224` for the resize span, which is neither the body's span (`:1185`-`:1217`) nor a range the
screen could reject: `:1224` is inside `evict`, a real line in a real file, so a content check that only asks
"does the cited line exist" passes it. Both are corrected in this revision, and the second is why §7.5 now
requires that a *span* cite be checked against the function's own delimiters rather than the range tool.

### 7.4 Level 2: the mutation sweep the crust has never had

`../fibmalloc-sam-tools/src/mutate_rounds.rs` (tracked in the parent tree, 2834 lines) carries **12 rounds**, listed
by its own `// round` headers at `:34`, `:260`, `:624`, `:825`, `:965`, `:1150`, `:1320`, `:1450`, `:1648`,
`:1941`, `:2254`, `:2525`: `bin, extent, narrow, run_at, temporal_key, evict, reclaim, reserve, whole,
new_small, take_parked, u3a`. Eleven are ports of `scripts/mutate-*.py` (`ls` = 11); the twelfth, `u3a`, is
ported from `probes-sam/mutate-u3a-sam.py`, which is *not* under `scripts/`, so a reader who inventories only
`scripts/` under-counts the sweep. Recorded here because §1.3's level-2 number depends on it. No round targets
a crust function: across the 17 `Target::body` anchors the mutated fns are `bin, can_reclaim, direct_of, evict,
extent, list_run, new_small, park, publish_run, reclaim_for, reserve_run, run_at, run_at_shared, temporal_key,
unlink_run, whole, window_of` - all machinery. None of `allocate, push, pop, ts_pop, resize, boot,
release_spare, size_of_alloc, present, total_usage, available_buffer` is an anchor (measured: `grep -cE 'fn
(allocate|push|pop|ts_pop|resize|boot|release_spare|size_of_alloc|present|total_usage|available_buffer)\('` over
the rounds file = **0**). **[15:02Z, dromedary: accurate as scoped to that file, and the 17-anchor count still
holds there; it is no longer true of the sweep. `mutate_rounds_resize.rs` is a separate hand-written module, not
generator output, so the hand-edit rule for the generated table is untouched, and its single `Target::body`
anchor is `resize`. Of its 8 runtime kills, 6 name a unit `arena::arena_test::resize_*` test and 2 are crash
aborts inside the unit binary; no line in the log names a scenario test, so crust coverage is now proven at
unit altitude only, which is what §1.3's Level-2 verdict continues to turn on.]** Add 8, each a one-token change
with its killer named, through the existing generator
(`scripts/gen-mutate-rounds-sam.py`). That table was the **plan**, and it is kept because the run below contradicts
 it in four measurable ways: (a) two seed lines were off by one - `alloc-guard-order` is 6566 not 6567, and the two
 polarity returns are 6965/7014 not 6964/7013, which are the `if p.is_null()` tests rather than the `return` inside
 them; (b) `release-accepts-foreign` was slated for a uc04-foreign file that does not exist and was
 never written - the scenario kill came from `uc_slice_test.rs:160` instead; (c) `resize-inplace-arm` was called
 "currently **unkillable**", and that prediction is **inverted**: it is killed by the scenario battery and survives
 the committed unit layer, the opposite of what was written; (d) the single row `pop-null-polarity` is two mutants
 with two different killers, not one.

| round | site | change | must be killed by |
|---|---|---|---|
| `alloc-zero-arm` | `arena.rs:6562` | drop the `if n == 0` early return | `uc_slice_test.rs:180-181`, `arena_test.rs:9305` |
| `alloc-guard-order` | `arena.rs:6567` | `n > (usize::MAX >> 1)` -> `n >= (usize::MAX >> 1)` | `arena_test.rs:9319`-`:9328` (the `MAX >> 1` arm is what makes this falsifiable) |
| `boundary-lt` | `arena.rs:6588` | `n < FIB_UNIT` -> `n <= FIB_UNIT` | `arena_test.rs:9332`, `uc01_sizes_test.rs` |
| `boundary-le` | `arena.rs:6593` | `n <= FIB_DIRECT_LIMIT - FIB_DIAGNOSTIC` -> `<` | `arena_test.rs:9348`-`:9357` (`:9354` is the 364544 witness this flips) |
| `resize-keep` | `arena.rs:7194` | `keep.min(old).min(n)` -> `keep.min(n)` | new `uc02_realloc_test.rs` (needs the `keep > old` case UC-02 lacks) |
| `resize-inplace-arm` | `arena.rs:7172` | `n <= old` -> `n < old` | `uc03:128` asks for exactly `old_len / 2`, so add the equal-length identity case; this one is currently **unkillable** |
| `release-accepts-foreign` | `arena.rs:5196` | drop the `region.owner != self.owner_token()` refusal | `arena_test.rs:8663`, `:10181`, planned uc04-foreign |
| `pop-null-polarity` | `arena.rs:6964` / `:7013` | return `false` from `pop`, `true` from `ts_pop` | `arena_test.rs:9539`, `uc_slice_test.rs:182-183` |

#### 7.4.1 Round 2, executed 07:17-07:26 UTC: 14 seeds, both layers, isolated tree

The plan above became a run. Harness: a copy of the crate at `rs-fibmalloc-wrkspc/probe-sam/` (since removed; the
run is reproducible from `scripts/mutate-crust-round2-sam.py` against `git archive d03f1c8`, which is the tree the
two md5s below pin), whose
`fibmalloc-core/src/arena.rs` is md5 `20312f1539cb925456081d5e426caa45`, i.e. byte-identical to HEAD
(`4cdd788`). Its `fibmalloc-core/src/arena_test.rs` is md5 `5df2b985c7ecf01df8ec4413979ef458`, byte-identical to
`git show HEAD:fibmalloc-core/src/arena_test.rs` (verified 07:25 UTC) - which matters, because the working tree
carried dromedary's then-**uncommitted** 369-line resize matrix (`scripts/locks-sam.sh list` showed
`dromedary fibmalloc-core/src/arena_test.rs 2026-12-21T07:09:17Z "9.7 resize matrix (U10 breadth, level 1)"`).
Had the probe copy shared the tree, every unit-layer number below would have measured work that is not committed
and would have gone stale the moment dromedary landed or dropped it. `scripts/mutate-crust-round2-sam.py` seeds one mutant, restores
`arena.rs` from the clean text, and runs the two layers separately:
scenario = `--test uc01_sizes_test --test uc02_realloc_test --test uc_slice_test -- --test-threads=1`, unit =
`--lib -- --test-threads=1`, both `--release --quiet`. Classification is `SURVIVED` (rc 0, no FAILED lines),
`KILLED-CRASH` (SIGSEGV), else `KILLED-ASSERT`, with `+LIBPANIC` appended when a panic site is in
`arena.rs` rather than a test file. Seed lines were re-derived from the seeded file, which corrected three of the
plan's numbers: `alloc-guard-order` is **6566** not 6567, and the polarity returns are **6965**/**7014** not
6964/7013 (those are the `if p.is_null()` tests; the mutation is on the `return` inside them). Raw evidence is
committed: `docs-sam/evidence-sam/mutation-round2-sam.json` (14 records) and the run's verbatim stdout as
`docs-sam/evidence-sam/mutation-round2-sam.log` (NDJSON, one record per line). The two are the same 14 records
in different containers, and that is checkable rather than asserted:
`python3 -c "import json;print([json.loads(l) for l in open('…round2-sam.log') if l.startswith('{')]==json.load(open('…round2-sam.json')))"`
prints `True`. Also committed: `docs-sam/evidence-sam/resize-keep-scenario-sam.log` and
`…-grow-does-not-write-sam.log` for the two probes.
The driver that reproduces it is `scripts/mutate-crust-round2-sam.py`. Verified at 08:34 UTC that it differs from
the scratch driver only by header comments naming the tree each round measured (`diff`, filtered of hunk headers
and added comment lines, was empty) - that scratch file was deliberately not committed, so this comparison is a
record of a check I ran, not one a reader can repeat; the sentence is written without its path for that reason and
because the screen reads any backticked directory-plus-filename token as a file citation, so naming a deleted
scratch file would itself produce an ABSENT finding.
The records themselves are the same, so the scratch directory is not needed to audit this table.

| # | mutant | `arena.rs` | change | scenario | scenario killer (test : panic line) | unit | unit killer |
|---|---|---|---|---|---|---|---|
| 1 | `alloc-zero-arm` | 6562 | `if n == 0 {` -> `if false {` | **KILLED** +LIBPANIC | `zero_and_the_overflow_request_are_refused_without_side_effects` via an **index underflow at `arena.rs:6591`** (`CLASSES_BY_SIZE[(n-1)/32]`, `n=0`) | KILLED +LIBPANIC | `allocate_refuses_zero_and_oversize_before_it_boots`, same panic |
| 2 | `alloc-guard-order` | 6566 | `n > (MAX>>1)` -> `>=` | **KILLED-ASSERT** | `zero_and_the_overflow_request_are_refused_without_side_effects` : `uc01_sizes_test.rs:384` | KILLED-ASSERT | `allocate_refuses_zero_and_oversize_before_it_boots` : `arena_test.rs:9327` |
| 3 | `boundary-lt` | 6588 | `n < FIB_UNIT` -> `<=` | **KILLED-ASSERT** | `each_grant_is_charged_to_the_bucket_of_the_arm_that_served_it` : `uc01_sizes_test.rs:587` | KILLED-ASSERT | `allocate_tier_boundaries_are_exclusive_then_inclusive` : `:9386`, `cadence_advances_only_while_a_standby_exists` : `:9424` |
| 4 | `boundary-le` | 6593 | `n <= FIB_DIRECT_LIMIT - FIB_DIAGNOSTIC` -> `<` | **KILLED-ASSERT** | `each_edge_n_minus_one_n_and_n_plus_one_are_distinct_and_monotone`, `each_grant_is_charged_to_the_bucket_of_the_arm_that_served_it`; panic sites `uc01_sizes_test.rs:162`, `:285` | KILLED-ASSERT | `allocate_tier_boundaries_are_exclusive_then_inclusive` : `:9361` |
| 5 | `resize-keep` | 7194 | `keep.min(old).min(n)` -> `keep.min(n)` | **KILLED, mixed** (see note) | 3 tests SIGSEGV, 1 fails an assertion | **SURVIVED** | - |
| 6 | `resize-inplace-arm` | 7172 | `n <= old` -> `n < old` | **KILLED-ASSERT** | `resizing_to_the_current_usable_length_is_the_in_place_identity` : `uc02_realloc_test.rs:452` | **SURVIVED** | - |
| 7 | `resize-size-overreport` | 6127 | `extent(region, p)` -> `* 2` | **KILLED-ASSERT** | `every_ladder_size_is_granted_aligned_disjoint_and_writable` : `uc01_sizes_test.rs:156` | KILLED-ASSERT | `size_of_alloc_reports_the_grant_this_arena_made` : `:10167` |
| 8 | `release-accepts-foreign` | 5196 | drop the owner refusal | **KILLED-ASSERT** | `uc04_second_arena_refuses_a_foreign_block` : `uc_slice_test.rs:160` | KILLED-ASSERT | `release_refuses_a_region_owned_by_another_arena` : `:8671` |
| 9 | `pop-null-polarity` | 6965 | `pop`: `return true` -> `false` | **KILLED-ASSERT** | `zero_and_the_overflow_request_are_refused_without_side_effects` : `uc01_sizes_test.rs:349` | KILLED-ASSERT | `pop_and_ts_pop_disagree_on_null_in_the_upstream_direction` : `:9547` |
| 10 | `tspop-null-polarity` | 7014 | `ts_pop`: `return false` -> `true` | **KILLED-ASSERT** | `uc05_zero_and_null_are_not_errors` : `uc_slice_test.rs:183` | KILLED-ASSERT | `pop_and_ts_pop_disagree_on_null_in_the_upstream_direction` : `:9549` |
| 11 | `gap-release-spare-noop` | 6638 | `self.state.drop_spare();` -> commented out | **SURVIVED** | - | KILLED-ASSERT | `release_spare_drops_the_retained_mapping` : `:9521` |
| 12 | `gap-class-index-shift` | 6213 | `tier_bytes[i]` -> `tier_bytes[(i+1)%5]` | **KILLED-ASSERT** | `each_grant_is_charged_to_the_bucket_of_the_arm_that_served_it` : `uc01_sizes_test.rs:587` | KILLED-ASSERT | `total_usage_of_class_matches_the_position_in_upstream_s_table` : `:10282` |
| 13 | `gap-is-valid-const` | 6157 | `self.present(p)` -> `true` | **SURVIVED** | - | KILLED-ASSERT | `size_of_alloc_refuses_a_pointer_that_is_not_this_arena_s` : `:10202`, `the_const_queries_read_a_null_and_an_unmapped_pointer_as_not_ours` : `:10227` |
| 14 | `CONTROL-inert` | 6108 | insert a no-op `let _ = (p as usize) >> 0;` | **SURVIVED** | expected: the control must not kill anything | SURVIVED | expected |

Reading the table, which is the point of it:

* **The control behaves as a control must**: an inert edit survives both layers, so the runner does not report a
  kill from noise, and the tree was md5-clean afterwards (`FINAL clean md5 ok: True`).
* **11 of the 13 non-control mutants are killed by the scenario battery**; rows 11 and 13 survive it, and those
  are the two deliberate gap probes. Two rows were also **not** killed by the committed unit layer.
* **Two mutants die only at scenario altitude**: `resize-keep` (row 5) and `resize-inplace-arm` (row 6) are killed
  by `uc02_realloc_test.rs` and **survive the committed unit layer**, which is the reverse of the usual
  complaint about crust tests and is precisely what §7.1 U4 bought. The cause is mechanical, not coincidental:
  `arena_test.rs` at `d03f1c8` had **zero** `resize` call sites (census above), so until dromedary's matrix
  lands there is nothing at unit altitude that could notice any `resize` mutation at all.
* **Two survivors are the promised gap evidence, and they are the right two.** `gap-release-spare-noop` survives
  every scenario test while `arena_test.rs:9521` kills it - confirming §6's claim that `release_spare` has no
  scenario-visible effect to assert on a fresh arena, so UC-09 stays HELD behind the sentinel rather than being
  marked PASS. `gap-is-valid-const` survives scenario and dies in two unit tests, i.e.
  `is_valid_block` is genuinely machinery-only: the crust promise it guards is not reachable from an `Arena`
  call sequence, which is why §6 records 0 scenario sites as a fact about the API surface, not an omission.
* **`boundary-lt` is now killed by scenario, and it was not before case 7.** Round 1 (dirty tree, same seed) had
  `boundary-lt` scenario-SURVIVED; the bucket/accounting discriminator in `uc01_sizes_test.rs:531`-`:602` is what
  flipped it, which is the mutation loop closing once already. Same mechanism killed `gap-class-index-shift`.
* **Row 5 is a mixed kill and is labelled as one, not as a clean pass.** Isolated per-test run of the seeded tree:
  `boundary_walk_ascending_and_descending_preserves_only_the_running_min`, `grow_clamps_keep_to_min_of_keep_old_and_n`
  and `growing_one_block_never_tramples_another` all **SIGSEGV**, and
  `grow_does_not_write_past_min_of_keep_old_and_n` fails the `assert_eq!` inside `uc02_realloc_test.rs:516`-`:558` (log:
  `mut-logs-sam/resize-keep.grow-does-not-write.log`). The batched run reported only `KILLED-CRASH` because
  `--test-threads=1` stops at the first SIGSEGV, so the driver recorded no FAILED name - the earlier draft of
  this row said "killed only by a crash, no assertion fired", which was wrong in the safe direction and is
  corrected here: an assertion does fire, just in a test the crash-first runner never reached. Honest
  interpretation stands, though: three of the four kills are memory-safety collapses, so `resize`'s over-copy
  is caught by *being catastrophic*, not by a precise post-condition. The precise witness is
  `grow_does_not_write_past_min_of_keep_old_and_n`.
* **Row 4's two panic sites do not both belong to its two FAILED names**, and the reason is worth recording so the
  table is not read as tighter than it is: `uc01_sizes_test.rs:162` is inside
  `every_ladder_size_is_granted_aligned_disjoint_and_writable` (`:122`), which the driver did not list as a killer.
  With `--test-threads=1` a panic aborts the harness binary, so a test can panic without a `... FAILED` line ever
  being printed for it. The driver keeps FAILED names and `panicked at` sites as two separate lists (the `run()`
  helper in `mutate-crust-round2-sam.py`, its `names` and `sites` assignments), so both numbers in that cell are
  accurate and the pairing between them is not asserted. Rows where the two agree are written as `test : line`.

#### 7.4.2 Round 2b: the prediction I made about dromedary's matrix, and its failure

Written 07:35 UTC, then **falsified by measurement** the same minute. The draft of §7.4.1 above predicted that
rows 5 and 6 (`resize-keep`, `resize-inplace-arm`) "flip from unit-SURVIVED to killed the moment" dromedary's
`9.7 resize matrix` is committed, on the reasoning that HEAD has zero `resize` unit sites so nothing at unit
altitude could notice a `resize` mutation. That is exactly the kind of claim this audit exists to catch, because
the premise is true and the conclusion is not: **no coverage implies no kill** is only valid when the missing
tests would have to differ semantically, and here it was asserted without checking. Measured instead, in the
isolated copy (committed as `scripts/mutate-crust-round2b-sam.py`, with stdout in
`docs-sam/evidence-sam/mutation-round2b-sam.json` and the tree-identity lines in `…-round2b-sam.log`), with
`arena.rs` = HEAD and `arena_test.rs` = the working tree's uncommitted matrix (verified present: `--lib -- resize_
--list` enumerates all 11, from `resize_foreign_pointer_is_refused_and_its_owner_is_untouched` to
`resize_to_zero_frees_the_block_and_reports_null`):

| mutant | unit layer with the matrix | how measured |
|---|---|---|
| `resize-keep` (7194) | **SURVIVED** | filtered `--lib -- resize_` and unfiltered whole-lib pass, both green; plus three named tests run one by one (`resize_grow_copies_exactly_min_keep_old_n_and_no_more`, `resize_grow_with_keep_zero_copies_nothing_but_still_moves_and_accounts`, `resize_shrink_is_in_place_and_leaves_the_reported_extent_alone`) - all pass |
| `resize-inplace-arm` (7172) | **SURVIVED** | same two passes |

So committing the matrix does **not** close either gap, and the correct reading is about *inputs*, not about
counting call sites: `keep.min(old).min(n)` and `keep.min(n)` agree whenever `keep <= old`, and every grow the
matrix runs keeps `keep` at or below the old length (`resize_grow_copies_exactly...` calls `resize(o.ptr, n, keep)`
with `keep` used as the checked prefix, and `resize_shrink_is_in_place...` shrinks, where `n < old` anyway).
`resize-inplace-arm` is the same shape: `n <= old` vs `n < old` differ **only at `n == old`**, and the matrix
reaches the in-place arm by shrinking, never at the exact-equality point, so it is an **equivalent mutant on the
matrix's input set** and only my scenario case `resizing_to_the_current_usable_length_is_the_in_place_identity`
(`uc02_realloc_test.rs:444`-`:473`) pins the boundary. Consequences, both of which I want on the record:

1. **§7.1 U4's neighbour-isolation case and the identity case are doing work the unit matrix cannot**, and that is
   now *proved* rather than asserted: two mutants survive 11 dedicated unit tests and die on scenario tests. This
   strengthens the altitude argument instead of weakening it.
2. **The matrix has a real, specific, cheap gap - and the first fix I proposed for it was wrong, so it was
   measured rather than shipped.** I had written that a grow at `keep == old` would kill `resize-keep`. It would
   not: with `keep == old`, `keep.min(old).min(n)` and the mutant's `keep.min(n)` both reduce to `min(old, n)`, so
   the input is *equivalent*. Which is exactly why the matrix survives it: **no test in it has `keep` above
   `old` while `n` is also above `old`**, and `old` is `FIB_UNIT` for all six real-pointer cases (every one pushes
   or allocates the unit: `arena_test.rs:10480`, `:10509`, `:10577`, `:10610`, `:10654` push `FIB_UNIT`, and
   `arena_test.rs:10526` (the grow case) defines `const SMALL: usize = FIB_UNIT;` at `:10530` and pushes it at
   `:10535`. The
   `keep` values actually used: `FIB_UNIT / 2` at `:10580` (below old), `0` at `:10657`, `SMALL` = `FIB_UNIT` at
   `:10542` and `FIB_UNIT` at `:10615` (both **equal** to old), and `usize::MAX` in the five remaining cases -
   where `n` is `0` (refusal), a foreign or interior pointer (refusal), null (allocation arm), or `FIB_UNIT / 4`
   at `:10511` (a shrink, so `n < old` and the third `min` binds). The discriminating input is therefore `keep`
   **strictly above** `old` **on a grow**, which is what C++'s `~usize{}` default actually means and what the
   `usize::MAX` cases never reach because they shrink or refuse. Round 2c measured the two proposed inputs in isolation
   (`scripts/crust-probe-2c-sam.rs`, run against HEAD `arena.rs` in the probe copy):

   | seed | with the probe inputs | verdict |
   |---|---|---|
   | clean control | both probes pass | **SURVIVED**, as a control must |
   | `resize-keep` (7194) | `probe_grow_keep_above_old` | **KILLED-CRASH** (SIGSEGV: copying `n` bytes out of an `old`-sized source) |
   | `resize-inplace-arm` (7172) | `probe_resize_at_exact_old` | **KILLED-ASSERT** (`assert_eq!(r, o.ptr)`, the pointer moves when it must not) |

   So the concrete ask for dromedary's lane is two inputs, both verified to kill: a **grow with `keep > old`**
   (`keep = usize::MAX`, `n = 8 * old`) and a **resize with `n == old` exactly**. Both are sent as findings naming
   the inputs, not applied by me to a file they hold. Reading it as "11 tests" rather than "11 tests over a subset
   of arms" is the trap; the surviving pair is the evidence.

Gaps that survive both rounds: no seed yet probes `boot`'s provisioning loop, `class_limits`, or
`available_buffer`'s accounting, all three of which §5 marks **[X]** and both rounds leave untouched; and
`release_spare`/`is_valid_block` remain scenario-unkillable by construction, which §7.4.1 rows 11 and 13 record as
the intended result.


#### 7.4.3 Round 2d: all 14 seeds re-run on the committed tree, and the answer is *no change*

Run 08:01-08:09 UTC. Motivation: §7.4.1 measured the unit layer at `d03f1c8`, where `arena_test.rs` had **zero**
resize cases, and §7.4.2 measured dromedary's matrix while it was **uncommitted** - two tree states that no longer
exist, so neither file is reproducible from git. Round 2d rebuilds the whole thing from a tree the reader can
regenerate: `git archive 20c606f` plus the scenario files at `8034e00`/`d03f1c8`/`4a3306c`, seeded `arena.rs`
md5 `20312f15` (verified equal to HEAD). Harness `scripts/mutate-crust-round2d-sam.py`; seeds, replacements and
verdict vocabulary byte-identical to round 2, so any difference is attributable to the test tree and not to the
driver. Evidence `docs-sam/evidence-sam/mutation-round2d-sam.json`; final assertion `FINAL clean md5 ok: True`.

**All 14 verdicts are identical to §7.4.1. Nothing flipped.** The two resize holes survive the unit layer even
though 11 `resize_` cases now run there, which is the strongest form of the §7.4.2 result: the matrix's value is
breadth of *paths exercised*, and it does not close either equivalence hole. Row-by-row comparison in the JSON
diff below says exactly what did move, because "no verdict changed" is not the same as "nothing changed".
(Superseded as a current claim at 13:36Z by `37a733a`: the re-run measures `killed=9 survived=3 bad=0` and kills
both holes; this paragraph stands as the round-2d record, and it was right about that run. What was wrong was
inferring an input-space claim from a test-suite state.)

* `resize-size-overreport` (row 7): verdict unchanged, killer set **extended, not replaced** - and the first draft
  of this bullet said "replaced" because it read the driver's own output cap as the whole result. At `d03f1c8` one
  pre-existing test killed it (`size_of_alloc_reports_the_grant_this_arena_made`, panic at `arena_test.rs:10167`).
  On the landed matrix the JSON reports three `unit_killers` *names* - `resize_foreign_pointer_is_refused_and_its_owner_is_untouched`,
  `resize_grow_past_the_direct_limit_reports_a_bin_rounded_not_fibonacci_extent`, `resize_interior_pointer_is_refused_rather_than_freed`
  - but `unit_panic` carries **two** lines, `:10167` and `:10366`, and the driver truncates each list independently
  (`unit_killers=un[:3]`, `scripts/mutate-crust-round2d-sam.py:66`). So the pre-existing killer is still there,
  hidden by a length-3 cap applied to a set of at least four, and the matrix **adds** redundancy on the
  over-report clause. A gain invisible in any verdict column - and a trap: reading a truncated field as a complete
  one is how a false "replaced" was written here. Verified by isolated probe rather than inferred: `--lib resize_`
  alone against that mutant gives rc 101 with the panic at `:10366` (and `:10414`, the same test's owner-still-live
  clause), so the matrix kills it independently of the pre-existing test. That probe is now committed as
  `docs-sam/evidence-sam/mutation-round2d-size-overreport-killers-sam.json` (5 records, one per `--lib` filter),
  and reading it against the claim is worth the care: the `resize_` record has rc 101 with panic sites `:10366`,
  `:10414`, **and** `:10439` (three, not the two named above), while `size_of_alloc` has rc 101 at `:10167` - the
  pre-existing killer surviving alongside. All five records carry `"ran": 0`, which is artefact (2) of §7.4.1
  verbatim: `--test-threads=1` plus an aborting test yields a failing rc with zero parsed `FAILED` lines, so the
  killers here are identified by panic *site*, never by test name, and the doc's earlier wording ("three matrix
  cases") came from the capped name list, not from this probe. The last three records (`the_const_queries`,
  `total_usage`, `release_`, all rc 0) are the negative control that makes the first two meaningful: the rc 101s
  are specific to the extent-reading paths, not a whole-suite abort.
* `alloc-zero-arm` (row 1): the matrix adds a third unit killer, `resize_null_with_zero_size_returns_null_without_booting`.
  Same reading: redundancy, not new coverage.
* `resize-keep` (row 5), `resize-inplace-arm` (row 6), `gap-release-spare-noop` (row 11), `gap-is-valid-const`
  (row 13), `CONTROL-inert` (row 14): unchanged, and unchanged in the *right* direction - the control still
  survives both layers, which is what licenses every KILLED above it.

**Two measurement artefacts worth carrying forward, both from that probe.** (1) A truncated killer list is not a
shrinking coverage claim: row 7's "3 of 4 killers" is a `[:3]` cap in the driver, and the earlier single-killer
cell was also capped. Reading `a` to `b` as a substitution required an explicit re-run. (2) **`--test-threads=1`
plus a panicking test can produce rc 101 with zero printed `FAILED` lines** - the harness aborts before reporting,
so `names` is empty while the run failed. `run()` classifies that as KILLED via returncode, but any tool that
counts killers by parsing `FAILED` alone silently reports a kill with no witness. Both facts are why this section
records panic *sites* next to killer *names* rather than trusting either alone.

**Consequence for the plan, unchanged from §7.4.2:** the two inputs that close the resize holes are a grow with
`keep > old` (probe `probe_grow_keep_above_old`, kills by SIGSEGV) and a resize at `n == old` (probe
`probe_resize_at_exact_old`, kills by `assert_eq!(r, o.ptr)`), both in `scripts/crust-probe-2c-sam.rs`. The
matrix should absorb them as rows 12 and 13 of §9.7, which is dromedary's lane.

**Why `n == old` and `keep > old`, stated as a condition rather than a guess (measured 08:28 UTC).** The `keep`
values the committed matrix actually uses are `usize::MAX` (six sites: `:10364`, `:10384`, `:10408`, `:10438`,
`:10458`, `:10512`), `n / 3` (`:10483`), `SMALL` (`:10542`), `FIB_UNIT / 2` (`:10580`), `FIB_UNIT` (`:10615`) and
`0` (`:10657`). So `keep > old` *is* present six times, and a claim that it is absent would be false. What is
absent is `keep > old` **on a grow**, which is the only place the clamp can differ from the mutant: five of the
six are `:1188`/`:1190`/`:1193` paths that return before the `min` is reached, and the sixth (`:10512`, shrink to
`n = FIB_UNIT / 4`) has `n < old`, where `min(usize::MAX, old, n) == n == min(old, n)`, so `keep.min(n)` and
`keep.min(old).min(n)` are the same value and no assertion can separate them. That is an equivalence argument
about one expression at one input class, and it is the reason 11 added cases moved no verdict. `resize-inplace-arm`
is the mirror case: `n <= old` vs `n < old` differ at exactly one input, `n == old`, which no matrix site uses -
and it is already proven killable, because `uc02_realloc_test.rs:444` asserts precisely that shape at scenario
altitude (`a.resize(c.ptr, len, len)` at `:451`, pointer identity over five sizes, with `:441` naming it as the
only witness for the mutation). So row 13 is a port of a demonstrated scenario killer into the unit layer, not an
experiment. Row 12 is different in kind: the probe kills by faulting, so a permanent case should assert on
`size_of_alloc` or neighbour bytes rather than reproduce the SIGSEGV, or it enters the ledger as a panic-kill with
no witness - the failure mode §7.4.1's artefact (2) describes.

**Generator-input count, corrected by dromedary at 07:57 UTC (mine was wrong twice, once in each direction).** I wrote
that the mutation engine reads 13 generator inputs. It reads **12**: 11 `read_script(SCRIPTS / ...)` calls plus one
`read_script(PROBES / "mutate-u3a-sam.py")`. Thirteen `mutate-*.py` files exist on disk, and my 13 came from an
unanchored `rg -o 'mutate-[a-z0-9-]+\.py'`, which matched a prefix of the
generator's own filename (`gen-mutate-rounds-sam.py`, which does resolve) as if it were a separate driver. The lesson generalises: an unanchored pattern over filenames
counts the pattern's own host file, so anchor it (match on the call site, not the filename) or exclude the grepper. Two
consequences that matter for §8 item (b): my two crust round drivers in `scripts/` are **not**
generator inputs, and the generator does not glob - so dropping a crust driver into `scripts/` changes nothing. A
crust round has to be a separate module wired into the crate's module list and `all()`, or a deliberate generator
edit. `RESIZE` must
not be added by hand to the generated round table in `../fibmalloc-sam-tools/src/mutate_rounds.rs`, which the
generator overwrites. Observed at 08:42 UTC in dromedary's lane, and deliberately named in prose rather than
cited: a resize module sits on disk untracked (`??`, 11744 bytes) with the parent's lib file modified to wire it,
so the separate-module-plus-`all()` shape this section asks for is already in progress rather than requested from
scratch. The equivalent crust hand-off is a third module, mutate-rounds-crust in prose, for the 14 seeds now in
`scripts/`.

**Retracted, same day: I published a wrong mechanism in `4a0afb9` and dromedary's counter-experiment caught it.**
What I wrote was that `fib-quote-sam` screens cites against committed content, so an untracked-but-present sibling
file reports ABSENT. Isolated re-test at 08:47 (throwaway file under `docs-sam/`, six cite forms, one form per
run, default root discovery, `fib-quote-sam --full`):

| how the cite was written | git state | result |
|---|---|---|
| bare filename, tracked file outside the roots | yes | ABSENT |
| bare filename, untracked file outside the roots | no | ABSENT |
| path from a root, tracked file | yes | resolves |
| path from a root, untracked file | **no** | **resolves** |
| path from the repo root without the parent step, tracked file | yes | ABSENT |
| path from a root to a file that does not exist at all | n/a | ABSENT |

(The failing strings are described rather than quoted, because the screen parses any backticked filename ending in
the Rust extension as a live citation even with no line number and even inside a fenced block - measured the same
minute, and the reason this table would otherwise add four findings to the document that reports them.)

Trackedness is not the variable: the untracked file resolves when addressed from a root, and the tracked file goes
ABSENT when addressed by bare name. My original experiment had compared a *prefixed tracked* path against an
*unprefixed* one and attributed the difference to git state. The actual rule, confirmed against
`Repo::candidates` (`../fibmalloc-sam-tools/src/bare.rs:514`), which joins the written string onto the root, the
upstream directory, and `fibmalloc-core/src`, then hands each candidate to `push_candidate` at `:606` whose first
act is `if !p.is_file() { return; }` - a filesystem stat, with no index call anywhere in that path, so git state has
no bearing on the result: **a bare name is searched only within the roots, so anything living outside them is ABSENT
whatever its trackedness; a path must be written relative to a root to reach outside it.** A nonexistent file with a
correct path also reports ABSENT, so ABSENT means "unreachable by that string", not "untracked" and not, as I first
wrote, "not in the shipped tree". Dromedary reached the same reading independently, and I checked it here rather
than citing it on their authority - which is what caught that the line they gave for this function, colon-471, sits
inside `sweep_files`, whose doc comment starts at `:471` and whose signature is at `:476`, not at `candidates`.

Worth keeping in the record as a method failure rather than deleting: I ran a two-observation experiment where the
hypothesis variable and a confound changed together, and the confound was the very rule §2.1 had already recorded
correctly an hour earlier. The control I thought I had built was not a control. Also note the asymmetry in who
caught it - dromedary re-ran my experiment before documenting my conclusion about it, which is the review working
as designed, and this section's own §0 rule (measure before claiming) is what I broke while writing a paragraph
about measuring before claiming. The retraction carries a third-order instance of the same fault: my first draft of
*this* paragraph cited bare dot rs colon-471 for `candidates`, taken from dromedary's message, and that line is
`sweep_files`. Verified coordinates, not relayed ones, even when the relay turns out to be right about everything
else.

**Four-tree hazard, confirmed independently by dromedary and by me (the workspace agent file, §3b, 07:57 UTC).** Four trees contain
`fibmalloc-core/src/arena.rs` and only the submodule ships. `mutate-verify-sam` and `mutate-head-sam` are registered
worktrees on detached HEADs pinned **before** U10 (4428 lines, no `resize`). `probe-sam`, `mut-crust-sam`,
`head-probe-sam` and `headcensus-sam` were plain copies with **no `.git` at any level**, and they carried the *current*
7382-line `arena.rs`, so `wc -l` says "up to date" while every edit there is untracked by anything. My §7.4.1 unit
column came from exactly such a copy, which is why §7.4.3 exists. Rule for this lane: rebuild a probe tree from
`git archive <sha>` so its identity is a commit, never a directory name. **Disposition at 08:37 UTC:** the four
plain copies plus `mut2d-sam` and `head20c-sam` were removed after verifying every file any document cites from them has a committed twin (the
round-2 JSON and its stdout log are now both in `docs-sam/evidence-sam/` and reconcile record-for-record;
`resize-keep` logs match byte-for-byte; the round-2b tree-identity lines, the round-2d stdout log carrying the
`FINAL clean md5 ok: True` assertion, and the size-overreport killer probe were unique and are now committed as
`…round2b-sam.log`, `…round2d-sam.log` and `…round2d-size-overreport-killers-sam.json`). The two registered worktrees
are not this lane's and were left alone. Nothing in those six trees was a source of truth: each was rebuilt from
`git archive` plus a committed driver, so a reader who wants one regenerates it rather than trusting mine.
Post-deletion census, because the workspace agent file's own §3b says to re-count rather than trust it:
`find . -name arena.rs -not -path '*/target/*'` from `davidmarceau-projects-sam/` now returns **3**, not four -
the canonical 7382-line submodule plus the two pre-U10 worktrees at 4428. The hazard is smaller but not gone, and
the two that remain are the tracked kind, which are the harder case: `git status` works in them, so they look
safe while being pinned to commits with no `resize`.

### 7.5 Traceability hygiene, so the matrix does not decay

**Screening caveat, measured while clearing this document (2026-12-21, 07:57 UTC).** The citation parser accepts
any backticked token that looks like `name.ext:number`, including a dotted method call inside a quoted snippet.
Line 570 quotes a C++ predicate from the batch-run witness, and the parser reads the receiver's `.has` call in it
as a citation for a C++ header named after three characters of that expression, reporting UNVENDORED for a file
that no one claimed. Writing the witness path with its `fib/` directory prefix in the same sentence adds a second
finding, because a prefix is read as a real relative path from the library root and the witness is not there (§2.1:
a *correct* relative path resolves; `../fibmalloc-sam-tools/src/mutate_rounds.rs` and its untracked neighbour both
did, at 08:47 UTC, with no finding). Rewritten here as prose for exactly that
reason: the caveat has to survive being read by the tool it documents. Every UNVENDORED finding on this document is
that class (57 as of `38c66bd`+this revision, reproducible with `../target/release/fib-quote-sam --full | grep
api-crust-rtm | grep -c UNVENDORED`; the set is C++ witness paths under `fib/`, `rigor/`, `core/`, `doctor/`,
`support/` that the vendoring does not carry, plus the dotted-call artefact of the kind just described - it is quoted
rather than fixed at a total because the total moves with every edit to this file, which is itself the §7.1
staleness problem in miniature), which is
exactly why **only OutOfRange, Unresolved, and QUOTE_MISMATCH are used as gates** (lesson 3, §7.7), and why a
bare `findings == 0` goal is not a usable acceptance criterion for a tool that parses prose this way. Two
mechanical rules follow: never leave a bare `:NNN` as the coordinate on a **wrapped** line after a different
file's coordinate - the inherit-prev rule pairs it with the wrong line and yields a false QUOTE_MISMATCH, which is
how `CLASS_PRECISE` failed here (§5's constants now carry full coordinates); and a dotted call inside a quoted
snippet should be paraphrased or written without backticks: backticking `a.state.size_of_alloc` once made the
screen report a citation for a nonexistent shell script whose name is that text minus the last four letters, and
the caveat itself then tripped the same rule until it was reworded.

1. The matrix already carries `requirement_id -> file:line -> assertion text` in fixed column order, so the
   project CSV export is a ~20-line `awk` once a runner can emit it; do that before rows exceed ~120 and
   hand-editing stops being reliable.
2. Every new case cites its C++ witness **in the test's doc comment**, the way `uc_slice_test.rs:52-56` does
   for UC-01, and updates this file in the same commit. One commit, one row change - otherwise forward and
   backward traces drift. The example is my own: an earlier draft of §1.2 claimed koala's ARENA-24 `MISSING`
   cell was stale because `push_reenters_the_gate_it_narrowed` (`arena_test.rs:10111`) had been counted as resize coverage, and it has not -
   the function's body makes assertions about push only. Measured again at 2026-12-21, `grep -c resize fibmalloc-core/src/arena_test.rs` was 0 there; it is 11 as of `20c606f`, and this row is the one that went stale first - which is the point of the rule.
3. Keep the two suites separate on purpose: the ucNN integration files under `fibmalloc-core/tests/` are the contract and may only use `pub` items;
   `fibmalloc-core/src/arena_test.rs` is the machinery. A contract test that needs `pub(crate)` is an API design smell to fix
   in the API, not in the test.
4. A **span** cite (`a.hpp:1185`-`:1217`) needs the function's own delimiters, not just in-range line numbers, because
   both endpoints can exist and still describe the wrong body - see the `:1187`-`:1224` case in §7.3.2. The check is:
   the start is the signature line or the line after it, the end is the body's closing brace, and `grep -n '^  }'` or
   the equivalent delimiter scan is run on the cited file rather than assumed. The range tool cannot do this: it
   validates existence, and `evict`'s interior is as real as `resize`'s.
5. Do not read a **truncated evidence field as a complete one**. The crust drivers cap killer lists at three
   (`unit_killers`/`scen_killers` are `[:3]`), so a set-difference claim across two runs needs the untruncated
   sibling (the panic-line lists) or a re-run with the cap raised. §7.3.2's shipped error came from exactly this.
6. A **coordinate relayed from another agent is still a coordinate I publish.** Open the file. In the ABSENT
   exchange above, dromedary's report was right about the mechanism and wrong about the line number for it, and
   "they said" is not a check - it is how a reviewed document ends up carrying a defect neither author verified.
   The general form: a report's conclusion and its pointers are independent failure modes.
7. **Vary one thing at a time, and only claim what the varied axis supports.** My ABSENT conclusion had two
   observations that differed in path form and in git state simultaneously, so it supported neither. A passing
   control proves the tool works; it does not prove which variable the failing case hinged on. And a
   **negative-result demo cannot be quoted verbatim in the screened document**: the parser turns any backticked
   Rust-extension filename into a live citation, fenced or not, so §7.5 states such strings as descriptions. The
   document that audits citations must itself pass the citation screen while describing citation failures.

## 8. Verdict and the numbers restated

Rows in scope: 11 P, 25 API, 13 UC, 27 ARENA = **76**. Asserted at the promise's own altitude: **3 P-rows**
(P3, P7, P9 per §1.2, and each with a caveat - P7's credit is at unit altitude, P9's is the negative half, P3's
rested on uncommitted code when scored; see the 08:11 note in §1.1) plus **4 API-C rows** (C02, C03, C05, C06). Asserted only at machinery altitude: the
**9 PARTIAL** credits in §1.2. Asserted nowhere: **20** rows (6 P, 4 A, 5 B, 3 C, plus the 4 missing UC
scenarios). Level 0: **8 of 13 exist and all 8 are committed** (`328f220`+`8034e00`, `d03f1c8`, `4a3306c`); 25 of
26 scenario cells pass, 1 `#[ignore]`d, and UC-09's runnable cell is a gap sentinel rather than a behaviour test.
Level 1: **3 of 13** (UC-01 ladder + case 7, UC-02/03 realloc battery, and the §9.7 resize matrix at unit
altitude in `20c606f`). Level 2: still **0 of 13 in the engine** - the 14-seed crust sweep of §7.4.1/§7.4.3 is real
adversarial evidence but runs from `scripts/mutate-crust-round2d-sam.py`, not from
the engine's generated round table `../fibmalloc-sam-tools/src/mutate_rounds.rs`, which carries 12 rounds
(`:34`-`:2525`) and none of them touch the crust. **[15:02Z, dromedary: the generated table still carries those
12 and still does not touch the crust, so this stands; what changed is that a 13th round now exists in its own
module `mutate_rounds_resize.rs`, and every one of its kills lands on a unit test, so the scenario-altitude
claim holds too.]** New cases owed, itemised above: **~176** level-1 cases across 7 files
(§7.3), **4** level-0 scenarios (§7.2), **8** mutation rounds (§7.4).

**The crust's requirements are held by design, not covered by tests.** The design is candid about the holes -
`arena.rs:6366`, `:6630`, `uc_slice_test.rs:29-30` and `:293` all name the missing `Drop`/teardown (as of 2026-12-24 the first two name the landed destructor instead, and the `Drop` is no longer missing) - and every
API row I could check mechanically is satisfied by construction. The failure is that no assertion at caller
altitude proves it. The suite that now does, `uc_slice_test.rs`, is committed at `4a3306c`.

Can the public promise be released today? **Conditionally.** Yes for UC-01 and UC-04-UC-08 once U1 lands and U3
is fixed - and U1 and U3 have since landed (`4cdd788`, `4a3306c`), so that condition is discharged for UC-01 and
UC-04/05/07/08. No for UC-02/03 until the two resize inputs of §7.4.3 are added (grow with `keep > old`, resize
at `n == old`): the scenario layer kills both mutants and the unit layer still survives them, and UC-02/03
carrying no unit-level support is no longer the reason - the matrix exists (`20c606f`) and simply does not
discriminate. UC-06's tautologies are gone, so its row is honest rather than false, but `release_spare` stays
scenario-unkillable by construction (§7.4.1 row 11). UC-09 remains unimplementable until U11, UC-10/11/12
unaddressable until D1/D2/D3, and UC-13 has no fault instrument, so P8 is still a claim without a measurement.

The three tasks this section used to list as prerequisites - **(1)** commit the slice with `resize` (U1),
**(2)** write the UC-02/03 battery including neighbour isolation (U4), **(3)** replace UC-06's tautologies with a
snapshot-diff (U3) - are **done**: `4cdd788`, `d03f1c8` + `20c606f`, and `4a3306c`. Kept here because the
recommendation, not just the completion, is the finding. What replaces them, in value order: **(a)** land the two
discriminating resize cases so rows 5/6 die at unit altitude too; **(b)** wire the crust seeds into the mutation
engine as a new module (not into the generated round table), so level 2 stops being script-only; **(c)** add a
scenario-visible effect to `release_spare`, or reclassify the requirement as machinery and stop scoring it as a
user promise; **(d)** fix the 4 spec evidence cells (U2) and the UC-10/11/12/13 gaps that no test can reach until
D1/D2/D3 are ruled on.

### 8.1 Final gate, measured by this lane rather than inherited (08:15 UTC)

This audit's own rules make it unacceptable to quote another lane's test run as evidence, so the gate was re-run
here at the commit state this document describes, and each number is a fresh measurement. Scope note added at
08:41 UTC: the run is as of `e691c8d`, and `git diff --name-only e691c8d..HEAD | grep -vc '^docs-sam/'` returns **0**
- every commit since it, of which there were 12 when last counted, touches `docs-sam/` only, two of them goat's
u10-review lane - so the figures below are still
the figures HEAD produces - stated
that way rather than re-dated, because I did not re-run it and a timestamp I did not measure is the thing this
document keeps catching itself doing:

| check | command | result |
|---|---|---|
| build | `cargo check --release -p fibmalloc-core` | Finished, no warnings |
| lints | `cargo clippy --release -p fibmalloc-core --all-targets` | exit 0, no findings |
| unit layer | `cargo test --release` (lib target) | **407 passed, 0 failed, 0 ignored** |
| `gate_test.rs` | same run | 11 passed |
| `mpsc_test.rs` | same run | 11 passed |
| `uc01_sizes_test.rs` | same run | 7 passed |
| `uc02_realloc_test.rs` | same run | 9 passed |
| `uc_slice_test.rs` | same run | 9 passed, **1 ignored** |
| total | sum over all targets | **454 passed, 0 failed, 1 ignored** |

The aggregate agrees with dromedary's independent run at the same commit, which is the useful outcome: two lanes,
same tree, same numbers, no inheritance. The tree measured is `e691c8d` (this lane's scripts/evidence commit, on
top of `4a3306c` slice, `20c606f` matrix, `d03f1c8`, `8034e00`, `328f220`, `4cdd788`), working tree clean apart
from this file, and the only still-claimed path on the board is dromedary's `arena_test.rs`.

Screen state at the same moment, run from `rs-fibmalloc/` (the one tree where the screens resolve correctly,
§7.4.3): `fib-citation-sam --all` reports **0** hard defects for this document - no OutOfRange, no Unresolved.
`fib-quote-sam --full` reports **0** QUOTE_MISMATCH and **0** ABSENT, leaving 57 UNVENDORED, all of them the
dotted-snippet class explained in §7.5 rather than 57 missing witnesses. `fib-bare-sam` is a per-document counter, not a finding printer, and its line for this document reads:
`range_fail=0 unanchored=0 unvendored=0` with an informational `anchor_miss` tail (a cite whose backticked anchor
name does not appear on the cited line). Measured at 08:45 UTC on `4a0afb9`: 922 cites, `anchor_miss=114`. I quote
the zeros rather than the totals, because this file grows every revision and a transcribed count goes stale within
an hour - an earlier draft of this section printed 855/88, which was true at 08:15 and false by 08:45. §7.5's rule
is that `anchor_miss` is triaged, not asserted clean. I also wrote, in that same earlier draft, that the tool
"reports 0", which was a guess about its output format rather than a reading of it - and it is the kind of number
this document exists to catch. The count of intervening commits went stale the same way: this section said "seven"
at 08:41 and the tree is at twelve by 08:55, which is why the claim above is now the `grep -vc` check that
re-derives it instead of the number.

**Those zeros are per-document and the repository gate is red, so stating only mine would be the substitution this
audit exists to catch.** Measured at 08:54 UTC on `ec2b75b`: `cargo test -p fibmalloc-sam-tools --test
citation_gate_sam` fails 3 tests - `gate_citations_in_range_sam` (20 broken coordinates of 4359 in 3134 clusters),
`gate_drift_against_head_sam`, and `gate_resolver_work_sam` (238 candidate resolutions). The 20 are all in three
other documents, and `git blame` puts every one on a single commit, `a8f39ac`, authored by dromedary at 02:07 -
11 findings in `fibmalloc-requirements-traceability-sam.md` (10 lines), 6 in `fibmalloc-unit-map-sam.md` (5 lines),
3 in `u10-review-goat-sam.md` (2 lines, and that line is dromedary's by blame, not goat's, which matters because
the fix would otherwise be routed to the wrong lane). I first sorted these into three defects and that was wrong in
its own way, so the classification here is the measured one, from `fib-citation-sam --show` run on each written
string: **18 of 20 are Unresolved and all 18 are one class - a path written from the wrong base directory**, which
is §7.5's rule with four sub-forms, not four different rules. The doc's `tests/` prefix on the gate and mpsc test
cites has no candidate, because from the repo root that path does not exist - the resolving form is the same name
under `fibmalloc-core/`. The tools-crate cite written without the parent step has no candidate where the `../` form
resolves. The workspace-root markdown is outside every swept root, reachable only with the parent step. The
`cycles-sam` paths are one parent step too far. Each broken string is described rather than quoted for the reason
§7.5 gives: backticking it in this document turns the audit's own defect list into three new findings, which I
confirmed the minute I wrote them and undid. The remaining **2 are genuine OutOfRange** at
`u10-review-goat-sam.md:367`, where arena.rs line numbers are pasted under the config.rs basename - config.rs is 688
lines, so 6765 and 6905 cannot be it. The other two test failures are
that same red gate propagating, not new defects, and raising a budget to make them green is exactly what §7.7
forbids. Recorded here so nobody reads this section as "the gate is clean": my lane is clean and the gate is not,
and the correction that belongs to this lane is that a `--show` on the bare name `gate_test.rs` resolves cleanly
while the prefixed string in that document does not - the defect is the prefix, so "the file is outside the roots"
was the wrong diagnosis and one character per cite is the fix. The fix is a per-cite path correction in three of
dromedary's documents; nothing in this lane is actionable from it, and this lane's only change here is recording
the state of the gate it sits on top of.
