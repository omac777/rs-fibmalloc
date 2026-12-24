# Tooling workspace: splitting the gates out of the allocator

Purpose: record why `fibmalloc-sam-tools` exists as a sibling crate of `rs-fibmalloc`, how the tools find the
tree they audit now that the repository is no longer an ancestor of their own source, and what the split cost in
audit runtime. It also records two defects found on the way, one of which is still open.

This document does not restate `fibmalloc-arena-plan-sam.md` or `fibmalloc-gate-strength-sam.md`. Those cover the
allocator lane and what each gate asserts. This one covers the plumbing that lets the gates run at all.

## 1. The property worth protecting

`fibmalloc-core` is the allocator. Its entire external dependency surface is `libc`, and nothing else:

```
fibmalloc-core v0.1.0
└── libc v0.2.191
```

That output is the point of the whole restructure, and it is reproducible with `cargo tree -p fibmalloc-core`
from the workspace root. Before the split it read `libc`, `regex`, `nom`, because the gating tools lived inside
the library at `fibmalloc-core/src/tools/` and were compiled into that crate's test targets. An allocator that
drags a regex engine into a production build is an allocator nobody can ship, and the dependency was not even
being used by the shipped code - only by the tool that checks line numbers in prose.

The direction of the dependency matters as much as the split. `fibmalloc-sam-tools` depends on `fibmalloc-core`,
never the reverse. Two gates genuinely need the library's types: `topology_gate_sam.rs` asserts against
`FibShape` and `FibLayout` so the ELF tables it reads from the artefact are checked against the layout that
produced them, and the mutation engine's catalogue is keyed on the same rank constants. A tool that reimplements
the shapes it is auditing can be wrong in the same way the code is wrong, so sharing the types is not merely
convenient.

## 2. What moved, and what did not

From `rs-fibmalloc/fibmalloc-core/src/tools/` to `fibmalloc-sam-tools/src/`: the citation engine, the bare-name
sweep, the disassembly reader, the mutation harness, its round catalogue, and the topology reader. The CLI became
`src/bin/fib-citation-sam.rs`. The five gate tests moved to the tools crate's `tests/`.

Nothing was renamed except one file: `bare_citation_gate_sam.rs` became `bare_gate_sam.rs`, because it tests
bareness and citation drift, not citations.

`#[path]` includes were replaced by ordinary crate imports. The old pattern pulled one engine source into two
separate crate roots (the gate test and the CLI binary), which meant neither root could see what the other used,
`dead_code` had to be silenced wholesale or genuine dead code hid among the allows, and a signature change could
compile in one includer and not the other. Two examples of that second cost turned up immediately after the
split, when the lint reported `looks_like_repo` in `bare.rs` and `Repo::exists` in `citation.rs` as unused. Both
were superseded by the shared resolver and were deleted. Under `#[path]` they would have been invisible.

## 3. The layout problem the split created

Every engine used to find the repository by walking upward from the working directory looking for a directory
containing `fibmalloc-core`. That worked while the tools lived inside the tree, and stops working the moment they
do not: a gate built from the tools crate runs with `fibmalloc-sam-tools` as its working directory, and no amount
of walking upward from there reaches the repository, because the repository is a *sibling*, not an ancestor.

Four engines had each written their own version of that walk, and all four broke at once. Rather than patch four
copies, the rule lives in one place, `repo.rs`, and each engine calls it.

Resolution order, and why each step is there:

1. `FIBMALLOC_REPO`, when it names a real repository. A gate that quietly read a different tree than the one
   someone pointed at would issue a verdict about files nobody intended to check, so the override is honoured
   first and only when it is valid.
2. The sibling of `CARGO_MANIFEST_DIR`, namely `../rs-fibmalloc`. This is what makes a gate run from the tools
   crate work. The variable is baked in at compile time, so it names the crate that was actually built rather
   than whatever directory the caller happens to be standing in.
3. Walking upward from the working directory. This keeps the repository usable on its own: a checkout of
   `rs-fibmalloc` without the outer workspace still resolves, because `fibmalloc-core/src` and `docs-sam` are
   found above it.

Step 3 is also what lets the same binary audit a worktree, which the mutation harness needs.

