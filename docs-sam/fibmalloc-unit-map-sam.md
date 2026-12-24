# Unit map: what U1..U12 mean, and where each one stands

Written 2026-12-21 against library HEAD `dc34129` plus one uncommitted change. Every cell below was
re-measured in that tree; the command for each is in "Where this came from" at the end. Nothing here
is quoted from another doc without being checked against the code first, and where a doc and the code
disagree, the disagreement is called out rather than smoothed over. Where an earlier draft of this
file asserted something the measurements contradict, the contradiction is named inline.

## TL;DR

1. **U1..U12 are our own build-order labels**, invented in this repo's Phase 4 plan for the twelve
   chunks that `arena.hpp` gets ported into. They are not a fibmalloc term. Grepping the upstream C++
   tree for them returns **0 hits** (verified: `grep -rInoE '\bU(1[0-2]|[1-9])\b'` over the vendored
   tree, and the same for `sub-unit`), so do not look for them there.
2. **The authoritative table** is `docs-sam/fibmalloc-arena-plan-sam.md:694` (heading) with rows at
   `:733-744`. The note at `:746` supersedes parts of those rows for U1-U9.
3. **There is no U0 unit.** Every other `U0` in the repo is the git flag `git diff -U0` (zero context
   lines). There are 3 such hits outside this file, not the "2" a previous draft claimed: `../cycles-sam/2026-12-17_1759EST-workspace-tooling.md:420`,
   `../cycles-sam/2026-12-20_2334EST-u10-resize.md:197`, and `docs-sam/fibmalloc-arena-lane-sam.md:1995`.
