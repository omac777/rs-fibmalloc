# Arena config: the constants U1 needs, and where each came from

Closes the gaps listed in `docs-sam/fibmalloc-arena-plan-sam.md` section 2.3. This is the whole of
sub-unit U1's config dependency: after this, `arena.rs` has a name to read for every compile-time
value `arena.hpp` uses, except the ones recorded as open questions at the end.

Upstream is `/home/fedora/milkv-titan-f45-vibe-jcode/fibmalloc-upstream-sam` at `a7d1b67`. Every
file:line below was printed by `sed -n`/`grep -n`/`nl -ba` in this session against that tree; line
counts checked first with `wc -l` (`config_fib.hpp` 127 lines, `config_amd64.hpp` 266,
`arena.hpp` 1565). No value here is chosen by this port: each is either a `#ifndef` default read off
the header or the `#else` arm of an `#if defined` whose macro this build does not pass.

An earlier revision of this document carried a one-line-high error in its `fib_runs.hpp` coordinates, but
only in part of them, and the boundary turned out to be meaningful rather than arbitrary. Three citation
instances were wrong, all of them pointing into the block of `inline constexpr` lines at the head of the
header: `__fib_diagnostic` was given as `:16` in two places (the `DOCTOR` row above and the prose list in
§1), and it is defined at `:15`; `__fib_rz` was given as `:17` in the `REDZONE` row, and it is defined at
`:16`. Every citation at `:19` or later was already correct and was left alone: `:19-43`
(`__fib_classes_by_size`, which does begin at `:19`), `:52-59` and the standalone `:59` (the
`static_assert` and its message string), `:63-74` and `:76-77` (the general and specialised
`__fib_claims`), `:97` (the `claimed` member), `:115-116` (`__fib_lengths<true>` and its `requested`), and
`:143`. All of them were re-checked by printing the cited line with `sed -n 'Np'` against the upstream
tree, whose own HEAD (`git -C ../fibmalloc-upstream-sam rev-parse HEAD`) is still `a7d1b67`, the commit the
tables were written against, so no upstream shift explains the earlier numbers. The remaining files cited
here (`config_amd64.hpp`, `config_fib.hpp`, `arena.hpp`, `harden.hpp`, `fib_tree.hpp`, `mpsc_free.hpp`,
`config.hpp`) were re-printed the same way and agreed with their prose.

An intermediate revision of this paragraph asserted that the offset "applied to every citation in that
file". That generalisation was false, and saying so out loud matters more than the single line it started
from: shifting the nine citations that were already accurate along with the three that were genuinely wrong
would have introduced nine new defects while fixing three, and those new defects would have been harder to
spot than the original, because a document whose citations are uniformly one high *looks* self-consistent. The
real shape of the mistake is a copy or edit offset confined to one region of the source file. When an error
looks systematic, the systematic part is the claim to test, not the rule to apply.

## 1. Where the values come from

`config.hpp:27-35` picks the target profile: `ABCMALLOC_CONFIG_HEADER`, then `__ABC_AMD64`, then
`__ABC_EMBED`, then an `#else` that names `config_amd64.hpp` again. `config.hpp:37` then includes
`config_fib.hpp` unconditionally, after the profile. So the two headers have different jobs and the
rows below are grouped that way:

- `config_amd64.hpp` defines the `__default_*` switches. It is the profile this port follows, on the
  `#else` arm, exactly as the module comment in `fibmalloc-core/src/config.rs` records.
- `config_fib.hpp` defines the `__fib_*` provisioning values, and it *consumes* the `__default_*`
  names from the profile header, which is why it has to come second.

Two upstream defaults are architecture-conditional and one is derived rather than set. Those three
are called out in the Value column because they are not the simple "read the literal" case.

## 2. The twelve switches of `hot_enabled`

`arena.hpp:79-82` verbatim:

```cpp
static constexpr bool hot_enabled = !__fib_doctor && !__default_collect_stats && __default_per_class_free_cache
                                    && !__default_persistent_mode && !__default_launder && !__default_redzone && !__default_zero_on_alloc
                                    && !__default_zero_on_free && !__default_poison_on_free && !__default_full_on_free
                                    && !__default_sanitize && !__default_oom_enable;
```

Twelve terms, eleven negated. `__default_per_class_free_cache` is the only positive one. Ported as
`config::HOT_ENABLED`, one named const, not repeated inline at each use.

