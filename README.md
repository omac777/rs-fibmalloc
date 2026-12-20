# rs-fibmalloc

A Rust port of the [fibmalloc](https://github.com/rfgplk/fibmalloc) allocation
algorithm, written for and tested on **riscv64** (Milk-V Titan, UltraRISC
UR-DP1000).

This is a port of the *algorithm*, not a translation of the C++: no upstream
header is compiled here, and the micron dependency that blocks a native riscv64
build of upstream is removed rather than ported.

Current state as of `5f7236f`: **phase 4 of 7, in progress.** The data
structures underneath the allocator are complete, the per-thread arena exists,
and the cross-thread free *queue* exists. The arena now has its allocation
side: `boot`, `allocate` and `release` landed in `6d822ad` and `e19f148`, so
there is something to allocate from when driven directly, and U8a added the free
entry points `pop` and `ts_pop`. `push` and the drain path - `consume`,
`drain_inbox`, `sync_remote` - are not here yet, so nothing crosses threads.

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
serve. The arena's own entry points have landed, plus U8a's `pop` and `ts_pop`;
what remains of phase 4 is `push`, the rest of the queue, and the remote path.

The phase 4 lane splits `U8` the same way `U7` split, and for the same reason: some bodies are realizable now
and some call into U12. U8a took the six `pop`/`ts_pop` declarations, which delegate straight to `release`. The
`push`, `__hot_pop`, `__hint_pop`, `__pop_known`, `__containing_block` set is landable next: each reaches a run via
`run_at(range, p)` (`arena.hpp:666`), composable from `window_of` (`arena.rs:5607`) plus `run_at` (`arena.rs:4683`).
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
  assertion at `arena.rs:6224`).
* The arena state and its window machinery: `ArenaState` with the full declared field set, `prepare_window`,
  `advance_window`, `sync_ranks`, `untrack_window`, `discard_window`, `evict`.
* The allocator entry points: `Arena::allocate`, `Arena::release`, `Arena::boot`, `Arena::release_spare`,
  landing in `e19f148` and `6d822ad`.
* Run list and reclaim machinery: `unlink_run`, `list_run`, `can_reclaim`, `reclaim_for`, `reserve_run`,
  `take_parked`, `park`, `spill_hot`, `store_slot`, `vacate_slot`, `release_run`, `release_run_for`,
  `publish_run`, `new_small`, `drop_spare`, `purge`, plus `take_slot`, `cache_slot`, `cache_whole`, `small`.
* Addressing, classification and grants: `bin`, `whole`, `temporal_key`, `run_at`, `run_at_shared`, `extent`,
  `hint_index`, `remember_hint`, `window_of`/`direct_of` region narrowing, `account`, `dedicated`, `drop_direct`.
* `arena_test.rs` (9,589 lines) as a separate module, rather than a `#[cfg(test)] mod tests` inside
  `arena.rs`.

