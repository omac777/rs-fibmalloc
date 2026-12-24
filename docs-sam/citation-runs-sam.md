# Citation runs, gates and provenance

Extracted 2026-12-21 05:58 from `README.md` (then 712 lines at library HEAD `52b0518`), verbatim except for the
headers below and the corrections flagged inline. The README is the front door and it should read as capability
first; this file is where the citation machinery, the gate cost accounting, and the upstream provenance evidence
live. Read it when auditing a claim, not when deciding whether the port is progressing.

Three reading notes, because the text below was written while it was part of a different file:

1. Line-number references *inside* this document ("the two-line insert above lands at 162", "old 148 is now
   163", "this file is cited by line number") describe `README.md` as it stood at `52b0518`. They are historical
   records of a shift that happened, not live coordinates in this file.
2. The sections are in their original order. `Where the gating tools live` explains which artefacts the runs
   below operate on; `What rewriting the gate scripts in Rust bought` prices them; `Provenance` states the
   upstream revision every citation is anchored to; `Citation tooling` documents the binaries and their
   baselines.
3. One outbound citation moved with the text. The requirement matrix referenced the C++ pass-criterion
   inversion by its old coordinate, before the split; it now points at lines 196-201 of this file, where that
   passage landed.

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
  re-derives the rest from log text: `CITE_CHECKED` at `run-gates-sam.sh:517` is one of nine such scraping
  passes. One inference was wrong, and the comment that fixes it says so: `run-gates-sam.sh:563-568` records that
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

## Provenance: which upstream revision everything is traced to

Stated here because repeatability depends on it: the C++ this port cites, and the C++
test suite its invariants were derived from, are **one and the same pinned revision**.

* **Repository:** `https://github.com/rfgplk/fibmalloc.git`, vendored read-only at
  `/home/fedora/milkv-titan-f45-vibe-jcode/fibmalloc-upstream-sam`.
* **Commit:** `a7d1b6729e15a4c63fd11ef734c67ac68e4c134a` ("Update README.md"). It is
  `HEAD`, the working tree is clean, and it is the newest of the repo's only two commits
  (`git rev-list --count HEAD` = 2, the other being `3465dc5 "+ public release"`).
  Every `arena.hpp:NNN`, `fib_runs.hpp:NNN`, `check.py:NNN` and similar citation in this
  tree, in `fibmalloc-core/src/`, and in `docs-sam/` resolves against *that* revision.
* **No tag exists.** `git describe --tags` fails with "No names found", so a version
  *string* cannot be used as the anchor. The revision can. Two version numbers are
  present in the sources and neither is the anchor, listed so nobody adopts them as one:
  `src/version.hpp:28`-`:30` declares `ABCMALLOC_VERSION_MAJOR|MINOR|PATCH` as
  `0x200|0x060|0x000` (internal 2.6.0), and the upstream `README.md:16` (upstream) badge says
  `version-1.0.0`. Both disagree with each other and neither is reachable as a ref.
  Do not write "fibmalloc 2.1" or any other tag-derived version in this tree: there is no
  such ref, and the numbers above do not support it.
* **Content hash for the file most cited:** `git rev-parse a7d1b67:src/arena.hpp` =
  blob `e3e80d489bb9dda64392ba8116d598ca6a5c418d`, which is the file on disk
  (sha256 `f84f52fbcdf8baf54ab9696529dbd491e56eddd28fe7bf1d3aa149066ac8476f`). A future
  audit can therefore tell a moved citation from a moved upstream.
* **The C++ test suite:** `tests/` at the same commit, 74 `.cpp` files, sub-trees
  `tests/core` (6 `.cpp`), `tests/fib` (16), `tests/rigor` (17), `tests/doctor` (6), `tests/abi` (4),
  `tests/general` (9), plus the top-level single-file drivers (alignment, broad, extensive,
  extensive_tiered, fuzz, fuzz_conv, is_zeroed, leak, list_strings, primary, realloc, shuffle,
  simple, stress, threading, tree) and the `tests/snowball` / `tests/support` harness headers.

### What the Rust tests actually take from the C++ tests

The Rust unit tests are **not** transcriptions of the C++ tests, and traceability claims
should not imply that they are. Two separate relationships, stated precisely:

1. **Line-level authority is the C++ source, not the C++ tests.** Each `#[test]` in
   `fibmalloc-core/src/arena_test.rs` and its siblings asserts a behaviour the ported
   function implements, and cites the upstream lines it came from. Where the expected
   value was not derivable from the source alone it was **measured against our own build**
   and the measurement recorded beside the assertion - which has repeatedly overridden a
   reasoned guess (a `pop` right after `hot_pop` returns false; `recent[]` stays empty
   after `allocate` in this profile; a direct `pop_known` parks the region in
   `direct_cache` rather than unmapping it).
2. **Intent-level authority is the C++ test suite, captured as prose.**
   `docs-sam/fibmalloc-test-invariants-sam.md` is the read-only analysis of `tests/` at
   `a7d1b67`: what each C++ case proves, and the invariants worth re-expressing in Rust.
   It cites the suite by path and line, e.g. `tests/core/abcmalloc_arena.cpp:16`.
   No C++ was compiled to produce it, because upstream cannot build on riscv64: the
   dependency's `micron/src/bits/__arch.hpp:65` falls through to
   `#error "Unsupported architecture. Is your compiler working properly?"`.

That split is deliberate. The C++ suite runs on x86-64/arm64 only, and its pass criterion
is inverted from Rust's: `scripts/check.py:189`-`:193` computes
`expected = 0 if folder == "tests" or name in ("dtor_order", "abcmalloc_arena", "abcmalloc_soak_rand") else 1`,
so most cases under `tests/core/`, `tests/rigor/`, and `tests/doctor/` must `return 1` to
pass. Porting a green C++ run as a green Rust run would import a convention that means the
opposite thing here.

### The other README named by a citation

Citations of the form `README.md:214`, `README.md:229`, `README.md:66` resolve against <!-- citation-check:ignore -->
**upstream's** `README.md` at `a7d1b67` (404 lines), not this file (which has its own
lines 69 and 163, carrying different text). The ambiguity is a
traceability hazard on a shared filename, so the convention is that such a citation is
written with an explicit `(upstream)` marker beside it. There are seven such citations
(`fibmalloc-core/src/config.rs:222`, `:318`, and `docs-sam/fibmalloc-arena-config-sam.md`
`:124`, `:201`, `:204`, `:223`, `:383`), all seven carry the marker, and none is marked
`(local)`. The citation gate reads that marker as a provenance claim (`citation.rs`, `read_provenance`) and the quote gate does
not, so `config.rs:318` passes one screen and reports two QUOTE_MISMATCH lines on the other: its tokens are
checked against this file, where they do not appear, rather than against upstream's. The other six resolve clean
on both screens, so those two lines are the whole of the marker's effect on the quote baseline and none of the
seven is a dead pointer.