| C++ name | port name | upstream file:line | value | what it controls | layout impact |
|---|---|---|---|---|---|
| `__fib_doctor` | `DOCTOR` (existing) | `config_fib.hpp:108-112` | `false` (`true` only with `ABCMALLOC_DOCTOR_HELP`) | doctor instrumentation; sizes `__fib_diagnostic` (`fib_runs.hpp:15`) | no |
| `__default_collect_stats` | `COLLECT_STATS` | `config_amd64.hpp:204-208` | `false` (`#if defined(MICRON_ABC_STATS)`, never defined; only occurrence under `src/` is the `#if` itself at `:204`) | per-class counters read by the reporting API | no |
| `__default_per_class_free_cache` | `PER_CLASS_FREE_CACHE` | `config_amd64.hpp:96`, comment at `:95` | `true`, **derived**: `__default_persistent_mode ? false : true` | per-class caches of freed slots; backs `recent[]` (`arena.hpp:78`) | no |
| `__default_persistent_mode` | `PERSISTENT_MODE` | `config_amd64.hpp:36-40`, warning at `:35` | `false` (`true` only with `MICRON_ABC_PERSISTENT`) | grants keep their addresses after free | no |
| `__default_launder` | `LAUNDER` | `config_amd64.hpp:78-79` | `false` | "allow repeated grants at the same address" | no |
| `__default_redzone` | `REDZONE` (existing) | `config_amd64.hpp:228-232` | `false` (`MICRON_ABC_REDZONE` defaults false at `:229`) | canary either side of the grant; sizes `__fib_rz` (`fib_runs.hpp:16`) | **yes** |
| `__default_zero_on_alloc` | `ZERO_ON_ALLOC` | `config_amd64.hpp:192-195` (`MICRON_ABC_ZERO_ON_ALLOC` false at `:193`) | `false` | zero-fill every grant | no |
| `__default_zero_on_free` | `ZERO_ON_FREE` | `config_amd64.hpp:196-199` (`MICRON_ABC_ZERO_ON_FREE` false at `:197`) | `false` | zero-fill released bytes | **yes** |
| `__default_poison_on_free` | `POISON_ON_FREE` | `config_amd64.hpp:220-223` (`MICRON_ABC_POISON_ON_FREE` false at `:221`), comment `:224`, byte `:226` | `false` | fill released bytes with 0x7B to expose stale reads | **yes** |
| `__default_full_on_free` | `FULL_ON_FREE` | `config_amd64.hpp:200` | `false` | sweep the whole run on every release, instead of counting frees between sweeps (`:98-99`, interval `= 64` at `:100`) | **yes** |
| `__default_sanitize` | `SANITIZE` | `config_amd64.hpp:201`, fill byte `:202` | `false` | sanitising fills | no |
| `__default_oom_enable` | `OOM_ENABLE` | `config_amd64.hpp:158`, companion knobs `:159-162` | `false` | "samples system memory periodically" | no |

The layout-impact column answers "does turning this on change a struct's size?", which is the
question the task's rule uses to decide const vs cargo feature.

- `REDZONE` selects `__fib_lengths<__default_redzone>` as the member `__fib_run::lengths`
  (`fib_runs.hpp:143`); the true specialisation carries `u16 requested[128]` (`fib_runs.hpp:115-116`,
  256 bytes) where the general form (`:102-113`) is empty and `get` returns the caller's capacity
  argument (`:109-112`).
- `ZERO_ON_FREE`, `POISON_ON_FREE`, `FULL_ON_FREE` are the three terms of
  `__fib_claims<__default_zero_on_free || __default_poison_on_free || __default_full_on_free>`, the
  member `__fib_deferred::claimed` (`fib_runs.hpp:97`); the true specialisation carries
  `usize sizes[128]` (`fib_runs.hpp:76-77`, 1024 bytes). The general form (`:63-74`) is empty and
  its `get` returns 0 (`:72`).

None of the four is ported as a feature, because the merged tree already decided that way for
`REDZONE`: it is `pub const false` while `runs::Lengths` and `runs::Claims` model the erased
instantiation with the enabled form left in comments. `FULL_ON_FREE` follows that precedent rather
than overturning it. See Q3.

Eight of the twelve are read by `arena.hpp` **only** inside `hot_enabled` and nowhere else in the
file: `__default_zero_on_alloc`, `__default_zero_on_free`, `__default_poison_on_free`,
`__default_full_on_free`, `__default_sanitize`, `__default_oom_enable`, `__default_collect_stats`,
and `__fib_doctor` (verified per-name with `grep -n` over `src/arena.hpp`, excluding lines 79-82).
They are veto terms: their job in the arena is to switch the hot path off. Their positive behaviour
lives in other translation units, which is why the "what it controls" column cites those files
instead: `harden.hpp` for the zero/sanitize forms, `fib_runs.hpp:97` for the claims array, `oom.hpp`
for OOM sampling, `stats.hpp` for the counters, `fib_runs.hpp:15` for the doctor's header.
The remaining four have uses of their own in `arena.hpp`: `__default_persistent_mode` at `:149`,
`:336`, `:759`, `:789-794`, `:806`, `:1276`, `:1304`; `__default_launder` at `:807`, `:958`;
`__default_per_class_free_cache` at `:807`; `__default_redzone` at `:734`, `:844`, `:1195-1196`.