**Not landed**, measured by name-matching upstream's member functions against `arena.rs`: **44 of the 74**
non-diagnostic functions in `arena.hpp` exist here. Reproduce with `scripts/arena-ledger-sam.sh`, which prints
the denominator, the landed count and every gap name. (93 two-space-indented top-level lines carry a paren, 6 of
them data or deleted operators (`:34`, `:39`, `:61`, `:83`, `:862`, `:864`); 87 lines give 78 distinct names once
the `pop`, `ts_pop` and `freeze` overloads collapse, and 74 after the 4 in `#if defined(ABCMALLOC_DOCTOR_HELP)`.
The denominator counts *names*, not declarations: the collapsed overloads are separate upstream functions, so
the real gap is larger than 30 by however many overload sets the queue still lacks.
The 30 remaining gaps, in full, are the queue side and the remote side. Queue side: `push`, `__hot_pop`,
`__hint_pop`, `__pop_known`, `resize`, `freeze`, `launder`, `present`, `has_provenance`, `containing_block`,
`available_buffer`, `is_valid_block`, `reset_page`, `size_of_alloc`, `shared_size_of_alloc`, `total_usage`,
`total_usage_of_class`, `reclaim_subtree`. Remote side: `__remote_push`, `__remote_drain`, `consume`,
`drain_inbox`, `drain_remote`, `sync_remote`, `pop_overflow`, `__poll_remote`, `__maybe_drain`,
`__adopt_worker`, `__release_worker_cache`. Plus one non-gap: `__arena()`, which is already upstream-`= default`
and needs no body. The allocator entry points are *not* in that list: `allocate`, `release` and `boot` landed in
`e19f148` and `6d822ad`, and U8a's `pop`/`ts_pop` took the 42 to 44.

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

The ordering consequence, found by reading the call graph rather than the phase list: **`mpsc.rs` being done
is not the same as the remote free path being done.** The queue is a leaf; the arena-side path that uses it
starts at `consume` (`arena.hpp:1381`), which calls `__hot_pop`, `__hint_pop`, `__pop_known` and `release`.
None of those four exist yet, so the remote path cannot be ported before the free path. The plan in
`docs-sam/fibmalloc-arena-plan-sam.md` sequences `release` before them, which is correct, and this README
records that so a reader does not take "mpsc landed" as "handoff works".

## Tests

All counts measured on this board, not quoted from a log.

| Target | release | debug |
|---|---|---|
| `fibmalloc-core` unit tests | 377 passed, 0 failed | 379 passed, 0 failed |
| `tests/gate_test.rs` | 11 passed, 0 failed | 11 passed, 0 failed |
| `tests/mpsc_test.rs` | 11 passed, 0 failed | 11 passed, 0 failed |
| doc tests | 0 | 0 |

The 2-test release/debug difference is not a skip or a failure: `arena_test.rs` has exactly two
`#[cfg(debug_assertions)]` tests (`window_of_rejects_a_direct_region`, `direct_of_rejects_a_window_region`)
that assert the narrowing guards panic on a mismatched region tag. Those guards compile away in release, so
the tests cannot pass there. 379 `#[test]` attributes in `fibmalloc-core/src` name real tests; a 380th grep
hit at `arena.rs:6099` is prose about the convention, not a test, and the release binary runs 377 of them.

The seven Rust gate suites live in the workspace repository, not here, and all pass against this commit:
`citation_gate_sam` 27 passed / 1 ignored, `bare_gate_sam` 38, `disasm_gate_sam` 13, `topology_gate_sam` 16,
`mutate_gate_sam` 82, `quote_gate_sam` 47, `runner_gate_sam` 27 - 250 passed, 0 failed, 1 ignored. The library
workspace runs 401 (379 + 11 + 11), so a full release run across both is 651 passed, 0 failed, 1 ignored.

## Dependencies

`fibmalloc-core` depends on `libc` and nothing else. Verified with `mitts tree`:

```
fibmalloc-core v0.1.0
└── libc v0.2.191
```

That constraint is the whole reason the audit tooling lives in a separate crate (see §Where the gating tools
live): an index over the repository needs a directory walk and a regex, and an allocator may not gain either.

## The idea

fibmalloc is a buddy allocator whose split rule is Fibonacci rather than
binary. A rank-`r` block splits into rank `r-1` and rank `r-2`, so block sizes
are Fibonacci numbers (`1, 2, 3, 5, 8, 13, ...` pages) instead of powers of
two. Consequences that shape the whole port:

* A buddy pair is **unequal-sized**. Two free blocks coalesce only when their
  ranks differ by one or two and they share a parent, which is why the release
  path cannot be reasoned about the way a power-of-two buddy allocator can.
* Requests round up far less. A 4 KiB request costs 4 KiB, not the next power
  of two.
* The tree is bounded: rank 12 is the deepest level in the shipped profile, so
  a window is at most 511 units and the whole topology fits in a 10,300-byte
  `static` table built at compile time.

## Layout

```
fibmalloc-core/          the allocator; no C symbols, no_std for shipped code
  src/config.rs    683   profile constants, each traced to its upstream line
  src/topology.rs  604   compile-time Fibonacci shape/layout/rank/yield tables
  src/tree.rs      420   runtime buddy tree: free lists, split, coalesce
  src/va.rs        353   VA reservation
  src/region.rs    533   address translation, radix index
  src/sync.rs      144   SpinLock, Guard
  src/runs.rs      864   runs, windows, directs, magazines, Deferred
  src/gate.rs      515   the owner/borrower gate
  src/mpsc.rs      596   the cross-thread free ring
  src/arena.rs    6133   arena state, windows, reclaim, the allocator entry points
  src/arena_test.rs 9495  the arena's unit tests, separate because of size
scripts/                 the gate runner (see §Harness language)
  arena-ledger-sam.sh          reproduce the phase 4 landed/not-landed count
docs-sam/                the analysis this port is built from
  fibmalloc-rust-port-design-sam.md      decisions and phase plan
  fibmalloc-buddy-tree-and-runs-sam.md   upstream source transcription + offsets
  fibmalloc-micron-dependency-sam.md     what replaces the micron dependency
  fibmalloc-test-invariants-sam.md       the invariant suite to be ported
  fibmalloc-arena-plan-sam.md            phase 4 unit decomposition
  fibmalloc-arena-lane-sam.md            phase 4 per-unit findings, append-only
  fibmalloc-arena-config-sam.md          the riscv64 profile, field by field
  fibmalloc-phase4-ordering-sam.md       the weak-memory ordering audit
  fibmalloc-gate-lane-sam.md             gate.rs findings
  fibmalloc-gate-strength-sam.md         what each gate can and cannot see
  fibmalloc-gate-barrier-cost-sam.md     the measured fence/IPI cost
  fibmalloc-mpsc-lane-sam.md             mpsc.rs findings
  fibmalloc-tools-workspace-sam.md       the tooling split
  fibmalloc-harness-port-sam.md          retiring the shell/python gate harness
  riscv-fence-encodings-sam.md           what each Rust ordering emits on riscv64
  riscv-isa-capability-sam.md            which RISC-V extensions this board actually runs
```

## Harness language

**Rust everywhere: no python, and no shell as a checker.** Gate logic belongs in Rust test cases that call
real Rust APIs, so the checker is the same language as the code it audits and its own logic is testable
rather than shell-quoted. This is a correctness rule, not a style preference: a checker in a second language
is a second place for a defect to live, and these shell checkers have already produced one misreport that is
documented in the runner itself - `run-gates-sam.sh:544-549` records that a checker killed by a signal
returned rc=137, which the old `else` arm mapped onto "out-of-range citation(s)", sending a lane hunting for
violations that did not exist in the log.

The migration is partly done and this README states which part:

* **Rust, and load-bearing:** the seven gate suites in `fibmalloc-sam-tools`
  (`citation_gate_sam`, `bare_gate_sam`, `disasm_gate_sam`, `topology_gate_sam`, `mutate_gate_sam`,
  `quote_gate_sam`, `runner_gate_sam`). These replaced `check-citations-sam.sh`,
  `check-bare-citations-sam.sh`, `check-cited-drift-sam.sh`, `check-topology-footprint-sam.sh`,
  `gen-rlib-dis-sam.sh`, and the `mutate-*.py` harnesses. Three of those replacements are also what the runner
  now *executes*: the citation screens run in `fib-quote-sam`, the bare sweep in `fib-bare-sam`, and the
  topology footprint in `fib-topology-sam`, so `check-citations-sam.sh`, `check-bare-citations-sam.sh`, and
  `check-topology-footprint-sam.sh` have left the runner entirely and their files are gone.

  The footprint retirement is the clearest case for the rule, and it is not only a change of language.
  `check-topology-footprint-sam.sh` extracted the built rlib and inspected only the first `*-cgu.0.rcgu.o`, but
  this build emits all four pinned tables into the *other* codegen unit, so the script saw zero copies of every
  table and reported a failure on a build that was correct: a stale shell screen was turning a green release red.
  The same blind spot hid the defect the gate exists to catch, because a table duplicated *across* codegen units
  cannot be seen by reading one object. `fib-topology-sam` scans every member, which is the only reading that
  finds that duplication at all. The false failure is pinned by
  `topology_single_object_scan_misses_tables_the_whole_archive_finds_sam`, which builds both codegen shapes from
  raw ELF rather than depending on the deleted script, so the evidence outlives the file.

  Two implementations of one rule are a defect rather than a conservative belt-and-braces choice, because they can
  disagree and nobody then knows which one the build is reporting on. Here they disagreed by failing a correct
  build, and the shell was the wrong one. The same reasoning is why `gen-rlib-dis-sam.sh` still being called by
  nothing is worth cleaning up rather than leaving as a harmless spare.
* **Shell, called by the runner, and not a checker:** `locks-sam.sh`, which is lane-claim coordination rather than
  an audit and has no Rust equivalent yet. It is listed in the `FAIL` loop alongside the gate return codes, but it
  reports which lane owns which file, so it does not duplicate any rule a Rust gate enforces.
* **Shell, called by nothing:** `gen-rlib-dis-sam.sh`, whose census `disasm_gate_sam.rs:1` says it replaced.
* **Python, dead:** 14 `mutate-*.py` / `gen-mutate-rounds-sam.py` / `cite-content-sam.py` files are still
  committed, 12 under `scripts/` and 2 under `probes-sam/`. Nothing calls them - `run-gates-sam.sh` contains
  zero references to `.py` - because `83227dc` moved mutation into the Rust `mutate_gate_sam`. They are waiting
  to be removed.

  They cannot simply be deleted, because `py` is a checkable target extension: a citation pointing into a
  deleted file turns a green gate red. The citation count is worth stating exactly, because the obvious way to
  read it is wrong. 42 coordinate citations in the scanned corpus name a `.py` file, and they do **not** all
  name ours. 15 of them point into 8 of our committed files, in `docs-sam/fibmalloc-arena-lane-sam.md` and in
  `mutate.rs`; those 8 files need their coordinates migrated to the Rust replacement before they can go. The
  other 27 name upstream's own scripts, of which `check.py` accounts for 18 alone, and we never held those
  files - they resolve against the sibling upstream tree, so deleting anything in our tree cannot affect them.
  The remaining 6 of our 14 dead files are cited by nothing and can be removed at any time.

  The citations that do block deletion are the record of which upstream shell or Python step each Rust
  mutation replaced, which is what makes them worth migrating rather than dropping along with the file.
* **Shell that is legitimately shell:** `run-gates-sam.sh` itself is a stage runner. It invokes `mitts` and
  collects pass/fail into an evidence log. Deleting the checkers it calls shrinks it; whether the runner
  should also become a Rust binary is an open question, not a decided one.

## Toolchain policy

Deliberate constraints, enforced by the gate script rather than by convention:

* **Native riscv64** only: `riscv64gc-unknown-linux-gnu`, latest nightly.
* **No GCC anywhere.** `clang` is the compiler and linker driver. The gate
  script fails if a `cc`/`gcc`/`g++` driver reaches `rustc`.
* **`wild`** is the linker backend, selected through clang's `-fuse-ld=wild`.
* Heads-up when auditing a binary yourself: `readelf -p .comment` on a test
  executable shows `Linker: Wild 0.11.0` *and* two `GCC: (GNU) ...` lines. Those
  are compiler producer strings from the distro's prebuilt crt objects and libc
  startup files, which are GCC-built. They are not evidence of a GCC linker, so
  the banner check looks for linker banners specifically rather than for the
  absence of the word GCC.
* Toolchain choices live in the project-local `.cargo/config.toml`, never in
  global config.
* `edition = "2024"`, `rust-version = 1.95`.
* Upstream is pinned to `a7d1b67`, which is the revision every line-number citation in this tree refers to.

## Unsafe

`fibmalloc-core` ships `#![cfg_attr(not(test), no_std)]` - an allocator cannot depend on an allocator.
`unsafe_code` is `warn` at the crate root and the gate runs clippy with `-D warnings`, so a new `unsafe`
anywhere turns into a build failure. Phases 1 and 2 contain no `unsafe` at all: `config.rs`, `topology.rs`,
`tree.rs`, and `sync.rs` each compile to zero `unsafe fn` and zero `unsafe` blocks, and that is enforced by
the per-module allow list below rather than by the crate as a whole.

`unsafe` is permitted by module-level `#![allow(unsafe_code, reason = ...)]`, which keeps the signal for every
other module. Where it stands, counted as `unsafe fn` declarations and `unsafe { }` blocks:

| module | `unsafe fn` | `unsafe` blocks | why |
|---|---|---|---|
| `region.rs` | 3 | 12 | `mmap`/`munmap`/`mprotect` for address translation |
| `va.rs` | 2 | 9 | the same syscalls for the VA reservation |
| `runs.rs` | 0 | 3 | raw-pointer field access |
| `gate.rs` | 0 | 2 | `membarrier` |
| `mpsc.rs` | 6 | 11 | the plain-`usize` consumer cursor, which is the C++ data member |
| `arena.rs` | 7 | 91 | `NonNull` list surgery |

Every block has a `// SAFETY:` comment. Where a precondition is a property of the caller rather than of the
function's own arguments, it is stated on the function, because that is where a caller reads it.

`Owner<'g>` borrows the gate, so `&mut self` for owner-gated methods keeps interior mutability at zero and
forces foreign access through explicit raw-pointer discipline. That is upstream's semantics: the borrower
uses `Exclusive`, not `Owner`.

## Gates

```sh
MITTS=/path/to/patched/mitts ./scripts/run-gates-sam.sh
```

Runs test, clippy, a cold clippy pass, `cargo doc`, a rustfmt drift check, a
release build, the rlib footprint check, the linker-driver evidence check, and
a linker-banner check that reads `Linker: Wild <version>` straight out of the
`.comment` section of the linked test binary.

It also builds and tests every non-default feature profile. That matters more
than it sounds here, because `run-batch` selects a different *type* for the run
magazine, not just a different code path, so a profile can be broken while every
default-feature stage above stays green.

Five properties of the harness are worth knowing if you reuse it:

* The citation audit does not guess which file an ambiguous name means. A bare basename like `README.md` or
  `Cargo.toml` denotes more than one real file here, because the local tree and the sibling upstream tree
  share names. Range-checking is ambiguity-tolerant by design - a coordinate fails only when it is impossible
  for *every* candidate - but content comparison cannot be, and an early version of the drift check took the
  first candidate under the repository root and reported the others as drift. It did this to a correct
  citation, proposing to move an upstream line number onto a line of our own README; following that advice
  would have edited a true citation into a false one, which is the worst thing a checker can do to a corpus
  whose only purpose is to be trusted. Now a coordinate diff only when the citation identifies one file: a
  unique in-tree candidate is diffed, an `(upstream)` or `(local)` marker written immediately after the
  cluster is honoured, and a genuinely ambiguous one is skipped. Skipping is *counted*, as `drift_skips` in
  the summary, so a rule widened far enough to stop checking anything reads as lost coverage rather than as a
  clean tree. The tests carry a control for this: the same fixture, same edited target, marker removed, must
  still report drift; without it, "found nothing" and "stopped looking" are the same green.
* The root README is part of the scanned corpus. It states gate counts, phase status and defect numbers, all
  of which are claims about lines in other files, yet it was not audited, because the scan list names
  directories and `README.md` is a file. Adding it took two attempts: routing it through the directory walker
  silently scanned nothing, since that walker starts at depth 1 and a plain-file root has no entries below it.
  The only thing that caught this was the file count, which stayed at 65 until the walker was bypassed and
  moved to 66. The lesson is that a coverage claim needs a number next to it that would move if the coverage
  were not real.

* The stages that have to prove something about a compiler invocation delete
  their target directory first. A populated directory is a cache hit that prints
  no `rustc` command line, which would let a zero count read as either a
  violation or a clean pass when in fact nothing ran.
* The feature-profile stage runs under plain `cargo` with its own throwaway
  target directory, not through mitts in the shared one. Mitts can restore a
  cached build, and a restored build says nothing about whether the alternate
  profile compiles. Plain cargo is the stricter check; the stages that need
  mitts' link timing are the ones that use it.
* The patched mitts has to be first on `PATH`, not just named by `$MITTS`. When
  mitts wraps a link to time it, it substitutes itself as the linker driver and
  resolves itself by `PATH` lookup, so a stale `mitts` on `PATH` silently takes
  over the link step. The gate prints which binary it resolved to.

## Known open defect

One real defect is open and unexplained, and it is deliberately not hidden. `bare_gate_sam` aborts
rarely with an allocation request for 1,125,899,906,842,633 bytes, i.e. 2^50 + 9. It does not reproduce on
every run, no cause has been established, and no guard has been weakened and no assertion relaxed to make
the suite green around it. Recorded in `docs-sam/fibmalloc-tools-workspace-sam.md`.

It is unrelated to the arena release-test defect that was open until `9deb4c3`. That one (`whole_refuses_a_rank_past_the_tables`,
failing only in release) turned out to live entirely in a test helper: `drain_windows()` called
`discard_window()` without the `evict()` that every production teardown path performs, leaving the window's
`hot` pointer aimed at unmapped memory. Production `discard_window()` not clearing `hot` is faithful to
upstream, since upstream `purge()` is `evict()` + `discard_window()` and every real caller evicts first. An
earlier commit in this repository attributed a supposed mpsc owner-handoff hang to the same cause; **no such
hang was ever recorded**, that attribution was inference written as observation, and it has been retracted in
both repositories. The defect above is still open precisely because that retraction means nothing here has
explained it.

## License

MIT, dual-copyright with upstream fibmalloc. See `LICENSE.md`.

This repository is a Rust port of the fibmalloc allocation algorithm. No C++
source from upstream fibmalloc is compiled here and no upstream file is
reproduced verbatim; the Rust code is a reimplementation from the analysis in
`docs-sam/`. The upstream copyright is retained in `LICENSE.md` because the
design, the derived topology tables, and the published struct offsets are based
on it.

David Marceau is the copyright holder and godfather of this work. Sam, the agent
born from Jcode and Qwen, is credited as an author of the contributions rather
than as a holder, since an agent cannot own copyright.

## Where the gating tools live

The Phase 4 *Rust* gates are not in this repository. The five `*_gate_sam` test targets, the engines behind them
(`citation.rs`, `bare.rs`, `mutate.rs`, `disasm.rs`, `topology.rs`, `repo.rs`), and the `fib-citation-sam`
binary all live in `fibmalloc-sam-tools` in
[rs-fibmalloc-wrkspc](https://github.com/omac777/rs-fibmalloc-wrkspc), which holds this repository as a
submodule.

That is a dependency decision, not tidiness. Those tools need `regex`, `nom`, and `walkdir`, and the allocator
must ship with `libc` and nothing else, so the two cannot be the same crate. `scripts/run-gates-sam.sh` here
still runs the library's own stages: test, clippy, the cold clippy pass, `cargo doc`, the rustfmt drift check,
the rlib footprint proof, the linker evidence and banner checks, the feature-profile builds, the citation screens
now run by `fib-quote-sam` and `fib-bare-sam`, and the gate suites themselves via `gate_tests`, `gate_clippy`.

The dependency points one way: `fibmalloc-sam-tools` depends on `fibmalloc-core`, never the reverse. The
tools read the library's real type layout rather than restating its constants, so a constant that moves in
the library changes a gate's expectation instead of leaving a stale literal behind.

How the split was done, and the defects it surfaced, are recorded in
`docs-sam/fibmalloc-tools-workspace-sam.md`.

## What rewriting the gate scripts in Rust bought

§Harness language states the rule. This section prices it, with the numbers measured on this tree rather than
remembered from the migration, because "rewrite it in Rust" is the kind of advice that reads as taste until it
is costed. It also states what did not get better.

* **Wall clock, from changing the shape of the work.** One pass of `check-citations-sam.sh` takes 200.6 / 202.2 /
  200.9 s (median 200.9, three runs, load settled below 1.5 first, on a board whose governor is not exposed via
  sysfs). `fib-citation-sam` takes 0.11 s, three runs, no spread, in the same session on the same working tree.
  The scopes differ and the comparison is stated with that in mind: the shell's default set is 32 citing files
  (`check-citations-sam.sh`, `docs-sam/*.md` plus `fibmalloc-core/src/*.rs`), while the engine audits 66
  files including `README.md`, the tools crate and the scripts, and it still finishes roughly three orders of
  magnitude faster. The cause is structural, not a language effect. The
  shell's unit of comparison is a subprocess: its `wc -l` sat inside a candidate loop inside a
  citation loop, and while that script did memoise candidate paths (a `RESOLVE_CACHE`) it
  never memoises line lengths, so thousands of citations become thousands of forks over an unchanged tree. The
  engine walks the tree twice and indexes line counts in memory. Its own header
  records how easily the shell version lost that fight: its header notes the candidate resolver must not be a
  pipeline, because a pipeline runs it in a subshell and its cache writes vanish when the subshell exits, which
  would silently re-walk the tree on every line. That is a correct and fragile property; in Rust it is not
  expressible wrongly enough to matter.
* **Qualified paths resolve, so a valid citation cannot be failed by a name collision.** The retired shell bare
  checker used to exit 1 on the committed tree over `docs-sam/fibmalloc-arena-plan-sam.md:713`, which cites
  `fibmalloc-core/Cargo.toml:27-28` - a true citation, the file has 37 lines and line 27 says what the prose
  claims. Its token pattern stripped the directory prefix before resolution, so `fibmalloc-core/Cargo.toml`
  collapsed to the basename `Cargo.toml`, the qualified branch in its resolver was never reached, and the only
  manifest in its basename candidate list was the 24-line workspace one - a `RANGE_FAIL` measured against a file
  the citation never named. `98f6c1b` (*fix(gates): resolve directory-qualified citations by path, not basename*)
  repaired the live shell, and the Rust engine resolves the path as written and reports nothing at that
  coordinate; the checker is now deleted, so the failure mode is gone with it rather than merely dormant. This is
  what the duplication in §Harness language cost: two resolvers, one of which turned a true citation into a red
  build, with the correct logic already written inside it.
* **One repository resolver instead of four.** `repo.rs` is 125 lines, and five modules share it (`bare.rs`,
  `citation.rs`, `disasm.rs`, `mutate.rs`, `topology.rs`). Before it, each script derived its own root:
  `check-citations-sam.sh` binds `root` by `cd`-ing from `$0`.
  The bare script repeated that line verbatim.
  `check-topology-footprint-sam.sh` did the same, under the name `REPO`, and additionally derived it from
  `${BASH_SOURCE[0]}` rather than `$0`.
  `run-gates-sam.sh:28` binds `PROJECT_DIR` and honours `FIB_ROOT` first.
  `find_upstream` is written out twice as well, at `check-citations-sam.sh` and the bare script.
  Four spellings of the same three lines, and duplicated path logic fails by disagreeing, which these had begun to.
  `arena-ledger-sam.sh` adds a third copy of the upstream discovery: there is no shared shell library to source,
  so matching the resolver's convention meant duplicating the lookup. It is a known debt, not an oversight; the
  consolidation the surrounding note asks for would remove it.
* **Exit status as a type, not a string to interpret.** `fib-citation-sam.rs:16-21` documents `0` clean, `1`
  hard findings, `2` the audit did not run, and keeps the third case separate because "checked and clean" and
  "did not check" read identically at a terminal. A shell stage can only hand back an integer, so the runner
  re-derives the rest from log text: `CITE_CHECKED` at `run-gates-sam.sh:507` is one of nine such scraping
  passes. One inference was wrong, and the comment that fixes it says so: `run-gates-sam.sh:544-549` records that
  a stage killed by a signal is not a stage that found violations, because the old `else` arm mapped every
  nonzero rc except 2 onto `OUT_OF_RANGE`, so a 137 from `SIGKILL` read as a citation failure and sent a lane
  hunting for violations the log did not contain. A signal death and a violation are different variants here, so
  a fallthrough cannot confuse them.
* **The checker's own logic is testable, and is.** 250 tests pass across the seven gate suites (27 citation, 38
  bare, 13 disasm, 16 topology, 82 mutate, 47 quote, 27 runner). At least seventeen are controls on the gate rather
  than assertions about the allocator, each proving a vacuous run is reported as invalid instead of as a pass:
  `bare_gate_fails_loudly_when_it_scans_nothing_sam`, `bare_gate_unresolved_name_is_not_a_pass_sam`,
  `rejects_vacuous_run_sam`, `gate_drift_empty_comparison_is_vacuous_sam`,
  `disasm_fails_loudly_on_unusable_input_sam`, `classifies_vacuous_run_as_invalid_sam`,
  `sweep_of_a_vacuous_run_is_invalid_not_survived_sam`, `classifies_unparseable_output_as_invalid_sam`,
  `dry_run_reports_a_stale_or_noop_mutant_as_invalid_sam`, `unlabelled_compile_failure_is_invalid_not_a_kill_sam`,
  `topology_rejects_non_archive_instead_of_reading_it_as_empty_sam`,
  `topology_rejects_non_elf64_object_sam`, `topology_gate_fails_loudly_when_the_artefact_is_absent_sam`,
  `topology_single_object_scan_misses_tables_the_whole_archive_finds_sam` (a one-object scan finds no table, and
  `is_vacuous` refuses to call that clean), and `topology_cli_process_missing_rlib_is_exit_two_sam` (the process
  exits 2, not 0, when the artefact it was named does not exist). Three
  suites also build a synthetic repository, so an engine's failure modes can be exercised without editing the
  library to provoke them. The shell equivalent is one fixture asserting `quote_spans=6 quote_mismatch=3`
  (`check-citations-sam.sh`): it checks the screen, not the engine's judgement.
* **A stale citation became an operation instead of a chore.** `--shift PATH` renumbers the coordinates that
  cite a file which grew, `--apply` writes the repair, and `FIBMALLOC_SHIFT_VERBOSE` explains each move. It
  rewrites exact byte spans rather than line offsets (`citation.rs:2412`), derives the cut from the target's own
  two contents, and refuses the job when the change is not a pure insertion (`:2404-2407`) instead of
  approximating, because wrong numbers would move every coordinate in the corpus and still look like a
  successful repair. Before it, the honest workflow after inserting prose was to re-derive each coordinate by
  hand, which is why cited files were effectively frozen: a real constraint on how much code a document can
  carry, lifted by a flag.
* **Ambiguity is tracked rather than resolved by search order.** `README.md` and `Cargo.toml` exist in both
  corpora, so a bare name can mean either. The engine counts the cases it declines to compare, and honours
  `(upstream)` and `(local)` provenance markers written beside a cluster, so the author states which file was
  meant instead of the script guessing from a list order that had already produced false violations.
* **The library paid nothing for it.** `regex`, `nom` and `walkdir` are dependencies of `fibmalloc-sam-tools`;
  `fibmalloc-core` still depends on `libc` alone. The tools crate exists so an allocator never has to carry a
  directory walk to audit itself.

What did not get better, stated because the list would be marketing without it.

* The failure mode that made these gates hard to trust was epistemic, not linguistic, and it recurred after the
  rewrite. `docs-sam/fibmalloc-tools-workspace-sam.md` §11 records a clippy run that reported zero warnings
  having linted nothing, because unchanged units are cached; §13 records artefact gates reporting "build one
  first" against a tree that was already built. Both are the same green-that-examined-nothing the shell gates
  produced. What changed is that it is now *testable*, which is what the thirteen controls above are for, and
  testable is not the same as absent.
* All three executed screens now run from the gate-tested Rust engine: the citation stage execs
  `fib-quote-sam`, the bare stage `fib-bare-sam`, and the footprint stage `fib-topology-sam`. The three shell
  checkers they replaced are deleted, so no audit runs twice any more and no shell screen can turn a green build
  red. What remains in §Harness language is the dead weight, not a live conflict: `gen-rlib-dis-sam.sh` and the
  14 python files are superseded but still committed, and neither is called by anything.
* Nothing about the rewrite makes the underlying claim stronger. A citation is a statement that prose and code
  agree; an engine can only check that the line exists and that its text contains the identifiers the prose
  anchored on. Whether the line still supports the claim stays a reading task, which is why `--show` prints
  citing text beside target text instead of scoring it.
