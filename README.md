# rs-fibmalloc

A Rust port of the [fibmalloc](https://github.com/rfgplk/fibmalloc) allocation
algorithm, written for and tested on **riscv64** (Milk-V Titan, UltraRISC
UR-DP1000).

This is a port of the *algorithm*, not a translation of the C++: no upstream
header is compiled here, and the micron dependency that blocks a native riscv64
build of upstream is removed rather than ported.

## Status

Ported in phases, each gated before it is committed. The phase list is defined
in `docs-sam/fibmalloc-rust-port-design-sam.md` §12.

| Phase | Scope | State |
|---|---|---|
| 1 | `config.rs`, `topology.rs`: compile-time Fibonacci topology, riscv64 config profile | done, byte-parity with upstream confirmed, rlib footprint proven |
| 2 | `tree.rs`: runtime Fibonacci buddy tree (`track`/`insert`/`erase_buddy`/`init`/`take`/`release`) | done, `no_std`, zero `unsafe` |
| 3 | `va.rs`, `region.rs`, `sync.rs`, `runs.rs`: VA reservation, address translation, radix index, runs, windows, direct allocations, cached-slot magazines, size-class table | done: `37aca96` + `444da02`, first `unsafe` in the port |
| 4 | `arena.rs`, `mpsc.rs`: guard pages, per-worker arenas, owner inbox, remote free path, reclaim | started: `arena.rs` U1–U2 landed, U3 at 4 of 10 functions (`unlink_run`, `list_run`, `can_reclaim`, `park`); `mpsc.rs` not started |
| 5 | `GlobalAlloc` and the `fibmalloc-abi` C symbols | not started |
| 6 | Invariant test suite, then soak / concurrency / RSS-reclaim | not started |
| 7 | `inspect.rs` with generated offsets | not started |

There is **no working allocator yet**: nothing implements `GlobalAlloc`, and no
`malloc` symbol is defined. Phases 1 to 3 are the data structures underneath it.

`va.rs` sits in Phase 3 rather than 4 because region lookup cannot be separated from it: `__fib_lookup`
(`fib_region.hpp:112`) reads the reservation base on every pointer, so the address map needs the reservation
to exist before any region can be published.

`runs.rs` is one file, not the three the plan named. Upstream's `fib_runs.hpp` is one header because the types
mutually reference each other's storage - a run points at its window, a window contains an array of runs, a
magazine points at a run - so splitting them would force `pub(crate)` onto fields that should stay private.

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
fibmalloc-core/     the allocator; no C symbols, no_std for shipped code
  src/config.rs     profile constants, each traced to its upstream line
  src/topology.rs   compile-time Fibonacci shape/layout/rank/yield tables
  src/tree.rs       runtime buddy tree: free lists, split, coalesce
scripts/
  run-gates-sam.sh            the whole gate suite
  check-topology-footprint-sam.sh   reads the built rlib to prove table footprint
docs-sam/           the analysis this port is built from
  fibmalloc-rust-port-design-sam.md      decisions and phase plan
  fibmalloc-buddy-tree-and-runs-sam.md   upstream source transcription + offsets
  fibmalloc-micron-dependency-sam.md     what replaces the micron dependency
  fibmalloc-test-invariants-sam.md       the invariant suite to be ported
```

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
* `fibmalloc-core` ships `#![cfg_attr(not(test), no_std)]`. Phases 1 and 2 are pure computation and contain no
  `unsafe` at all. That is enforced rather than asserted: `unsafe_code` is `warn` at the crate root and the gate
  runs clippy with `-D warnings`, so a new `unsafe` anywhere turns into a build failure. `region.rs`, `va.rs`,
  and `runs.rs` each carry a module-level `allow` with a reason, which keeps the signal for every other module;
  if anyone later adds `unsafe` to `config.rs`, `topology.rs`, `tree.rs`, or `sync.rs`, the gate fails there.
  Phase 3 adds the first `unsafe`, for OS calls in phase 3 and raw-pointer field access in `runs.rs`. Every
  block has a `// SAFETY:` comment, and the five `unsafe fn`s in `region.rs` and `va.rs` document their
  preconditions on the function, which is where a caller reads them.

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

Three properties of the harness are worth knowing if you reuse it:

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

## License

MIT, dual-copyright with upstream fibmalloc. See `LICENSE.md`.

This repository is a Rust port of the fibmalloc allocation algorithm. No C++
source from upstream fibmalloc is compiled here and no upstream file is
reproduced verbatim; the Rust code is a reimplementation from the analysis in
`docs-sam/`. The upstream copyright is retained in `LICENSE.md` because the
design, the derived topology tables, and the published struct offsets are based
on it.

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
quote-screen stages driven by the shell checkers that stayed (`check-citations-sam.sh`,
`check-bare-citations-sam.sh`).

How the split was done, and the two defects it surfaced, are recorded in
`docs-sam/fibmalloc-tools-workspace-sam.md`.