The other `README.md:NNN` tokens in `docs-sam/fibmalloc-arena-lane-sam.md`
`:2616`-`:2628` are not citations at all: they are the left column of a repair table
naming locations *in this file* whose `arena.rs` pointers had to be renumbered. Adding
prose to this file should append at the end for that reason, because those rows are read
as coordinates. U8b broke that rule in the one place it was easy to break: correcting the
stale figures meant editing lines 11 to 148 in place, so the rows now point at the wrong
lines of this file. The table is a record of a past repair and was left as written; the
moved positions are `README.md:69` and `README.md:163`, and they are given here rather
than back-patched into that document for the same reason the last section was not.

### Transitive dependency pin

Upstream's `README.md:66` (upstream) states the micron pin, and we verified it against the clone
rather than trusting the prose: `https://github.com/rfgplk/micron.cpp` commit
`e9d603dae6c27f52ae223e9c85fdaf2657fd4b0f` ("micron 1.10.2"), whose `MICRON_ABI` is 9.
The vendored copy at `$JCODE_SCRATCH_DIR/fib-src-sam/micron-sam` has that commit as `HEAD`.
Scratch is disposable, so this paragraph, not the clone, is the durable record.

## Citation tooling

The quote screen, the drift gate, and the bare sweep are Rust binaries in the sibling
`fibmalloc-sam-tools` crate: `fib-quote-sam`, `fib-citation-sam`, `fib-bare-sam`,
`fib-topology-sam`. Three read-only surfaces exist because fixing a mismatch by hand meant
counting lines in a buffer until the nearest occurrence came into view:

* `--rule` prints the window rule, the ignore marker, and the two-citation exemption, so a
  verdict can be read without opening `quote.rs`.