The repository test is deliberately two markers, `fibmalloc-core/src` and a `docs-sam` directory, rather than a
`Cargo.toml` presence check. The outer workspace root has a `Cargo.toml` and does not have either marker, so a
weaker test would resolve the workspace root and then fail to find the sources inside it.

## 4. Where build artefacts are found

`target_dir` is a separate problem from the repository root, and the naive answer is now wrong in a way that
produces a confusing error rather than an obvious one. Cargo writes artefacts to the *workspace* root's `target`,
which since the split is the outer directory, not the repository. A gate that derived the artefact path from the
repository root would look inside `rs-fibmalloc/target` and report "no rlib found" even though a build had just
succeeded.

The order is:

1. `CARGO_TARGET_DIR`, because a build placed elsewhere is common and the retired shell gate honoured the same
   variable.
2. The directory above the running executable's own location. A test binary lives at
   `<target>/<profile>/deps/<harness>`, so two parents up is the target directory. This is correct without
   knowing anything about the layout, which is exactly what is wanted, since the layout is the thing that changed.
3. The repository root's `target`, as a last resort for a tree built outside any workspace.

Step 2 is why this survives the split without hardcoding the outer directory's name. It is also why the
`disasm` and `topology` gates now find the rlib the workspace build produced instead of the stale one left in the
library's own directory from before the move.

## 5. What the audit scans now

The corpus is `docs-sam`, `fibmalloc-core/src`, `probes-sam`, `scripts`, plus `fibmalloc-sam-tools/src`.

The tools crate is scanned because their prose is the densest set of coordinates in the workspace: the mutation
catalogue names the exact lines of `arena.rs` each mutant edits, and a stale one is as misleading as a stale
comment in `docs-sam`. Excluding the crate would have converted a real check into a silent one, which is the worst
possible outcome of a refactor - the gate still prints a pass.

The tools crate's `tests` directory is deliberately **not** scanned. A gate proves it can detect a broken
citation by containing one: the synthetic-repo fixture plants coordinates that must be wrong, and the bare sweep
names files that cannot exist anywhere, at line numbers past the end of any candidate. Auditing that text would
report a working test as a defect. The exclusion is a property of what the directory holds, so it will not be
obvious to a reader adding a sixth gate, and the reasoning is written down rather than left to be rediscovered.

Candidate resolution is asymmetric on purpose. A citation may *name* a path in the tests directory, and that
resolves and gets range-checked, because the file genuinely exists and a claim about its line numbers can be
true or false. What does not happen is the audit *scanning* those files for citing prose. Being a valid target is
not the same as being an author of claims.

## 6. walkdir

`walkdir` is used in the two places that walk a tree: the basename index that resolves an unqualified citation,
and the corpus collector. It was adopted only after the hand-written recursion and the crate were shown to agree
exactly, on the repository tree and on the external standard-library and libc trees, at 4439 entries each way
with zero errors. Timing on the same probe favoured it heavily, roughly 68 ms against 15 ms.

The two behaviours that had to survive are depth and links, since a traversal library that quietly changes
either would change audit results without changing any assertion:

* Depth is recorded relative to the walk's root, which is the same zero point the recursion used, so `max_depth`
  bounds it identically and callers that filter on depth get the same answers.
* Links are followed. The standard library is reached through a toolchain path that may itself be a link, so not
  following would miss the tree. With following enabled, `walkdir` resolves the entry type through the link,
  which matches what `Path::is_dir` answered before. The recursion guarded against symlink cycles with a canonical
  path set; `walkdir` detects them and yields an error, which is why no set is threaded through the new code.
  The trees involved contain zero symlinks today, so this is about not regressing on a tree that does.

`.git` directories are still skipped and `vendored` directories are still not entered, both via `filter_entry`.
Only a `.git` *directory* is skipped: the `.git` file a submodule or linked worktree leaves behind is still
indexed, because it has a basename a citation could legitimately use.

Measured on this board, release profile, three runs each, comparing the binary built before the change against
the one built after:

| mode | before | after |
|---|---|---|
| plain audit | 0.24 / 0.26 / 0.27 s | 0.11 / 0.11 / 0.12 s |
| `--drift HEAD` | 0.29 / 0.30 / 0.31 s | 0.15 / 0.15 / 0.16 s |

