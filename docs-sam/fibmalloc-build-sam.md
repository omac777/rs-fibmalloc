# Building rs-fibmalloc

Written 2026-12-21 06:05. The complete build story for this port, on this board and in this workspace. The README
points here so its front page can stay about capability; nothing here is optional if you are reproducing results.

## Requirements, and why each is pinned

Deliberate constraints, enforced by `.cargo/config.toml` rather than by convention:

* **Native riscv64** only: `riscv64gc-unknown-linux-gnu`, latest nightly. Measured toolchain: rustc nightly
  1.102.0 (fb83c26bd, 2026-12-12); `edition = "2024"`, `rust-version = 1.102`. That pin was 1.95 until the
  current nightly landed; raising it means `cargo +stable` (1.100.1) can no longer build this workspace.
* **No GCC anywhere.** `clang` (22.1.8) is the compiler and linker driver. A build fails loudly if a
  `cc`/`gcc`/`g++` driver reaches `rustc` (the `force = true` entries make the override unwinnable by stray shell state).
* **`wild`** (0.11.0) is the linker backend, selected through clang's `-fuse-ld=wild`.
* Toolchain choices live in the project-local `.cargo/config.toml`, never in global config. The file exists
  **twice**, in the workspace and in the submodule, because the submodule is a standalone repo that has to
  build when checked out on its own with no parent directory above it. A build from the workspace root already
  gets the board flags from the workspace copy, since cargo discovers configs by walking ancestors.
* Because that walk reaches both files from inside `rs-fibmalloc/`, cargo **merges** the two `rustflags`
  arrays rather than picking one, so each flag reaches `rustc` twice. Measured on `-p fibmalloc-abi`: 3
  occurrences of each board flag from the workspace root (one per crate) and 6 from inside the submodule.
  The repetition is harmless - these flags are idempotent, and a direct `rustc` invocation with every flag
  doubled compiles with exit 0 and no diagnostic. The two arrays must still stay identical (see the NOTE in
  both files) so neither tree can be the one that silently loses a feature.
* Upstream C++ is pinned to `a7d1b67` at `../../fibmalloc-upstream-sam`, and that tree is a read-only
  *specification*: micron, its dependency, has no riscv64 branch, so upstream cannot compile on this board
  (reproduced 2026-12-15 with clang `-fsyntax-only`: 20 errors from `micron/bits/__arch.hpp`). Verification
  against the C++ means porting test intents into Rust, never running upstream binaries.

## Where to build: the two-workspace fact that trips people up

There are **two Cargo workspaces on purpose**, and the directory you run from changes what `-p` sees:

```
rs-fibmalloc-wrkspc/            the PARENT repo
  fibmalloc-sam-tools/          the mutation harness (regex/nom live here, never in the allocator)
  rs-fibmalloc/                 the LIBRARY repo (a git submodule)
```

Each workspace lists the same three library crates, and the lists are written out rather than globbed:

```toml
# rs-fibmalloc-wrkspc/Cargo.toml
members = ["fibmalloc-sam-tools", "rs-fibmalloc/fibmalloc-core", "rs-fibmalloc/fibmalloc", "rs-fibmalloc/fibmalloc-abi"]
# rs-fibmalloc/Cargo.toml
members = ["fibmalloc-core", "fibmalloc", "fibmalloc-abi"]
```

`fibmalloc-core` is the allocator, `fibmalloc` is the Rust surface (`GlobalAlloc` plus re-exports), and
`fibmalloc-abi` is the `staticlib`/`cdylib` that defines the C symbols. The core is listed in the parent even
though it is the root package of its own nested workspace, and that is what makes `-p fibmalloc-core` work from
either directory; the other two are listed for the same reason, so one command line drives the library tests
and the allocator surface.

From `rs-fibmalloc-wrkspc/` you can drive every crate (`-p fibmalloc-core`, `-p fibmalloc`,
`-p fibmalloc-abi`, `-p fibmalloc-sam-tools`); from `rs-fibmalloc/` you get the library only.

## The commands

```sh
export CARGO_TARGET_DIR=/mnt/rust-ramdisk/target-fibmalloc-sam   # tmpfs for build output
cd rs-fibmalloc-wrkspc/rs-fibmalloc

cargo build                           # the library (dev)
cargo test -v                         # unit + integration, debug
cargo test --test uc_slice_test -v    # the vertical-slice scenarios
cargo clippy --all-targets            # lints, including unsafe_code = warn
cargo fmt --check

cd ..
cargo test -p fibmalloc-sam-tools     # mutation harness tests (live sweep: FIBMALLOC_MUTATE_FULL=1)
```

This port is built, tested, and measured in debug/dev. Release-mode builds are not part of the verification
workflow, so no command here pins `--release`.

Four rules that produce false greens when ignored:

1. **Never share a `CARGO_TARGET_DIR` between concurrent measurements.** Two builds in one target dir corrupt
   each other's timing. Cold or timing-sensitive runs get a throwaway directory.
2. **Cache placement is not symmetric:** the crates registry cache lives on NVMe (`~/.cargo/registry`, on the
   `/home` filesystem), build output on tmpfs (`/mnt/rust-ramdisk`). Pointing `CARGO_HOME` at tmpfs loses it on reboot.
3. **`RUSTFLAGS="-C opt-level=1 -Z threads=1"` is mandatory on this board** for unguarded optimising builds;
   never put linker args in `RUSTFLAGS`, because environment `RUSTFLAGS` *replaces* the config `rustflags` key
   and would silently drop the project's linker settings.
4. **A cached clippy run can report nothing without looking at anything.** Check the summary says units were
   linted, or force it with a throwaway target dir.

## Feature profiles

One feature exists in `fibmalloc-core`: `run-batch` (mirrors upstream `FIBMALLOC_RUN_BATCH`,
`config_fib.hpp:56-58`). It is a **type** switch, not a code-path switch: off selects the 48-deep LIFO magazine
(~1,160 bytes), on the single-word batch form (24 bytes). That is why it is a cargo feature rather than a const
bool, and why the non-default profile gets built and tested too: a profile can be broken while every
default-feature run stays green. Six unit tests are `cfg(not(feature = "run-batch"))` by design (they assert
the default LIFO); `-- --list` confirms the drop, none added.

## Provenance anchors

Upstream reference: `a7d1b67` (`../fibmalloc-upstream-sam/`, read-only). Line-number citations in this tree
refer to that revision.