A thirteenth row sits outside the table on purpose, because it is not a term of `hot_enabled` yet is
ported here for the same lane's benefit (see Q2):

| C++ name | port name | upstream file:line | value | what it controls | layout impact |
|---|---|---|---|---|---|
| `__fib_subtree_reclaim` | `SUBTREE_RECLAIM` | `config_fib.hpp:85` from `FIBMALLOC_SUBTREE_RECLAIM`, default `0` at `:59-61`, asserted 0-or-1 at `:67` | `0` | lets a large rank reclaim an empty Fibonacci subtree when a live or protected run blocks reclaiming the whole window; read at `arena.hpp:283-284` inside `reclaim_for` | no |

## 3. The five provisioning values

| C++ name | port name | upstream file:line | value | what it controls | layout impact |
|---|---|---|---|---|---|
| `__fib_bytes_per_worker` | `BYTES_PER_WORKER` | `config_fib.hpp:81` from `FIBMALLOC_BYTES_PER_WORKER`, default `0` at `:46-48` | `0` | bytes of mapped capacity pre-provisioned per worker; feeds `initial_windows` (`arena.hpp:39`) and `__fib_provisioned` (`:90`) | no |
| `__fib_retain_bytes` | `RETAIN_BYTES` | `config_fib.hpp:82` from `FIBMALLOC_RETAIN_BYTES_PER_WORKER`, `:49-55` | `0`, **arch-conditional**: `24 MiB` under `__micron_arch_amd64` (`:50-51`), `0` otherwise (`:52-54`) | extra full windows a hot worker keeps instead of trimming; feeds `retain_budget` (`arena.hpp:40`) and `window_limit` (`:83`) | no |
| `__fib_hint_count` | `HINT_COUNT` | `config_fib.hpp:83` from `FIBMALLOC_RUN_HINT_COUNT`, default `256u` at `:62-64` | `256` | entries in the arena's direct-mapped page-to-run hint table (`arena.hpp:60-61`), indexed by `hint_index` (`:64-69`) | n/a (a size, not a switch: it is the length of `hints[]`) |
| `__fib_class_demand` | `CLASS_DEMAND` | `config_fib.hpp:87` from `FIBMALLOC_CLASS_DEMAND`, default `{ }` at `:70-74` | `[0usize; FIB_CLASSES]`, i.e. 129 zeros | slots to pre-provision per class, indexed by `granted bytes divided by` 32, `README.md:214` (upstream), example `{0, 1536, 512}` at `README.md:219` (upstream) | n/a (fixed length `FIB_CLASSES`; only the contents are the default) |
| `__fib_provisioned` | `PROVISIONED` | `config_fib.hpp:89-94` | `false`, **derived**: true if `__fib_bytes_per_worker` is nonzero or any `__fib_class_demand` entry is | selects `next_layout` 3 vs 0 (`arena.hpp:30`), the provisioned-class reclaim exclusion (`:235-236`), the demand fill loop (`:943`, `:946`) | no |

`CLASS_DEMAND`'s upstream default is the empty brace initialiser, which value-initialises every
element to zero. `[0; FIB_CLASSES]` is the literal Rust spelling of that same default, not a
substitute for a value that could not be found. The plan's expectation of a populated 129-entry
shape table (`fibmalloc-arena-plan-sam.md:273`) does not exist upstream: there is no nonzero table to
port, and `grep -rn FIBMALLOC_CLASS_DEMAND` over the whole checkout returns only `config_fib.hpp`,
`fib_runs.hpp:59` (in an assert message), and two `README.md` examples.

Three derived constants ride along, because `arena.hpp` computes them from the five above at class
scope and an implementer would otherwise re-derive them inline:

| port name | upstream | value | note |
|---|---|---|---|
| `INITIAL_WINDOWS` | `arena.hpp:39` | `1` | `bytes_per_worker ? 1 + (bytes_per_worker - 1) / (units * unit) : 1` |
| `RETAIN_BUDGET` | `arena.hpp:40` | `0` | a rename of `RETAIN_BYTES` |
| `WINDOW_LIMIT` | `arena.hpp:83` | `9` | `initial_windows + 8 + (hot_enabled ? retain_budget / (units * unit) : 0)`; the eight are unconditional |