Correctness was checked, not assumed. The findings report is identical except for four entries that cite
coordinates inside `citation.rs` itself, which moved because the walkdir rewrite changed that file's line
count, and one tally difference of one line out of 13360 from the removal of a dead method. Every classification
count is unchanged: 64 files, 1795 clusters, 2533 coordinates, 630 findings, zero unresolved, zero out of range,
zero hard.

## 7. Defect (fixed): a release assertion in the arena test suite that had never run

`whole_refuses_a_rank_past_the_tables` failed in release and passed in debug. It reproduced at the commit before
any of this workspace work, so it was not a consequence of the split.

The test carries both a `should_panic` attribute guarded on debug assertions and a set of plain assertions for
the release half. In debug, the panic fires on the out-of-range rank and `should_panic` ends the test there, so
the release assertions are never reached. Release is the only configuration in which they run, and in release
`assert_eq!(st.hot.run, None)` failed, because `hot.run` held the address of a run that is still set.

The cause was the preceding grant, not the refused one. The test first asks for rank `RANK_COUNT - 1`, which is
legal, and a legal whole grant arms the hot slot. `drain_windows` then tore the window down without clearing
`hot.run`. The out-of-range call behaved correctly: it granted nothing and changed nothing. Probing the state
either side of that call gives the same non-null pointer, which is the proof that the guard is fine and the
expectation is wrong: `drain_windows` resets the window lists and the standby slot but not the hot slot, so
nothing in the test ever made `hot.run` become `None`.

**How it was resolved, and why the fix is in the helper.** Section 7 originally left this red on purpose, waiting
for the lane owner to choose between two options. The choice resolved itself once the question was framed against
upstream rather than against the assertion: `discard_window` is *not* supposed to clear `hot`.

- Upstream `discard_window` (`arena.hpp:377`-`:398`) does not touch `hot`. Our port matches it, so "make
  `discard_window` clear hot" would have been a real deviation from upstream, not a bug fix.
- Every production teardown evicts first, because the cached references (`hot`, `recent`, the class lists, the
  hint table) live on the arena, not on the window. Upstream `purge` (`arena.hpp:1325`-`:1332`) is literally
  `evict(w)` then `discard_window(w, recycle)`; ours evicts the whole window before releasing its runs
  (`arena.rs:2859`-`:2868`), and `release_run` clears `hot` on the identity test
  (`arena.rs:2219`) before its discard arm.
- The test helper called `discard_window` *without* the evict, which no production path does. So the helper
  diverged from the very teardown it exists to mirror, and left `hot.run` (and the magazines, lists and hints)
  naming pages it had just unmapped.

The fix is therefore confined to `drain_windows`: each window gets the production `evict(w, true, 0, 0)` before
it is discarded (`arena_test.rs:762` explains the whole reasoning). Production is untouched, no guard is weakened,
and the 92 other call sites of the helper now tear down exactly the way `reclaim_for` does, which is an
improvement rather than the blast radius the original note feared.

**The same class of bug is what the helper was already known for.** Leaving the evicted state dangling is not a
one-test curiosity: the paragraph above this one records an earlier version of `drain_windows` open-coding the
teardown and skipping `untrack_window`, which left `st.ranks[i]` naming released address space and made an
unrelated later test SIGSEGV "roughly one run in three". Skipping the evict reproduces exactly that shape, just
through `hot`/`recent`/hints instead of through the rank heads. Test A is the observable instance of it: the
assertion caught the stale pointer rather than the allocator faulting on it. Whether any later test dereferences
it depends on what the allocator reuses those pages for, which is why the debug profile never showed it and
release did. Fixing the drain removes the class, not just the one assertion.

This is *not* the same thing as defect B in the workspace handoff, the one-off `bare_gate_sam` abort requesting
2^50 + 9 bytes. That one lives in the tooling crate, has no arena state involved, and remains open and
unexplained. Nothing here accounts for it.

Measured after the fix: release `315 passed, 0 failed` (was `314, 1`), debug `317 passed, 0 failed`.

