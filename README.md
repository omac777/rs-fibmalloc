# rs-fibmalloc

A Rust port of the [fibmalloc](https://github.com/rfgplk/fibmalloc) allocation
algorithm, written for and tested on **riscv64** (Milk-V Titan, UltraRISC
UR-DP1000).

This is a port of the *algorithm*, not a translation of the C++: no upstream
header is compiled here, and the micron dependency that blocks a native riscv64
build of upstream is removed rather than ported.

Current state as of `9deb4c3`: **phase 4 of 7, in progress.** The data
structures underneath the allocator are complete, the per-thread arena exists,
and the cross-thread free *queue* exists. The allocator entry points do not:
`release`, `allocate`, and the arena's remote *drain* side are still unported,
so there is still nothing to allocate from.

## Status

Ported in phases, each gated before it is committed. The phase list is defined
in `docs-sam/fibmalloc-rust-port-design-sam.md` §12.

| Phase | Scope | State |
|---|---|---|
| 1 | `config.rs`, `topology.rs`: compile-time Fibonacci topology, riscv64 config profile | done, byte-parity with upstream confirmed, rlib footprint proven |
| 2 | `tree.rs`: runtime Fibonacci buddy tree (`track`/`insert`/`erase_buddy`/`init`/`take`/`release`) | done, `no_std`, zero `unsafe` |
| 3 | `va.rs`, `region.rs`, `sync.rs`, `runs.rs`: VA reservation, address translation, radix index, runs, windows, direct allocations, cached-slot magazines, size-class table | done: `37aca96` + `444da02`, first `unsafe` in the port |
| 4 | `arena.rs`, `mpsc.rs`, `gate.rs`: guard pages, per-worker arenas, owner inbox, remote free path, reclaim | in progress, see §Phase 4 below |
| 5 | `GlobalAlloc` and the `fibmalloc-abi` C symbols | not started; gated, see §Phase 5 gate |
| 6 | Invariant test suite, then soak / concurrency / RSS-reclaim | not started |
| 7 | `inspect.rs` with generated offsets | not started |

There is **no working allocator yet**: nothing implements `GlobalAlloc`, and no
`malloc` symbol is defined anywhere in the crate (verified: zero `no_mangle`,
zero `extern "C"`, zero `GlobalAlloc` in `fibmalloc-core/src/`). Phases 1 to 3
are the data structures underneath it; phase 4 is the arena those structures
serve, and the arena's own entry points are what remains.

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
  `ArenaState::inbox` (`arena.rs:916`, a `MpscFreeQueue<64>`, size proven to be 4,224 bytes by an
  assertion at `arena.rs:4513`).
* The arena state and its window machinery: `ArenaState` with the full declared field set, `prepare_window`,
  `advance_window`, `sync_ranks`, `untrack_window`, `discard_window`, `evict`.
* Run list and reclaim machinery: `unlink_run`, `list_run`, `can_reclaim`, `reclaim_for`, `reserve_run`,
  `take_parked`, `park`, `spill_hot`, `store_slot`, `vacate_slot`, `release_run`, `release_run_for`,
  `publish_run`, `new_small`, `drop_spare`, `purge`.
* Addressing and classification: `bin`, `whole`, `temporal_key`, `run_at`, `run_at_shared`, `extent`,
  `hint_index`, `remember_hint`, `window_of`/`direct_of` region narrowing, `account`.
* `arena_test.rs` (7,750 lines) as a separate module, rather than a `#[cfg(test)] mod tests` inside
  `arena.rs`.

**Not landed**, measured by name-matching upstream's member functions against `arena.rs`: **30 of the 74**
non-diagnostic functions in `arena.hpp` exist here. (93 two-space-indented top-level lines carry a paren, 79
unique names remain once the one data declaration `alignas(64) run_hint hints[hint_count]` is dropped, and 74
after the ctor/dtor pair and the three `ABCMALLOC_DOCTOR_HELP` diagnostics the profile does not compile.)
The 44 gaps include every allocator entry point: `allocate`, `release`, `boot`, `push`, `pop`, `ts_pop`,
`resize`, `freeze`, `small`, `cache_slot`, `take_slot`, `cache_whole`, `total_usage`, `total_usage_of_class`,
`launder`, `present`, `dedicated`, and the whole remote-drain side (`__remote_push`, `consume`, `drain_inbox`,
`drain_remote`, `sync_remote`, `pop_overflow`, `__poll_remote`, `__maybe_drain`).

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
| `fibmalloc-core` unit tests | 319 passed, 0 failed | 321 passed, 0 failed |
| `tests/gate_test.rs` | 11 passed, 0 failed | 11 passed, 0 failed |
| `tests/mpsc_test.rs` | 11 passed, 0 failed | 11 passed, 0 failed |
| doc tests | 0 | 0 |

The 2-test release/debug difference is not a skip or a failure: `arena_test.rs` has exactly two
`#[cfg(debug_assertions)]` tests (`window_of_rejects_a_direct_region`, `direct_of_rejects_a_window_region`)
that assert the narrowing guards panic on a mismatched region tag. Those guards compile away in release, so
the tests cannot pass there. 321 `#[test]` attributes in `fibmalloc-core/src` name real tests (the 322nd hit,
at `arena.rs:4388`, is prose about the convention, not a test) and the release binary runs 319 of them.

The five Rust gate suites live in the workspace repository, not here, and all pass against this commit:
`citation_gate_sam` 27 passed / 1 ignored, `bare_gate_sam` 33, `disasm_gate_sam` 13, `topology_gate_sam` 12,
`mutate_gate_sam` 82 - 167 passed, 0 failed, 1 ignored. Full release run including the library above: 508
passed, 0 failed, 1 ignored.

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
  src/config.rs    668   profile constants, each traced to its upstream line
  src/topology.rs  604   compile-time Fibonacci shape/layout/rank/yield tables
  src/tree.rs      420   runtime buddy tree: free lists, split, coalesce
  src/va.rs        353   VA reservation
  src/region.rs    533   address translation, radix index
  src/sync.rs      144   SpinLock, Guard
  src/runs.rs      864   runs, windows, directs, magazines, Deferred
  src/gate.rs      515   the owner/borrower gate
  src/mpsc.rs      596   the cross-thread free ring
  src/arena.rs    4428   arena state, windows, reclaim
  src/arena_test.rs 7514  the arena's unit tests, separate because of size
scripts/                 the gate runner (see §Harness language)
docs-sam/                the analysis this port is built from
  fibmalloc-rust-port-design-sam.md      decisions and phase plan
  fibmalloc-buddy-tree-and-runs-sam.md   upstream source transcription + offsets
  fibmalloc-micron-dependency-sam.md     what replaces the micron dependency
  fibmalloc-test-invariants-sam.md       the invariant suite to be ported
  fibmalloc-arena-plan-sam.md            phase 4 unit decomposition
  fibmalloc-arena-lane-sam.md            phase 4 per-unit findings, sections 1-20
  fibmalloc-arena-config-sam.md          the riscv64 profile, field by field
  fibmalloc-phase4-ordering-sam.md       the weak-memory ordering audit
  fibmalloc-gate-lane-sam.md             gate.rs findings
  fibmalloc-gate-strength-sam.md         what each gate can and cannot see
  fibmalloc-gate-barrier-cost-sam.md     the measured fence/IPI cost
  fibmalloc-mpsc-lane-sam.md             mpsc.rs findings
  fibmalloc-tools-workspace-sam.md       the tooling split
  riscv-fence-encodings-sam.md           what each Rust ordering emits on riscv64
```

## Harness language

**Rust everywhere: no python, and no shell as a checker.** Gate logic belongs in Rust test cases that call
real Rust APIs, so the checker is the same language as the code it audits and its own logic is testable
rather than shell-quoted. This is a correctness rule, not a style preference: a checker in a second language
is a second place for a defect to live, and these shell checkers have already produced one misreport that is
documented in the runner itself - `run-gates-sam.sh:307-312` records that a checker killed by a signal
returned rc=137, which the old `else` arm mapped onto "out-of-range citation(s)", sending a lane hunting for
violations that did not exist in the log.

The migration is partly done and this README states which part:

* **Rust, and load-bearing:** the five gate suites in `fibmalloc-sam-tools`
  (`citation_gate_sam`, `bare_gate_sam`, `disasm_gate_sam`, `topology_gate_sam`, `mutate_gate_sam`). These
  replaced `check-citations-sam.sh`, `check-bare-citations-sam.sh`, `check-cited-drift-sam.sh`,
  `check-topology-footprint-sam.sh`, `gen-rlib-dis-sam.sh`, and the `mutate-*.py` harnesses.
* **Shell, still called by `scripts/run-gates-sam.sh`, and still able to fail it:** `check-citations-sam.sh`,
  `check-bare-citations-sam.sh`, `check-topology-footprint-sam.sh` and `locks-sam.sh`. The first three are
  superseded: each Rust gate header names the shell script it replaced, and `topology_gate_sam.rs:1` is
  literally `// Rust replacement for the retired scripts/check-topology-footprint-sam.sh`. The files were never
  deleted, so `run-gates-sam.sh` still invokes them and their return codes are still in the `FAIL` loop at
  `run-gates-sam.sh:466`. This tree therefore audits citations and footprint twice, once in shell and once in
  Rust, and **either** implementation can turn a green build red. That is the concrete cost of the duplication:
  a bug in a checker that is supposed to be retired is still a build failure. `locks-sam.sh` is lane-claim
  coordination, not an audit, and has no Rust equivalent yet.
* **Shell, called by nothing:** `gen-rlib-dis-sam.sh`, whose census `disasm_gate_sam.rs:1` says it replaced.

  That duplication is a defect in the harness, not a conservative belt-and-braces choice: two implementations of
  one rule can disagree, and when they do, nobody knows which one the build is reporting on. Removing the
  superseded checkers is the fix.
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
| `region.rs` | 3 | 15 | `mmap`/`munmap`/`mprotect` for address translation |
| `va.rs` | 2 | 11 | the same syscalls for the VA reservation |
| `runs.rs` | 0 | 3 | raw-pointer field access |
| `gate.rs` | 0 | 2 | `membarrier` |
| `mpsc.rs` | 8 | 19 | the plain-`usize` consumer cursor, which is the C++ data member |
| `arena.rs` | 8 | 78 | `NonNull` list surgery |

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

## Phase 5 gate

**Phase 5 must not start until the kernel upgrade on the Milk-V Titan is confirmed done.** Every phase-4
section in `docs-sam/fibmalloc-arena-lane-sam.md` restates this, and the required kernel version was never
recorded, so the gate cannot be closed by observation. The board currently runs
`7.3.9-300.0.riscv64.omni.fc45.riscv64` with `7.3.7` and `7.3.8` also installed, and the last recorded state
of this documentation is that the upgrade is still pending. Confirm with the maintainer before starting
phase 5.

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
the rlib footprint proof, the linker evidence and banner checks, the feature-profile builds, and the
citation stages driven by the shell checkers listed in §Harness language.

The dependency points one way: `fibmalloc-sam-tools` depends on `fibmalloc-core`, never the reverse. The
tools read the library's real type layout rather than restating its constants, so a constant that moves in
the library changes a gate's expectation instead of leaving a stale literal behind.

How the split was done, and the defects it surfaced, are recorded in
`docs-sam/fibmalloc-tools-workspace-sam.md`.