In both formulas `__fib_units * __fib_unit` is `FIB_UNITS * FIB_UNIT` = 2,093,056, the usable span of a
window. It is **not** `SHEET_ALIGN` = 2,097,152. `fib_tree.hpp:17` defines
`__fib_units = (__fib_window_bytes - __fib_guard) / __fib_unit`, so the product gives the window back
*minus* its guard page (`config_fib.hpp:40`, and `FIB_GUARD` here at `config.rs`). An earlier draft of
this port divided by `SHEET_ALIGN` in both places. The error was invisible: the two denominators give
the same quotient at `RETAIN_BYTES` = 0, and also at the amd64 arm of 24 MiB (both give 12), and
`WINDOW_LIMIT` is 9 either way, so no test on the shipped values could tell them apart. They are not
identically equal. The first whole-megabyte budget where they part company is 511 MiB, because
`511 MiB = 511 * 4096 * 256 = (FIB_UNITS * FIB_UNIT) * 256` exactly while `SHEET_ALIGN * 255` is
510 MiB and `SHEET_ALIGN * 256` is 512 MiB. Both consts now use `FIB_UNITS * FIB_UNIT`, matching the
C++ term for term, and `window_limit_denominator_is_the_usable_span` asserts the divisor and the
divergence directly instead of relying on a quotient that happens to agree.

## 4. Checks added

Compile-time, in the existing `const _` style of `config.rs`:

- `HINT_COUNT > 0` and `HINT_COUNT & (HINT_COUNT - 1) == 0`, from `config_fib.hpp:68-69`. The mask
  matters: `hint_index` masks with `hint_count - 1` (`arena.hpp:68`), so a non-power-of-two silently
  aliases half the table.
- `CLASS_DEMAND.len() == FIB_CLASSES` and `CLASS_DEMAND[0] == 0`, from `fib_runs.hpp:52-59`
  (`:54` for class 0, `:56` for the shape-table arm, which needs `runs::CLASSES_BY_SIZE` and so
  cannot live below `topology` in the dependency order; see the same reasoning on `FIB_MAX_RUN`).
- `!(PERSISTENT_MODE && LAUNDER)` and `!(PERSISTENT_MODE && PER_CLASS_FREE_CACHE)`, from
  `config_amd64.hpp:185` and `:189`. The third assert at `:187` involves
  `__default_self_cleanup` (`config_amd64.hpp:183`), which is not one of the twelve and is not
  ported.
- `!(ZERO_ON_ALLOC && SANITIZE)` and `ZERO_ON_FREE + FULL_ON_FREE + POISON_ON_FREE <= 1`, from
  `harden.hpp:253` and `:257`.
- Each of the twelve pinned individually, so that flipping one names itself in the build error
  instead of only showing up as `HOT_ENABLED == false`, plus `HOT_ENABLED` itself and the
  collapses (`INITIAL_WINDOWS == 1`, `WINDOW_LIMIT == INITIAL_WINDOWS + 8`, `!PROVISIONED`).

Runtime, in `mod tests`: `hot_enabled_is_the_twelve_switch_conjunction` re-transcribes the upstream
expression term by term and also counts the negations, so a term dropped from the const fails rather
than quietly staying true; `provisioning_is_off_in_the_default_profile`;
`retention_budget_collapses_the_window_limit`.

Upstream's `config_fib.hpp:65` (`FIBMALLOC_RETAIN_BYTES_PER_WORKER` fits a `usize`) and `:66`
(`FIBMALLOC_RUN_BATCH` is 0 or 1) have no analogue and are not ported: the first is a range check on
a preprocessor token against a type this const already is, the second is enforced by `bool`. That is
recorded in a comment rather than papered over with a trivially-true assert. `:67`, on
`FIBMALLOC_SUBTREE_RECLAIM`, is skipped for the same `bool` reason.

Four tests are added here: `hot_enabled_is_the_twelve_switch_conjunction`,
`provisioning_is_off_in_the_default_profile`, `retention_budget_collapses_the_window_limit`, and
`window_limit_denominator_is_the_usable_span`. The last is the only one that checks the shape of a
transcribed expression rather than the value of a shipped constant, for the reason given in section 3.
The config module now holds nine tests in total, and the crate 106.

## 5. Gaps and open questions

These are written up rather than decided, per the scope limit on this lane.

### Q1: is `RETAIN_BYTES = 0` right for riscv64?

Not a missing value, an ambiguity in one that is there. `config_fib.hpp:49-55` puts 24 MiB behind
`__micron_arch_amd64` and zero behind the `#else`. RISC-V takes the zero arm as written, and
`README.md:229` (upstream) states the default that way: "24 MiB on amd64, zero elsewhere". So `0` is the
faithful port of upstream's arm.