Why it matters for the gates rather than being a curiosity: the mutation harness runs the suite on the unmutated
tree first precisely so a pre-existing failure is not credited to a mutant. Without that baseline pass, a mutant
in `whole` fails the same test every time, and the round reports kills it did not earn. The masking logic and its
rationale are in the harness's own comments, which cite the failing assertion's location.

## 8. Flake: a shared scratch directory in the bare gate

One run of `bare_gate_sam` aborted with a failed allocation of 1125899906842633 bytes, which is 2^50 + 9. That
size is not produced by anything in the gate: no `with_capacity`, `resize`, or `repeat` in the crate takes a
value derived from parsed text, all four sites take a length already in memory, and the number is far beyond any
file the audit reads. A direct probe of the read path that looks closest, a bounded stream copy into a reused
buffer, confirmed it does not reserve its bound, so no code path in the tools can request 2^50 bytes on its own.

Ten consecutive parallel runs of the same harness afterwards passed, as did two single-threaded runs and every
gate run in this session, so it is rare rather than reproducible.

The one defect found nearby was fixed: the line-counting test created its scratch files in a directory whose name
was identical across every concurrent copy of the harness, and removed that directory when it finished. Two
processes running the gate at once would have one deleting files the other was still reading. The citation gate's
scratch directories were already scoped to the process id; the bare gate now matches, which removes a
self-inflicted source of nondeterminism regardless of whether it caused this particular abort.

## 9. Commands

From the workspace root, both members are addressable because `rs-fibmalloc/fibmalloc-core` is listed even
though it is also the root package of its own nested workspace:

```sh
cargo check -p fibmalloc-core --all-targets --release
cargo test -p fibmalloc-core --release
cargo test -p fibmalloc-sam-tools --test citation_gate_sam --release
cargo test -p fibmalloc-sam-tools --test bare_gate_sam --release
cargo test -p fibmalloc-sam-tools --test disasm_gate_sam --release
cargo test -p fibmalloc-sam-tools --test topology_gate_sam --release
cargo test -p fibmalloc-sam-tools --test mutate_gate_sam --release
cargo clippy -p fibmalloc-sam-tools --all-targets --release
```

The clippy line above is only trustworthy if its summary reports the units as linted rather than cached; see
section 11. For a result that stands on its own, use a throwaway `CARGO_TARGET_DIR`.

The artefact gates need a build first, since they read the rlib rather than compile it:

```sh
cargo build --release
```

`fib-citation-sam` resolves the tree through the rules in section 3, and whether the working directory matters
depends on how it is started. Under cargo, `CARGO_MANIFEST_DIR` is set, so `cargo run -p fibmalloc-sam-tools --bin
fib-citation-sam` reaches the repository from the workspace root, and so do the gates. A built binary invoked
directly has only the working directory and `FIBMALLOC_REPO`: from the workspace root or the tooling crate it exits
2 with "repository not found", because neither directory holds the two markers section 3 requires. Run the direct
binary from inside the repository, or set `FIBMALLOC_REPO`.

## 10. Where the workspace manifest repeats settings, and why

Two blocks in the outer `Cargo.toml` look like duplication of the submodule's and must not be removed as such:

* `[workspace.package]` mirrors the library's own table. A member's `version.workspace = true` resolves against
  whichever workspace root is driving the build, so building from the outer directory makes the outer table the
  one that answers for `fibmalloc-core`. Omitting it is a configuration failure, not a saving.
* `[profile.release] debug = "line-tables-only"` is likewise repeated, not inherited. Cargo reads profiles from
  the workspace root only, so the copy inside the submodule is inert when the build is driven from here. Line
  tables are what let the disassembly and mutation gates tie an address back to a source line, so dropping this
  silently degrades two gates rather than failing them loudly.

`.cargo/config.toml` is copied for the same class of reason: it carries the toolchain policy, and a build driven
from the workspace root would not see the submodule's. It sets clang as the linker driver with `wild` selected
through it, and forces `CC` and `CXX` to clang, because there is no gcc on this board and a ccache-backed `cc`
would otherwise route C build scripts to GCC quietly. Linker selection stays in the `linker` key rather than in
`RUSTFLAGS`, since `RUSTFLAGS` replaces the `rustflags` array instead of merging with it, and a link-time change
carried there invalidates the fingerprint of every dependency unit.

