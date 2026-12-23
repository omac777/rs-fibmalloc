# Coverage instrumentation FAQ (cargo-only)

Durable answers to the questions config-driven coverage raised on this project. It lives behind the gate
corpus rather than in the README bodies because the READMEs are cited by line number (`README.md` has live
coordinate references) and this material is long-form mechanics that belongs next to the tooling, not inline.
Every number below is from a command run in the session that wrote this file; re-derive them, do not quote them
forward (AGENTS.md §1, §7).

## Why `mitts` is not used for coverage (or anything else now)

The project builds and tests through plain `cargo`, from the workspace root. The reason is a concrete
divergence in `mitts coverage`, not a style preference:

- `mitts`' coverage runner sets `LLVM_PROFILE_FILE` *on the test process it spawns itself*, while our
  `.cargo/config.toml` `[env]` supplies `LLVM_PROFILE_FILE` (and `-C instrument-coverage`) to the **build**.
  Cargo's `[env]` reaches the build script and the compilation unit, but not the child `mitts` launches, so the
  two disagree about where profiles land. Measured: `mitts coverage` produced one `.profraw` in `fcov-sam/`
  (the config template won for where files actually landed) and **zero** in `mitts`' own `target/coverage/`
  directory, after which `mitts` scanned its own empty dir and errored `no .profraw profile files generated
  during test run`. On failure paths it then deletes that (empty) directory.
- A `mitts coverage` percentage seen earlier in this work came from merging a **stale** `mitts.profdata`, not
  from the run that printed it. A number that silently reads an old artefact is worse than no number.

`mitts test` itself does no `RUSTFLAGS`/`LLVM_PROFILE_FILE` injection, so `cargo test` reproduces its build
environment exactly while leaving link and flag behaviour to cargo and rustc, which is the point: binary
integrity from cargo, not from a wrapper whose coverage mode diverges from cargo's.

## Where the instrumentation lives, and why not on the command line

`-C instrument-coverage`, `LLVM_PROFILE_FILE`, and `RUST_TEST_THREADS=1` are all in `.cargo/config.toml`, in
both the workspace and the library, and the two `LLVM_PROFILE_FILE` strings must stay byte-identical. Nothing
about the *normal* build surface changes: the linker (`-fuse-ld=wild`), the RVA22 target features
(`+zba,+bb,+c`), `opt-level`, and `debug-assertions` behaviour are untouched. The reason a coverage build must
not be driven by a command-line `RUSTFLAGS="..."` is that setting `RUSTFLAGS` on the environment **replaces**
the `rustflags` array from `[build]` in config - it does not append to it. A one-off `RUSTFLAGS` for
instrumentation would silently drop `wild` and the target features, i.e. change which binary you are covering.
Keeping everything in config means the instrumented build differs from the release build only by the added
`-C instrument-coverage`, never by a lost flag.

## The `LLVM_PROFILE_FILE` template: one string, per-binary separation

The value is `fcov-sam/fibmalloc-sam-%p-%m.profraw` with `relative = true`. Facts measured on this runtime:

- `%m` is the module/profile hash and it is **what separates profiles from one another**. Measured on the full
  instrumented suite: 21 test binaries produced 161 `.profraw` files carrying 32 distinct `%m` values, i.e. one
  hash per binary *and* per module within it. So a single `%p-%m` template already gives per-process, per-module
  files; you do not need a different template per crate.
- A shell-level `LLVM_PROFILE_FILE=...` alongside `cargo test` did **not** move the files on the first probe (no
  profiles appeared at the new path, and the `fcov-sam/` count did not change), so treat the config value as the
  one that takes effect for the spawned test process rather than assuming a shell override wins. `%e` and `%s`
  were seen to stay literal and `%c` to expand to nothing in an earlier probe; today's attempt could not
  reproduce that measurement (it produced no files at the target path at all), so the readable-filename options
  remain unproven rather than disproved, and the hash-carrying name stands on its own merits: per-binary
  separation is what the merge step needs, human-readable filenames are not.
- `relative = true` anchors `fcov-sam/` at the **config file's directory**, not at CWD. Building from the
  workspace root therefore writes profiles into the workspace-level `fcov-sam/`; the library-level config is a
  sibling that gets its own when you build from inside the library. Both are gitignored (`*.profraw`,
  `*.profdata`, `/fcov-sam/`) so the gates' `git status --porcelain` never sees them (AGENTS.md §11).
- Not `force`d, so a caller that wants profiles elsewhere can still say so - though see the probe note above
  about how hard that turns out to be in practice.

## How to measure coverage, end to end (no mitts)

```sh
# from the workspace root (the build root)
rm -f fcov-sam/*.profraw
cargo test --workspace --all-targets            # config supplies -C instrument-coverage + LLVM_PROFILE_FILE
llvm-profdata merge -sparse fcov-sam/*.profraw -o /tmp/round.profdata
# entry counts per function:
llvm-profdata show --all-functions /tmp/round.profdata
```