But the arm's premise is x86 page geometry, and `README.md:223` (upstream) says the AArch64 case
exists purely because of that platform's 64 KiB system pages. On this board `PAGE_SIZE` is 4 KiB and
a window is 2 MiB with 511 usable pages, which is upstream's guarded-amd64 shape, not a constrained
one. A nonzero budget buys window retention that `arena.hpp:151`, `:197`, `:393` and `:156` actually use.
So the value is defensible either way and the choice is about retention policy, which belongs to the
arena lane, not to a config port. `RETAIN_BYTES = 0` is shipped; if U1 measures a benefit, the
change is one literal and `retention_budget_collapses_the_window_limit` is the test that fails and
documents the consequence.

### Q2: `__fib_subtree_reclaim` was a fourteenth switch. Now ported as `SUBTREE_RECLAIM`.

Section 2.3 enumerated `hot_enabled`' twelve, which is a narrower list than what `arena.rs` needs.
Sweeping every `__fib_`/`__default_`/`__class_` identifier `arena.hpp` reads (via
`grep -oE ... | sort | uniq -c`) turned up one compile-time switch outside the twelve that
`arena.hpp` actually branches on:

- `__fib_subtree_reclaim` (`config_fib.hpp:85`, from `FIBMALLOC_SUBTREE_RECLAIM`, default `0` at
  `:59-61`, asserted 0-or-1 at `:67`) is read at `arena.hpp:283` inside `reclaim_for`, as
  `if constexpr ( __fib_subtree_reclaim ) if ( reclaim_subtree(*w, rank) ) return true;`.
  `README.md:231` (upstream) describes it: "let a large rank request reclaim an empty Fibonacci subtree
  live or protected run prevents reclaiming the whole window."

This was first written up as a note for the arena lane to pick up. That was the wrong call once U3
was queued behind it: `arena.rs` cannot read a constant that does not exist, and having the
implementer lane reach into `config.rs` to add one breaks the ownership split that keeps the two
lanes from colliding. So `pub const SUBTREE_RECLAIM: bool = false;` is now in `config.rs`, with
those citations and a const assert pinning it off. It is a const rather than a cargo feature because
it selects no template specialisation and sizes no struct member, unlike `FULL_ON_FREE`: flipping it
discards one branch at `arena.hpp:283-284` and changes nothing downstream of that.

The same sweep found six more values that `arena.hpp` uses and `config.rs` does not have. None is in
section 2.3's list, none is needed by U1's first compile, and unlike `SUBTREE_RECLAIM` none is a
switch a queued sub-unit is blocked on, so all six stay documented rather than ported
speculatively:

| C++ name | upstream file:line | value |
|---|---|---|
| `__max_arenas` | `config_fib.hpp:78` from `:75-77` (`MICRON_ABC_MAX_ARENAS` defaulting to `FIBMALLOC_WORKERS`, `64` at `:43-45`) | `64` |
| `__fib_classes_by_size` | `fib_runs.hpp:19-43`; used at `arena.hpp:78`, `:443`, `:690`, `:835`, `:971` | shape table; already modelled as `runs::CLASSES_BY_SIZE` |
| `__default_magic_size` | `config_amd64.hpp:69` | `usize::MAX` |
| `__default_cache_step` | `config_amd64.hpp:76` | `768` |
| `__default_cache_size_factor` | `config_amd64.hpp:67` from `:61-63` | `1 << 13` |
| `__default_arena_page_buf` | `config_amd64.hpp:68` from `:64-66` | `512` |

(`__class_arena_internal` `config_amd64.hpp:42`, `__class_1mb` at `config_amd64.hpp:48` and
`:55`, `__class_gb` at `config_amd64.hpp:49` and `:56`, and `__alloc_limit` at
`config_amd64.hpp:57` sit in the same class-boundary block as the `CLASS_SMALL` /
`CLASS_MEDIUM` / `CLASS_LARGE` / `CLASS_HUGE` consts already in `config.rs`, and belong there if they
are ever read.)

`__fib_rank_count`, `__fib_ranks`, `__fib_layouts`, `__fib_lookup`, `__fib_topology`, `__fib_yields`,
`__remote_tombstone_size`, `__fib_map`/`__fib_back`/`__fib_unback`/`__fib_publish`/`__fib_unmap` and
`__fib_deferred` were also checked: none of them is defined in `config_fib.hpp`, so they are tree,
region, gate or `runs` types and are that lane's business, not a config gap.

### Q3: const vs cargo feature for the layout-impacting switches