4. **U1 through U9 have landed**, with gaps (U9's concurrent-read test was not built as written; U8's
   `launder`/`maybe_drain` and U7's three lifecycle bodies are deliberately unbuilt). **U10 is in
   flight right now**, uncommitted. U11 has `purge` landed and two names left, U12 has not started.
5. **The ledger's headline "16 remaining" overstates real work by one.** The bare `arena` in the gap
   list is a counting artifact, not pending code: see "What the `arena` gap name really is". It can
   never flip to landed, because both of its upstream sources (constructors and destructor) map to
   Rust items other than `fn arena`. The honest name-level backlog is **15**.
6. **One warning that costs readers the most time:** the lane doc numbers some units differently than
   the plan does (lane §20's note at `docs-sam/fibmalloc-arena-lane-sam.md:1465-1471`): "Where the two
   disagree the function names are the claim, not the numbers." Read names, not numbers.

## Where the table lives

| question | answer |
|---|---|
| Authoritative unit table | `docs-sam/fibmalloc-arena-plan-sam.md:733-744` (§8, heading `:694`) |
| Note that overrides rows for U1-U9 | same file `:746` ("Status as of commit 7918341") |
| Why a row can disagree with the code | same file `:722-729` (the ordering claim, false for U3); the summary phrase is at `:965`: the table "records what was planned, and the lane records what shipped" |
| Per-function to unit assignment (corrected) | same file §2.1, rows `:104-190` |
| U3 split into U3a/U3b, and why | `docs-sam/fibmalloc-arena-lane-sam.md:79` (U3a), `:83` (U3b), reason at `:36-96` |
| Test-per-unit mapping | plan §9: `:794` (U2), `:819` (U3), `:826` (U4), `:833` (U7), `:842` (U8), `:862` (U9), `:868` (U10), `:875` (U11), `:885` (U12), `:894` (9.10), `:912` (9.11) |
| Live count of landed vs remaining | `bash scripts/arena-ledger-sam.sh` |

## Master table

Plan-internal labels. "Status" is what the tree shows today, not what the plan row says. Landing
commits are from the pickaxe map in "Landing commit per unit" below, cross-checked against
`git log -S<name> -- arena.rs`, not copied from any doc.

| U | name | C++ (`arena.hpp`) | main names | depends on | done-when test | status |
|---|---|---|---|---|---|---|
| U1 | Types, layout, hint table | 23-95 | `hint_index`, `remember_hint`, `metadata`, consts | config lane | layout + hint golden | **landed** (`b7be6d8`, tests `847279b`) |
| U2 | Accounting, windows | 98-204, 351-398 | `account`, `sync_ranks`, `prepare_window`, `advance_window`, `untrack_window`, `discard_window`, `drop_spare` | U1 | §9.1a counter balance | **landed** (`853adc4` account/sync_ranks, `42f14bf` the rest; merged `261caf8`) |
| U3a | List primitives | 207-244, 552-559 | `unlink_run`, `list_run`, `can_reclaim`, `park` | U2 | §9.2 list invariants | **landed** (`9bdc11c`, tests `7559390`) |
| U3b | Reclaim, pulled forward | 276-339, 401-431, 462-497, 536-549, 1221-1256 | `release_run`, `evict`, `take_parked`, `spill_hot`, `store_slot`, `vacate_slot`, `reclaim_for`, `reserve_run` | U3a | §9.2, §9.10 | **landed** (`df800b3`, `13506cf`, `d3ac060`, `8ac250f`, `8c77c5d`) |
| U4 | Publish, small path | 342-348, 434-458, 484-533 | `publish_run`, `new_small`, `cache_slot`, `take_slot`, `small` | U3 | §9.3 alloc-small round trip | **landed** (`1feff79`, tail `a9494d5`, tests `52bd43c`) |
| U5 | Whole and direct | 562-663 | `cache_whole`, `whole`, `bin`, `drop_direct`, `dedicated` | U4 | direct/whole + `bin` goldens | **landed** (`d43d7b0`, `1539b15`, `e6976f6`, `be96679`) |
| U6 | Free path | 666-822 | `run_at`, `extent`, `temporal_key`, `forget_temporal`, `quarantine_run`, `release` | U4, U5 | free round trip | **landed**, built under mixed labels, see trap 1 (`7513a7f`, `dfc70fd`, `dd0a758` extent, `e982fd9`, `e19f148`) |
| U7 | Alloc entry, lifecycle | 825-952 | `allocate`, `boot`, `release_spare`, `adopt_worker`, `release_worker_cache`, `~arena` | U2-U6 | §9.4 stress | **partial**: `allocate`/`boot`/`release_spare` landed (`6d822ad`); the three lifecycle bodies wait on U12 |
| U8 | Public alloc/free surface | 955-1128, 1499-1504 | `push`, `hot_pop`, `hint_pop`, `pop_known`, `containing_block`, `pop`, `ts_pop`, `launder`, `maybe_drain` | U6, U7, `gate::Owner` | §9.5 re-entrancy | **partial**: `pop`/`ts_pop` (`5f7236f`), queue primitives (`912bb8b`), both with tests in-commit; `launder` and `maybe_drain` deliberately unbuilt, they reach U12 |
| U9 | Foreign/const queries | 1131-1182 | `size_of_alloc`, `shared_size_of_alloc`, `present`, `is_valid_block`, `has_provenance`, `total_usage`, `total_usage_of_class`, `available_buffer` | U8 | §9.6 concurrent reads | **code landed** (`7918341`), **test not built as written**: no `thread::spawn` in `arena_test.rs` (measured 0) |
| U10 | Resize | 1185-1217 | `resize` (plan row also names `evict`, stale, see trap 2) | U8 | §9.7 realloc matrix, 7 return paths | **in flight**: `pub fn resize` uncommitted, no tests yet |
| U11 | Freeze, purge | 1259-1332 | `freeze`, `reset_page`, `purge` | U9, U10, `gate::Exclusive` | §9.8 | **open, 1 of 3 names in** (`purge` landed `40e844b`, tests `440441f`; `freeze`/`reset_page` absent) |
| U12 | Cross-thread inbox | 1335-1504 | `remote_push`, `consume`, `remote_drain`, `pop_overflow`, `sync_remote`, `drain_remote`, `drain_inbox`, `poll_remote` | U11, `mpsc::*`, `sync::SpinLock` | §9.9 two-thread stress | **open, 0 of 8 names** (all verified absent from `arena.rs`) |

## Two traps in this numbering

**Trap 1: the lane doc and the plan doc use the same numbers for different work.** The arena lane built
U6-U9 in smaller steps and labelled those steps in the order it built them, so in
`docs-sam/fibmalloc-arena-lane-sam.md` "U6" means `temporal_key` (§17, line 1019), "U7" means `run_at`
(§18, line 1126), "U8" means region narrowing (§19, line 1295, a label the plan's table has no equivalent
of), and "U9" means `extent` (§20, line 1459). The plan's U6 is the whole free path, its U8 is the public
alloc/free surface, its U9 is the eight const queries. The lane doc says so itself at
`docs-sam/fibmalloc-arena-lane-sam.md:1465-1471`. Consequence: a commit titled "port run_at (U7)"
(`dfc70fd`) is plan-U6 work, and "extent (U9)" (`dd0a758`) is plan-U6 work too, not the plan's U9
(which is the const-query block). Match on function names, never on the number in a commit title.

**Trap 2: the plan's §8 table is a record of intent, not of state.** Its preamble
(`docs-sam/fibmalloc-arena-plan-sam.md:722-729`) says the ordering claim in it is false for U3 and that
the table "still shows the original" scoping for provenance (`:728-729`); §10 item 6 repeats it at
`:965`. Two of its rows are therefore stale against the code:

| row | what it says | what the tree says |
|---|---|---|
| `:742` (U10) | "Resize + evict", lines 1185-1256 | `evict` landed as U3b in `13506cf` and is in HEAD; only `resize` is U10, and upstream `resize` is 1185-1217 (the range to 1256 is what pulls `evict` in). Corrected §2.1 row `:172` puts `evict` under U3 and cites the call site `arena.rs:2859`. |
| `:736` (U4) | lists `release_run` under U4 | `release_run` is pulled forward to U3 (§2.1 row `:124`); it landed `df800b3`, in HEAD at `arena.rs:2173`. Row `:735` already reflects the pull-forward, `:736` did not. |

## Legend

**"done when".** A completion condition written at planning time: the test that has to pass before the
unit counts as closed. It is a promise about evidence, not about code existing. Two units are code-landed
with the promise unmet: U9 (its §9.6 test was replaced by single-threaded value tests) and U10 (no tests
written yet). The plan records the U9 substitution itself at `:746` onward, as "honest incompleteness,
not a passed gate" (the phrase is at plan line 760).

**"~lines" in the plan table.** Estimated Rust lines for that sub-unit, not C++ lines. The C++ column is
the real upstream span. The plan's own total, ≈2770 Rust lines, is at `docs-sam/fibmalloc-arena-plan-sam.md:768`.
`arena.rs` measured 7178 lines at the committed HEAD and 7382 with the working change: about 2.7x the
estimate. The estimate was of logic lines; what it did not budget for is the citation and deviation
commentary that every landed body carries.

**"depends on".** Compile order, not runtime call order. Row N can build only if everything it names
already exists in the crate. That is why `evict` and `release_run` moved up into U3b: `reclaim_for` calls
them, so leaving them in U10/U4 made U3 unbuildable. Evidence and the corrected sequence are at
`docs-sam/fibmalloc-arena-lane-sam.md:36-96`.

**"landed".** A name has an `fn` in `fibmalloc-core/src/arena.rs`, its unit's tests exist, and the gate
runner passed at that commit. Where only the first half is true this table says **partial** and names
what is missing.

## What "U" is, and where it came from

`U` is short for nothing in any file in this repo. I checked: no doc expands it, and the plan's table
header is literally `#` with a column named "sub-unit" (`docs-sam/fibmalloc-arena-plan-sam.md:731`),
under a heading "Sub-unit order (the answer to "what do I build first")". The usable reading is
**U = arena porting sub-unit inside Phase 4**, an index into that build order.

It was invented by the plan. The first commit touching that file is `dfd8ce0` ("Add phase 4 arena lane
porting plan for arena.rs", David Marceau, 2026-12-15 21:35), and §8 shipped in it (a word-boundary
search of commit diffs, `git log -G'\bU1\b'`, bottoms out there too). The first commit mentioning U1 in
any message is `75c2d02` ("Record the arena U1-U3 build notes", 2026-12-15 21:58), which is also the
first commit of the lane doc.

This is plan-internal bookkeeping. Verifying against upstream: the vendored C++ tree is
`/home/fedora/milkv-titan-f45-vibe-jcode/fibmalloc-upstream-sam` (208 files, `arena.hpp` is 1565 lines).
`grep -rInoE '\bU(1[0-2]|[1-9])\b'` over that tree returns **0 hits**; the same for `sub-unit`, **0 files**.
Nobody upstream uses these labels, so a search of fibmalloc sources for U9 finds nothing, and that is
correct behaviour, not a missing file.

### On U0

There is no U0 unit. Every occurrence of `U0` in this repo is a git flag (zero context lines), not a
sub-unit. The three hits outside this file are `../cycles-sam/2026-12-17_1759EST-workspace-tooling.md:420`, `../cycles-sam/2026-12-20_2334EST-u10-resize.md:197`, and
`docs-sam/fibmalloc-arena-lane-sam.md:1995`, all inside sentences about `git diff`. An earlier draft of
this file said "exactly 2 hits"; that was wrong - it missed `../cycles-sam/2026-12-20_2334EST-u10-resize.md:197`, and it also
counted with its own mentions excluded in an ad-hoc way. The reproducible command below counts 3.

## Suffixes: what a/b means

`a` and `b` are not part of the plan. They are lane-internal splits made when a unit was too big to
land in one commit, or when part of it was blocked and part was not. Each real one has a commit.

| label | what it is | landed | where recorded |
|---|---|---|---|
| U1a | shorthand in `8c77c5d`'s title, "port reserve_run as the grant path U1a calls through". The commit is dated 2026-12-16 13:26, *after* U3a (`9bdc11c`, 05:27) and `release_run` (`df800b3`, 07:17), so it is not an early unit: it names the grant path this function serves, from a U1a-era draft of the plan. `U1a` is not in the plan doc, not in the lane doc, and not in any other commit title; before this file the only doc mentions were `../cycles-sam/2026-12-20_2334EST-u10-resize.md` (which flags the label as orphaned) | yes, as `reserve_run` (`8c77c5d`, landed under the U3b window) | one commit title + a handoff critique |
| U3a, U3b | the U3 split the plan's ordering failure forced | yes, both | `docs-sam/fibmalloc-arena-lane-sam.md:79` (a), `:83` (b), close-outs `:476`/`:532` |
| U4 pair / U4 tail | `publish_run`+`new_small` first, then `cache_slot`/`take_slot`/`small` | yes | `1feff79`, `a9494d5`, `8072c77`; lane §13 (heading line 605) |
| U5 tail | `drop_direct` + `dedicated` after `whole`/`bin`/`cache_whole` | yes | `be96679`, `ee2449d`; lane §15-§16 close-outs |
| U6a / U6b | `forget_temporal`+`quarantine_run`, then `release` | yes | `e982fd9`, `e19f148`; lane §23 (line 1848), §24 (line 1972) |
| U7a | `allocate`, `boot`, `release_spare`, split from the blocked lifecycle tail | yes | `6d822ad`; lane §25 (line 2122) |
| U8a / U8b | `pop`/`ts_pop` first, then the five queue primitives | yes | `5f7236f`, `912bb8b`; lane §29 (line 2577), §30 (line 2654) |
| U9-U12 a/b | no such sub-unit exists | n/a | `grep -rIn 'U9a\|U10a\|U11a\|U12a'` over `docs-sam/`, `README.md`, and the handoffs returns only this file's own mentions; 0 in the plan/lane docs and 0 in any commit title |

So: real suffixed sub-units stop at U8b. There is no landed U9a, U10a, U11a, or U12a. The caveat is
that those strings can appear as *illustrative examples* inside prose (including this file and the
U10 pause note's discussion of the orphan `U1a` label); "0 hits across the whole repo including docs" is
not true, "0 hits in the plan doc, the lane doc, and commit titles" is. `U1a` itself is the weak case:
one commit title, criticized in `../cycles-sam/2026-12-20_2334EST-u10-resize.md`, never adopted in the docs.

## Permanent skips

These names will never land. They are not backlog.

| name | why | evidence |
|---|---|---|
| `reclaim_subtree` (`arena.hpp:247-273`) | `SUBTREE_RECLAIM` is false, so upstream's `if constexpr` at `:283` compiles the body out | plan §2.1 row `:117`; `config.rs:321`, asserted off at `config.rs:468` |
| `__doctor_tier_kind` (`:1508-1515`) | inside `#if defined(ABCMALLOC_DOCTOR_HELP)` at `arena.hpp:1506`; `DOCTOR` is false | plan §2.1 row `:187`; `config.rs:135`, asserted `config.rs:401` |
| `__is_cached` (`:1518-1525`) | same guard | plan §2.1 row `:188` |
| `__doctor_check_struct` (`:1529-1547`) | same guard | plan §2.1 row `:189` |
| `__doctor_walk_blocks` (`:1551-1561`) | same guard | plan §2.1 row `:190` |
| the two deleted copy/move-assignment lines (`arena.hpp:862`, `:864`) | deleted in C++, no Rust analogue; the ledger drops them by line number so they yield no token and never reach the denominator | `scripts/arena-ledger-sam.sh` line 54 (`skip=" 34 39 61 83 862 864 "`) |

### What the `arena` gap name really is

The ledger's gap list contains a bare `arena`, and it is **not a unit of work**: it is a counting
artifact that can never clear. An earlier draft of this file concluded the opposite ("the denominator 74
is correct and `arena` is real remaining work"). That conclusion was wrong, and here is the measurement
that overturns it.

The name `arena` in the ledger comes from **five** upstream lines at `arena.hpp:860-866`, after the
`sed 's/^__//'` normalisation (`scripts/arena-ledger-sam.sh:69`) and `sort -u` (line 70): the defaulted
constructor (860), the deleted copy constructor (861), the deleted move constructor (863), and the
destructor at `arena.hpp:866`. Lines 862 and 864 are the deleted `operator=` overloads; they extract no
`name(` token so they are already skipped (script line 54). So the single ledger name `arena` is
over-determined by four distinct declaration lines.

The decisive fact is how the script decides "landed" (line 87): `grep -qE "fn ${name}(<[^>]*>)?\("
arena.rs`. It credits a name only if a **function of that exact name** exists. But none of the four
sources of `arena` is ported as a Rust function called `arena`:

- the defaulted constructor `arena.hpp:860` corresponds to the Rust `Arena::new` (present at
  `arena.rs:985`, already in HEAD);
- the deleted copy/move constructors (`:861`, `:863`) have no Rust analogue at all (the type is simply
  not `Clone`/`Copy`);
- the destructor `arena.hpp:866` is planned to become `impl Drop for Arena`, i.e. `fn drop`
  (plan §2.1 row `:146` says it "becomes `Drop for Arena`"). `fn drop` never matches `fn arena(`.

So even after the genuinely-unwritten destructor lands as `Drop`, the ledger will still list `arena`
as a gap. I verified the over-determination and the unfixability by running modified copies of the
script on this tree:

| experiment (add to the `skip` list) | denominator | landed | remaining | `arena` in gaps? |
|---|---|---|---|---|
| baseline (` 34 39 61 83 862 864 `) | 74 | 58 | 16 | yes |
| drop ctor lines 860,861,863 too | 74 | 58 | 16 | yes (still produced by the dtor, 866) |
| drop only the dtor line 866 | 74 | 58 | 16 | yes (still produced by ctors 860/861/863) |
| drop all five (` 34 39 61 83 860 861 862 863 864 866 `) | **73** | 58 | **15** | gone |

(The earlier draft claimed only adding the *constructor* lines left `arena` standing "so the name tracks
the destructor". It never tested dropping 866 itself. Both halves of that claim fail: the ctor lines
*are* the source too, and removing 866 does change the output.)

Two things follow. (1) The destructor `Drop for Arena` is still real remaining work and still blocked
on U12, because `arena.hpp:868` opens its body with a `while (__remote_drain()) {}` loop and
`__remote_drain` is U12 (`arena.hpp:1396`), but it is tracked by **function name** in the lane record,
not by this ledger token. (2) For progress accounting, subtract one: the name-level backlog is 15, and
the 74 denominator includes one name that is unsatisfiable by construction. The clean fix is to add
`866` to the script's skip list (giving 73) or to fold the ctor/dtor lines into the same skip the
deleted `operator=` lines already get; until then, quote the ledger as "16 including the unreachable
`arena`", not "16 units of work".

The plan's §9.11 (`docs-sam/fibmalloc-arena-plan-sam.md:912`) also asks for a comment at the end of
`arena.rs` naming the four doctor ranges. I did not find one: the tail of `arena.rs` is the
`#[cfg(test)] mod arena_test` declaration and `grep -cE '1508|1518|1529|1551' arena.rs` returns 0, and
those four ranges are not in `README.md` either (only unrelated hex/`tests/doctor` hits). That is a
small open gap in the plan's own bookkeeping rule.

## Current position (2026-12-21)

**In flight: U10 / `resize`.** `git status` shows exactly one modified file,
`fibmalloc-core/src/arena.rs`, and `git diff --stat` reports 204 insertions, 0 deletions. That insertion
is `pub fn resize` (uncommitted) inside `impl Arena`, with its rustdoc and an
`#[allow(clippy::not_unsafe_ptr_arg_deref)]` directly above it. It is not in HEAD:
`git show HEAD:fibmalloc-core/src/arena.rs | grep -c 'fn resize'` returns 0.

The resume note for it is `../cycles-sam/2026-12-20_2334EST-u10-resize.md` (written 2026-12-21T04:34Z). Its own verification table
says: release check passed, clippy failed then a fix was written but **not re-run**, `cargo fmt` **not
run** on the new code, **zero tests written** (`grep -c resize arena_test.rs` = 0), gates not run. The
contested decision under review is that `resize` is `pub fn` rather than `pub unsafe fn`, with that
scoped allow.

**Next after U10:** U11 (`freeze`, `reset_page`) is two names away from complete, since `purge` already
landed. Then U12, which is the real remaining mass: eight names, none started.

**Blocked, and why, stated precisely:**

| thing | blocker | evidence |
|---|---|---|
| `launder` (plan U8) | its body calls `sync_remote` (`arena.hpp:1075`), which is U12; left unbuilt rather than stubbed | lane §31 (line 2773); `README.md:113-115`; `config::LAUNDER` is false (`config.rs:269`, asserted `config.rs:459`), so `push`'s launder arm is compile-time dead |
| `__maybe_drain` (plan U8) | calls `__remote_drain` (`arena.hpp:1503`), U12 | same lane §31 |
| `adopt_worker`, `release_worker_cache` (plan U7 tail) | call `__maybe_drain` / `__remote_drain` / `sync_remote`, so they wait on U12 | plan §10 item 6 (lines 957-964); `Arena::teardown` is written instead of waiting, and asserts `pending == 0` rather than draining remotely |
| U12 as a whole | sequencing plus test coupling, **not** missing callees. `consume` calls only landed names. The edge that matters runs U11 -> U12: `reset_page` calls `sync_remote` (`arena.hpp:1308`), and U12's done-when is a two-thread stress test (§9.9) | plan `:759-766`; lane §31 (from line 2764) |
| `freeze` (U11) | honest testing needs the reclaim path that owns `frozen`; hand-setting it breaks `release_run`'s tracked-state invariant | `README.md:116-118` |

## Live counts, measured

`bash scripts/arena-ledger-sam.sh`, run on the working tree at HEAD plus the dirty `arena.rs`:

```
arena.hpp member function names (non-diagnostic): 74
landed in arena.rs: 58
remaining: 16
gaps: adopt_worker arena consume drain_inbox drain_remote freeze launder maybe_drain poll_remote pop_overflow reclaim_subtree release_worker_cache remote_drain remote_push reset_page sync_remote
```

Run against the committed file (`git show HEAD:...` copied to a scratch tree), the same script gives
**57 landed / 17 remaining**, with `resize` added to the gap list. So the uncommitted change is worth
exactly one name. The plan's "57 of 74" (line 747) and `README.md` (line 95) are accurate for HEAD.
But "16 remaining" (working) / "17 remaining" (HEAD) each include the unreachable `arena` name above,
so the countable unit backlog is **15** (working) / **16** (HEAD). `reclaim_subtree` is one of the
"remaining" too but is a permanent skip, so net *portable* names left are 14, all of them U11/U12:
the two U11 names plus the eight U12 names plus `adopt_worker`/`release_worker_cache`/`launder`/
`maybe_drain` (U7/U8 tails that ride on U12).

The script's own header records the caveat before quoting its number: the denominator counts **names**,
not declarations, and `pop`, `ts_pop`, `freeze` are each several upstream functions collapsed to one
entry. A unit that ports one overload shows the whole name as landed. The real gap in declarations is
larger than the gap in names.

Other numbers, measured the same session:

| measure | value | how |
|---|---|---|
| `arena.rs` lines, HEAD | 7178 | `git show HEAD:fibmalloc-core/src/arena.rs \| wc -l` |
| `arena.rs` lines, working | 7382 | `wc -l` |
| `arena_test.rs` lines | 10300 | `wc -l` |
| `#[test]` in `arena_test.rs` | 291 | `grep -c` |
| `thread::spawn` in `arena_test.rs` | 0 | `grep -c` (this is why U9's §9.6 is open) |
| distinct `fn` names defined in `arena.rs` | 72 | extract `fn <name>`, `sort -u` (the extra names over the ledger are Rust-side helpers with no upstream counterpart) |
| upstream `arena.hpp` | 1565 lines | `wc -l` |

## Where this came from

Every claim above, with the file:line and the command that checked it.

**Docs:**

- plan §8: heading line 694; preamble 722-729 (ordering claim false for U3, `reclaim_for` calls `evict`
  at `arena.hpp:287` and `release_run` at `:289`, `reserve_run` calls `release_run` at `:308`); header
  row 731; rows U1-U12 at 733-744; status note at 746 ("57 of 74" at 747); the U9 "honest incompleteness"
  phrase at 760; the U12-not-blocked-on-callees correction at 759-766; the 2770-line estimate at 768;
  "First thing to build: U1" at 772
- plan §2.1 inventory, rows 104-190, including 117 (`reclaim_subtree` skip), 124/126/127/129/132
  (release_run, spill_hot, vacate_slot, store_slot, take_parked as U3/U3b), 140 (`extent` = U6), 146
  (`~__arena` = U7, "becomes Drop for Arena"), 171 (resize = U10), 172 (evict = U3, pulled forward, with
  the call-site coordinate the row itself names), 187-190 (four doctor skips)
- plan §9 test plan, 785-919: 9.1a (794, U2), 9.2 (819, U3), 9.3 (826, U4), 9.4 (833, U7), 9.5 (842, U8),
  9.6 (862, U9), 9.7 (868, U10, its 7 return paths listed at `:869`), 9.8 (875, U11), 9.9 (885, U12),
  9.10 (894), 9.11 (912)
- plan §10 item 6, 957-964: the U7 dependency claim false the same way U3's was
- lane doc: `:36-96` (U3 cycle and corrected sequence), `:79` (U3a scope), `:83` (U3b scope),
  `:143` (§3 "U1 field decisions not settled by the plan"), `:1453-1459` (dual-numbering warning, opened
  by "One naming note before anything else" at `:1453`), section headings §10 `:390` (U2), §11 `:476`
  (U3a), §12 `:532` (U3b), §13 `:605` (U4), §15 `:785` / §16 `:858` (U5), §17 `:1009` (temporal_key),
  §18 `:1116` (run_at), §19 `:1283` (region narrowing), §20 `:1447` (extent), §21 `:1753` (purge),
  §23 `:1848` (U6a), §24 `:1972` (U6b), §25 `:2122` (U7a), §29 `:2577` (U8a), §30 `:2654` (U8b),
  §31 `:2750` (U9)
- `README.md:95` (the "57 of 74" ledger line), `:99` (overload collapse), `:102` (the 17 remaining names),
  `:113-116` (why `launder`/`maybe_drain`/`freeze` stay open)
- `../cycles-sam/2026-12-20_2334EST-u10-resize.md`: `:30-36` the in-flight `resize` verification table, `:185` and `:225-226` the
  orphaned `U1a` label critique, `:197` a `git diff -U0` hit; `../cycles-sam/2026-12-17_1759EST-workspace-tooling.md:420` another `-U0` hit

**Code (coordinates re-opened in this tree, not inherited):** <!-- citation-check:ignore -->

- `arena.rs:985` `pub fn new` (the defaulted ctor analogue; already in HEAD)
- `arena.rs:2173` `pub fn release_run` (pulled forward to U3b)
- `arena.rs:2410` `pub(crate) fn evict`; `arena.rs:2721` `pub(crate) unsafe fn purge`
- `arena.rs:2805` `pub(crate) fn reclaim_for`, whose call to `evict` at `arena.rs:2859` is the site plan row 172 names
- `arena.rs:6108` `pub fn size_of_alloc`; `arena.rs:6147` `pub fn present` (U9 const queries)
- `arena.rs:6366` and `:6630` the doc comments recording that `impl Drop for Arena` is now written, reaching `self.gate` and `self.state`
- `arena.rs:7141-7142` the `#[allow]` and `pub fn resize`, uncommitted
- `config.rs:135` `DOCTOR`, `config.rs:140` `REDZONE`, `config.rs:269` `LAUNDER`, `config.rs:321` `SUBTREE_RECLAIM` (each `pub const .. = false;`)
- `config.rs:401` `assert!(!DOCTOR)`, `:402` `!REDZONE`, `:459` `!LAUNDER`, `:468` `!SUBTREE_RECLAIM`; `:461-463` the three `*_ON_FREE` pins
- upstream: `arena.hpp:866` is `~__arena()`; `arena.hpp:868` is `while ( __remote_drain() )`; the dtor body
  calls `__maybe_drain()` at `arena.hpp:909` and `__release_worker_cache` at `arena.hpp:913`; `launder`
  (sig `arena.hpp:1068`) calls `sync_remote()` at `arena.hpp:1075`; `consume` is `arena.hpp:1381`,
  `__remote_drain` is `arena.hpp:1396`; `__maybe_drain` (sig `arena.hpp:1499`) calls `__remote_drain()` at
  `arena.hpp:1503`; `arena.hpp:1030` is `if ( !range->direct && !range->frozen )` with `run_at` at
  `arena.hpp:1031`; `arena.hpp:287`/`:289`/`:308` are the three calls that break the plan's U3 order

**Commands, so any cell can be re-checked:**

```sh
git log --oneline -1                                   # HEAD is dc34129
git status --short                                     # one file: M fibmalloc-core/src/arena.rs
git diff --stat -- fibmalloc-core/src/arena.rs         # 204 insertions, 0 deletions
git show HEAD:fibmalloc-core/src/arena.rs | grep -c 'fn resize'   # 0: not committed
bash scripts/arena-ledger-sam.sh                       # 58 / 74 / 16 on the working tree
grep -n 'fn evict\|fn resize\|fn purge\|fn reclaim_for\|pub fn new' fibmalloc-core/src/arena.rs
grep -c 'thread::spawn' fibmalloc-core/src/arena_test.rs          # 0
grep -rInoE '\bU(1[0-2]|[1-9])\b' ../../fibmalloc-upstream-sam | wc -l   # 0
grep -rIn 'sub-unit' ../../fibmalloc-upstream-sam | wc -l                # 0
grep -rIn 'U0' docs-sam README.md cycles-sam/*.md | grep -vc unit-map     # 3, all `git diff -U0`
grep -rIn 'U10a\|U11a\|U12a\|U9a' docs-sam README.md cycles-sam/*.md      # only this file
git log --oneline --all --grep='U1a'                   # 8c77c5d only
# the arena over-determination, run four times with edited skip lists:
sed 's|862 864 |860 861 862 863 864 866 |' scripts/arena-ledger-sam.sh | bash   # -> 73 / 58 / 15
```

**Landing commit per unit** (each confirmed an ancestor of HEAD by `git merge-base --is-ancestor`;
code commits are the pickaxe result of `git log -S<name> -- fibmalloc-core/src/arena.rs` for the
representative name, test commits located by `git show --stat`):

| unit | code commit | test commit | docs close-out |
|---|---|---|---|
| U1 | `b7be6d8` | `b7be6d8` (in-commit), `847279b` | lane §3 (line 143) |
| U2 | `853adc4` (account/sync_ranks), `42f14bf` (rest) | `853adc4`, via merge `261caf8` | lane §10 (line 390) |
| U3a | `9bdc11c` | `7559390` | `f4e5a6f`; lane §11 (line 476) |
| U3b | `df800b3`, `13506cf`, `d3ac060`, `8ac250f`, `8c77c5d` (reserve_run) | `b44fc31`, `8d9fe68` | `71b08ac`; lane §12 (line 532) |
| U4 | `1feff79`, `a9494d5` | `52bd43c` | `8072c77`; lane §13 (line 605) |
| U5 | `d43d7b0`, `1539b15`, `e6976f6`, `be96679` | per unit | `ee2449d`, `9b3914a`; lane §15-§16 (785, 858) |
| U6 | `7513a7f`, `dfc70fd`, `dd0a758` (extent), `e982fd9`, `e19f148` | `bdb656d`, `c909835`, `d2b6736`, `9273667` | lane §17-§20, §23, §24 |
| U7 | `6d822ad` (U7a only) | `6d822ad` (in-commit) | lane §25 (line 2122) |
| U8 | `5f7236f` (a), `912bb8b` (b) | in-commit (71 / 540 test lines) | `e2eb255`; lane §29, §30 |
| U9 | `7918341` | `7918341` (202 test lines), `463af55` | `dc34129`; lane §31 (line 2750) |
| U10 | none committed (`resize` dirty) | none | `../cycles-sam/2026-12-20_2334EST-u10-resize.md` |
| U11 | `40e844b` (`purge` only) | `440441f` | lane §21 (line 1753) |
| U12 | none | none | none |

Note the two places a naive reading of commit *titles* would mislead (trap 1): `dfc70fd` titled
"run_at (U7)" and `dd0a758` titled "extent (U9)" are both plan-**U6** code, and `f176b68`/`1850961`
("U8 narrowing") are lane-U8 = region-narrowing tests, which is why they are not listed against plan
U8 here.