## 11. Gate state at the close of this phase, and one way to be lied to

All five gates pass from the committed tree, in the release profile, after a build:

| gate | result |
|---|---|
| `citation_gate_sam` | 19 passed, 0 failed, 1 ignored |
| `bare_gate_sam` | 33 passed, 0 failed |
| `disasm_gate_sam` | 13 passed, 0 failed |
| `topology_gate_sam` | 12 passed, 0 failed |
| `mutate_gate_sam` | 82 passed, 0 failed |

`fibmalloc-core` checks clean and its dependency graph is still `libc` alone. Its test suite is 315 passed and 0
failed: the one release failure was section 7, now fixed in the test helper, and it is green in both profiles.

The audit over the committed tree is 65 files, 1795 clusters, 2533 coordinates, 630 findings, zero unresolved, zero
out of range, zero hard, zero read errors. Section 6 says 64 files; that was the count when the walkdir rewrite was
measured, and this document is the file the split added. The coordinate and finding counts being unchanged is the
point of stating both, since a new scanned file that asserted its own coordinates would have moved them.

A clippy run on this workspace can report zero warnings without having linted anything. Cargo caches lint units
the same way cargo caches compile units, so when a source file has not changed since the last clippy invocation
the driver is not re-run and the output contains no diagnostics for it. That is indistinguishable from a clean
tree by looking for the absence of warnings.

This caught the split: a run reported nothing, and forcing the affected units to re-lint showed four warnings in
`repo.rs` and in the bare gate's harness. The check that distinguishes the two cases is whether the summary says
units were linted or taken from cache, not whether a warning line appears. Read that line rather than the exit
status, and after moving a file between crates expect a cache hit on both sides of the move.

`--no-cache` was the wrapper flag for this; under plain cargo the equivalent is a cold `CARGO_TARGET_DIR`, and it
is worth one run per phase for that reason:

```sh
cargo clippy -p fibmalloc-sam-tools --all-targets --release
```

A cold target dir bypasses the incremental cache entirely, so all 19 units go through
`clippy-driver`. Touching the sources does not achieve this: cache keys are content hashes, so a `touch` that
leaves bytes unchanged is a 100 percent cache hit and lints nothing. The tools crate is clean under the uncached
run as of the commit this section was written in.

## 12. Repairing citations after an insertion, instead of dodging one

Section 17 of the lane doc records a workaround this crate should never have needed: an `arena.rs` comment edit
was deliberately kept a 2-for-2 line swap so that `drifted=0` could survive, and the file was described as cited
"as far down as `arena.rs:4081`". That constraint is a symptom, not a property of the code. Any net insertion
into a cited file invalidates every later coordinate in the corpus, and the corpus cites `arena.rs` well past
3786 today, so the real options were either to keep making edits line-neutral forever or to give the tool a way
to renumber itself. It has the second one now.

`fib-citation-sam --shift PATH` plans the repair and `--apply` writes it. The design constraint is that the tool
must not need to know anything the parser does not already know:

- The cut point and delta come from the target file's own diff, by longest common prefix and longest common
  suffix against the baseline revision. `--shift` therefore refuses a target that was not purely inserted into,
  because no uniform shift exists for a file that also had lines rewritten. `purge` produced cut-after-2637 and
  delta +102 from that measurement alone.
- Only coordinates at or above `cut + 1` are candidates, and only those whose **citing line is unchanged**
  relative to the baseline get moved. A citation written after the insertion was authored against the new
  numbering, and shifting it would introduce the error the repair exists to remove.
- Rewrites use the byte span the parser recorded for the digits, so a number is replaced in place. Searching the
  line for the number instead is unsound: a cluster naming two coordinates in one run (an en-dash range onto
  `:929`, say) contains both, a commit hash can share digits with either, and an edit applied to the wrong
  occurrence is a half-applied repair. A coordinate with no span was constructed rather than parsed (a `--show`
  probe, a synthetic test fixture) and is skipped.
- Coordinates past the baseline file's length are skipped, and a citing file that does not exist at the baseline
  is refused outright rather than treated as unchanged.

Three bugs surfaced while building it, and all three were making the *existing* drift gate lie in ways that
looked like correct behaviour:

- Hunk headers were skipped with `strip_prefix("@@ ")` applied inside the loop, so a later `diff --git` line
  aborted the scan. A modified file then reported "no baseline info" and drift had nothing to compare, which
  reads as a clean tree rather than as a parser that stopped early.
- An untracked citing file yields an empty `git diff`, which looks like "nothing changed". An absent baseline is
  not an unmodified baseline, and telling them apart needs `git cat-file -e HEAD:<path>`; a citing file that
  does not exist at the baseline is refused rather than assumed stable.
- Citing files spread over two repositories. Library sources resolved against the workspace repo, so the
  changed-line rule silently never fired for `arena.rs`, the file being inserted into.

Unicode dashes matter independently of all of this. `arena.rs:943–:954` with an en dash was previously truncated
at the first number, so the second coordinate in that range was invisible to the audit: it could not be reported
drifted, and it could not be repaired. The Linux corpus this tool reads is UTF-8 throughout, so recognising `–`
and `—` is parsing the input, not tolerating a stylistic preference.

Run the built binary from inside the library repository, as section 9 explains, or point `FIBMALLOC_REPO` at it:

```sh
cd rs-fibmalloc
../target/release/fib-citation-sam --shift fibmalloc-core/src/arena.rs            # plan; exits 1 if nothing moved
../target/release/fib-citation-sam --shift fibmalloc-core/src/arena.rs --apply    # write
FIBMALLOC_SHIFT_VERBOSE=1 ../target/release/fib-citation-sam --shift fibmalloc-core/src/arena.rs   # list skips
```

Two ordering facts are worth knowing before trusting the output:

- Commit the target before reading the drift report. `--drift HEAD` compares working-tree lines against baseline
  lines at the *same* number, so an uncommitted insertion makes every repaired coordinate report a delta while
  the citations are in fact correct. The measured sequence is 62 drift findings before the repair, 66 immediately
  after applying it with `arena.rs` still uncommitted, and 0 once the insertion was committed. The middle number is
  the one to understand: repairing a citation to its new line is what *makes* it disagree with a HEAD that does not
  have the insertion yet, so a shift that appears to increase drift has not failed.
- `--shift` and `--drift` are separate flags now. A drift report emitted in the same invocation that then rewrites
  the files describes the state the rewrite destroyed, which is how a gate ends up arguing with itself.

A shift is arithmetic and cannot see whether a citation still means what the prose claims. The note on
`parse_fn_sig` said the range 3846-3852 of `arena.rs` contains the doc comment quoting `temporal_key`'s
signature; the repair dutifully produced 3948-3954, which is equally wrong, because the range was executable code
at every baseline this file has had. The anchor check had been reporting that as an `AnchorMiss` all along and the
number was never the problem: the sentence needed the fence at `arena.rs:4193-4202`, which is the only place
`arena.rs` quotes the signature. Repoint such a citation by reading the prose against the target; the numeric
repair is the easy half and it is not evidence that the claim is true.

The audit figures are stated at the end of this section, from the committed tree. Before the repair the corpus was
66 files, 1815 clusters, 2556 coordinates, 455 anchor misses, 62 drift findings, 611 findings; section 11 recorded
1795 clusters, 2533 coordinates and 630 findings. Clusters and coordinates rose because `purge` and its tests added
commented code that cites upstream, and because these two sections name coordinates while explaining the repair.
Findings fell by 82, which decomposes exactly as the 62 drift findings going to zero plus 20 anchor misses resolved
by coordinates that moved onto lines actually holding their anchors or were repointed by hand. Every one of the 62
drift findings is this insertion: they cover 41 unique coordinates, and for each of them the line at HEAD and the
line 102 further down now are byte-identical. The 66 drift findings left immediately after the repair were not a
second class of error. Drift compares the worktree against a revision, so until the `arena.rs` insertion is itself
committed every repaired citation points at a line whose HEAD neighbour is still the pre-shift content; committing
the target dropped them to zero. The figures now measured from the committed tree are 66 files, 1827 clusters, 2577
coordinates, 435 anchor misses, drift 0, findings 529. Section 21 of the lane doc is six clusters and nine
coordinates of that rise and moved neither the miss count nor the finding count, which is the shape to want: prose
that cites only live coordinates adds coverage without adding findings. This document cites no coordinate the gate
objects to now. It cited three findings before the repair: one `arena.hpp` range whose quoted call was abbreviated,
not wrong, and one `arena.rs` coordinate that counted twice, an anchor miss for landing on the comment introducing
the evict and a drift for the line it had moved off, which the hand pass then widened to the statement.