Settled, and settled outside this document. `fibmalloc-arena-plan-sam.md` section 8.0 carries the
exhaustive inventory of `template<bool>` sites in `src/`, and the answer for both members is the one
`runs.rs` already implements: `pub struct Lengths;` (`runs.rs:217`) and `pub struct Claims;`
(`runs.rs:255`), zero-sized, asserted so at `runs_test.rs:119-120`, with the no-op `get`/`put` of the
erased instantiation (`runs.rs:225`, `:261`). Nothing for U1 to decide, no new field, no new feature.
`__fib_magazine<Batch>` stays a cargo feature because it is the other case: both arms are builds someone
might want. This document does not re-derive that.

What is added here is the byte-level evidence, because a delta reasoned from an array declaration is not
the same as a measured one. This probe was wrong twice before it was right, and both errors are worth
recording because nothing in the output would have hinted at either: it first inferred `__fib_tree`'s
size from the range where its members happen to be declared (`fib_tree.hpp:152-159`) instead of the
struct's extent (`:147-280`), and it first put `alignas(64)` on the `__fib_magazine<false>` transcription
by copying the padding habit of the queue next door. The second is checkable rather than arguable: a
`grep` for `alignas` over `src/` returns only `arena.hpp:61`, `mpsc_free.hpp:53/:58/:60/:61`,
`inspect.hpp:16/:22` and `tapi.hpp:37`, and `fib_runs.hpp:187-190` is not among them. Both were caught by
printing a number and going back to the header, not by reading harder. Numbers below come from
`probes-sam/layout-claims-sam.cpp` (C++23, `-O2 -Wall`, exit 0, 55 expectations met, verified by counting
`expect("` call sites and by the run itself), which is a
member-for-member transcription: **it proves what the transcription implies, not what upstream compiles
to**, since the micron headers are not vendored. Read the probe's header comment for which struct came
from where before quoting any figure.

| configuration | `__fib_deferred` | `__fib_run` | `__fib_direct` | `__fib_window` |
|---|---|---|---|---|
| shipped (all four false) | 56 | 280 | 128 | 149,560 |
| `REDZONE` only | 56 | 536 (+256) | 128 | 280,376 |
| any on-free flag only | 1,080 (+1,024) | 1,304 (+1,024) | 1,152 (+1,024) | 672,824 |
| both | 1,080 | 1,560 (+1,280) | 1,152 | 803,640 |

The deltas are the array sizes exactly, with no padding tax: `u16 requested[128]` is 256 bytes with
alignment 2, `usize sizes[128]` is 1,024 with alignment 8, and both land in members whose existing tail
padding absorbs the difference. `__fib_direct` embeds `__fib_deferred` by value (`fib_runs.hpp:313`) so
only the trio moves it; `__fib_window` holds `__fib_run runs[__fib_units]` (`:288`) so it multiplies the
per-run delta by 511. `probes-sam/hot-slot-sam.rs` measures the Rust side of the same four combinations
against the real crate types where it can (section B links `fibmalloc-core`, so `Lengths`,
`Claims`, `Deferred` at `runs.rs:236`, `Run` at `runs.rs:292`, and `Direct` at `runs.rs:555`
are not transcriptions) and against a mirror of `runs.rs:292` where it must,
with the mirror required to reproduce 280 before its deltas count. It returns +256/+1,024/+1,280 and
+130,816/+523,264/+654,080 for the window, identical to C++. Two shapes disagree with C++ by 8 bytes and
they go opposite ways, so they are reported as two observations rather than given one explanation:
`Direct` is 136 where C++ is 128, and that one is fully attributed, because widening `cache_bin` alone
from `unsigned` (`fib_runs.hpp:311`) to `usize` (`runs.rs:565`) reproduces 136 exactly in the C++
transcription; `Window` at `runs.rs:482` is
149,552 where C++ is 149,560, and widening `layout`/`live_objects` (`runs.rs:513`, `:516`) moves the C++
figure the wrong way, to 149,568. So the window gap is not attributable to any single field, and the
likely cause is that none of those structs carries `#[repr(C)]`, which leaves ordering and therefore
padding to the compiler. The C++ column is the layout fact; the Rust column is an observation.

### Q3a: the arena's own by-value members, measured after a wrong size reached a guard

The concrete case: `arena-wip-sam.rs:780-782`, the snapshot on `master`, carries

```rust
// `:48-53`: last_slot is {ptr, run, unsigned, bool}. With `unsigned` = 4 and the pointers at 8, C++
// layout gives 8+8+4+(pad 4 to align nothing further)=32.
assert!(size_of::<HotSlot>() == 32, "hot must be the C++ last_slot size or `:47` offsets drift");
```

