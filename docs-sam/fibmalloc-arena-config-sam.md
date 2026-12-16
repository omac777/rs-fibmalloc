# Arena config: the constants U1 needs, and where each came from

Closes the gaps listed in `docs-sam/fibmalloc-arena-plan-sam.md` section 2.3. This is the whole of
sub-unit U1's config dependency: after this, `arena.rs` has a name to read for every compile-time
value `arena.hpp` uses, except the ones recorded as open questions at the end.

Upstream is `/home/fedora/milkv-titan-f45-vibe-jcode/fibmalloc-upstream-sam` at `a7d1b67`. Every
file:line below was printed by `sed -n`/`grep -n`/`nl -ba` in this session against that tree; line
counts checked first with `wc -l` (`config_fib.hpp` 127 lines, `config_amd64.hpp` 266,
`arena.hpp` 1565). No value here is chosen by this port: each is either a `#ifndef` default read off
the header or the `#else` arm of an `#if defined` whose macro this build does not pass.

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
| `__fib_doctor` | `DOCTOR` (existing) | `config_fib.hpp:108-112` | `false` (`true` only with `ABCMALLOC_DOCTOR_HELP`) | doctor instrumentation; sizes `__fib_diagnostic` (`fib_runs.hpp:16`) | no |
| `__default_collect_stats` | `COLLECT_STATS` | `config_amd64.hpp:204-208` | `false` (`#if defined(MICRON_ABC_STATS)`, never defined; only occurrence under `src/` is the `#if` itself at `:204`) | per-class counters read by the reporting API | no |
| `__default_per_class_free_cache` | `PER_CLASS_FREE_CACHE` | `config_amd64.hpp:96`, comment at `:95` | `true`, **derived**: `__default_persistent_mode ? false : true` | per-class caches of freed slots; backs `recent[]` (`arena.hpp:78`) | no |
| `__default_persistent_mode` | `PERSISTENT_MODE` | `config_amd64.hpp:36-40`, warning at `:35` | `false` (`true` only with `MICRON_ABC_PERSISTENT`) | grants keep their addresses after free | no |
| `__default_launder` | `LAUNDER` | `config_amd64.hpp:78-79` | `false` | "allow repeated grants at the same address" | no |
| `__default_redzone` | `REDZONE` (existing) | `config_amd64.hpp:228-232` | `false` (`MICRON_ABC_REDZONE` defaults false at `:229`) | canary either side of the grant; sizes `__fib_rz` (`fib_runs.hpp:17`) | **yes** |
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
  256 bytes) where the false one is empty.
- `ZERO_ON_FREE`, `POISON_ON_FREE`, `FULL_ON_FREE` are the three terms of
  `__fib_claims<__default_zero_on_free || __default_poison_on_free || __default_full_on_free>`, the
  member `__fib_deferred::claimed` (`fib_runs.hpp:97`); the true specialisation carries
  `usize sizes[128]` (`fib_runs.hpp:76-77`, 1024 bytes). The general form (`fib_runs.hpp:63-74`) is
  empty.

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
for OOM sampling, `stats.hpp` for the counters, `fib_runs.hpp:16` for the doctor's header.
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
| `__fib_class_demand` | `CLASS_DEMAND` | `config_fib.hpp:87` from `FIBMALLOC_CLASS_DEMAND`, default `{ }` at `:70-74` | `[0usize; FIB_CLASSES]`, i.e. 129 zeros | slots to pre-provision per class, indexed by granted bytes / 32 (`README.md:214`, example `{0, 1536, 512}` at `README.md:219`) | n/a (fixed length `FIB_CLASSES`; only the contents are the default) |
| `__fib_provisioned` | `PROVISIONED` | `config_fib.hpp:89-94` | `false`, **derived**: true if `__fib_bytes_per_worker` is nonzero or any `__fib_class_demand` entry is | selects `next_layout` 3 vs 0 (`arena.hpp:30`), the provisioned-class reclaim exclusion (`:235-236`), the demand fill loop (`:943`, `:946`) | no |

`CLASS_DEMAND`'s upstream default is the empty brace initialiser, which value-initialises every
element to zero. `[0; FIB_CLASSES]` is the literal Rust spelling of that same default, not a
substitute for a value that could not be found. The plan's expectation of a populated 129-entry
shape table (`fibmalloc-arena-plan-sam.md:256`) does not exist upstream: there is no nonzero table to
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
`README.md:229` states the default that way: "24 MiB on amd64, zero elsewhere". So `0` is the
faithful port of upstream's arm.

But the arm's premise is x86 page geometry, and `README.md:223` says the AArch64 case exists purely
because of that platform's 64 KiB system pages. On this board `PAGE_SIZE` is 4 KiB and a window is
2 MiB with 511 usable pages, which is upstream's guarded-amd64 shape, not a constrained one. A
nonzero budget buys window retention that `arena.hpp:151`, `:197`, `:393` and `:156` actually use.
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
  `README.md:231` describes it: "let a large rank request reclaim an empty Fibonacci subtree when a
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

(`__class_arena_internal` `config_amd64.hpp:42`, `__class_1mb` `:48`/`:55`, `__class_gb`
`:49`/`:56` and `__alloc_limit` `:57` sit in the same class-boundary block as the `CLASS_SMALL` /
`CLASS_MEDIUM` / `CLASS_LARGE` / `CLASS_HUGE` consts already in `config.rs`, and belong there if they
are ever read.)

`__fib_rank_count`, `__fib_ranks`, `__fib_layouts`, `__fib_lookup`, `__fib_topology`, `__fib_yields`,
`__remote_tombstone_size`, `__fib_map`/`__fib_back`/`__fib_unback`/`__fib_publish`/`__fib_unmap` and
`__fib_deferred` were also checked: none of them is defined in `config_fib.hpp`, so they are tree,
region, gate or `runs` types and are that lane's business, not a config gap.

### Q3: const vs cargo feature for the layout-impacting switches

`REDZONE` and the on-free trio (`ZERO_ON_FREE`, `POISON_ON_FREE`, `FULL_ON_FREE`) each change a
struct's size through a template argument, and the task's rule is that such a switch wants a cargo
feature. All three of the on-free ones are `pub const false`, because that is the pre-existing
decision for `REDZONE` and the merged `runs.rs` models the erased instantiation for both `Lengths`
and `Claims`.

Keeping them consts is the coherent option in this lane: a feature for `full-on-free` alone would
make one of three cooperating flags configurable while the other two stayed consts, and
`harden.hpp:257` makes them mutually exclusive, so no single feature is meaningful in isolation.
Converting all three is a `runs.rs` change (giving `Claims` a real array under a feature, and the
same for `Lengths` and `REDZONE`), which the implementer lane owns. Flagged for that decision rather
than made here. `DOCTOR` is listed as layout-impact "no" above because it only moves
`__fib_diagnostic` and hence `__fib_head`, a byte offset rather than a struct member; that offset is
already read by the ABI layer through `FIB_HEAD`.

### Not a gap: nothing was invented

Every value in the tables above resolves to a literal in a header this session opened. There was no
constant in section 2.3's list whose value could not be found. The one item that looked like it
might be a missing table (`CLASS_DEMAND`) turns out to have an empty default, which is stated in
section 3 rather than filled in with a plausible-looking shape table.