To turn the raw v0-mangled symbol counts into a readable per-function list, pipe the mangled names through
`llvm-cxxfilt` and **aggregate by demangled name**. Two gotchas, both measured:

- A function can appear under **two crate hashes** (one per instantiation of the generic or one per test
  binary that links it). One of those instantiations may have a zero count simply because that particular
  binary never ran it. Reporting `--region-coverage-lt=1` then flags a *never-run duplicate* as a gap. Sum the
  counts across all hashes of the same demangled symbol before you call it uncovered.
- Do not hand-compute a v0 mangled length prefix. An earlier probe used `Allocator13total_usage` (wrong byte
  count for `total_usage`) and silently matched nothing. Use `llvm-cxxfilt` or `rustfilt`; if you must count,
  count from the profile output, never from a typed prefix (AGENTS.md §1: a recalled number is not evidence).

## A zero-entry `pub` item is an untested item, even when obvious

Function-level instrumentation counts an entry only when something **calls** it at runtime. A `pub fn` with a
single occurrence in the whole repository - its own definition - has a zero entry count no matter how trivial it
looks. Two rounds of this work closed the facade gaps that way:

- Four facade entries (`Allocator::new`, `Allocator::available_buffer`, `Heap::boot`, `Heap::total_usage`) had
  no runtime caller; `Allocator::new` is `const` so the `#[global_allocator]` static evaluates it at compile
  time and never runs it. `fibmalloc/tests/facade_missing_entries_sam.rs` calls each and asserts a real,
  *measured* property (not a plausible-looking bound).
- `runs::Claims::put` / `Lengths::put` were zero-entry until
  `fibmalloc-core/src/runs_test.rs::lengths_and_claims_are_empty_in_this_profile` entered them.
- The public `Default` and `Debug` impls for the arena / gate / region / runs / sync / mpsc / tree types had
  zero entries because nothing ever *called* `default()` or formatted them, even though the types are used
  everywhere. `fibmalloc/tests/trait_coverage_sam.rs` enters all the externally-reachable ones.

## Two zero-entry symbols we deliberately do NOT cover

- `region::Radix::fmt` - `Radix::new` is a **private** `const fn`; the only instances are module-level statics
  (`OUTSIDE_ROOT`, and the indexed directories). There is no public route to a `Radix` value from the facade, so
  an integration test cannot name one to format. This is an API-reachability fact, not a missing test.
- `gate::private_expedited` - a private free function reached only through the `membarrier` path inside
  `Exclusive::new`, via `injected_barrier.unwrap_or_else(private_expedited)` inside that constructor.
  `trait_coverage_sam.rs`
  *attempts* it through the public `try_acquire_exclusive`. `Exclusive::fmt` measured nonzero, which shows an
  `Exclusive` was built, so the barrier path ran and returned true on this kernel. Yet `private_expedited` itself
  has **no separate function record** in the merged profile. We did not pin the mechanism for that absence: the
  function carries no `#[inline]` attribute, so it is not a simple inlined-away case, and it is passed as a
  function value rather than called directly, so whether the coverage mapping merges it into the caller is
  untested here. The honest statement: the path executes (proved by the `Some` arm), the standalone symbol does
  not appear, and that mismatch is an instrumentation observation, not evidence of an uncalled function. Do not
  chase it as a gap; a later reader who wants the reason should read the coverage mapping, not this note.

## Zero-entry closures inside *passing* tests are usually fine

A `#[test]` that passes can still contain closures with a zero entry count, and that is normally correct, not a
bug. Two verified categories:

- Tests whose panic is profile-gated, e.g. `#[cfg_attr(debug_assertions, should_panic(expected = ...))]`. The
  four sites named earlier in this work use `cfg_attr(debug_assertions, ...)`, not a bare `#[should_panic]`, so
  under `cargo test` (dev profile) the `debug_assert` fires *before* any closure later in the body and that
  closure is unreachable there, while it would run under `--release`. Record which profile a zero was seen in
  (AGENTS.md §10): a debug-only non-entry is not a release-only gap, and the count of should_panic sites in the
  file is 51, so "four" was the number this work looked at, not a total.
- `Option::map` on a value the test asserts is `None`. Both closures flagged as suspicious were exactly this:
  `st.standby.map(|p| p.as_ptr())` in `prepare_window_partial_call_leaves_standby_and_resumes`, where the
  assertion is that standby is null after a completed window; and `st.parked[4].map(|p| p.as_ptr())` in
  `take_parked_flushes_a_prior_hot_owner_before_adopting`, where the assertion is that the parked list is empty
  after the run was granted. A `.map` on `None` never runs its body, so a zero
  entry is expected. It is only a *vacuous oracle* if the `Some` arm was meant to be the thing under test. Here
  the assertion is deliberately about the `None` result, so the empty body is the state being pinned. Read the
  assertion before calling a zero-entry closure a bug (AGENTS.md §1: verify the behaviour, not the shape).