over the struct at `arena-wip-sam.rs:405-416`, which is `#[repr(C)]` with `ptr: *mut u8`,
`run: Option<NonNull<Run>>`, `slot: u32`, `available: bool`. **24 is correct and 32 is wrong**, and the
comment argues against itself: its own terms sum to 21, and trailing padding rounds a size up to a
multiple of the alignment, which 24 already is. There is no fourth pad byte to find. The live
`arena.rs` in the `arena-impl` worktree already asserts 24, with a comment recording the same arithmetic
and the same diagnosis, so this is corrected in that lane's working copy and only the snapshot still has
the bad line. No line coordinate is given for it because that file is untracked there and its
numbering is not stable. Worth keeping the snapshot case anyway, because the failure mode it illustrates
is not about which number won: the snapshot's version was a `const _` block, so a wrong figure there is a
build error that reads as though upstream's layout had changed. Measured on the transcription of
`arena.hpp:48-53`:

```
sizeof(last_slot) = 24   alignof = 8
offsets: ptr=0 run=8 slot=16 available=20      (field sizes 8, 8, 4, 1; sum 21)
```

The Rust shape gives the same 24/8 whether `run` is `Option<NonNull<Run>>` or a bare `*mut Run`, and
also with the two small fields swapped (`probes-sam/hot-slot-sam.rs`, section A, which measures all four
spellings), because the null-pointer niche costs nothing here and the `bool` still lands in the hole
after `slot`. The lesson is not about `HotSlot`, it is that a layout assertion is a claim about the
target's ABI and belongs next to a computation someone can check, which is what the probe is for. The
`#[repr(C)]` matters more than the size does: without it the field order is the compiler's, so `slot` is
not promised an offset at all, and an FFI or byte-comparison use would read the wrong bytes while every
size assertion stayed green.

Other arena members, for the same reason (`arena.hpp` line numbers are the struct definitions):

| type | sizeof | alignof | note |
|---|---|---|---|
| `last_slot` (`:48-53`) | 24 | 8 | the disputed one |
| `run_hint` (`:55-58`) | 16 | 8 | `tag` at 0, `run` at 8 |
| `hints[256]` (`:61`) | 4,096 | 64 | see below |
| `__fib_region` (`fib_region.hpp:16-21`) | 40 | 8 | `bool[3]` tail-pads to 8 |
| `__fib_tree` (`fib_tree.hpp:147-280`) | 5,160 | 8 | links 4,092 + heads 32 + mask 2 + state 1,023 + 3 pad + `inventory` 8 |
| `__mpsc_free_queue<64>` (`mpsc_free.hpp:42-61`) | 4,224 | 64 | 66 cache lines; `mpsc.rs:546` asserts the same figure |
| `__arena` minus `last_temporal` | 40,704 | 64 | invariant to all four switches, because it holds runs/windows/directs/deferreds through pointers only (`arena.hpp:26-35`) |

`alignas(64)` on the hint array does two separable things, and only one of them costs bytes. It raises
the enclosing type's alignment from 8 to 64, which is what forces `__arena` itself to 64-byte alignment;
and that alignment then forces padding wherever the array does not already start on a line boundary: 56
bytes of leading pad after one preceding `usize`, and 56 more of trailing pad once a `u32` follows the
array (4,104 bare, 4,160 aligned). When the array is the whole object it adds nothing at all, 4,096
either way. It is per-object and not per-element: the elements stay packed at 16 bytes, four hints to a
cache line, rather than one hint padded to a line. Both the snapshot and the live `arena.rs` already have
this right: `arena-wip-sam.rs:187-191` works through exactly the trap, naming the per-element encoding as
"a 4x layout error that would pass a size test written against the wrong assumption", and
`arena-wip-sam.rs:776-777` asserts both the packed 4,096 and the alignment-64 wrapper.

`__arena` cannot be given a single honest figure, and the reason is now narrower than it used to be.
`arena.hpp:37` declares `chunk last_temporal[__fib_classes + __fib_rank_count + 1]{}`, i.e. 143
`micron::__chunk<byte>` values, and this probe is built against the vendored tree, which does not contain
micron. From the vendored source alone only its *uses* are visible: `mem.ptr` and `mem.len`
(`book.hpp:55-59`, `arena.hpp:840-843`), aggregate initialisation with exactly those two arguments
(`book.hpp:98`, `:363`), plus `zero()` and `invalid()` methods (`book.hpp:153`) - which bounds
`{ ptr, len }` at 16, `last_temporal` at 2,288, and `sizeof(__arena)` at 42,992.