* `--triage` adds, for every verdict, the nearest occurrence of the claimed identifier to
  the cited line and how far away it is, distinguishing a symbol that is not in the file at
  all from a target file that could not be resolved.
* `--diff <baseline>` compares the current `QUOTE_MISMATCH` verdict set with a captured one,
  ignoring every other line a capture holds, so parity with a retired shell is a report
  rather than two `wc -l` results being believed equal.

The parity capture now lives at `../fibmalloc-sam-tools/tests/data/quote-full-sam.log`, tracked, because
the untracked copy in `target/` proved to be a weak oracle: it printed no revision, was taken from a dirty
working tree, and no commit reproduces its 104 verdicts (this port over a clean `7918341` reports 105).
So the gate derives its expectation from the capture's verdict lines rather than its count: a claim still
written on its citing line must still be reported, note flips aside. Totals only grow, since the capture
predates U8b's prose; today's run is larger in every counter and the delta is corpus, not behaviour.

The two-line insert above lands at 162, so it moves every later line of this file by two.
Checked rather than assumed, because this file is cited by line number from inside the
library repository. U9 grew this file 686 to 711 lines, and the shift is a step function, not
one number: +3 after old line 19, +8 after 76, +16 after 149, +17 after 345, +25 after 683. A
claim like "U9 added 16 lines before line 148" would be wrong in both directions, because the
Tests-section rewrite deleted lines as it added them. That is why the self-references were
re-located by content rather than by arithmetic: old 66 is now 69, and old 148 is now 163. The
rule the whole convention rests on is that a bare
`README.md:NNN` token means the upstream file, not this one, and every citation that means
upstream carries the `(upstream)` marker while the repair-table rows in
`docs-sam/fibmalloc-arena-lane-sam.md` carry the ignore marker. Under that rule the only
citations that could be shifted by an edit to this file are the ones naming a line of *this*
file, and those all point above 162 or are exempt, so none was stranded. Measured over the whole
corpus: 18 `README.md:NNN` tokens exist, and the split is 10 carrying the `(upstream)` marker, 3 in
the ignore-marked repair-table rows, 3 bare examples in the rule-stating sentence above, and 2 that
name a line of *this* file - the moved pair 69 and 163 just given, re-located by content rather
than by arithmetic. `quote_mismatch`
stayed at 104 and `--diff` against the capture still reports no change in the set of verdicts,
which is the measurable form of the same claim: the citation and quote gates pass unchanged
against this commit.

## Citation screen on this tree, measured 06:00 (post-split)

`fib-citation-sam` over the library tree at this state:

```text
hard=19 soft=757
work: 10 tree walk(s), 193 candidate resolution(s), 97 name query(s)
```

Before this split the same screen reported `hard=22`. The three findings the split removed were the pair of
`OutOfRange` results on the old README coordinates and their duplicate, which appeared the moment the moved text
left the file and disappeared once every reference used the new coordinate. That is the screen doing its job: it
treats a historical coordinate as a live claim unless the prose says otherwise, so historical line numbers must
be written as narrative ("before the split", "lines 196-201 of this file") rather than in the parseable
`file:N` form. My first draft of this file broke that rule about itself and the screen caught it, which is worth
recording precisely because the same class of error is what made the U10 citation review slow.

What the 19 remaining hard findings are, as a class: bare names and cross-repository coordinates that the library
scan root cannot resolve - parent-workspace documents cited from inside library docs (`STATE-RUST-PORT-sam.md`,
`API-SPEC-sam.md`, `API-REQUIREMENTS-sam.md`), tool-crate modules cited by basename (`citation.rs`), and the test
files that live under `fibmalloc-core/tests/` (`gate_test.rs`, `mpsc_test.rs`). They are pre-existing, they are
not caused by the dashboard work, and the fix is a convention decision rather than a line edit: either spell
those paths qualified from the repository root, or have the engine accept a documented list of parent-workspace
names. The screen prints 5 by default, so this summary comes from reading the full output rather than the tail.

## The citation register: coordinates out of the sources (owner directive, 23 Dec 2026)

Everything above this section describes the convention where a source comment carries the coordinate itself, as
`` `arena.hpp:236` ``, and the screens read it in place. That convention is retired for the library's API surface.
The owner directive that replaced it is short and was given in parts:

* core, facade, and ABI sources carry **no citations and no inert citation tokens**;
* every coordinate lives in `citation-register-sam/register-sam.md`, one coordinate per line;
* the inert tokens live in exactly one generated file, `fibmalloc-core/src/citation_register_sam.rs`, as one
  macro per register entry;
* that file is **tracked** (deliberately not gitignored), committed, and pushed with the sources it describes;
* the macros are attached **only under `cfg(test)`**, so no coordinate and no inert token reaches a debug or
  release build of the library;
* **no backticks** anywhere in the register or in the generated macros.

### What a migrated source line looks like

The source keeps a ref, not a coordinate. Two key forms exist in one register, and which one you see depends on
how the entry was made:

```text
/// [arena-top-50] confirms it exactly: ...       <- readable key, file-derived plus an ordinal
// [c1] - mix in the window address ...          <- compact key, for a coordinate that has no prose home
```

Measured on this tree, not from a memory of the scheme: 2443 readable entries and 317 compact ones, 2760 total,
covering 3378 coordinates. The readable keys are the register's own section headings; the compact `cN` keys exist
because a readable name is not always worth minting for an inline coordinate, and the register stays one flat
namespace either way. A source ref resolves to its entry by key, so renaming a coordinate is a register edit and
touches no source line.

The gate that keeps this honest is `fib-register-sam check`, and the state this tree is certified at is:

```text
check: files_read=20 missing_files=0 entries=2760 coords=3378 violations=0 left=0
       macro_in_sync=true attached=true backticks=0 coordinate_lines=0
```

`violations` and `left` are hard. The `coord_*` annotations it also prints (`anchor_miss` 245, `unresolved` 5,
`unverified` 1272) are advisory: `unverified` mostly means the upstream C++ header is not vendored at that path,
which is the same informational debt the quote screen's `ABSENT` rows carry.

### The workflow, and the one way it can lose work

```sh
./target/debug/fib-register-sam reset --force   # only against coordinate-bearing sources
./target/debug/fib-register-sam migrate         # rewrite sources to refs, keep line counts
./target/debug/fib-register-sam build           # regenerate the macro file
./target/debug/fib-register-sam attach          # ensure the cfg(test) mod line in lib.rs
./target/debug/fib-register-sam check           # the certification above
```

`reset --force` empties the register so it can be rebuilt from the sources. That is correct **only** when the
sources still carry coordinates; the register is the sole place the mapping exists, so resetting against an already
migrated tree destroys the only copy of it. Recovery from that is still deterministic - restore the sources from
HEAD, then run the cycle above - but only because the register and macro file were committed. This lane learned it
the hard way: a `git archive | tar -x` aimed at the wrong parent overwrote the library worktree with HEAD content,
and 15 migrated files reverted. The register survived, so `reset --force; migrate; build; attach; check` reproduced
the certified counts exactly, including all three soft annotations.

### Generated macros and rustfmt, which disagree on purpose

Each macro carries its own `#[rustfmt::skip]`. The file-level inner form is not available: a custom inner attribute
is `E0658` on this toolchain, so it would need a feature gate to write it once instead of 2760 times.

The same conflict is why `cargo fmt` reports drift on the migrated sources and why that drift is accepted rather
than repaired. Migration preserves every file's line count, because docs across the corpus cite source lines as
`file.rs:NNNN`; a ref token is wider or narrower than the coordinate it replaced, so rustfmt prefers a different
shape for some lines and reformats them by joining or splitting, which moves every number below the change. That
breaks the anchors the register exists to protect. So: after any *deliberate* reformat, the fix is to re-derive the
register (`reset --force`, then `migrate`), never to `cargo fmt` over a migrated tree to make a gate quiet. The
runner treats core `fmt` as non-fatal drift for exactly this reason.

`fibmalloc-sam-tools` is formatted normally, and has its own reason for that: it carries no `rustfmt.toml` and none
above it, while `rs-fibmalloc` has one (`use_small_heuristics = "Max"`), so the two crates disagree by default and
a root-level config would reformat `fibmalloc-core` as a side effect (see AGENTS.md section 10).

### Two screens had to learn the new rule, not fight it