The gate table in section 11 is the state before this work: the citation gate now reports 27 passed, 0 failed, 1
ignored. Eight tests were added between the table and here, three in this change: the two shift-repair tests
on a synthetic repository and the resolver test in section 13. The other five came from the drift and provenance
gates in commits before it.

## 13. Defect (fixed): the artefact gates reported "build one first" against a built tree

`repo::target_dir` located the build output by climbing a fixed three parents from `current_exe`, on the
assumption a test harness always sits at `<target>/<profile>/deps/<name>-<hash>`. That was true under `mitts`, which
exported `CARGO_TARGET_DIR` and so took the earlier branch and never ran the walk. It is not true under plain
`cargo test`, where the harness lands one level deeper, under `<target>/<profile>/build/<pkg>/<hash>/out/`. The
climb then stops inside the `build` tree, and the two artefact gates report:

```text
topology footprint gate: could not scan the rlib: no rlib found. Build one first, e.g. `cargo build -v --release`.
Looked in: .../target/release/build/release/libfibmalloc_core.rlib,
.../target/release/build/debug/libfibmalloc_core.rlib
```

against a tree that had just been built. The message is the problem more than the failure is: it is accurate about
its own search and wrong about the premise, and the first thing it tells a reader to do is something they already
did. Plain `cargo test` failed 7 of 13 disasm tests and 5 of 12 topology tests this way, while the same tests were
green under `mitts`, which is how the difference in driver was found at all. The fix made the walk depth-independent,
so cargo is the driver now and the earlier branch is no longer relied on.

The walk now climbs to the nearest ancestor holding `CACHEDIR.TAG`, the marker cargo writes at the root of every
target directory it manages. That is both the correct question and the depth-independent one. On this tree the
marked directories are `./target`, `rs-fibmalloc/target`, and `rs-fibmalloc/target/miri`; resolving to the miri
overlay when running from inside it is the intended behaviour, since that overlay is a target directory holding its
own rlibs.

`repo::target_dir_for` is public and takes a path rather than reading `current_exe` so the walk can be tested
against layouts the running harness is not in. `target_dir_walks_to_the_marker_at_either_depth_sam` builds both
layouts under a temp root, asserts the resolved directory is the one holding the marker, and then asserts against
the *rlib path* rather than a directory string, because a resolver that returns a plausible wrong directory is the
exact failure being prevented. Its negative case is a fixture with no marked ancestor, which must yield `None` so
callers fall back to their root-relative guess instead of trusting an unmarked tree.

Verified in the direction that matters: reverting the body to the original three-parent chain fails the new test on
the deep layout, with the reported directory being inside `release/build`. Both gates pass under plain
`cargo test --release` (the former-wrapper comparison at `--release` gave 13 and 12 tests respectively before the switch).

## Do not run `cargo fmt` in this repository

The tools crate is not rustfmt-clean and never has been: at `4c51222`, `cargo +nightly fmt --check` reports 416
diffs against a tree nobody edited. That is a property of how these files were written, not recent damage, and it
has a practical consequence that bit once already. A two-line comment edit to `src/citation.rs` run through
`cargo fmt` produced a 174-insertion, 51-deletion commit in which the actual change was about two lines out of
roughly 225. The reformat was real rustfmt output and would not have broken anything on its own, but a commit that
buries a claim change inside unrelated churn cannot be reviewed by reading its diff, and it destroys `git blame` on
every line it touches. The fix is to hand-wrap the lines you change and leave the rest of the file alone.

This differs from the `fibmalloc-core` crate, which is rustfmt-clean and gated on it: the main workspace runs
`cargo fmt --check` as a gate stage and reports clean. The two repositories have opposite rules, so which one you
are standing in matters before you reach for a formatter. If the tools repo is ever formatted deliberately, do it
as a commit that contains nothing else, so the mechanical change stays separable from the semantic ones.