That bound turned out to be exact, and an earlier revision of this paragraph and of the probe asserted that
micron existed nowhere on the host. That was false: `~/.jcode/scratch/fib-src-sam/micron-sam` declares
`template<typename T = byte> struct alignas(16) __chunk { T *ptr; usize len; }` at `kmemory.hpp:22`, and
`probes-sam/chunk-layout-sam.cpp` measures it with six `static_assert`s at `:38-49` -
sizeof 16, alignof 16, `offsetof(ptr)` 0, `offsetof(len)` 8, `sizeof(chunk[143])` 2,288, and
`alignof(chunk[143])` 16 - passing for both `x86_64-linux-gnu` and `aarch64-linux-gnu`.

The checkout that measurement reads lives in scratch, which is disposable, so its provenance is recorded here
rather than left implicit. Its HEAD is `e9d603dae6c27f52ae223e9c85fdaf2657fd4b0f`, and
`README.md:66` (upstream) names exactly that commit: "The installer uses micron 1.10.2 ... from a
sibling `../micron` repository when it contains that commit. Otherwise it fetches the commit over HTTPS." The
clone's remote is the same `rfgplk` organisation as fibmalloc's own, and its `src/version.hpp:14` sets
`MICRON_ABI = 9`, which is the value `version.hpp:47` (upstream) asserts at compile time. So it
is the officially pinned dependency, and recovering it after a scratch wipe is supported rather than a
reconstruction:

```sh
git clone https://github.com/rfgplk/micron.cpp.git "$JCODE_SCRATCH_DIR/micron-pin-sam"
git -C "$JCODE_SCRATCH_DIR/micron-pin-sam" checkout e9d603dae6c27f52ae223e9c85fdaf2657fd4b0f
clang++ -target x86_64-linux-gnu  -std=c++23 -fsyntax-only \
  -I "$JCODE_SCRATCH_DIR/micron-pin-sam/src" probes-sam/chunk-layout-sam.cpp
```

The bound is therefore a *measurement on LP64*, and it is still not a board result:
micron will not compile for riscv64 at all, because `bits/__arch.hpp` has no RISC-V arm and falls through to
`#error "Unsupported architecture"` at `:65` (reproduced, not assumed). So `Chunk` carries
`#[repr(C, align(16))]`, and the reason for the `align(16)` is worth stating carefully because the lane's
report got the conclusion right with a wrong mechanism. It said a bare `repr(C)` "would pack the 143-entry
array where C++ reserves padding". Measured, that is false: `size_of::<Chunk>()` is 16 both ways and
`size_of::<[Chunk; 143]>()` is 2,288 both ways, because 16 is already an exact multiple of 8 so there is
nothing to compress. What actually differs is `align_of` (8 against 16), and it only shows up because something
precedes the array. Upstream has `__fib_region spare` at `arena.hpp:36` immediately before
`chunk last_temporal[...]` at `:37`, and that pairing is what makes the align load-bearing - transcribed in
`probes-sam/chunk-pad-sam.cpp`, whose real `__fib_region` (`fib_region.hpp:16-21`: two pointers, two `usize`,
three `bool`, so size 40 / align 8) sits ahead of a 143-element array:

```
chunk8  size=16 align=8  | offset(last)=40  whole=2336
chunk16 size=16 align=16 | offset(last)=48  whole=2352
```

So the honest magnitude is **8 bytes of offset**, not zero and not 2,288: with `alignas(16)` the array starts at
48 and everything after `last_temporal` shifts with it. `#[repr(C, align(16))]` is therefore the faithful
transcription and the conclusion holds on a correct reason. The test asserts
`align_of::<Chunk>() == 16` directly rather than deriving it from a size. The probe still omits the member
rather than including a micron header, because adding one would make it unbuildable on exactly the target the
port runs on.

How to reproduce both halves, since the numbers above are only as good as the transcription they came
from:

```sh
g++ -std=c++23 -O2 -Wall -o /tmp/layout-sam probes-sam/layout-claims-sam.cpp && /tmp/layout-sam
cargo build --offline
rustc -O --edition 2021 --extern fibmalloc_core=target/debug/deps/libfibmalloc_core.rlib \
      -L target/debug/deps -o /tmp/hot-slot-sam probes-sam/hot-slot-sam.rs && /tmp/hot-slot-sam
```

From the repo root, and the build has to come first: `--extern` wants the unhashed rlib cargo leaves in
`target/debug/deps`, with `-L` so libc's transitive dependency resolves.

Both exit nonzero when a figure stops matching what this document records, so they double as regression
checks on the prose rather than one-off notes.

### Not a gap: nothing was invented

Every value in the tables above resolves to a literal in a header this session opened. There was no
constant in section 2.3's list whose value could not be found. The one item that looked like it
might be a missing table (`CLASS_DEMAND`) turns out to have an empty default, which is stated in
section 3 rather than filled in with a plausible-looking shape table.
