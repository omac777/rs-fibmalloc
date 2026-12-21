# API CRUST RTM: the bidirectional matrix for the user-facing promises

Author: RTM expert (crystal lane). Date: 2026-12-21, ~01:00 EST / 06:00 UTC.
Tree: `rs-fibmalloc` HEAD `52b0518` with 5 modified files (`arena.rs` +204 lines of uncommitted `resize`,
`README.md`, and three `docs-sam` files) and 10 untracked, including both the artifact this audit scores
(`fibmalloc-core/tests/uc_slice_test.rs`) and this document. Companion docs: `../API-SPEC-sam.md` (promises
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

So `uc_slice_test.rs` is not a committed test. It compiles only against the dirty tree. Any traceability claim
that rests on it is a claim about an unversioned artifact, and an RTM that does not say so is a lie of omission.

## 1. Scorecard (the honest numbers)

### 1.1 Test population, counted

| suite | kind | `#[test]` | committed? | note |
|---|---|---:|---|---|
| `src/arena_test.rs` | unit (crate-internal, `ArenaState`) | 291 | yes | machinery breadth, never composes a user scenario |
| `src/runs_test.rs` | unit | 32 | yes | out of crust scope, referenced only |
| `src/topology_test.rs` | unit | 16 | yes | const table |
| `src/region_test.rs` | unit | 14 | yes | |
| `src/tree_test.rs` | unit | 14 | yes | |
| `src/va_test.rs` | unit | 11 | yes | |
| `tests/gate_test.rs` | integration | 11 | yes | the only tests that use `thread::spawn` (8 sites) |
| `tests/mpsc_test.rs` | integration | 11 | yes | queue primitives, never wired to `Arena` |
| `tests/uc_slice_test.rs` | integration (**scenario**) | 9 | **NO** | the only user-visible-altitude tests in the repo |

Scenario-level coverage of the API crust is therefore **9 tests, uncommitted, 8 of which pass**.

### 1.2 Requirement rows: forward result

| row group | rows | tested | partial | **UNTESTED** | notes |
|---|---:|---:|---:|---:|---|
| P1-P11 (spec §1 promises) | 11 | 3 (P3, P7, P9) | 2 (P1, P2) | **6 (P4, P5, P6, P8, P10, P11)** | every "tested" credit rests on uncommitted code |
| API-A (C ABI) | 7 | 0 | 3 (A03, A04, A07) | **4 (A01, A02, A05, A06)** | A01 partial at mechanism altitude only |
| API-B (namespace) | 9 | 0 | 4 (B01, B03, B04, B07) | **5 (B02, B05, B06, B08, B09)** | no row has an entry point to test |
| API-C (Rust-focused) | 9 | 4 (C03, C05, C06, +C02) | 2 (C04, C07) | **3 (C01, C08, C09)** | C01 and C08 are absent by design (U11/U12) |
| ARENA-01..27 (internal) | 27 | 16 | 0 | **11** | koala's draft is the source; my recount corrects it, see §4 |
| UC-01..13 (scenario altitude) | 13 | 8 (level-0) | 1 (UC-13, indirect) | **4 (UC-10, UC-11, UC-12, and UC-09 as a test)** | level-1 and level-2: **zero of 13** |

Two of the koala draft's ARENA counts are wrong against the tree as it stands now. Corrected in §4:
ARENA-24's Test cell says `arena_test.rs`: **MISSING**; that is stale - `arena_test.rs:10111`
`push_reenters_the_gate_it_narrowed` does call `resize` (`:10124`) and does assert (`:10144`). And
ARENA-24's "triple-nesting" claim is not what that test proves, because `arena.rs:6782-6791` releases the token
before calling `allocate`, so a resize at depth 3 cannot be observed by the gate at all.

### 1.3 Altitude scorecard (the punchline)

| level | what it is | state |
|---|---|---|
| Level 0, scenario | one `ucNN_*` test per UC | **8 of 13 exist, 0 of 13 are committed.** UC-09 is `#[ignore]`d, UC-10..13 have none |
| Level 1, drill-down | matrix per UC: size ladder, boundaries, negatives, profile variants | **0 of 13.** No UC has a level-1 suite. Resize's matrix (plan §9.7) is unwritten; `grep -c resize arena_test.rs` = **0** |
| Level 2, mutation | sweep proving the scenario test depends on real logic | **0 of 13.** `mutate_rounds.rs` has exactly 12 rounds: `bin, extent, narrow, run_at, temporal_key, evict, reclaim, reserve, whole, new_small, take_parked, u3a`. Not one targets `allocate, push, pop, ts_pop, resize, boot, release_spare, size_of_alloc, present, total_usage, available_buffer`, the twelve functions the crust is made of |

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
| **P3** resize: grow keeps `min(keep, old, new)`; shrink is in place; foreign/dead returns null; failed grow leaves the block owned | all four clauses | **TESTED (weak, uncommitted)** | `uc_slice_test.rs:99`: `assert!(!grown.is_null(), "UC-02: growing a live owned block must succeed");`, `:103`: `assert_eq!(*grown.add(i), 0xA5, "UC-02: kept byte {} did not survive the move", i);`, `:129`: `assert_eq!(same, c.ptr, "UC-03: `n <= old` is the in-place arm (`arena.rs:7172`-`:7182`)");`, `:136`: `assert!(!a.pop(same, 0), "UC-03: and not freeable twice");`. **Clause 3 (foreign/dead pointer resize -> null) is UNTESTED at every altitude: `grep -c resize fibmalloc-core/src/arena_test.rs` = 0.** Clause 4 (failed grow leaves original live) is UNTESTED |
| **P4** `calloc(num, size)` zero-fills and saturates on overflow | entirely | **UNTESTED - defect** | no test exists. `grep -rn "calloc" fibmalloc-core/src/*.rs fibmalloc-core/tests/*.rs` matches only doc prose; there is no `calloc`, no zero-fill-on-allocate test, no overflow-saturation test. `is_zeroed.cpp` (the C++ witness) asserts zeroed memory at `:36`: `assert(b[j] == 0);` - no Rust equivalent |
| **P5** `aligned_alloc(a,s)` validates a power-of-two `a`, `s % a == 0`; page/super-page classes are naturally aligned | second half only, narrowly | **PARTIAL** | `uc_slice_test.rs:235`: `assert_eq!(addr % FIB_UNIT, 0, "UC-07: a >= page request is page-aligned (addr {:#x})", addr);` over exactly three sizes (`[FIB_UNIT, FIB_UNIT*4, FIB_UNIT*16]`, `:231`). First half UNTESTED: `posix_memalign`'s `EINVAL` cases are asserted in C++ at `abcmalloc_c_aligned.cpp:192-194` (`require(posix_memalign(&bad, 24, 64) != 0);` etc.), and there is no Rust counterpart because API-A05 is absent |
| **P6** `musage()` reports mapped capacity of published windows plus dedicated mappings, per-class variants exist, and reading does not change the heap | first clause only | **PARTIAL** | `arena_test.rs:10247`: `assert_eq!(a.state.total_usage(), mapped, "`total_usage` is exactly `mapped_bytes`");` and `:10270` region for `total_usage_of_class` (`total_usage_of_class_matches_the_position_in_upstream_s_table`, `:10271`). Gaps: the *dedicated mappings* half of the capacity claim is never summed in a test; the side-effect-free clause is only asserted as self-equality (`uc_slice_test.rs:214`: `assert_eq!(a.state.size_of_alloc(c.ptr), a.state.size_of_alloc(c.ptr));`), which cannot fail and proves nothing; and no test asserts the README's capacity-not-live-payload caveat (upstream `fibmalloc-upstream-sam/README.md:210`; see the provenance note at the end of §2.1 on which README the bare `README.md:NNN` cites in this project mean) |
| **P7** cross-thread free routes to the owner via the inbox and drains, with overflow when the inbox is full | entirely | **TESTED (unit altitude, uncommitted)** | `arena_test.rs:10203-10206`: `assert!(` / `!b.state.has_provenance(ca.ptr),` (from `size_of_alloc_refuses_a_pointer_that_is_not_this_arena_s`, `:10181`) and `arena_test.rs:8671`: `assert!(!b.release(c.ptr, c.len, false, None), "the other arena must refuse it");` plus `:8676`: `assert!(a.release(c.ptr, c.len, false, None), "the owner accepts the same free");` (`release_refuses_a_region_owned_by_another_arena`). **The actual inbox routing, `remote_push`, `remote_drain`, and the overflow spill are UNTESTED and UNWRITTEN: `grep -c remote_push fibmalloc-core/tests/uc_slice_test.rs` = 0 and the 8 U12 names are absent from `arena.rs`** (`docs-sam/fibmalloc-unit-map-sam.md:63`) |
| **P8** `__boot_abcmalloc()` pre-maps and prefaults to a byte budget or class demand, so the first hot-path allocation does not fault | entirely | **UNTESTED - defect** | `arena_test.rs:9295` (`boot_provisions_one_window_and_leaves_the_demand_loop_at_the_end`) asserts `assert_eq!(a.state.mapped_bytes.load(Ordering::Relaxed), 61440, "one layout-0 window");` - that is *window* provisioning, not the prefault/budget promise, and `BYTES_PER_WORKER` is 0 (`config.rs:204`) and `CLASS_DEMAND` is all-zero (`config.rs:225`), so `PROVISIONED` is false (`config.rs:232`) and the budget path cannot be exercised in this profile. No API entry point exists either (UC-13) |
| **P9** an arena can be destroyed and its memory returned | the refusal half | **TESTED (negative, uncommitted)** | `uc_slice_test.rs:136`: `assert!(!a.pop(same, 0), "UC-03: and not freeable twice");` is the double-free half; the teardown half is recorded as an ignored stub: `uc_slice_test.rs:293`: `#[ignore = "blocked on U11 (freeze/reset_page) and U12 (remote drain); no Drop for Arena exists yet"]`, whose body is `drop(a);` (`:299`) with no assertion. **The promise itself is UNTESTED**; `grep -rn "impl Drop for Arena" fibmalloc-core/src/` = 0 |
| **P10** each allocation belongs to its provider; mixing `abc::alloc` with host `free` is user error | entirely | **UNTESTED - defect** | no test names this. It is arguably untestable as stated (it is a warning, not a behaviour), which is exactly why it must be recorded as a decided descope or a documented non-promise rather than left as a silent P-row |
| **P11** predictability: fixed-stride runs small, Fibonacci buddy for page grants, dedicated mappings for huge, and **no operation takes a lock on the single-thread profile** | first two clauses | **PARTIAL** | dedicated: `arena_test.rs:8164`: `assert!(!c.ptr.is_null(), "a tier-4 request must be granted");` and `:8165`: `assert_eq!(c.len, 720_896, "bin 19 rounds to a 32768 step, so 700_000 becomes 720_896");` (`dedicated_grants_a_region_of_its_own_and_accounts_the_rounded_length`, `:8155`); refusal path `:8326`: `assert_eq!(c.ptr, core::ptr::null_mut(), "an exabyte-scale request cannot be backed");`. Buddy/classing: `arena_test.rs:9361` above. **The lock clause is UNTESTED and untestable in the shipped profile: `MULTITHREAD_SAFE` is `true` (`config.rs:155`) and `arena.rs` contains zero occurrences of the const, so no code path compiles a guard out** (ARENA-15, `docs-sam/fibmalloc-requirements-traceability-sam.md:131`) |

**P-row count: 3 TESTED (P3, P7, P9), 4 PARTIAL (P1, P2, P5, P6, P11 -> that is 5), 4 UNTESTED.** Stated plainly, because the loud part matters:

> **UNTESTED AND UNBLOCKED BY ANY DECISION: P4 (calloc), P8 (startup provisioning), P10 (ownership discipline),
> P11's no-lock clause.** P4 is the worst: the spec cites `tests/abi/standalone.c` as proof of shape and that
> file asserts `if ( !p || p[31] ) return 1;` at `:14` - a zero-fill claim with a witness in C++ and no witness
> in Rust.

**Provenance note on `README.md:NNN`.** Two READMEs are in play: `rs-fibmalloc-wrkspc/README.md` (148 lines) and
`fibmalloc-upstream-sam/README.md` (404 lines). Every number cited in this section and in §5 exceeds 148, so
each resolves in the **upstream** tree, verified 06:11 UTC: `:210` is the `abc::musage()` sentence about mapped
capacity of published windows and dedicated mappings, `:214` is the `abc::__boot_abcmalloc()` /
`FIBMALLOC_BYTES_PER_WORKER` paragraph including "the first allocation does not fault", `:292` is the
aligned-allocation contract (`abc::aligned_alloc` requires `s % a == 0`). The spec cites them without a tree
qualifier; it should add one to its sources block, because a worktree-relative citation is luck, not a
reference.

### 2.2 Layer A rows, API-A01..A07

| row | verdict | witness or defect statement |
|---|---|---|
| API-A01 `malloc(n)` | **PARTIAL** (entry point absent) | same `allocate` witnesses as P1 (`arena_test.rs:9360`, `:9318`). The row's own gate text demands *"a test matrix incl. n=0, n=usize::MAX/2, failure injection"*: `n=0` and `usize::MAX` are at `:9313` (`for n in [0usize, usize::MAX]`), `usize::MAX >> 1` at `:9321`; **failure injection does not exist anywhere in the crate** (`grep -rn "fail_inject\|oom" fibmalloc-core/src/arena_test.rs` = 0 test hits) |
| API-A02 `calloc` | **UNTESTED - defect** | see P4. Also unimplemented, so there is nothing to test; the requirement row is nonetheless live in the ledger and unmarked |
| API-A03 `realloc(p,n)` | **PARTIAL** | `resize` is proven for grow/shrink only, quoted in P3. The row demands *"accepts NULL `p`, accepts `n == 0`"*: null is covered once at scenario level, `uc_slice_test.rs:187`: `assert!(!p.is_null(), "UC-05: resize from null allocates");`; **`n == 0` on a live pointer is never tested** - that is upstream's free-on-zero arm (`abcmalloc_realloc.cpp:236-237`: `byte *b = static_cast<byte *>(abc::realloc(a, 0)); require_true(b == nullptr);`) |
| API-A04 `free(p)` on a foreign pointer is not UB | **PARTIAL** | refused, but never *routed*: `arena_test.rs:8671` and `:9595` prove refusal; no test hands a foreign pointer to a second owner's queue, because routing is U12 and absent. C ABI absent, so the linker-level promise is untestable |
| API-A05 alignment family | **UNTESTED - defect** | five entry points, zero tests. C++ has 9 named test cases for this family (`abcmalloc_c_aligned.cpp:68`, `:112`, `:132`, `:155`, `:174`, `:198` etc.); Rust has `uc07` and nothing else |
| API-A06 weak interposition | **UNTESTED (blocked on D1)** | the row's own gate is *"`nm` evidence: symbols present with the feature, absent without"*. No such evidence exists and no feature exists. Correctly blocked on a human decision - but then it must be written as *blocked*, not silently green |
| API-A07 `usable_size` equivalent | **PARTIAL** | machinery asserted: `arena_test.rs:10165`: `assert!(got != 0, "our own pointer must not read as 0");` and `:10171` comparing against `(*run).capacity as usize`; `:10225`: `assert_eq!(a.state.size_of_alloc(core::ptr::null()), 0);`. **The public wrapper `usable_size(p) -> usize` the row names does not exist** (`arena.rs` has no such `pub fn`), so no user-visible promise attaches to it yet |

**A-row count: 0 TESTED, 4 PARTIAL (A01, A03, A04, A07), 3 UNTESTED (A02, A05, A06).**

Note a discrepancy worth flagging to the coordinator: the task brief said "rows API-A01..API-A09". The file has
**A01-A07** (`API-REQUIREMENTS-sam.md:35-41`). I audited what exists; the count 25 in that document's own
summary table (`:84`) is consistent with A=7, B=9, C=9.

### 2.3 Layer B rows, API-B01..B09

| row | verdict | witness or defect statement |
|---|---|---|
| API-B01 `alloc(n)`/`salloc(n)`, `n==0` -> null | **PARTIAL** | `:9318` above proves `n==0`; `salloc` (the sized variant) has no Rust analogue at all - `allocate` takes one argument |
| API-B02 `balloc`/`fetch`/`retire` | **UNTESTED (awaiting D4 descope)** | internals are tested (`arena_test.rs:7804` `take_slot_hands_out_every_slot_and_unlinks_the_run_when_none_remain`, `:7892` `cache_slot_returns_a_slot_to_its_run_without_touching_the_window`) but nothing asserts the batch contract from `malloc.hpp:143-176`, which is whole-span handback. C++ has `fib/run_batch.cpp` for it; the Rust test count for that scenario is 0 |
| API-B03 `dealloc(p)` / typed `dealloc(p,size)` | **PARTIAL** | `arena_test.rs:9571`: `assert!(a.pop(c.ptr, 0), "`:1095` accepts a pointer it owns");` - but with `claimed = 0` only. **The row's substantive clause, "a size hint never overrides ownership truth", is UNTESTED**: no test passes a wrong non-zero `claimed` and asserts the owner's truth wins. C++ does exactly this at `fib/reuse.cpp:16` (`abc::__route_dealloc(p + 32, 0)`) and `:22` (`b.ptr + 4096`) |
| API-B04 `which()`/`current_arena()`/`within`/`is_present` | **PARTIAL** | `present` asserted at `:10201` and `:10226`; `within`/`has_provenance` at `:10203-10206`, `:10228`. **`which()` / `current_arena()` are absent and untested** - the row's own gate (*"two threads, two arenas, cross-ownership free"*) has not been run: `grep -c thread::spawn fibmalloc-core/src/arena_test.rs` = **0** |
| API-B05 `freeze`/`freeze_sheet`/`relinquish` | **UNTESTED - defect (U11)** | `arena.rs` has no `freeze`, no `relinquish`, no `reset_page` (`docs-sam/fibmalloc-unit-map-sam.md:62`). The C++ witness `fib/reuse.cpp:35-38` uses them as the *mechanism* proving cached neighbours do not survive a frozen window; that whole proof class is unavailable. `Gate::try_acquire_exclusive` exists with **no consumer outside `gate.rs`** (ARENA-06) |
| API-B06 `launder(n)` | **UNTESTED (deferred, D4)** | `LAUNDER = false` (`config.rs:269`, asserted `:459`); `push`'s launder arm is `debug_assert!(false)` (`arena.rs:6758-6761`). A dead branch needs either a marker test or a written descope; it has neither (ARENA-21 is MISSING and is itself the cheapest gap in the internal ledger) |
| API-B07 `musage()` | **PARTIAL** | `:10247`, plus `arena_test.rs:10259`: `assert_eq!(a.state.available_buffer(), pages * FIB_UNIT);`. Public projection absent |
| API-B08 `mark_at`/`unmark_at` | **UNTESTED (descope candidate)** | no Rust code, no test, no decision recorded. Same category as B06: an undecided row is not a covered row |
| API-B09 `purge`/`reset_page`, promise "no user-visible data is lost" | **PARTIAL** | `purge` side asserted by `arena_test.rs:7549` region (`purge_forgets_refs_debits_tier_bytes_and_discards_the_window`, `:7548`), which checks accounting, not data loss. **The promise as written ("no user-visible data is lost") is UNTESTED**: no test writes a pattern to live grants, purges, and re-reads the pattern. `reset_page` does not exist |

**B-row count: 0 TESTED, 5 PARTIAL (B01, B03, B04, B07, B09), 4 UNTESTED (B02, B05, B06, B08).**

### 2.4 Layer C rows, API-C01..C09

| row | verdict | witness or defect statement |
|---|---|---|
| API-C01 threading model is a compile-time promise | **UNTESTED - defect, Must** | the row demands *"static assertions for both profiles + a two-thread cross-arena free test"*. Neither half exists. `Send`/`Sync` is asserted for gate types only: `tests/gate_test.rs:85` `gate_and_tokens_are_send_and_sync` with the helper at `:82` (`fn assert_send_sync<T: Send + Sync>() {}`); **no static assertion exists for `Arena`, `ArenaState`, `Run`, `Window`, or `Direct`**, and there is no false-arm profile build. `Arena` is `!Send + !Sync` structurally, which the spec itself calls "safety by absence, not a design" (`API-SPEC-sam.md:228`) |
| API-C02 ownership/liveness proven by the callee | **TESTED at mechanism altitude, PARTIAL at API altitude** | the strongest witnesses in the crate: `arena_test.rs:10225`: `assert_eq!(a.state.size_of_alloc(core::ptr::null()), 0);`, `:10230`: `assert_eq!(a.state.size_of_alloc(far), 0, "an address outside the reservation is nobody's");`, `:9594-9595` (quoted in P2), `:8650`: `assert!(!st.release(core::ptr::null_mut(), 0, false, None), "null is not ours");`, `:8652`: `assert!(!st.release(bogus, 0, false, None), "an unmapped address is not ours either");`. The row's gate says *"for every public entry"*: covered for `pop`, `ts_pop`, `release`, `size_of_alloc`; **not covered for `resize`** (0 tests) and not for `push` |
| API-C03 the unsafe boundary is small, named, documented | **TESTED (by lint/compile, not by test)** | the witnesses are the lint configuration itself (`#![deny(unsafe_op_in_unsafe_fn)]` in `lib.rs`) plus the three `#[allow(clippy::not_unsafe_ptr_arg_deref)]` at `arena.rs:6107`, `:6168`, `:7141`, whose load-bearing status wolf proved by negative control (`docs-sam/u10-review-sam.md:VERDICT 1`, item 3: deleting the allow makes cold clippy fail with `error: this public function might dereference a raw pointer but is not marked 'unsafe'`). No test asserts the count only-decreases; the gate runner has no such stage (`run-gates-sam.sh` stages are test/clippy/release/footprint/feature-run-batch/citations) |
| API-C04 allocation failure is a value | **PARTIAL** | mechanism: `:9318`, `:9326`, `:8326` all assert a null return rather than a panic, and `:10080` region (`push_refuses_zero_and_falls_through_on_a_queue_miss`) asserts the zero arm. **The row's gate is "failure-injection test at every public entry" - there is no failure-injection harness in the crate**, so the only failure paths proven are those reachable by absurd sizes |
| API-C05 `no_std`, allocator never allocates through itself | **TESTED (compile-time)** | the crate-level attribute is the assertion: `#![cfg_attr(not(test), no_std)]` (`lib.rs`), and the absence is itself measured: zero `no_mangle`, zero `extern "C"` definitions, zero `GlobalAlloc` in `fibmalloc-core/src/` (`docs-sam/fibmalloc-requirements-traceability-sam.md:147`, ARENA-26). A `cargo tree` gate is not implemented, but a build cannot link std silently under `no_std`, so the compile *is* the test |
| API-C06 layout parity is compile-time checkable | **TESTED** | `arena_test.rs:36` `measured_layout` (asserts the `repr(C)` sizes against the C++), plus `arena_test.rs:368` `profile_gates_this_unit_depends_on`, whose own const block pins the profile (`:381` asserts `HOT_ENABLED`). Also `arena_test.rs:10271` `total_usage_of_class_matches_the_position_in_upstream_s_table` pins the table position claim |
| API-C07 memory returned to the OS is provably unused | **PARTIAL -> effectively UNTESTED for the teardown claim** | `evict` and `purge` accounting asserted (`:7548` region); **`Drop for Arena` does not exist**, so the promise has no artifact to test. UC-09's ignored stub is the honest record |
| API-C08 cross-thread free is a first-class path | **UNTESTED - defect, 0 of 8 names** | the row's gate (*"two-thread mpsc free test"*) has not been written; `mpsc.rs` primitives are tested in isolation (`tests/mpsc_test.rs:190` `many_producers_one_consumer_no_loss_no_duplicates`) but nothing wires the queue to `Arena::pop`/`ts_pop` |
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

`tests/gate_test.rs:85` `gate_and_tokens_are_send_and_sync` is cited by koala's **ARENA-05** as the whole test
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
| ARENA-19 `run-batch` selects a type, so it is a feature | `:385-389` + gate stage | **TESTED** | `:385-388` compares `size_of::<Magazine>()` against the concrete `BatchMagazine`/`StackMagazine`; stage at `run-gates-sam.sh:317` |
| ARENA-20 subtree reclaim off, whole-window reclaim | 4 `reclaim_for_*` + marker | **TESTED for the tests; marker MISSING** | `arena_test.rs:3456/:3503/:3612/:3464` verified |
| ARENA-21 every unported body is marked | MISSING | **UNTESTED** | measured `grep -cE '1508\|1518\|1529\|1551' fibmalloc-core/src/arena.rs` = **0**. One comment plus one grep-test closes it |
| ARENA-22 `no_std`, and `ts_pop` is owner-gated not TLS | `:9540/:9579` | **TESTED** | `:9594-9596` quoted in P2, plus `#![cfg_attr(not(test), no_std)]` |
| ARENA-23 no `Send`/`Sync` on `Run`/`Window`/`Direct` without justification | `gate_test.rs:85` | **UNTESTED / UNDECIDED** | the cited test concerns gate tokens, not the three named types. No assertion either way exists |
| ARENA-24 `resize`'s seven return paths behave as upstream | **MISSING** | **MISSING, and the row's premise is wrong** | `grep -c resize fibmalloc-core/src/arena_test.rs` = 0, so koala is right for the unit file, and `uc02`/`uc03` (uncommitted) cover 2 of 7 paths. The correction: because `push` drops its token before `allocate` (`arena.rs:6764` deviation 2, restated at `arena_test.rs:10115-10120`), the triple-nesting chain the row is built on **is not observable through the gate**, so the planned §9.7 matrix cannot witness that claim without a new instrumentation seam |
| ARENA-25 version-2 `FIBI` descriptor + relocated roots section | MISSING | **UNTESTED (deferred)** | no `inspect.rs`; agreed, and the draft's note that our docs overstate it stands |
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
breadth. `FIB_UNIT` = 4096 (`config.rs:22`), `CLASS_PRECISE` = 256 (`:90`), `CLASS_SMALL` = 512, `CLASS_MEDIUM`
= 4096, `CLASS_LARGE` = 32768 (`:160-164`), `CLASS_HUGE` = 262144 (`:94`), `FIB_DIRECT_LIMIT` = 262144
(`:120`), `SHEET_ALIGN` = 2097152 / the super-page (`:28`), `FIB_UNITS` = 511 pages per window (`:46`).

### UC-01 allocate, fill, read back, free

- **Level 0**: `uc01_alloc_write_read_free` (`uc_slice_test.rs:60`). Exists, **passes**, uncommitted. Assertions:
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

- **Level 0**: `uc02_grow_preserves_content` (`:90`). Exists, **passes**, uncommitted. `:99`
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
| negative: foreign / dead pointer | `resize(foreign, n, keep)` | `arena.hpp:1189` returns 0 for a non-owned pointer | **[X]** 0 resize tests in `arena_test.rs` |
| profile variants | `run-batch`, `--all-features` run of the resize cases | `fib/run_batch.cpp:35-38` | **[X]** |

### UC-03 shrink in place

- **Level 0**: `uc03_shrink_is_in_place_and_keeps_the_block_live` (`:119`). Exists, passes, uncommitted, and is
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

- **Level 0**: `uc04_second_arena_refuses_a_foreign_block` (`:149`). Exists, passes, uncommitted. `:158`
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

- **Level 0**: `uc05_zero_and_null_are_not_errors` (`:175`). Exists, passes, uncommitted, and covers more than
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
| `realloc(p, 0)` -> null and frees | `abcmalloc_realloc.cpp:236-237` | same | **[X]** (also UC-02) |
| alignment edge: `posix_memalign(out=NULL)`, `a=24`, `a=2` | `abcmalloc_c_aligned.cpp:192-194`: `require(posix_memalign(&bad, 24, 64) != 0);` / `require(posix_memalign(&bad, 2, 64) != 0);` / `require(posix_memalign(nullptr, 64, 64) != 0);` | same | **[X]** and belongs to UC-11 |

### UC-06 ask how much the heap holds, without disturbing it

- **Level 0**: `uc06_usage_is_reported_and_queries_are_side_effect_free` (`:199`). Exists, passes, uncommitted,
  but **its headline claim is not asserted**. The two "side effect" assertions are tautologies:
  `:205` `assert_eq!(a.state.available_buffer(), a.state.available_buffer(), "UC-06: query is deterministic");`
  and `:214` `assert_eq!(a.state.size_of_alloc(c.ptr), a.state.size_of_alloc(c.ptr));` - each compares a call
  with itself, so no implementation could fail them. The only real assertions are `:204`
  `assert_ne!(before, 0, "UC-06: a booted arena has committed bytes");`, `:210`
  `assert!(after >= before, ...)` (which cannot fail either, since the intervening operation is an allocation),
  and `:216` `assert_eq!(a.state.shared_size_of_alloc(c.ptr), a.state.size_of_alloc(c.ptr), ...);`. The one
  non-vacuous line is `:217` `assert!(a.pop(c.ptr, 0), "UC-06: the queries did not consume the grant");`.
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
| usage is capacity, not live payload | document + assert that freeing does not reduce it | `README.md:210` | **[X]** - and this is a *polarity* claim: a test asserting `after_free < before_free` would be wrong |
| per-class variants | all five (`precise, small, medium, large, huge`) | `abcmalloc_info.cpp:14-18` | **[U]** `arena_test.rs:10271` only (positional table check); **[X]** for values after real grants |
| query is pure | snapshot-diff over 6 fields, called 3x | no C++ witness; Rust-specific | **[X]** (tautologies do not count) |
| no growth over a churn loop | 10,000 pairs, `musage` delta <= 1 MiB | `abcmalloc_c_aligned.cpp:132-153` | **[X]** - `uc08` churns 256 pairs and never looks at usage |
| dedicated mappings counted | grant 700_000, then `total_usage` includes it | `README.md:210` ("published windows and dedicated mappings") | **[X]** `arena_test.rs:10236` covers `mapped_bytes` equality only |
| `run-batch` variant | same numbers in both magazine shapes | `arena_test.rs:9367-9369` comment says `mapped_bytes` separates `small` from `whole` "identically under default and `--all-features`" | **[U]** (for that one pair), **[X]** for the scenario |

### UC-07 trust the alignment for the size class

- **Level 0**: `uc07_page_class_grants_are_page_aligned` (`:227`). Exists, passes, uncommitted: `:235`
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
| page and super-page natural alignment | 4096, 2097152 | `README.md:292`; `uc07` | **[L0]** for 4096/16384/65536; **[X]** for `SHEET_ALIGN` |
| huge tier alignment | 262144, 1<<25 | `abcmalloc_sizes.cpp:80-98`; `abcmalloc_huge_boundary.cpp:71-80` | **[X]** |
| explicit alignment API | `a` in {8..4096} x `s` in {1,7,32,100,333,4096,65536} = 63 pairs | `abcmalloc_c_aligned.cpp:70-93` | **[X]** (no API; UC-11) |
| negative: non-power-of-two `a`, `s % a != 0`, null out-param | 24, 2, `nullptr` | `abcmalloc_c_aligned.cpp:192-194` | **[X]** |
| interior over-aligned pointer resolves to base | `block_of(p)` != `p` at least once: `require(over_aligned != 0);` | `abcmalloc_c_aligned.cpp:112-130` (`:127`) | **[X]** |
| profile variants | LAUNDER/`harden` (redzone keeps natural alignment) | `abcmalloc_harden.cpp:196-206` | **[X]**, and const-folded off: needs a D4 ruling |

### UC-08 churn without aliasing or exhaustion

- **Level 0**: `uc08_churn_alloc_and_free_without_aliasing` (`:251`). Exists, passes, uncommitted, and is the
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

- **Level 0**: **none.** Status in the spec is "absent - needs the top layer (§3.2)", i.e. blocked on D2.
- **But two thirds of this promise is not blocked.** Zeroed-on-demand behaviour is a property of freshly mapped
  windows, reachable today through `Arena::allocate`. And the C++ witness is tiny: `abi/standalone.c:13-14`
  (`unsigned char *p = calloc(32, 1); if ( !p \|\| p[31] ) return 1;`).
- **Provenance**: `abi/standalone.c:13-14`; `is_zeroed.cpp:24-38` - 512 random sizes 1..1024 (`:14-15`, `:21-22`),
  each fully scanned: `assert(b[j] == 0);` (`:36`). Note `is_zeroed.cpp:26` shows upstream itself swapped the
  `calloc` line for `abc::malloc` (`//void *p = abc::calloc(sz, 1);`), which means the test proves *fresh memory
  arrives zeroed*, not that `calloc` zeroes - an important distinction for how the Rust test should be written.
  `abcmalloc_sizes.cpp:123-140` ("calloc-direct test specifically exercises the path that surfaced the
  silent-null bug", `:19-21`) with `__abc_allocator<uint8_t>::calloc(n)` (`:67`).
- **Level-1 case list**:

| case | value(s) | C++ source | today |
|---|---|---|---|
| fresh grant reads as zero, every byte | 512 sizes in 1..1024 | `is_zeroed.cpp:24-38` | **[X]** - **and this one is buildable today** with `allocate(n)` + a read loop. `grep -c write_bytes arena_test.rs` = 0, so no unit test even writes a pattern |
| recycled grant is *not* guaranteed zero (or is, under `ZERO_ON_FREE`) | same size twice, after free | `abcmalloc_harden.cpp:97-119` ("zero-on-free: sized same-thread free actually zeroes", "SIZE-LESS free scrubs too") | **[X]** - pinned config exists (`config.rs:281`, asserted `:461-463`), observed behaviour: none |
| overflow saturates, never wraps | `calloc(usize::MAX, 2)`, `calloc(1<<32, 1<<32)` | `malloc.hpp:593` | **[X]** |
| `calloc(0, n)` and `calloc(n, 0)` | null | `malloc.hpp:199-205` | **[X]** |
| tier coverage | 1, 256, 512, 4096, 32768, 262144, 1<<20 | `abcmalloc_sizes.cpp:80-98` | **[X]** |

### UC-11 aligned allocation for SIMD / page structures

- **Level 0**: **none**; blocked on API-A05 (D1).
- **Provenance**: `abcmalloc_align_predicate.cpp:127-214` (9 named cases: `:127` routing constant, `:139`/`:147`
  32- and 64-aligned nodes, `:169` "NEGATIVE CONTROL: the alignment predicate discriminates", `:206`
  "NEGATIVE CONTROL: is_present() discriminates live from freed"); `abcmalloc_c_aligned.cpp:68-220` (6 cases,
  quoted in UC-07); `abi/standalone.c:24-26` (`if ( posix_memalign(&aligned, 4096, 513) \|\| !aligned \|
  (uintptr_t)aligned % 4096 ) return 4;`).
- **Level-1 case list** (the 63-pair grid at `abcmalloc_c_aligned.cpp:70-71`, plus negatives):

| case | value(s) | C++ source | today |
|---|---|---|---|
| alignment x size grid | `a` in {8,16,32,64,128,256,512,1024,4096} x `s` in {1,7,32,100,333,4096,65536} | `abcmalloc_c_aligned.cpp:27-28`, `:68-95` | **[X]** (63 cases) |
| stamp + verify after alignment | `require(is_aligned(p, a));` / `require(stamped(p, n, 0x11u));` | `abcmalloc_c_aligned.cpp:75`, `:77` | **[X]** |
| `valloc`/`pvalloc` page alignment | `require(is_aligned(v, abc::__system_pagesize));` | `abcmalloc_c_aligned.cpp:98` | **[X]** |
| negative `posix_memalign` returns `EINVAL` | a=24, a=2, out=nullptr | `abcmalloc_c_aligned.cpp:192-194` | **[X]** |
| interior-pointer free releases the base | `require(abc::is_present(base));` then `require(!abc::is_present(base));` | `abcmalloc_c_aligned.cpp:121`, `:123` | **[X]** |
| heap does not grow under 10k aligned pairs | `require(after <= before + (1ULL << 20));` | `abcmalloc_c_aligned.cpp:151` | **[X]** |
| realloc of an aligned block keeps contents | `require(stamped(grown, 400, 0x66u));` | `abcmalloc_c_aligned.cpp:164` | **[X]** |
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
| ring wrap at both unsigned boundaries | `start = (~usize{} >> 1) - 3` and `~usize{} - 3` | `fib/queue.cpp:61-62` | **[U]** `tests/mpsc_test.rs:46` (`fifo_order_survives_repeated_wraparound`), `:118` (`stale_reservation_cannot_claim_a_live_slot`) - **the only place in the repo with real cross-thread coverage**; never wired to `Arena` |
| full ring refuses and consumes no reservation | `if ( queue.push(items, 0) ) return 2;` | `fib/queue.cpp:47` | **[U]** `tests/mpsc_test.rs:96` |
| delayed producer under `drain_snapshot` | publish into a gap while consumer walks | `fib/queue.cpp:9-32` | **[U]** `tests/mpsc_test.rs:262` (`drain_snapshot_completes_over_gaps`) |
| two threads, two arenas, cross-ownership free | the API-B04 gate | `abcmalloc_cross_sized.cpp:115`, `:126` | **[X]** |
| soak: every live block migrates across arenas | 16-worker churn | `abcmalloc_soak_mt_realloc.cpp:12-16`, `:215` | **[X]** (ARENA-27) |

### UC-13 pre-warm a worker's arena before a latency-critical loop

- **Level 0**: **none at API level.** The spec says "partly, as `boot()` machinery"; I record the machinery
  credit as real and the promise as unproven, since `boot()`'s test never measures a fault.
- **Provenance**: `README.md:214` (provisioning a worker; `FIBMALLOC_BYTES_PER_WORKER`), `arena.hpp:30`
  (`__fib_provisioned ? 3u : 0u`), `:39` (`initial_windows`), `:40` (`retain_budget`), `:939-949` (boot loop over
  `__fib_class_demand`); `abi/standalone.c:12` (`__boot_abcmalloc();`); `fib/workers.cpp`, `fib/retention.cpp`,
  `fib/reclaim.cpp`.
- **Level-1 case list**:

| case | value(s) | C++ source | today |
|---|---|---|---|
| boot provisions exactly `INITIAL_WINDOWS` | 1, `window_count == 1`, `mapped_bytes == 61440` | `arena.hpp:39`; `arena_test.rs:9297` | **[U]** `arena_test.rs:9287`: `assert_eq!(a.state.window_count, 1, "`INITIAL_WINDOWS` is 1 (`config.rs:372`)");` (verified: `boot_provisions_one_window_and_leaves_the_demand_loop_at_the_end` at `:9269`) |
| second boot is idempotent | no new backing | same test, `assert!(a.boot(), "a second boot is true, not a failure");` | **[U]** |
| byte budget honoured | `BYTES_PER_WORKER = 2 MiB` variant build | `README.md:214` | **[X]** and **untestable in the pinned profile**: `config.rs:204` is 0, `:232` `PROVISIONED` is false |
| class-demand loop completes | `hint_filled` strictly increases per iteration | plan §9.10 (`docs-sam/fibmalloc-arena-plan-sam.md:901`); `arena.hpp:943` | **[X]** |
| no fault on first hot allocation | a first-touch counter (page-fault delta) | `README.md:214` ("so the first allocation does not fault") | **[X]** - the promise is stated in the spec's P8 and no artifact measures faults. Either build the measurement or re-word P8 |
| `advance_window` batch bounds | floor 2, cap 64 | `arena.hpp:147` region | **[U]** `arena_test.rs:1505` (`advance_window_floors_the_batch_at_two`), `:1548` (`advance_window_caps_the_batch_at_sixty_four`) |
| profile variants | `PERSISTENT_MODE` (retain budget non-zero) | `config.rs:265`, asserted false `:458` | **[X]**, needs a D4 ruling |

## 6. The crust surface: every public entry, and what asserts it today

The audit's unit of coverage is an entry point a caller can reach. `lib.rs:28`-`:37` exports ten modules; the
allocator crust is 8 `pub fn` on `Arena` (`:6390`-`:7142`) plus 12 on `ArenaState` (`:6108`-`:6223`), plus the
public items of `gate.rs`/`mpsc.rs`. The counts are **real call sites in test code only** - `.name(` or
`Arena::name(` on a non-comment line in `src/arena_test.rs` (291 tests) or `tests/*.rs` (31 tests) - measured
06:07 UTC. Two of them matter most: `resize` has **zero** unit call sites and `release_spare` has **zero**
integration call sites.

| entry (`arena.rs`) | line | unit sites | scenario sites | crust verdict |
|---|---:|---:|---:|---|
| `Arena::new` | 6390 | 249 | 10 | exercised everywhere; asserts nothing by itself |
| `Arena::boot` | 6455 | 14 | 5 | 1 asserting test (`arena_test.rs:9269`) - UC-13, partial |
| `Arena::allocate` | 6560 | 24 | 9 | 2 asserting tests (`:9305`, `:9332`) + `uc01/05/07/08` - UC-01, thin |
| `Arena::push` | 6753 | 24 | 28 | 1 (`push_reenters_the_gate_it_narrowed`, `:10111`); it is a re-entry aid, not a user promise, so its shape is not a gap |
| `Arena::pop` | 6960 | 17 | 22 | 3 (`:9539`, `:9559`, `:9578`) + `uc01/03/04/05/08` - UC-01/03/04, thin |
| `Arena::ts_pop` | 7009 | 3 | 1 | 2 (`:9539`, `:9578`) + `uc05:183` - API-C02, ok-ish |
| `Arena::resize` | 7142 | **0** | 3 | **no unit test at all.** `uc02:98`, `uc03:128`, `uc05:186` are the entire behavioural battery, and that file is untracked |
| `Arena::release_spare` | 6632 | 2 | 0 | 2 (`:7548`, `:1158`), both accounting-only; never called at scenario altitude - UC-09, absent |
| `ArenaState::size_of_alloc` | 6108 | 4 | 4 | 3 (`:10154`, `:10181`, `:10216`) + `uc04:158`/`uc06:214` - API-A07, ok |
| `ArenaState::shared_size_of_alloc` | 6137 | 1 | 1 | 1 (`:10216`) + `uc06:216` - API-B07, thin |
| `ArenaState::present` | 6147 | 3 | 5 | 2 (`:10216`, `:9269`-adjacent) + `uc03:134` - API-B07, ok |
| `ArenaState::is_valid_block` | 6155 | 3 | 0 | 1 (`:10216`) - API-C02, thin, and unreachable from a scenario |
| `ArenaState::has_provenance` | 6169 | 5 | 0 | 1 (`:10216`) - API-C02, thin, and unreachable from a scenario |
| `ArenaState::total_usage` | 6184 | 2 | 2 | 1 (`:10236`) + `uc06:204` - API-B07, ok |
| `ArenaState::total_usage_of_class` | 6202 | 8 | 0 | 1 (`:10270`), positional only; no value-after-real-grants case, never called at scenario altitude |
| `ArenaState::available_buffer` | 6223 | 2 | 1 | 1 (`:10251`); `uc06:205` adds nothing (tautology) - API-B07, ok at unit level |

There is **no public `calloc`, no aligned allocation, no `posix_memalign`, no `usable_size`, and no
`impl Drop for Arena`** - `arena.rs:6366` states the last one in its own comment and `:6630` repeats it. So
UC-10, UC-11, UC-12 and half of UC-09 are not "untested": they are **unaddressable**. The matrix records them
as HELD with the blocking row named (D1, D2, D3, U11, U12). The distinction is load-bearing for the plan: no
test can be written for them, only a gate can be designed.

## 7. Remediation: what to write, in the order that pays

### 7.1 Blocking-order defects, cheapest first (highest value per line of test code)

1. **U1 - commit `uc_slice_test.rs` and `resize` together** (`git status`: `??` plus `M`). Cost: 1 commit.
   Without it, 8 of 13 level-0 scenarios and every PARTIAL credit in §1.2 rest on an artifact `git log` cannot
   see (§0's measurement).
2. **U3 - UC-06 is mislabelled.** Rename it `uc06_usage_is_reported` and move the side-effect claim into a real
   test, or fix the body with the snapshot-diff in §5/UC-06. Cost: ~12 lines. It currently reports a green PASS
   for a promise nobody asserts, the worst failure mode an RTM can carry.
3. **U4 - add the neighbour-isolation case to UC-02.** Witness `abcmalloc_realloc.cpp:147-200`; the C++ comment
   at `:10-17` says a real 2026-05-22 realloc bug (an over-reported size trampling an adjacent live block) is
   why it exists. Rust's `resize` is untested for precisely that failure, and §6 shows how deep the hole is:
   **zero unit call sites**, and `uc02:98` passes `keep = 64` for a block that is already 64 bytes
   (`allocate(64)` at `:93`), so even the scenario test exercises only the degenerate `keep == old` arm and
   never `keep > old` or `keep == usize::MAX`. Cost: ~30 lines, one new test. **Best value-per-line in the plan.**
4. **U6 - delete `uc09`'s `#[ignore]` stub or assert it.** A body of `let a = Arena::new(); drop(a);` is not a
   test. If U11 cannot land, delete the function and record UC-09 as HELD. Cost: 1 deletion, and it corrects a
   matrix row too.
5. **U2 - fix the spec's C++ evidence column** for UC-02 and UC-03 (`realloc.cpp` calls no `realloc`), UC-04
   (`doctor/wild.cpp` is a fault-injection test, `:35`), UC-06 (`abcmalloc_info.cpp:19` is `return 1;` with no
   assertion). Cost: 4 cells, no code.

### 7.2 The level-0 gaps (the 1:1 rule), 4 tests

| new test | file | UC | blocked by, and the writable part | C++ witness |
|---|---|---|---|---|
| `uc10_calloc_gives_zeroed_object_arrays` | `uc_slice_test.rs` | UC-10 | D2 for the entry point; the zeroed-fresh-memory half is writable today via `allocate` | `is_zeroed.cpp:36` |
| `uc11_aligned_allocation_for_page_structures` | `uc_slice_test.rs` | UC-11 | D1 for the API; the natural-alignment ladder is writable today | `standalone.c:24-26` |
| `uc12_cross_thread_free_is_served` | new `tests/uc_mt_test.rs` | UC-12 | D3/API-C01/U12 for `Arena`; the ring half is writable today (`mpsc.rs`, `gate_test.rs`) | `remote_poll.cpp:19`, `:23` |
| `uc13_prewarm_leaves_no_first_fault` | `uc_slice_test.rs` | UC-13 | a first-touch counter, or re-word P8 | `arena.hpp:939-949` |

### 7.3 The level-1 suites (breadth), 7 files, ~170 new cases

Each §5 table row becomes one `#[test]` or one loop arm, and each file reuses the `serialise()` guard shape of
`uc_slice_test.rs:42` because the VA globals are one per process (`lib.rs:15`, `va.rs:45`-`:68`).

| new file | UC | cases | first rows, with the exact literals |
|---|---|---:|---|
| `tests/uc01_sizes_test.rs` | 01 | ~34 | sizes `{1,2,4,8,16,32,64,128,256,512,1024,2048,4095,4096,32768,262144,262145,1<<20,1<<21}` each fill+verify+free (`simple.cpp:17-20`, `abcmalloc_sizes.cpp:95`); class-edge triples `(255,256,257)`, `(511,512,513)`, `(4095,4096,4097)`, `(32767,32768,32769)`, `(262143,262144,262145)` from `abcmalloc_realloc.cpp:60-66`; interior-pointer free at `p+32` and `p+699` refused (`fib/reuse.cpp:16`) |
| `tests/uc02_realloc_test.rs` | 02, 03 | ~46 | the 22 `kBoundaries` values ascending then descending (`abcmalloc_realloc.cpp:203-226`); `keep` in `{0,1,old-1,old,old+1,usize::MAX}` (`:135`) - `uc02:98` covers `keep == old` only; neighbour isolation over 256 live blocks (`:147-200`); `resize(p, 0, keep) == null` and the owner can no longer free it (`:236-237`); identity case where `n == query_size` (`:242`) |
| `tests/uc04_foreign_test.rs` | 04 | ~24 | `0x10`, `0xdead000000000000`, non-canonical, a stack address, a freed pointer, `p+32`, `p+699`; each asserted `false` from `pop` **and** `ts_pop`, with the `present()` and `size_of_alloc() == 0` witnesses plus the owner-can-still-free clause (`uc04:163` shape) |
| `tests/uc06_usage_test.rs` | 06 | ~14 | snapshot-diff of `{mapped_bytes, free_pages, window_count, tier_bytes[..], live_objects}` over 3 calls of each query; `total_usage()` falls after `release_spare()`; no growth over 10,000 pairs within the C++ bound `+ (1ULL << 20)` (`abcmalloc_c_aligned.cpp:151`) |
| `tests/uc07_align_test.rs` | 07 | ~26 | the 9x7 grid `{8,16,32,64,128,256,512,1024,4096}` x `{1,7,32,100,333,4096,65536}` (`abcmalloc_c_aligned.cpp:27-28`) against the natural floor 32, then 4096 / 65536 / 2097152 |
| `tests/uc08_churn_test.rs` | 08 | ~18 | strides `{32,96,700,768,1025,4096}`; exact reuse of a freed slot (`fib/reuse.cpp:25-26`); double-free inside churn (`:18`); shuffled free order over 1000 blocks (xorshift, the `teardown.cpp:35-39` shape); exhaustion then recovery |
| `tests/uc10_zeroed_test.rs` | 10 | ~10 | 512 random sizes 1..1024 with every byte read (`is_zeroed.cpp:24-36`); a recycled grant after `pop`; saturating multiply at `usize::MAX` x 2 (`malloc.hpp:593`) |

### 7.4 Level 2: the mutation sweep the crust has never had

`fibmalloc-sam-tools/src/mutate_rounds.rs` (tracked in the parent tree, 2834 lines) carries **12 rounds**, listed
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
the rounds file = **0**). Add 8, each a one-token change with its killer named, through the existing generator
(`scripts/gen-mutate-rounds-sam.py`):

| round | site | change | must be killed by |
|---|---|---|---|
| `alloc-zero-arm` | `arena.rs:6562` | drop the `if n == 0` early return | `uc_slice_test.rs:180-181`, `arena_test.rs:9305` |
| `alloc-guard-order` | `arena.rs:6567` | `n > (usize::MAX >> 1)` -> `n >= (usize::MAX >> 1)` | `arena_test.rs:9319`-`:9328` (the `MAX >> 1` arm is what makes this falsifiable) |
| `boundary-lt` | `arena.rs:6588` | `n < FIB_UNIT` -> `n <= FIB_UNIT` | `arena_test.rs:9332`, `tests/uc01_sizes_test.rs` |
| `boundary-le` | `arena.rs:6593` | `n <= FIB_DIRECT_LIMIT - FIB_DIAGNOSTIC` -> `<` | `arena_test.rs:9348`-`:9357` (`:9354` is the 364544 witness this flips) |
| `resize-keep` | `arena.rs:7194` | `keep.min(old).min(n)` -> `keep.min(n)` | new `tests/uc02_realloc_test.rs` (needs the `keep > old` case UC-02 lacks) |
| `resize-inplace-arm` | `arena.rs:7172` | `n <= old` -> `n < old` | `uc03:128` asks for exactly `old_len / 2`, so add the equal-length identity case; this one is currently **unkillable** |
| `release-accepts-foreign` | `arena.rs:5196` | drop the `region.owner != self.owner_token()` refusal | `arena_test.rs:8663`, `:10181`, `tests/uc04_foreign_test.rs` |
| `pop-null-polarity` | `arena.rs:6964` / `:7013` | return `false` from `pop`, `true` from `ts_pop` | `arena_test.rs:9539`, `uc_slice_test.rs:182-183` |

Until those 8 exist the crust has **no adversarial proof that any scenario test is load-bearing**, which is
exactly what §1.3's level-2 row and the user's RTM rule ask for.

### 7.5 Traceability hygiene, so the matrix does not rot

1. The matrix already carries `requirement_id -> file:line -> assertion text` in fixed column order, so the
   project CSV export is a ~20-line `awk` once a runner can emit it; do that before rows exceed ~120 and
   hand-editing stops being reliable.
2. Every new case cites its C++ witness **in the test's doc comment**, the way `uc_slice_test.rs:52-56` does
   for UC-01, and updates this file in the same commit. One commit, one row change - otherwise forward and
   backward traces drift, and koala's stale ARENA-24 cell (§1.2) is what drift looks like.
3. Keep the two suites separate on purpose: `tests/uc*_test.rs` is the contract and may only use `pub` items;
   `src/arena_test.rs` is the machinery. A contract test that needs `pub(crate)` is an API design smell to fix
   in the API, not in the test.

## 8. Verdict and the numbers restated

Rows in scope: 11 P, 25 API, 13 UC, 27 ARENA = **76**. Asserted at the promise's own altitude: **3 P-rows**
(P3, P7, P9 per §1.2, and each with a caveat - P7's credit is at unit altitude, P9's is the negative half, P3's
rests on uncommitted code) plus **4 API-C rows** (C02, C03, C05, C06). Asserted only at machinery altitude: the
**9 PARTIAL** credits in §1.2. Asserted nowhere: **20** rows (6 P, 4 A, 5 B, 3 C, plus the 4 missing UC
scenarios). Level 0: 8 of 13 exist, **0 committed**. Level 1: **0 of 13**. Level 2: **0 of 13**, 12 rounds
(`:34`-`:2525`), none on the crust. New cases owed, itemised above: **~176** level-1 cases across 7 files
(§7.3), **4** level-0 scenarios (§7.2), **8** mutation rounds (§7.4).

**The crust's requirements are held by design, not covered by tests.** The design is candid about the holes -
`arena.rs:6366`, `:6630`, `uc_slice_test.rs:29-30` and `:293` all name the missing `Drop`/teardown - and every
API row I could check mechanically is satisfied by construction. The failure is that no assertion at caller
altitude proves it, and the single suite that would, `tests/uc_slice_test.rs`, is untracked.

Can the public promise be released today? **Conditionally.** Yes for UC-01 and UC-04-UC-08 once U1 lands and U3
is fixed. No for UC-02/03 (zero unit-level support for `resize`, no neighbour case), UC-06 (the test does not
assert its own name), UC-09 (unimplementable until U11), UC-10/11/12 (unaddressable until D1/D2/D3), UC-13 (no
fault instrument, so P8 is a claim without a measurement).

Do these three first, because each unlocks a row rather than a count: **(1)** commit the slice with `resize`
(U1); **(2)** write `tests/uc02_realloc_test.rs` including neighbour isolation (U4, the only gap here with a
known historical bug behind it); **(3)** replace UC-06's tautologies with the snapshot-diff (U3, the only
*false* claim in the suite as opposed to an absent one).