* **Quote screen.** With core backticks gone by policy, `fibmalloc-core/src` contributes 0 spans where it once
  contributed 294; the doc corpus is byte-identical at 262 on both trees, so `quote_spans` moves 556 to 262 for a
  reason that is the policy working. `min_spans()` therefore reads a stamped post-migration baseline at
  `../fibmalloc-sam-tools/tests/data/quote-floor-sam.md` instead of the frozen shell capture, and the derivation is
  re-checked by the gate rather than trusted from prose. The companion assertion
  `core_facade_and_abi_sources_add_no_spans` pins the policy side directly, so a screen going blind cannot hide
  behind a lowered floor: run against pre-migration content it fails with `left: 295, right: 0`.
* **Generator inputs.** `probes-sam/mutate-u3a-sam.py` embeds verbatim source anchors and is read by
  `scripts/gen-mutate-rounds-sam.py` by name, so it is a live input. When `arena.rs` moved from `` `:209` `` to
  `[arena-unlink-run-1]`, the probe had to move with it or regeneration would silently reintroduce the old bytes
  into `mutate_rounds.rs`. Three occurrences, line count preserved at 143, then regenerate and confirm the output
  differs only in those three comment lines.
* **Orphan scan.** `fibmalloc-core/src` holds one more top-level module than it did, because the generated register
  file is tracked and `mod`-declared. The canary count in `runner_gate_sam.rs` went 18 to 19 with the cause named;
  the load-bearing assertion next to it is that nothing is undeclared.

### What `check` fails on, and what it only counts (this section written 00:29Z, 24 Dec)

The README used to carry this list. It is the register's own contract, so it belongs here, and the README now
says only where the register lives.

`check` is not one test, and reading only `violations=` misses most of it. Fatal: a coordinate whose target file
is present but **shorter** than the line claimed (the failure the register exists to prevent), a source left
with an unmigrated coordinate or a backticked citation, a macro surface that disagrees with the register, a
missing `cfg(test)` attach line, a backtick or a coordinate-shaped string inside the generated file, a duplicate
key, a missing API file, and a target whose line count changed under a registered entry. Printed as advisories,
never fatal: `coord_unverified` (target absent from all three roots, which is the normal state for kernel-side
headers that are not vendored), `coord_unresolved` (a bare coordinate with no preceding file name), and
`coord_anchor_miss` (the named file is too short, but another file the same entry cites can hold the number).
`coord_verified` is the complement: the file was read and the line falls inside it.

Advisory is not the same as harmless. `anchor_miss` falling from 388 to 4 and `unverified` rising 88 to 116
happened together when the tool learned to look at upstream, which shows the buckets trade against each other:
a soft count going **down** can mean the tool can now see the file, or that a check went blind. Read the pair of
deltas, not one number, and `violations=0` with a moving soft count is still a pass that deserves a second look.

Bare coordinates are attributed by capacity, not by recency: the tool walks the file names already written in
the entry, newest mention first, and takes the first whose line count can hold the number. An invisible name
counts as capable, because an unreadable file cannot be range-checked and refusing to attribute would drop
coverage. When no cited name can hold the number the most recent name is kept rather than re-pointing the row
at an unrelated large file, so a wrong attribution stays visible in `anchor_miss` instead of hiding as a
plausible `verified`. That rule is why 384 rows moved and why `coord_out_of_range` stayed 0 throughout: it
cannot manufacture an in-range coordinate for a file it has decided to blame.

## The screen reads the tools crate, so an example inside it is a citation

`Repo::open` adds `fibmalloc-sam-tools/src` to the scanned corpus on purpose, so the gate that audits
citations is itself audited. That is a real hazard when writing a screen: an illustration of a
coordinate, in a doc comment, is parsed exactly like a reference to real code.

Measured on 24 Dec 2026. A comment in `widest_cell`'s neighbourhood offered three example shapes to
justify an exclusion, one of which named a file and a line. The screen raised `ANCHOR_MISS` on it and
the soft total went 720 to 721 with every other counter unchanged, which is the only way the finding
was visible at all: `anchor_miss` is `is_soft`, so it can never fail a run by itself (see the corpus
bullet in `AGENTS.md` section 10). The example was then deleted, the file re-read, and the total came
back to 719 in the same sweep that retired a stale line-number citation in this document, so both
drops are attributable: 584 to 582 in `anchor_miss`, `unvendored` and `external` unchanged at 119 and 18.

Two rules follow, and the first is the one to write in a comment before the second:

- Inside a scanned file, name a shape in prose rather than writing an instance of it. `colon_is_bare`
  now says "a file token followed by colon-digits" where it used to spell one out. A literal is only
  safe in a fixture the screen does not read, which is why the README tests build their examples from
  `concat!` and local variables instead of bare coordinates in comments.
- Cite a symbol, not a line, in prose about this crate. The stale citation in this section's earlier
  draft pointed at a brace: the file had grown since the number was taken, and `AnchorMiss` is soft, so
  the gate reported a count moving rather than a sentence going false. `read_provenance` is the anchor,
  and it does not drift when lines are inserted above it.

Worth separating from a similar-looking case. `AGENTS.md` section 10 says an out-of-corpus file's
coordinates are *never* checked, which is why the workspace README could hold 702-character cells and
bad coordinates for as long as it did. A tools-crate comment is the opposite condition: it is in the
corpus, so it is checked, and a finding there is invisible for the different reason that the kind is
soft. Both failure modes look like a quiet green board.

## Four docs files are load-bearing anchors for the register itself

`coord_out_of_range` is hard (`fib-register-sam.rs` treats a non-empty list as a failure), and 48 register rows
name a line in `docs-sam` rather than in code: 32 in `fibmalloc-arena-lane-sam.md`, 7 in
`fibmalloc-buddy-tree-and-runs-sam.md`, 6 in `fibmalloc-micron-dependency-sam.md`, 3 in
`fibmalloc-arena-plan-sam.md`. The register therefore anchors on prose line numbers, so shortening one of those
four files is a register-editing operation, not a docs cleanup: deleting lines can drive a real row past the end
of its target and `check` fails hard. Measured headroom on 24 Dec 2026, largest referenced line against file
length: 304, 1279, 219, and 136 lines.

Appending is always safe, which is why every section added to those files goes at the end. Two other numbers are
worth knowing before a reformat: `citation-runs-sam.md` and `api-crust-rtm-sam.md` hold **zero** register rows, so
they carry no hard line-number dependency, and the register's 3378 coordinates resolve across 15 `source` files
only - no docs file is ever a register `source`, so prose is screened by `fib-citation-sam` and never migrated
into `[key]` tokens.

---

## Appendix (2026-12-24 01:18): the suite census at line 95 is superseded

Written on 2026-12-23, before the facade and ABI crust landed. The claim on line 95 that "250 tests pass across
the seven gate suites" is false as a present-tense statement and is kept only as the value it had on that date.
Re-measured per binary in release against this tree, the gate suites are **eleven**, not seven, and total
**348 passed, 0 failed, 2 ignored**:

| suite | then (line 95) | now |
|---|---|---|
| `citation_gate_sam` | 27 | 36 passed / 1 ignored |
| `bare_gate_sam` | 38 | 39 |
| `disasm_gate_sam` | 13 | 13 |
| `topology_gate_sam` | 16 | 16 |
| mutate (all) | 82 | 116 - split four ways: `mutate_gate_sam` 90, `mutate_alloc_sam` 7, `mutate_free_sam` 11, `mutate_resize_sam` 8 |
| `quote_gate_sam` | 47 | 86 passed / 1 ignored |
| `runner_gate_sam` | 27 | 27 |
| `register_gate_sam` | (unlisted) | 15 |

Two of the four new mutate binaries plus `register_gate_sam` were already present on 2026-12-23 and were simply
not listed, so part of the 250-to-348 gap is an omission in the old row rather than growth since it. The
rest is real: the quote suite nearly doubled with the crust, and the citation suite grew by nine.

The claim on line 96 that at least seventeen tests are controls on the gate rather than assertions about the
allocator is a lower bound and still holds.

`disasm_gate_sam` reporting 13 in both columns is not evidence that nothing changed there. Two of its tests
were repaired the same day the toolchain moved to 1.103-nightly: the fence census had asserted *exactly one*
`fence rw,rw` per emitted section, which loop peeling breaks by emitting the same source-level barrier twice,
and the label/section test had asserted that a live build agrees with the recorded 1.102 artifact about
`Owner::new`. Both now assert the structural property - each emitted release barrier is followed by a
`fence r,rw` acquire in the same section, and the divergence between label and section is a property of the
checked-in artifact - so the count is unchanged because the assertions were made weaker in kind, not added to.
