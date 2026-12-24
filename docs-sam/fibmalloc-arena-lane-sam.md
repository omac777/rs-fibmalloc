# Phase 4 arena lane: U1-U5 build notes

Purpose: the decisions and corrections the arena implementation lane needs before it can
transcribe `arena.hpp` into `arena.rs`. This document does not restate `fibmalloc-arena-plan-sam.md`;
it records what changed since that plan was audited, and what the plan could not have seen because it
was built from the §2.1 line ranges rather than from the call graph inside them.

Every C++ coordinate here was re-read from `fibmalloc-upstream-sam/src/arena.hpp` (1565 lines,
`wc -l` verified) in this session, not copied from a table. The lane rule in the plan §11 ("every
line number quoted into `arena.rs` comments must be re-verified against the header") is applied to
this document's own claims first.

## 1. Blocker status, and what is settled

U1 cannot compile until `config.rs` carries the §2.3 constants. That is the `phase4-arena-config`
lane (`bug`), still uncommitted at `arena-config-sam` as of this writing (301 insertions to
`config.rs`, plus an untracked `docs-sam/fibmalloc-arena-config-sam.md`, on branch tip `fe09da1`
which is an ancestor of master `c23824c`, so the merge is a fast-forward). `phase4-arena` therefore
branches from **that** commit, not from `c23824c`.

The comment above `Owner` at `4ee4345^` anticipated this lane wrongly. `region::Owner` is
`NonNull<c_void>` and that comment formerly read "phase 4 repoints the alias at the real type and nothing else
changes", from which this doc concluded that U1's `Arena` must be reachable through `region::Owner` without
editing `region.rs`. The commit is cited instead of a line number because those lines have since been
rewritten; a line number into this repository's own sources is not a durable address.
That conclusion was rejected, and the reason matters: it is not that a repoint is impossible. It compiles.
`arena.rs` importing `crate::region::Region` while `region.rs` names `crate::arena::Arena` is not a cycle in
Rust, because modules are not compilation units, which I confirmed by building that exact pair. The repoint
is unwanted on its merits: nothing dereferences the handle, `__fib_unback` does not read `owner`, and all nine
upstream reads of it are identity comparisons (`arena.hpp:719`, `:1134`, `:1159`, `:1264`, `:1310`, `:1340`,
`:1388`, `:1511`, `:1521`), so a type buys precision nobody uses while forcing every construction site to name
one. `NonNull<c_void>` is the faithful port of a forward-declared `__arena *`. What U1 actually needed from
`region.rs` was visibility on `map` and `unmap`, since `arena.hpp:93`, `:875`, `:880` and `:885` call them
directly; that is `pub(crate)` now.

## 2. Sub-unit order correction (U3 has a dependency cycle the plan's table does not show)

Plan §8 claims the ordering property "sequenced so each sub-unit compiles and is testable before the
next starts, and so no sub-unit needs a function from a later one". For U1 and U2 that holds. For U3
it is false, and the evidence is three call sites:

| caller (U3) | line | callee | planned sub-unit |
|---|---|---|---|
| `reclaim_subtree` | `arena.hpp:264` | `evict<false>(w, node.start, end)` | U10 |
| `reclaim_for` | `arena.hpp:287` | `evict(*w)` | U10 |
| `reclaim_subtree`, `reclaim_for`, `reserve_run` | `:266`, `:289`, `:308` | `release_run` | U4 |

`release_run` (`arena.hpp:401`-`arena.hpp:431`) is a second-order problem because it pulls in three
helpers, but they are not all U1's. `hint_index` (`arena.hpp:64`) and `remember_hint`
(`arena.hpp:72`) are U1 and already shipped in `arena.rs`. `unlink_run` is not: it is one of U3a's own
four operations (item 3 below), called at `arena.hpp:418`, so that edge is intra-U3 and is satisfied
by the U3a-before-U3b order rather than by U1. `release_run` also reaches
`account(tier_bytes[r.tier], …)` at `arena.hpp:428`, which forces `tier_bytes: [AtomicUsize; 5]` to
exist already. That part U1 does satisfy.

*Corrected after merge. The first version of this paragraph cited the `unlink_run` call as `:417` and
filed it among U1's helpers. `arena.hpp:417` is `if ( r.cls && vacant[r.cls] == &r ) vacant[r.cls] =
nullptr;`; the call is the next line. Measured, not inferred.*

The real obstruction is `evict`. It is a template (`template <bool Whole>` — `:1221` is the body, the
declaration with `Whole` sits just above it) and its body reaches **two fields U1 has but U3 has no
business initialising**: the whole `recent[]` magazine array (`for ( auto &m : recent ) m.evict(inside);`
at `:1237`) and every `hints[]` entry (`:1235` clears all of them when `hot_enabled && Whole`). It
also consumes `hot` (`:1227-1233`) and `last_temporal` (`:1254-1256`).

So U3 as scoped cannot build, and cannot be tested either: plan §9.2's list-invariant test drives
`list_run`/`unlink_run`/`park`, which is fine, but `reserve_run`'s observable behaviour (it takes a
run) requires `release_run`, and `reclaim_for` requires `evict`.

**Recommended sequencing**, which keeps the plan's "each sub-unit compiles before the next" rule
instead of breaking it:

1. **U1** unchanged (types, layout, hint table, consts). Needs no function from any later sub-unit;
   verified against the callee scan below.
2. **U2** unchanged (accounting + window provisioning: `drop_spare`, `account`, `sync_ranks`,
   `prepare_window`, `advance_window`, `untrack_window`, `discard_window`). Its internal closure holds:
   `advance_window` → `prepare_window` (`:365`), and `discard_window` →
   `untrack_window` (`:380`). Nothing in U2 reaches U3+.
3. **U3a**: the four pure/leaf list operations `unlink_run`, `list_run`, `can_reclaim`, `park` —
   plus the U1 fields they need. `parked[]`, `parked_count[]`, `active[]`, `r.listed`, `r.cls`,
   `r.rank`. `can_reclaim` reads `quarantined[]` (`:232`) and calls `r.has(slot)` (`:241`), both U1
   storage, no later functions. This is the set §9.2's test actually needs.
4. **U3b**: `release_run`, `evict`, `take_parked` moved *up* from U4/U10 into this lane's scope, then
   `reclaim_subtree`, `reclaim_for`, `reserve_run` close. `take_parked` (`:536`) has to come with
   them because it is the only consumer of a parked run and it calls `r.set` (`:542`) and `spill_hot`
   (`:545`).
   - `spill_hot` (`:462-467`) is itself one line deep: it calls `store_slot` (`:466`), which is U4.
     Two honest options: pull `store_slot`/`vacate_slot` too (they are 8 and 12 lines, closing the
     chain since `vacate_slot` → `release_run` + `list_run`, both then present), or omit the
     `if ( hot.available ) spill_hot();` arm at `:545` behind a named `TODO(U4)` that §9.11's marker
     rule covers. The first is preferred: `store_slot` → `recent[magazine].put` and
     `Magazine::put` is already shipped in `runs.rs:677`, so it is a call into existing code rather
     than new state.

That is the whole reordering. It keeps every later sub-unit's scope intact, and it means the merge
order for this lane is U1, U2, U3(+the promoted `evict`/`release_run`/`take_parked`), U4…

### 2.1 Callee scan that produced the table above

The U3 ranges (`:207-339`, `:536-559`) call exactly these arena members, counted with
`sed -n '207,339p;536,559p' arena.hpp | grep -oE "[a-z_][a-z_0-9]*\(" | sort | uniq -c`:

`release_run` ×3, `can_reclaim` ×3, `reclaim_subtree` ×2, `reclaim_for` ×2, `evict` ×1,
`unlink_run` ×1, `take_parked` ×1, `spill_hot` ×1, plus U2's `sync_ranks`, `prepare_window`,
`advance_window`, `account`, and `runs.rs`'s `has`, `set`, `take`. `usize(`, `take(` and
`countr_zero(` are casts / `FibTree::take` / bit intrinsics, not arena members.

**Two limits of that scan, both of which I read as facts the first time.**

1. *The counts mix definitions with calls.* The ranges are where these operations live, so a name can
   appear only because it is being defined there, which says nothing about what U3 consumes. Sorting
   the same output by role, each line checked against `arena.hpp`:

   | member | in-range hits | definitions | calls |
   |---|---|---|---|
   | `unlink_run` | 1 | `arena.hpp:207` | none |
   | `list_run` | 1 | `arena.hpp:220` | none |
   | `park` | 1 | `arena.hpp:552` | none |
   | `take_parked` | 1 | `arena.hpp:536` | none |
   | `reserve_run` | 1 | `arena.hpp:296` | none |
   | `reclaim_subtree` | 2 | `arena.hpp:247` | `arena.hpp:284` |
   | `reclaim_for` | 2 | `arena.hpp:276` | `arena.hpp:313` |
   | `can_reclaim` | 3 | `arena.hpp:229` | `arena.hpp:263`, `arena.hpp:282` |
   | `release_run` | 3 | none | `arena.hpp:266`, `arena.hpp:289`, `arena.hpp:308` |
   | `spill_hot` | 1 | none | `arena.hpp:545` |

   So `unlink_run`, `list_run`, `park` and `take_parked` are *outputs* of these ranges, not
   dependencies of them. An earlier draft of this section filed `list_run` and `park` under U1, which
   contradicts item 3 of §2, where they are listed as two of U3a's four operations, and
   contradicts the tree: neither has a definition in `arena.rs` before U3a. That draft also listed
   `hint_index` as a U3 callee, but `hint_index` appears **zero** times in the U3 ranges. It came from
   the `release_run` discussion, not from the scan.

2. *The regex is blind to template calls with explicit arguments.* `evict` is reported ×1 but is
   called twice in range. `evict(*w)` at `arena.hpp:287` matches; `evict<false>(w, node.start, end)`
   at `arena.hpp:264` does not, because `[a-z_][a-z_0-9]*\(` cannot cross the `<false>`. The §2 table
   already lists both sites from reading the source, so the ranges have two `evict` callers, not one.
   The count is not merely off by one: the tool silently drops a whole call syntax, so the words
   "nothing else" at the end of a `grep -oE` sweep are only as trustworthy as that expression. For
   `evict` the conclusion survived because the table was written from the source rather than the
   scan, which was luck.

## 3. U1 field decisions not settled by the plan

Each row was checked against the header text and against our side's actual type.

| field | decision | why |
|---|---|---|
| `windows`, `standby`, `ranks[]`, `idle_window` (`:26-27`, `:35`) | `Option<NonNull<runs::Window>>` | plan §2.2; `runs::Window` exists (`runs.rs:482`) and is `Debug`, not `Copy` |
| `inventory[]` (`:28`) | reuse `tree::Inventory` (`tree.rs:41`) | it *is* `[usize; RANK_COUNT]`; re-declaring the array in arena.rs would fork the type `FibTree::track`/`take`/`release` take as an argument |
| `rank_mask` (`:29`) | `u16` | `FibTree::mask()` returns `u16` (`tree.rs:111`). C++ declares `unsigned`, but `sync_ranks` only ever sets bits below `__fib_rank_count` = 13, so 16 bits is lossless and keeps the two types identical without a cast at every `tree.mask()` handoff |
| `next_layout` (`:30`) | `usize`, seeded `PROVISIONED ? 3 : 0` | indexes `topology::LAYOUTS: [FibLayout; 4]` (`topology.rs:425`); `usize` avoids a cast at every index and matches `Window::layout: usize` (`runs.rs:513`) |
| `parked_count[]` (`:32`) | `[usize; RANK_COUNT]` | `usize` to match `parked_count[rank]`'s decrement/compare against `2` and the §9.2 length assertion; C++ uses `unsigned` but the value is a list length |
| run-head arrays (`:33`) | `active`/`vacant`: `[Option<NonNull<Run>>; FIB_CLASSES]`; `parked`/`quarantined`: `[Option<NonNull<Run>>; RANK_COUNT]` | `FIB_CLASSES` = 129 (`config.rs:167`), `RANK_COUNT` = 13 (`topology.rs:218`) |
| direct lists (`:34`) | `Option<NonNull<runs::Direct>>` ×3 + `[Option<NonNull<Direct>>; usize::BITS as usize]` | `direct_cache` is 64 bins on riscv64 (`sizeof(usize)*8`, `:34`); `runs::Direct` exists (`runs.rs:555`) |
| `spare` (`:36`) | `region::Region` | `runs::Window` embeds `region: Region`, so `static_cast<__fib_region &>(*w) = spare` at `:157`/`:389` becomes `w.region = spare` |
| `last_temporal[]` (`:37`) | needs a `Chunk` type — **not yet defined anywhere in the crate** | see §3.1 |
| counters (`:38`) | `mapped_bytes`/`free_pages`/`tier_bytes: [AtomicUsize; 5]` atomic, **`window_count` plain `usize`** | ordering audit §4 verdict, and it explicitly warns "the fields on line 38 is not the same set as the fields that need atomics" |
| `initial_windows`, `retain_budget`, `hot_enabled`, `window_limit` (`:39`, `:40`, `:79-83`) | re-export of the config lane's consts, not arena-local consts | they are pure arithmetic over config values; duplicating the formula in arena.rs is how a `hot_enabled` edit gets missed |
| `retained_bytes` (`:41`) | plain `usize` | ordering audit §4 / plan §10 item 4: the three sites `:152`, `:198`, `:394` are all owner-gated, no foreign reader |
| `provisioned`, `populate_write`, `temporal_used` (`:42`) | plain `bool` | owner-only. `populate_write` starts `true` (`{ true }`, `:42`), not `false` |
| `hint_class{1}`, `hint_filled{}` (`:43-44`) | `u32`/`usize` | boot-only (`:942-:948`), and `hint_class` is an index into `__fib_class_demand` |
| `cadence`, `remote_polls{1}` (`:46`) | `u32` | U12 state; declared in U1 because the struct layout is U1's deliverable |
| `hot` (`:48-53`) | `#[derive(Copy, Clone)] struct HotSlot { ptr: *mut u8, run: Option<NonNull<Run>>, slot: u32, available: bool }`, value-init | C++ assigns `hot = {}` at `:402` (in `release_run`, U3b) and `:544`, so it must be `Copy` or the reset becomes a field-by-field clear |
| `hints[]` (`:55-61`) | `#[repr(align(64))] [RunHint; HINT_COUNT]`, `RunHint { tag: usize, run: Option<NonNull<Run>> }` | `alignas(64)` is upstream's; `tag` is `uintptr_t` (`:56`), and tag 0 marks empty. `remember_hint` stores `page + 1` (`:75`) so a real tag is never 0 |
| `recent[]` (`:78`) | `[runs::Magazine; runs::CLASS_MAGAZINES]` | `CLASS_MAGAZINES` = 25 (`runs.rs:102`); `Magazine` is the feature-selected alias (`runs.rs:649`/`:652`), so the arena inherits `StackMagazine` in the shipped profile |
| `inbox`, `pending`, `overflow_lock`, `overflow_head`/`tail` (`:84-87`) | `MpscFreeQueue<64>`, `AtomicUsize`, `sync::SpinLock`, `Option<NonNull<runs::Deferred>>` | plan §2.2; capacity 64 comes from `arena.hpp:84` itself |
| `__gate` (`:859`) | `gate::Gate`, `Gate::new()` (`gate.rs:163`) | it is declared *after* the methods in C++; in Rust it belongs near the top of the field list, with the ordering decision recorded |

### 3.1 `chunk` is missing and U1 owns it

`arena.hpp:25` is `using chunk = micron::__chunk<byte>;` and `:37` declares
`chunk last_temporal[__fib_classes + __fib_rank_count + 1]{} = [143]` entries. `grep -rn "struct __chunk"`
finds nothing in the vendored tree (the definition lives in micron's `memory/allocation/kmemory.hpp:22`,
which is not vendored), so the shape comes from the dependency audit: `fibmalloc-micron-dependency-sam.md`
§row 20 gives `alignas(16) __chunk<T>{ptr,len}` and the measured size/align table at `:472` gives
**`sizeof == 16`, `alignof == 16`**, with the porting recommendation "`(NonNull<u8>, usize)` or
`#[repr(C,align(16))] struct Chunk`".

No `Chunk` type exists in `fibmalloc-core` today (`grep -rnE "struct Chunk|pub type Chunk"` returns
nothing). A tuple cannot carry the 16-byte alignment, and `last_temporal` is 143 entries where the
alignment is part of the layout claim phase 7's inspector will check. So U1 defines

```rust
/// `micron::__chunk<byte>` (`kmemory.hpp:22`, 16 bytes / align 16; measured in
/// `fibmalloc-micron-dependency-sam.md:472`). Aliased as `chunk` at `arena.hpp:25`.
#[repr(C, align(16))]
pub struct Chunk { pub ptr: *mut u8, pub len: usize }
```

and pins `size_of::<Chunk>() == 16` and `align_of::<Chunk>() == 16` in the layout test, so the claim
is checked rather than asserted in a comment. Placement is a U1 decision to raise with the coordinator:
`arena.rs` is where it is used, `va.rs` is where a chunk-shaped grant conceptually lives.

### 3.2 Two config values U1 needs that are in neither §2.3 nor the config lane's list

`prepare_window` reads `__fib_layouts[next_layout].max_rank` (`:147`) and `.pages` (`:150`), and
`advance_window` reads `__fib_layouts[...].pages` (`:353`). Those exist as `topology::LAYOUTS`. The
two that do not exist in `config.rs` at all, and are not in §2.3's fifteen:

- `__default_persistent_mode` — `prepare_window:151` and `reserve_run:337` branch on it. It **is** in
  the config lane's uncommitted diff as `PERSISTENT_MODE`, so this one is covered; recorded here only
  so U1's reviewer sees it is a *use* site, not just a `hot_enabled` input.
- `__system_pagesize` — `prepare_window:168-173` (the `madvise` granularity) and `:150`'s unit
  arithmetic. Our side has `config::PAGE_SIZE` (`config.rs:22`, `FIB_UNIT = PAGE_SIZE`) and
  `region`'s own page-size handling, so this resolves to `config::PAGE_SIZE`. Worth naming because
  the micron audit (`:141`) says micron's `page_size` is a compile-time constant while the port reads
  `sysconf`, and `prepare_window` is one of the two places that actually cares.

## 4. §6 loop hazards that land in this lane (U1-U3)

Plan §6 lists five progress hazards; three are in U1-U3's ranges, so they are this lane's problem:

| line | loop | guard to write |
|---|---|---|
| `:147` | `while ( __fib_layouts[next_layout].max_rank < minimum_rank ) ++next_layout;` in `prepare_window` (U2) | `debug_assert!(usize::from(minimum_rank) <= topology::MAX_RANK)` at the top of the function, **not** a `min(next_layout, 3)` clamp. Plan §6's reasoning: `LAYOUTS` max_ranks are 5, 8, 11, 12 (`topology_test.rs:293`) and ranks cap at `MAX_RANK` = 12 (`topology.rs:212`), so index 3 always satisfies the test as long as the bound holds |
| `:315` | `while ( !possible )` in `reserve_run` (U3b) | keep `sync_ranks` inside `prepare_window` (`:195`); it is what updates `rank_mask` and therefore `possible`. Test §9.10's `:315` case is the mutation catcher |
| `:940`, `:943` | `boot`'s two loops | **not this lane** — `boot` is U7. Listed so nobody "fixes" it early |
| `:254` | `reclaim_subtree`'s `while ( id < root_end )` (U3b) | plainly bounded by `id += 2 * units - 1` (`:269`) against `root_end` (`:257`); no hazard beyond overflow — `root_end` is `id + 2 * sizes - 1` on a `u16` (`:256`), so check the arithmetic width |
| `:1244` | `evict`'s `while ( *link != &r ) link = &(*link)->next;` | **comes into this lane with `evict`** per §2 step 4, so the null-guard decision is ours, not U10's. Plan §9.10's corruption test is the corresponding case |

`evict`'s walk is the worst of the five by the plan's own assessment and it is now in scope here. The
recommended Rust shape: `while let Some(head) = link { if head == r { break } link = &head.next }`
and treat "fell off the end" as a `debug_assert!` failure plus, in release, clearing `r.parked`
without decrementing `parked_count` — with the invariant comment at `:1243` (`if ( r.parked )`)
quoted, because that is the assumption the loop is really made against.

## 5. `account()` shape

Take plan §3's first option: `load(Relaxed)` then `store(Release)`, spelled once as a helper, with
the module doc stating that these counters are owner-written and foreign-read so a torn value is a
diagnostic wart and not a soundness bug. Do not use `fetch_add`: plan §7's measurement says sub-word
and full-width atomics on this board cost an AMO, and the C++ costs a plain store.

The 14 sites are `:199`, `:201`, `:335`, `:373`, `:395`, `:424`, `:428`, `:453`, `:585`, `:612`,
`:613`, `:660`, `:661`, `:1330`. Of those, this lane (U1-U3 plus the §2 promotion) owns `:199`,
`:201`, `:335`, `:373`, `:395`, `:424`, `:428` — seven. The plan's §9.1 counter-balance test is only
meaningful once the other seven exist, so U2's test asserts the *window* subset balances
(`mapped_bytes` returns to its start after a full provision/discard cycle; `free_pages` gains
`units` on provision and loses them on `reserve_run`), and states in a comment which sites are still
absent. Writing a test that silently passes because half the sites do not exist would be worse than
no test.

`tier_bytes` has exactly 5 entries (`:38`), and `:613`/`:661` hard-code index 4 as the top tier.
Those are U5's sites; the literal is upstream's intent and must not be generalised (plan §3 note).

## 6. `retain_budget`: four sites, not three, and the denominator rule

Findings from verifying the coordinator's `WINDOW_LIMIT` report against the header. None changes the
Q1 answer; all three change what the record claims.

### 6.1 A fourth `retain_budget` site exists

The plan's §2.3, the config lane's Q1 write-up, and the coordinator's consequence list each name
three `if constexpr ( hot_enabled && retain_budget )` blocks at `arena.hpp:151`, `:197`, `:393`. There
is a fourth at **`:918`**, inside `__release_worker_cache` (`:913-933`), nested one level under a
separate `if constexpr ( hot_enabled )` at `:917`:

```
917      if constexpr ( hot_enabled ) {
918        if constexpr ( retain_budget ) {
919          for ( auto *w = windows; w; ) {
921            if ( w->retained && !w->frozen && can_reclaim(*w, 0, __fib_layouts[w->layout].pages) ) purge(*w, false);
925          if ( standby && standby->retained ) { __fib_unback(*standby); ... idle_window = standby; standby = nullptr; }
```

So `RETAIN_BYTES = 0` also compiles out the retained-window purge sweep **and** the standby-retention
release. That widens Q1's blast radius from three sites to four, and it puts the difference in a
sub-unit nobody flagged: `__release_worker_cache` is U7, not U2. The decision stands (0 is the
faithful non-amd64 arm), but the justification written into `config.rs` should say four.

### 6.2 `__fib_units * __fib_unit` and `__sheet_align` are different quantities, deliberately

`fib_tree.hpp:16-17` defines `__fib_window_bytes = __sheet_align` and then
`__fib_units = (__fib_window_bytes - __fib_guard) / __fib_unit`. So `__fib_units * __fib_unit`
= 2093056 is *usable* bytes while `__sheet_align` = 2097152 is *mapped* bytes; they differ by exactly
the guard page `FIB_GUARD` (`config.rs:36`, 4096 here, since `GUARD_PAGES` is true at `:42`).

The rule for the port, stated once because the distinction is easy to erase: **the four sites that
write `__fib_units * __fib_unit` (`arena.hpp:39`, `:83`, `:152`, `:388`) must all port as
`FIB_UNITS * FIB_UNIT`, and none of them may be replaced by `SHEET_ALIGN`.** Two of the four are
divisions, two are equality tests:

| line | expression | kind | note |
|---|---|---|---|
| `:39` | `(bytes_per_worker - 1) / (__fib_units * __fib_unit)` | divisor | window count from a byte budget |
| `:83` | `retain_budget / (__fib_units * __fib_unit)` | divisor | the one currently wrong in `config.rs` |
| `:152` | `bytes == __fib_units * __fib_unit` | **equality** | `bytes` comes from `layout.pages * __fib_unit` (`:150`), i.e. it is a usable-byte count, so the comparison is usable-vs-usable |
| `:388` | `w.bytes == __fib_units * __fib_unit` | **equality** | same quantity, tested before a window may become the `spare` |

The hazard in fixing only the divisions: `SHEET_ALIGN` looks like the canonical name for "one window
of bytes" (it literally is `__fib_window_bytes`), so a reviewer correcting `:83` could plausibly
"simplify" `:152`/`:388` the same way. That would be a second transcription error, and a worse one:
at `:388` it would mean the `spare` recycling test compares a usable `w.bytes` against a mapped size
and never matches, silently disabling the whole `spare` fast path. It is also *not* invisible the way
the `:83` slip is, because `spare` is reached from `prepare_window:156` on every provisioning window.

Consequence for `config.rs`: the fix at `:83` needs `FIB_UNITS * FIB_UNIT` **and** a comment naming
the usable-vs-mapped distinction, so the two equality sites get ported right in U2 rather than
"corrected" later.

### 6.3 `hot_enabled` has 22 use sites, not 21

`grep -c hot_enabled arena.hpp` returns 23: one declaration (`:79`) and 22 uses. The `config.rs`
doc comment in the uncommitted diff enumerates 21 coordinates and omits **`:892`**, which is
`if constexpr ( hot_enabled )` wrapping the whole body of `__release_spare` (`:890-896`). The
constant itself is computed correctly, so this is a comment inaccuracy rather than a defect, but the
comment's entire stated purpose is to be the checklist that catches a dropped term, so an incomplete
list defeats it.

### 6.4 Minor coordinate slip in plan §2.3

Plan §2.3 says `arena.hpp:942` references `__fib_class_demand`. It does not: `:942` is
`for ( ; hint_class < __fib_classes; ++hint_class )`, which reads `__fib_classes` (already ported as
`config::FIB_CLASSES`). The `__fib_class_demand` sites are `:236`, `:943` and `:946`. Recorded under
plan §11's own re-verification rule.

## 7. Q2 from the config lane, answered here rather than left open

The config lane's write-up records `__fib_subtree_reclaim` as an open question because it is read at
`arena.hpp:283`, inside `reclaim_for`, which is this lane. It is not an open decision. Upstream
defaults it to 0:

```
config_fib.hpp:56-58   #ifndef FIBMALLOC_SUBTREE_RECLAIM
                       #define FIBMALLOC_SUBTREE_RECLAIM 0
                       #endif
config_fib.hpp:67      static_assert(FIBMALLOC_SUBTREE_RECLAIM == 0 || == 1);
config_fib.hpp:85      inline constexpr bool __fib_subtree_reclaim = FIBMALLOC_SUBTREE_RECLAIM;
```

and the port passes no `-D` for it, which the config lane's own header comment states as its rule for
every other value. So `SUBTREE_RECLAIM: bool = false`, and at `:283` the `if constexpr` arm is dead
code in the shipped profile.

That has one consequence worth deciding deliberately rather than by default: with
`SUBTREE_RECLAIM == false`, `reclaim_subtree` (`:247-273`) has **no caller** in the shipped build, and
`reclaim_for` (`:276-293`) degrades to "only a window with no live runs at all can be reclaimed".
Two options:

1. Port `reclaim_subtree` anyway, gated on `config::SUBTREE_RECLAIM`, marked as the non-shipped arm,
   with the §9.2 invariant test run under a cfg that enables it. Costs ~30 lines of code no default
   build executes, and keeps the whole `Whole`/partial-window story reviewable.
2. Skip the body and leave a §9.11-style marker naming `:247-273` and the guard at `:283`.

**Not instantiated ≠ not written.** The coordinator's direction is that U3 must not *land*
`reclaim_subtree` while `SUBTREE_RECLAIM` is false, and that is right: the function has no caller in
the shipped build, so a Rust port would either sit behind `#[allow(dead_code)]` or be gated on a
constant that never selects it. U3 therefore transcribes `reclaim_for` with the `:283` arm absent and
names the omission in a comment, which is plan §9.11's marker rule applied to a `constexpr` arm
rather than to a whole skipped body.

What still belongs to this lane, and is not in conflict with that: `evict`'s `first`/`end` parameters
exist **only** for `reclaim_subtree`'s ranged call at `:264`. `reclaim_for` calls the whole-window
form (`evict(*w)` at `:287`), and so do `freeze:1272` and `purge:1327`. With the subtree arm unwritten,
every reachable call passes the defaults, so the ranged half of `evict` has zero coverage until a
later commit enables the switch. §9.10's `:1244` corruption test consequently only exercises the
`Whole == true` arm in this lane, and should say so rather than implying both arms are checked. When
`SUBTREE_RECLAIM` is enabled, `reclaim_subtree` plus that test's ranged variant land together.

## 8. Our-side API the lane binds to (verified signatures)

Recorded so the implementation reads the types rather than trusting this list, but this is what a
first pass needs:

| need | ours |
|---|---|
| metadata allocation (`metadata<T>`, `:91-95`) | `va::carve(bytes) -> *mut u8` (`va.rs:227`); `va::carve_reserved` (`:257`), `va::release(slot, bytes)` (`:288`, `unsafe`) |
| region back/unback/publish | `region::back(&mut Region, Option<Owner>, bytes, direct) -> bool` (`region.rs:420`); `region::publish(&Region, active) -> bool` (`:309`) and `region::unback(&Region)` (`:521`), both **`unsafe fn`**, which the plan's audit already flagged: every call site needs a visible `unsafe` block naming the invariant. These are post-`4ee4345` numbers; that commit inserted 7 lines above each and the old citations (`:410`, `:299`, `:511`) still resolved in range while pointing at doc comments, which is the failure mode `out_of_range=0` cannot see in our own mutable sources |
| tree | `FibTree::init(inv, shape)` (`tree.rs:298`), `take(inv, rank) -> u16` (`:334`), `release(inv, id)` (`:386`), `track(from, into)` (`:185`), `mask()` (`:111`), `state(id)` (`:129`); `state::{INACTIVE,AVAILABLE,SPLIT,OCCUPIED}` (`:54-64`) |
| topology | `TOPOLOGY: FibShape` with `sizes`/`roots`/`nodes`/`count`/`max_rank` (`topology.rs:101-209`), `YIELDS: [[u16;13];13]` (`:242`), `LAYOUTS: [FibLayout;4]` (`:425`), `RANK_COUNT` (`:218`), `MAX_RANK` (`:212`) |
| runs | `Run::has(slot)` (`runs.rs:398`), `Run::set(slot,on,&Window)` (`:415`), `Window::new()` (`:504`), `Magazine::put/take/refill/evict` (`:655`, `:669`, `:676`, `:693`), `tier(n)` (`:194`), `class_bytes(cls)` (`:180`) |
| gate | `Gate::acquire() -> Owner` (`gate.rs:215`), `try_acquire_exclusive() -> Option<Exclusive>` (`:224`), `is_active()` (`:188`) |
| mpsc | `MpscFreeQueue<N>` (`mpsc.rs:175`), `new()` (`:189`), `push(ptr,size)` (`:260`), `ready_at(distance)` (`:228`, `unsafe`), `pop`/`drain`/`drain_snapshot` (`:317`, `:357`, `:393`, all `unsafe`), `consumed()`/`reserved()` (`:431`, `:443`) |
| sync | `SpinLock::new/acquire/release/locked` (`sync.rs:33-64`), `Guard` (`:81`) |

## 9. Non-negotiables this lane inherits (from plan §11, restated as obligations)

- `no_std`: the crate is `#![cfg_attr(not(test), no_std)]` (`lib.rs:26`). No `thread_local!`. Note
  `plan §11`'s correction: `ts_pop` is *not* thread-local storage, it is the gate-taking variant.
- Do not edit `runs.rs` to add `Send`/`Sync`; phase 4 owns that decision but must express it in
  `arena.rs`.
- Re-verify every line number against the header at the moment of writing, including the ones in
  this document. Plan §10 item 5 is the cautionary example, and this document already caught one of
  the plan's own ranges being wrong in kind (`evict`'s template declaration sits above `:1221`).
- Build with plain `cargo` and a lane-specific `CARGO_TARGET_DIR`; two lanes
  sharing a target dir serialise on the lock.
- Commit identity: `git -c user.name="David Marceau" -c user.email="uticdmarceau2007@yahoo.ca" commit`.

## 10. U2 landed: what measurement corrected

U2 is in `fibmalloc-core/src/arena.rs` (`65ddae0`, narrowed further at `bd6f89c`) with its tests in
`arena_test.rs` (`9370a12`), all on `9b2cf5f`. All seven bodies are ported: `drop_spare`, `account`,
`sync_ranks`, `prepare_window`, `advance_window`, `untrack_window`, `discard_window`. Lib suite 136
passed, 0 failed, 0 ignored.

Five claims that were in circulation during this unit turned out wrong or time-dependent, and each is
recorded here because it survived until something measured it rather than until something reasoned
about it.

**The layout ladder is four entries, not thirteen.** `topology::LAYOUTS` is `[FibLayout; 4]` and
§8 already said so; the error was in `arena.rs`'s own prose about `advance_window`. Measured on this
board:

| index | pages | max_rank | rank_mask |
|---|---|---|---|
| 0 | 15 | 5 | `0b100010` |
| 1 | 63 | 8 | `0b100010000` |
| 2 | 255 | 11 | `0b100001000001` |
| 3 | 511 | 12 | `0b1001010010100` |

Column 0 of `YIELDS` is the Fibonacci ladder `[1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144, 233, 377]`,
0 strictly above the diagonal, 1 on it. Those two facts together fix `advance_window`'s arithmetic:
at rank 0, `YIELDS[1][0] + YIELDS[5][0]` = 15, so with layout 0's `next / units` = 15/1 = 15 and the
stop test being a strict `>`, **two** completed default windows are already enough to stop
provisioning. That makes the `:358` guard hard to *silence* in a test that needs control to reach `:360`.
It is silenced in `advance_window_stops_when_the_window_is_already_committed` by raising `next` rather
than by touching the mask: one completed provisioning steps the cursor to 1 (`:200`), so with no standby
`next` = `LAYOUTS[1].pages` = 63, a threshold of 63 against a walk that can only reach 15, leaving `:360`
as the sole reachable guard. `:360` then reads the *argument* window's own shape, which is why that window
stays on layout 0 (15 pages) with `pages_in_use` 0.

**Three `dead_code` suppressions were stale, and the check that finds it is `--all-targets`.**
`metadata`, `account` and `sync_ranks` each carried `cfg_attr(not(test), allow(dead_code, ...))`
with a reason naming a caller that did not exist yet. Under `cargo clippy -p fibmalloc-core --lib`
they are silent whether or not a caller exists, because the test target is what supplies the call.
`--all-targets` is what surfaces the truth, and deleting each attribute and re-running confirmed all
three now have real production callers (`prepare_window`, `untrack_window`, `discard_window`).

`advance_window` is the mirror image, and it shows that both halves of that sentence are only true
*at a moment*. Before its tests existed it had no caller on either target, so `cfg_attr(not(test),
...)` failed with `method advance_window is never used` attributed to `fibmalloc-core (lib test)` and
the allow had to be unconditional. Once `9370a12` landed six calls under the `#[cfg(test)]` module,
`bd6f89c` narrowed it back to `cfg_attr(not(test), ...)`, which is the form worth keeping: an
unconditional allow stays silent even after the last caller is deleted. Re-measured both ways at the
narrowing - `--all-targets` clean, plain `cargo build` clean (the non-test target still needs the
allow), 136 tests passing. What does *not* change is that `advance_window` still has no production
caller; `reserve_run` (`:337`) is U3, so the reason text says "no production caller yet" rather than
naming a future one.

§5's promise that U2 tests assert the window subset is kept: `Self::account` is now called at four
places corresponding to upstream `:335`, `:199`, `:201` and `:395`.

**A public item may not link to a private one, and rustdoc warns even for an explicit link
definition.** `discard_window` is `pub` and referenced `untrack_window`, which is `pub(crate)`. The
only fix is prose, not link syntax. `cargo doc -p fibmalloc-core --no-deps` is now warning-free.

**`prepare_window` clamps `end = units.min(touched + pages)` (`:174`), and I drew the wrong lesson
from it.** This is what made two `advance_window` tests vacuous on their first attempt, but the
conclusion I wrote down here - that an injection making the batch too *large* "cannot be seen" - was
over-generalised from a single survived injection, and re-testing it disproved the claim. Adding a
bare `+ 1` to the batch expression breaks four of the six tests, because they assert exact `touched`
values (67 goes to 68, 247 to 248). Over-provisioning is quite visible.

The actual condition is narrower: the clamp hides a large batch only when that batch *overshoots*
`units`. In the survived case the standby sat on the small layout and the cursor on the large one, so
correct and injected values both drove `touched` to the ceiling and finished the window identically.
The rule for any test feeding `prepare_window` is therefore to keep the injected value on the same
side of `units` as the correct value, not simply to bias it downward. Both tests are still written to
that constraint, and the `max(2, ...)` floor only bites near `remaining = 10` with `supply = 15`, where
`(10 + 15) / (15 + 1)` = 1.

The re-test also answered a question nobody had asked. Deleting the clamp outright makes each of the
five provisioning tests probed (`prepare_window_full_success_...`, `prepare_window_partial_...`, and
the three `advance_window` batch tests) die with SIGSEGV instead of failing: the touch loop writes
past `region.bytes`. So `:174` is a bounds guard, not arithmetic tidiness - which is worth knowing,
though crashing is weak coverage, since the test binary aborts and everything scheduled after the
crash reports nothing. A complete enumeration of affected tests was attempted and did not finish (the
iterative-skip probe looped on its own filter), so the count above is "the five I probed", not a total.

One injection survived and is provably unkillable, so it is recorded instead of tested: removing
`& (u32::MAX << rank)` from the supply walk is an *equivalent mutant*. `YIELDS[s][r]` = 0 for all
`s < r`, so the unmasked walk adds the same zero over more iterations and touches no observable. The
mask is a speed guard, not semantics.

## 11. U3a landed, and what the battery could not see in one profile

U3a is in `arena.rs` at `9bdc11c` (the four bodies: `unlink_run`, `list_run`, `can_reclaim`, `park`),
tested at `7559390`, fmt-corrected at `c7c93da`, and strengthened at `2359a4c`. All four are on
`origin/master`, which is at `2085826` as of this section. `cargo test -p fibmalloc-core --lib` reports
144 passed, 0 failed in debug and the same 144 in release; clippy `--all-features` is clean; `cargo fmt
--check` is clean; `check-cited-drift-sam.sh` reports `drifted=0` over 156 cited lines.

`c7c93da` exists because `9bdc11c` landed unformatted: four hunks, all inside the U3a block. The gate
scores fmt as drift rather than failure, so the defect was invisible to a green `PIPELINE_COMPLETE`, and
the rule that a reformat is its own commit is the reason it did not ride along on a test commit.

**The mutation battery, and the one hole it found.** `probes-sam/mutate-u3a-sam.py` holds the 30-mutant
battery, run against the landed tree in both profiles: `caught=27`, `survived=[M12, E01, E02]`. `E01`
and `E02` are equivalent by construction, which is what makes the 27 meaningful - the harness
distinguishes a real mutant from a harmless rewrite. The one genuine gap was **M20**
(`for slot in 0..slots` → `1..slots`), invisible to a test that marked slot 1 live and nothing else. It
is closed by `2359a4c`, which probes slots 0, 2 and 3 as separate assertions; re-applied, M20 now fails
in debug and release, both named by
`can_reclaim_blocks_on_each_of_the_four_predicates`.

**M12 survives debug, and that is correct.** It deletes `list_run`'s release early return while leaving the
`debug_assert!`. In debug the assert fires with the expected message and satisfies
`list_run_names_a_corrupt_class_instead_of_writing_out_of_bounds` whether or not the return exists, so
the mutant is profile-equivalent, not untested. In release the same test kills it. To confirm the early
return is load-bearing rather than decorative I ran the stronger mutant, **M12b**, which deletes both
halves: debug fails (`143 passed; 1 failed`) with `index out of bounds: the len is 129 but the index is
129` at the `r.next = self.active[...]` write, and release fails the same way. The guard's two halves
cover two profiles, and neither half alone is redundant in the profile where the other is compiled out.

**A harness blind spot this exposed, worth carrying forward.** `mutate-u3a-sam.py:118` names killers with
the pattern `test arena::arena_test::NAME ... FAILED`. libtest prints a `should_panic` test that fails as
`test NAME - should panic ... FAILED`, and that ` - should panic` infix sits where the pattern expects the
ellipsis, so those kills report as *caught with an empty test list*. That is what "M27 caught, by nothing"
looked like in the first pass: M27 and M12b both fail exactly one test in debug, both attributed to the
`should_panic` form, and neither is nameable by that pattern. Any battery whose guards include
`debug_assert` + `should_panic` pairs needs an optional ` - should panic` group in its attribution pattern,
and a `failed=1, names=[]` row means "harness cannot name it", not "the mutant was silent". The mutants
were fine; the reporting was not. Same lesson as §10's SIGSEGV note, from the other side: crashing and
unattributable are both cases where the harness stopped answering the question that was asked.

**Open for U3b, in `arena.rs`'s prose, not its code.** The `park` doc justifies not writing `prev` with
"a run reaches here already detached by `unlink_run`, which nulls both links". That is not true of either
upstream caller: `cache_whole` (`arena.hpp:561`-`:573`, parking at `:570`) and the whole-range free path
(`:807`-`:812`) both park without unlinking, and `unlink_run`'s only call sites are `:418` (inside
`release_run`), `:518` and `:1240`. The behaviour the paragraph defends is right and the next paragraph
says so correctly (`park` does not unlink, does not clear `listed`, and a run can therefore be both
`listed` and `parked`), but the causal claim should be dropped rather than inherited: `park` uses `r.next`
as the singly-linked spine while `list_run` uses the same `r.next` for the doubly-linked class list, so a
caller that parks without unlinking corrupts both, and that is a caller obligation upstream enforces at the
call sites and this function cannot. `park`'s two upstream sites are both `cls == 0` (`:812` is reachable
only past the `if ( r->cls )` block at `:788`-`:805`, which returns on every path; `cache_whole`'s three
callers at `:995`, `:1018`, `:1032` each test `!r.cls` first), but `list_run` is *not* `cls != 0` only -
`vacate_slot` at `:480` is unguarded and `spill_hot` (`:466`) can hand it a class-0 run - so the domains
overlap and the obligation is real. Left for U3b because `arena.rs` is not the file claimed this turn.

## 12. U3b landed, and the two claims in section 11 that measurement reversed

U3b is closed by `8ac250f` (`take_parked` with its chain), tested by `b44fc31` and `8d9fe68`, and
documented by `249d239`. Five functions now sit at `arena.rs:3188`-`:3442`: `release_run_for`,
`store_slot`, `vacate_slot`, `spill_hot`, `take_parked`. The battery is 20 tests over four prefixes;
`cargo test -p fibmalloc-core --lib` reports 227 passed in the default profile and 226 under
`--all-features`, which is the expected one-test difference from the magazine shape.

Section 2 item 4 predicted the shape correctly: `take_parked` could not be ported without pulling
`spill_hot` -> `store_slot` -> `vacate_slot` up from U4, because `take_parked` calls `spill_hot` at
`:545` and leaving it out would have been a `TODO(U4)` hole in the middle of the lane's own closing
unit. The preferred branch was taken for the reason given there: `store_slot` bottoms out in
`Magazine::put` (`runs.rs:677`), which shipped in U1, so the chain adds no new state. Only
`release_run` and `evict` were already present from the promoted set, and `reclaim_subtree` stays
where it was moved, not deferred - see the last paragraph here.

**Section 11's `park` claim was wrong, and the correction landed.** That section recorded the
suspicion that "`a run reaches here already detached by `unlink_run`" did not describe either upstream
caller, and left it open rather than inheriting it into U3b. Checked against the vendored tree:
`unlink_run` has exactly three call sites - `:418` in `release_run`, `:518` in `take_slot`, `:1240` in
`evict` - and `park` is called at `:570` and `:812`, neither of which is reached through any of the
three. So the sentence justified not writing `prev` with a fact that is false. `park`'s doc now states
the real invariant instead: the parked list has no backward link, and `park` overwrites the same
`next` the class list uses, so a caller that parks a listed run corrupts both lists and `park` cannot
prevent that. The obligation belongs to callers, which is where upstream puts it.

Two coordinates in that same paragraph needed re-deriving while checking it. `cache_whole`'s three
callers are at `:997`, `:1018`, `:1034`, not `:995`/`:1018`/`:1032`; `:1018` was right and the other
two were each two lines low. And the claim that `spill_hot` (`:466`) "can hand `list_run` a class-0
run" is true only through `store_slot` -> `vacate_slot` -> `list_run`, i.e. when the magazine refuses
the put - `spill_hot` itself calls neither `list_run` nor `release_run` directly. The conclusion is
unaffected: `cls == 0` runs are listed, `new_small` links them at `:454` and `vacate_slot` relinks at
`:480`, so the parked and listed domains do overlap and the caller obligation is real.

**A `page` equivalence that was not an equivalence.** The chain harness (`scripts/mutate-take-parked-sam.py`)
started with three mutants filed as profile-equivalent and expected to survive. One of them,
`rr_for: page 0 not node.start`, was filed on the strength of a single measurement: the first
`reserve_run(4)` grants at page 0. That measurement was correct and the inference from it was not. A
*second* grant lands at page 55 of a fresh window, so hard-coding page 0 resolves the wrong run for
every grant after the first, which is the common case. It is now an ordinary mutant and it dies, in
`vacate_slot_releases_a_run_that_is_not_on_page_zero`. The general lesson is the one this lane keeps
re-learning: one observed instance is not the profile, and an equivalence claim needs the enumeration
behind it, not an example.

Same story for two of the bitmap mutants. `vacate: word index hardcoded 0` and
`vacate: shift by slot not slot%64` were filed as equivalents because no test in the original 14 used
a slot at or past 64, which was true when written. Both are real gaps once
`vacate_slot_sets_a_bit_in_the_second_word` vacates slot 70. They were moved out of the equivalence
block rather than deleted, so the harness records that they were once invisible and are now not.

**The harness, and what it took to get there.** First pass: `killed=30 survived=8`. Three of the eight
were the documented equivalents; five were genuine gaps - `take: keep r.next` (the pop test checked the
bucket and the survivor but never the popped run's own links), `vacate: always re-list` and
`vacate: never re-list` (every existing test set `listed = true`, so the `:480` gate was unobserved in
both directions), `vacate: drop class bound`, and `spill: store slot 0 not item.slot` (the flushed slot's
*value* was never read back). `8d9fe68` closes them with six tests. Final pass: `killed=39 survived=1
invalid=0 restored=yes`, the one survivor being `take: EMPTY -> null ptr/len 7`, unobservable because
the rank-bound assert fires first under `debug_assertions`.

One implementation detail worth carrying into U4: `vacate_slot_skips_an_out_of_range_class` sets
`listed = false` deliberately. The class guard sits *inside* the empties-then-file arm, so after the
guard skips the filing the run falls through to `:480`, where `list_run` has its own bound and returns
without writing `active[129]`. A `listed = true` run instead reaches `release_run_for` -> `release_run`
-> `unlink_run` (`arena.rs:1825`), which does not re-check
`cls` on the head branch at `arena.rs:1840`, so the teardown would index `active` out of bounds and the test would fail for the wrong reason. The two
guards in `vacate_slot` and `list_run` are load-bearing together.

`reclaim_subtree` remains unported, and not as a deferral: `SUBTREE_RECLAIM` is `false` on the shipped
riscv64 profile (`config.rs:321`, hard-asserted off at `config.rs:468`), so upstream's
`if constexpr (__fib_subtree_reclaim)` at `:283`-`:284` is a compile-time no-op. It is represented by
the comment at the `reclaim_for` call site (`arena.rs:2769`) rather than a dead call, so a future flip
of the constant shows up as a missing symbol. U3b is complete with it absent.

## 13. U4 opened with the dependency-clean pair, and two claims that needed measuring

`publish_run` lands at `arena.rs:3470`. The
`new_small` path lands at `arena.rs:3561`, both implemented in `1feff79`, pinned by
27 tests in `ebde679`, and swept by `scripts/mutate-new-small-sam.py` (`14990cc`, final:
`killed=41 survived=5 invalid=0 restored=yes`). That leaves 254 tests in the default profile, 253 under
`--all-features`. The rest of U4 is deliberately not here: `cache_slot` calls `purge`, which is planned
as U11 and unported, so `cache_slot` -> `take_slot` -> `small` wait for it rather than taking a
`TODO(U11)` hole. Section 8's sub-unit table keeps the original U4 scoping for provenance, and section
2.1 needs no row change: both functions were already scoped to U4, and that table records scope rather
than landed state (`reserve_run` still reads `port` two units after it shipped).

**`cls` is bounded by 128, not by `FIB_CLASSES` = 129.** The first probe swept `1..=129` and `cls = 129`
hit the guard, which looked like a port bug until the table was read rather than remembered.
`CLASSES_BY_SIZE` is `CLASS_TABLE_ENTRIES` = 128 wide and `new_small` indexes it as `cls - 1`
(`fib_runs.hpp:24`, `arena.hpp:443`), so the accepted range is `1..=128`. `FIB_CLASSES` being 129 is a
different quantity: it sizes `active[]` and `vacant[]`, which are indexed by class *value*, and class
values run to 128. Writing the bound from `FIB_CLASSES` would have made the port accept a class that
has no capacity and no magazine, then read `table[128]` out of bounds in release. Both the guard test and
the deviation note state the 128-entry table rather than the 129 constant.

**The `goal` threshold and the clamp are both tighter than they look, and both were measured over the
whole class range before being called equivalents.** Three bounds in `new_small` look like they need
handling and turn out not to bind on this profile: `RANKS[pages]` (measured max 16 pages against a
511-entry table whose documented tail past 377 returns 13, `topology.rs:266-271`), the clamp of the
units goal to the grant ceiling (`arena.rs:3601`), and the slot cap against the live-byte array's width
(`arena.rs:3647`). The last is the one worth remembering: the largest
unbounded `bytes / stride` is *exactly* 128, at class 1 (4096 bytes over a 32-byte pitch), so the min is
an identity for every class by a margin of zero. It is filed as `[equiv]` with that number rather than
as a gap, and it flips to killable the moment a grant outgrows 128 pitches. Section 12's lesson applies
unchanged: the enumeration is the justification, not an example.

**Deviation 4 came out of a leak argument, not a style preference.** Nothing in `new_small` may bail out
after `reserve_run` succeeds. Returning `None` there would strand the grant: the only way back into the
tree is `release_run`, which needs `nodes[r.node]`, the very lookup being defended against. So every
fallible check - class bounds, `stride` fitting `u16`, `capacity` fitting `u32` - runs *before* the
grant, and the two lookups that cannot be hoisted (they depend on what the tree handed back) fall back to
the run's own `rank`, which `tree::take` guarantees equals the node's. A hypothetical mismatch then
degrades to a value reached by another correct route instead of leaking an extent. This is also why the
`allow(dead_code)` on `new_small` is scoped to `not(test)`: the caller `small` is still unported, and a
blanket allow would hide a genuinely unreachable function once it lands.

**The harness found three gaps that a green 27-test battery had missed**, all in the same category:
guards that are asserted but never *bounded*. `publish_run_refuses_the_nil_node_zero` matters because
node 0 is a valid table entry (`topology.rs:59`-`:61`, start 0 / rank 0), so a run holding it publishes a
one-page marker on page 0 that is indistinguishable from a real page-0 run - the refusal is not redundant
with the length test. The two off-by-one survivors (`node bound`, `rank bound`) survived because 9999 is
refused by both `>= len` and `> len`; only index exactly `len` separates them, so the tests now use
`nodes.len()` and `sizes.len()` as the value under test. And `new_small_tier_bytes_accumulate_across_grants`
exists because on a fresh arena `charged == 0`, which makes `account(t, 0 + bytes)` and `account(t, bytes)`
indistinguishable from a single grant: the accumulation only becomes observable on a second grant to the
same tier. Three tests for three survivors, and the pass went from `killed=36 survived=9` to
`killed=41 survived=5`, all five of them measured equivalences.

One mutant was simply wrong and is recorded so the mistake is not repeated: `pub: drop window refusal`
was written as `r.window.or(r.next)`, which does not compile because the two are `NonNull` to different
types. It scored as `invalid`, not `survived`. The replacement, an always-refusing
`r.window.filter(|_| false)`, is the failure that actually matters for a `let ... else` guard: a guard
that always fires turns the function into a silent no-op, which is invisible to a test that only checks
the refusal direction. `publish_run_window_arm_cannot_be_inverted` pins the other half.

**The `--all-targets` lesson from section 10 holds, and this unit re-proved it the hard way.** The full
gates reported six findings in the new battery: `int_plus_one`, `filter().next()`, and four
`manual_div_ceil` inside the oracle. Fixed in `e798de0`. The four `div_ceil` ones became an allow rather
than a rewrite, for the reason `runs_test.rs:256`-`:260` already carries: an oracle that uses the port's
own `div_ceil` helper is the implementation compared against a renamed copy of itself.

The cause was not the command's scope, which is what I first wrote here, and the correction is the point.
Measured on a scratch worktree at `1bcec75`, with the pre-fix file in place and an isolated target dir so
nothing was cached:

```text
cargo clippy -p fibmalloc-core --lib --all-targets -- -D warnings    ->  6 findings
cargo clippy -p fibmalloc-core --lib               -- -D warnings    ->  0 findings
```

Both runs were fresh against an isolated target dir, so the gap is scope and not caching.

So `--lib --all-targets` does reach this code, and `--all-targets` is load-bearing exactly as section 10
says. What actually happened was ordering: the clippy run landed *after the implementation and before the
tests*, and after writing 869 lines of test code I ran `cargo test` and the citation gates but never
re-ran clippy. A green test suite says nothing about lints. The habit to keep is running clippy *after*
the battery, not only after the port.

Section 10's other half points at a suppression here that turned out to be unnecessary, and the check was
to delete it and measure rather than reason about it. `new_small` carries
`cfg_attr(not(test), allow(dead_code, ...))`. Removing that attribute and building gives no `dead_code`
warning under `cargo build`, `cargo build --release`, or clippy on `--lib --all-targets` with
`-D warnings`: the allow suppresses a lint that cannot fire on this function. The reason
is visibility, and it is exactly why section 10's `advance_window` case went the other way. This crate
exposes the module (`lib.rs:28` `pub mod arena`) and the type (`arena.rs:729` `pub struct ArenaState`),
so a `pub fn` on it (`arena.rs:3561`) is externally reachable and therefore never dead. The opposite
case is `advance_window` (`arena.rs:1588`), a plain private
`fn`, which is why its allow was load-bearing and had to go
unconditional once the test target lost interest. `store_slot` (`arena.rs:3236`),
`vacate_slot` (`arena.rs:3287`) and
`spill_hot` (`arena.rs:3343`) are private too, so if any of them ever loses its callers the lint will genuinely
fire there. The general rule this unit should have taught me: a `cfg_attr(not(test), allow(dead_code))`
on a `pub` item is only meaningful if the item is not externally reachable, and before trusting one, drop
it and build.

## 14. Resume state after the U4 pair, and what the kernel reboot changes

Recorded because the board was paused for a kernel upgrade on the Milk-V Titan. At the point this lands
nothing else is in flight: the U4 pair and both doc notes are committed and pushed to `origin/master`.

**A reboot clears the build cache.** `CARGO_TARGET_DIR` resolves under `/mnt/rust-ramdisk`, which `df -T`
reports as `tmpfs` (32 GiB total, 307 MiB used by `target-fibmalloc-sam` at the time of writing). So the
first build after the restart is a full cold build and every timing expectation from the previous session
is void, including the `linker-evidence` and `clippy-cold` gates, which already rebuild from scratch and
so cost little extra, but every other stage gets slower. Worth re-running `run-gates-sam.sh` once before
comparing any numbers, and worth re-measuring rather than reusing a figure quoted in prose.

**Next unit, with the dependency check already done.** `cache_slot` still waits on `purge` (planned U11),
so `take_slot` and `small` wait behind it. The rest of U4 is therefore blocked, but U5's `whole`
(`arena.hpp:576`-`:595`) is not: it was checked callee-by-callee against this tree and every one of
`take_parked`, `reserve_run`, `account`, `publish_run`, `spill_hot`, `remember_hint`, `tier`, the
`TOPOLOGY.sizes` table it reads, and the `parked`/`parked_count`/`tier_bytes` fields already exist, and
unlike `cache_whole` it never calls `purge`. One correction to the paragraph above, which I wrote before
measuring: `whole` gives `publish_run` a second non-test caller but cannot clear `new_small`'s allow, and
not for the reason I first assumed. The allow is inert either way, because `new_small` is `pub` on a
`pub` type in a `pub` module and so is externally reachable. `publish_run` (`arena.rs:3470`) carries no
attribute at all. Worth deleting `new_small`'s inert `cfg_attr` while `whole` is in the tree anyway, so
the file does not keep carrying a suppression that no longer suppresses anything. The two other U5
candidates were recorded here as worse first choices, and both of those sentences were wrong when
re-measured for section 15:

- `bin` (`:598`) was said to need `micron::log2_floor`, "which has no Rust counterpart yet". It has one: the
  micron table already maps it to `usize::ilog2` (`fibmalloc-micron-dependency-sam.md:147`), stable since
  1.67 against this tree's `rust-version` (`Cargo.toml:8`), raised to 1.102 since. What `bin` actually needs is an
  **edge-case decision**, not a helper: `log2_floor` is `bit_width(x) - 1` and `bit_width(0)` is 0
  (`micron-sam/src/bits.hpp:503`-`:518`, the same clone the micron dependency table read), so `bin(0)` is
  `-1` converted to `unsigned`, i.e. `u32::MAX`, whereas `ilog2(0)` **panics**. `bin` is unblocked; the
  panic-vs-wraparound difference is the deviation to record.
- `dedicated` (`:620`-`:663`) was said to need `__fib_back`/`__fib_publish`, "neither ported, plus
  `direct_cache`, which is documented as a field at `arena.rs:797`-`:803` but not held as one". All three
  halves are wrong. `__fib_publish` is `region::publish` (`region.rs:301`, `:309`) and `__fib_back` is
  `region::back` (`region.rs:420`). The field
  `direct_cache` *is* held: `pub direct_cache: [Option<NonNull<Direct>>; DIRECT_CACHE_BINS]` (`arena.rs:809`), zero-initialised at
  `:976`, with `DIRECT_CACHE_BINS` derived at `:148` from the C++ `sizeof(usize) * 8` (64 bins on riscv64,
  not 8). `arena.rs:797`-`:803` is the doc comment on `large`, a different field; the range was read as if it
  covered the whole four-list line.

`dedicated`'s real blocker is elsewhere and it is a good one: `metadata<Direct>` needs
[`ValueInitialised`] for `Direct`, and `arena.rs:528`-`:540` deliberately declines to implement it because
`runs.rs:565` types `cache_bin` as `usize` where `fib_runs.hpp:311` declares `unsigned` (4 bytes). That is a
4-byte divergence inside a struct the arena unmaps by `sizeof(*d)` (`:885`), so the size feeds straight into
a `munmap` length. It was already reported to the `runs.rs` owner; until it is settled, `dedicated` and
`drop_direct` (`:604`) both wait, and `cache_whole` (`:562`) waits on `purge` (U11) as before.

### 14.1 The U5 `whole` reading pass, so the next session starts at the keyboard

The upstream body was read line by line and the Rust call sites were located before this session was
cut short. Nothing was written; `fibmalloc-core/src/arena.rs` was released untouched at `4e677e4`.

`whole` (`arena.hpp:576`-`:595`) in order: `parked[rank]` non-null goes straight to `take_parked(*r, rank)`
(`:578`); otherwise `reserve_run(rank)`, null returns an empty chunk (`:579`-`:580`); then
`bytes = sizes[rank] * __fib_unit` (`:581`), `capacity = bytes - __fib_diagnostic` (`:582`), `slots = 1`
(`:583`), `tier = __fib_tier(size)` (`:584`), `account(tier_bytes[r->tier], + bytes)` (`:585`),
`set(0, true)` (`:586`), `used = 1` (`:587`), `publish_run(*r)` (`:588`), the `hot_enabled` block
(`:589`-`:593`: `if (hot.available) spill_hot();` then `hot = {address, r, 0, false};` then
`remember_hint(address, r)`), and `return {address, capacity}` (`:594`).

Two things worth having read in advance. `whole` never touches `parked_limit` - that constant (`:31`, 256)
belongs to `cache_whole` (`:565`) and `release` (`:808`) - and `whole` never calls `purge`, which is the
entire reason it is unblocked while `cache_whole` is not.

The one borrow question is `r->set(0, true)`. [`crate::runs::Run::set`] takes the window as an argument
(`runs.rs:415`), and `take_parked` already solved the identical problem at `arena.rs:3409`-`:3419`: read
`r.window` into a local `NonNull` copy, `unsafe { wp.as_ref() }`, call `set`, and skip the call under a
debug assertion when the field is absent, because only the `live_objects` count is lost, not the liveness
byte. `reserve_run` (`arena.rs:2935`) sets `r.window` on the grant path at
`arena.rs:3124`, so a run obtained whole by that path always
has one.

`Chunk::EMPTY` (`arena.rs:433`), `HotSlot`'s four fields (`arena.rs:478`-`:488`), and the nearest style
models are `take_parked` (`arena.rs:3390`), which carries the same `if HOT_ENABLED` hot block at
`:3298`-`:3308`, and `spill_hot` (`arena.rs:3343`), which is what that block calls rather than a holder of
one itself. `FIB_DIAGNOSTIC` lives in `config.rs:125`; the whole-extent port reached for it as
`crate::config::FIB_DIAGNOSTIC`
rather than adding an import. The follow-up this section anticipated is now done in `d43d7b0`: `whole`
landed, and it gave `take_parked` its first production caller, so `take_parked`'s and `new_small`'s inert
`cfg_attr(not(test), allow(dead_code, ...))` were both deleted, per section 13's measurement. Those 8
removed attribute lines are what shifted every `arena.rs:3xxx` coordinate in this section up by 4 (and by
8 past the old `new_small`), which the drift gate caught.

## 15. U5 `whole` battery landed, and the four claims the harness corrected

`whole` is `arena.hpp:576`-`:595`, ported in `d43d7b0` and now pinned by fourteen tests (`96b376a`) and a
permanent harness (`scripts/mutate-whole-sam.py` at `804cc80`). Final sweep: **44 mutants, killed=39,
survived=5, invalid=0, restored=yes**, and all five survivors are `[equiv]`-labelled with the measurement
that makes each inert written inline, so none of them is an unexamined hole. The battery is `whole_*` and
the harness filters on that, which over-matches fourteen further tests whose names merely contain the word
(`evict_whole_*` and friends); libtest filters on substring, not prefix.

The harness earned its keep by contradicting me four times, which is the reason for writing batteries
against a mutant sweep rather than declaring coverage after the tests go green:

1. **`sizes[12]` is 377, not 1597.** The first version of the boundary test asserted the rank-12 grant was
   1597 units and failed with `left: 1544192, right: 6541312`. `sizes` is a 16-entry Fibonacci table ending
   `..., 377, 610, 987, 1597` (`topology.rs:65`, `topology.rs:72`-`:82`), but only the
   first `RANK_COUNT` entries name a rank the whole-extent path accepts. The bound is
   `MAX_RANK` plus one (`topology.rs:218`). So the largest *reachable*
   extent is 377 * 4096 = 1,544,192 bytes. The implementation comment had repeated the 1597 figure; fixed in
   `71abc1b`, comment-only and the same line count, so no coordinate shifted.
2. **The two tables disagree about the rank ceiling, which changes what the boundary test must pass.**
   The size table is 16 wide (`topology.rs:65`) but the two parked arrays are 13 wide:
   `parked_count` (`arena.rs:775`) and
   `parked` (`arena.rs:793`), the ceiling being
   `RANK_COUNT` (`topology.rs:218`).
   Passing `0xFF` proves nothing there: it is refused by a guard bounded either way. The argument has to be
   exactly `RANK_COUNT`, because a guard widened by one indexes `parked[13]` and aborts with a different
   message. My first draft of that test said only "refuses a rank past the tables" and passed `0xFF`, which
   is the version that cannot distinguish the two bounds; `arena.rs:3987`-`:3990` names both arrays in one
   clause, which is where the habit of treating them as one bound came from.
3. **A hint *count* is blind to hint *position*.** `whole_arms_hot_with_the_grant_and_one_hint` asserts
   exactly one table slot names the run, which kills "write one hint per page" but not "write the one hint
   at address + 4096": a misplaced hint still names the run and still counts as one. `wh: hint off by a
   page` survived for exactly that reason. Closed by `whole_hints_the_base_page_of_the_grant`, which reads
   the record's `tag`, because `remember_hint` stores `page + 1` for the page it was handed
   (`arena.rs:360`).
4. **`flush always` survived, so the existing flush test did not test the gate.** It arms hot with
   `available: true`, which cannot distinguish "flush when available" from "flush unconditionally". Closed
   by `whole_flushes_only_an_available_hot_owner` (`available: false`, magazine must stay empty, old owner's
   `used` untouched). That test is also where I learned `reserve_run` recycles a just-handed-out run object:
   building the prior owner from `reserve_run` made it *the same allocation* as the grant that followed, at
   rank 7 and at rank 8, so the `used` read back as 1 for a reason unrelated to the gate. The prior owner is
   a standalone boxed run instead.

Two of the mutant labels were wrong in opposite directions and are worth naming, because both errors make a
harness look better than it is. `capacity saturates to max` was labelled `[equiv]` and in fact killed 16
tests. `take_parked gets rank+1` was a *non-mutation*: `ri.min(RANK_COUNT - 1)` is `ri` for every rank the
guard admits, so the edit compiled to the original expression and could only ever have survived. Replaced by
`take_parked gets rank 0`, which is real and kills.

### 15.1 The five survivors, and why each is inert here

All five are profile measurements rather than test gaps, and each is written so a config change flips it to
killable:

- `capacity ignores diagnostic`: `FIB_DIAGNOSTIC` measures 0 (`config.rs:125`), so `saturating_sub(0)` is
  the identity. Live on a profile that sets a nonzero diagnostic reserve.
- `tier index clamp dropped`: `tier()` returns 0..=4 (`runs.rs:194`-`:206`) and the per-tier
  byte counters, `tier_bytes`, are `[AtomicUsize; 5]` (`arena.rs:861`), so the `.min(len - 1)` cannot bind for any `u8` tier. It is
  defensive against the *caller's* `size` argument, which is the one input here not bounded by a table.
- `publish twice`: `publish_run` writes `start[at..at+units] = at + 1`, an idempotent marker store, and
  nothing downstream counts calls. Live the day `publish_run` accumulates anything.
- `len not capacity`: `r.capacity` was assigned `bytes` minus the diagnostic one statement earlier, so at
  the return the two are the same integer while the diagnostic is 0.
- `len fallback value`: the `unwrap_or` arm of deviation 5's `try_from` is unreachable while every reachable
  extent fits `u32`, which measurement 1 above is exactly about (1,544,192 < 2^32).

### 15.2 What is next, and the phase boundary

`cache_slot` is still blocked on `purge` (planned U11), so `take_slot` and `small` remain blocked behind it.
`whole` was U5's dependency-clean half and it is now landed, tested, and swept. The remaining phase-4 work
is the units the plan sequences after this pair, and **phase 5 must not start until the user has done the
kernel upgrade** (recorded as a standing preference, and restated here because a resume from section 14
alone would not carry the gate forward).

*Superseded the same day.* `bin` was the other dependency-clean U5 unit and it is now landed too; see
section 16. The phase-5 gate sentence above still holds.

## 16. U5 `bin` landed, and the MSRV trap that a bare `rustc` probe cannot see

Three commits: `1539b15` (the port), `a21762f` (eleven tests), and `0f166f8` (the harness). `bin` now sits at
`arena.rs:4183`-`:4189` after the doc corrections in this commit; the first version of this section said
`:3779`-`:3787` and was stale before it landed, which is the same self-inflicted drift the citation checkers
exist to catch. Gates at `0f166f8`: `cargo test -p fibmalloc-core --lib` 279 passed, `--all-features` 278
(the one-test gap is the pre-existing feature-gated batching test, not this battery), `cargo fmt --check`
clean, `cargo clippy --workspace --all-targets -- -D warnings` clean, `check-cited-drift` 267 lines
drifted=0, and the sweep at killed=24 / survived=3 / unclassified=0 over 27 mutants with both files restored.

One number changed against section 15's baseline: this battery adds no state setup, so it is eleven
`bin_` tests rather than fourteen `whole_` ones, and the lib total moves 268 to 279.

`bin` (`arena.hpp:597`-`:601`) is `static unsigned bin(usize size) { return micron::log2_floor(size); }`, so
the whole unit is one expression. It was the last dependency-clean thing in U5 once section 14's blocker
claims were corrected: `cache_whole` waits on `purge` (U11), and `dedicated` and `drop_direct` wait on
`ValueInitialised for Direct`, which waits on the `cache_bin` `usize`-vs-`unsigned` divergence reported to
`runs.rs`.

All `bits.hpp:NNN` citations in this section and in the `bin` doc comment in `arena.rs` refer to
`micron-sam/src/bits.hpp` in the scratch clone (`~/.jcode/scratch/fib-src-sam/`), which is the same source the
micron dependency table read (`fibmalloc-micron-dependency-sam.md:9`, path convention at `:11`). That clone is
under scratch and therefore disposable, and no micron revision was pinned anywhere in this repo before now
(measured: `grep` for a hash in the dependency doc and `scripts/pins-sam.txt` finds none). So the file is
identified by content here, taken from a clean working tree (`git status --short src/bits.hpp` empty):

- micron `HEAD` commit `e9d603dae6c27f52ae223e9c85fdaf2657fd4b0f`, dated 2026-11-26;
- blob `src/bits.hpp` at that commit: `a145a265f71a119b4ed4dd1ef98170dfa05e8b7c`;
- file sha256 begins `86e6a9f718667f38`.

The blob hash identifies the exact bytes, but recovering them still needs a micron object database: measured,
`git cat-file blob a145a265` fails inside *this* repo with `fatal: Not a valid object name`, because the object
lives in the micron clone, not here. So the citation is only self-contained while `~/.jcode/scratch/fib-src-sam/`
exists or micron can be re-fetched and the blob looked up there. If later units keep reading micron headers, the
durable fix is to vendor `bits.hpp` or add the hash to `scripts/pins-sam.txt` with a fetch step, rather than
leaving a bare `bits.hpp:NNN` pointing at scratch.

### 16.1 The MSRV finding, which was the reason the body looked the way it did

The body is `((usize::BITS - size.leading_zeros()) as i32 - 1) as u32`, not the shorter
`(size.bit_width() as i32 - 1) as u32`. Both compute the same value; the second is what was written first,
and clippy rejected it. The measured diagnostic is:

> current MSRV (Minimum Supported Rust Version) is `1.95.0` but this item is stable in a `const` context since
> `1.97.0`

The workspace now pins `rust-version = 1.102` (`Cargo.toml:8`, inherited at `fibmalloc-core/Cargo.toml:6`), so
that diagnostic is history rather than a live constraint: re-measured with the intrinsic back in the body,
workspace clippy under `-D warnings` exits clean. Keeping the identity is now a fidelity choice, not a compulsion:
`fibmalloc-micron-dependency-sam.md:147` lists `BITS - leading_zeros()` for `bit_width` and reserves `ilog2()`
for `log2_floor`, so the body mirrors both the C++ (`sizeof(T) * 8 - countl_zero(x)`, `bits.hpp:509`) and this
repo's own mapping table. Not a workaround layered on the port - the table was right and I ignored it.

What is worth keeping from this is *why the probe missed it*. The pre-landing check was a standalone
`rustc -O` compile of a scratch file, and it passed. A bare `rustc` invocation does not read
`rust-version`, so it cannot reproduce this class of error at all - only `cargo clippy` inside the workspace
can. Any future probe that wants to clear a `const`-stable API has to run through the workspace, not as an
isolated file. Recorded here because the mistake is easy to repeat: the exact sequence was "measured
const-callability, saw it work, wrote it down as verified, and the gate disagreed."

The replacement form is closer to the C++ rather than merely legal: micron's `bit_width` is literally
`sizeof(T) * 8 - countl_zero(x)` (`bits.hpp:509`), so the body mirrors the source line for line.

### 16.2 Why not `ilog2`, measured

The micron dependency table maps `log2_floor` to `usize::ilog2` (`fibmalloc-micron-dependency-sam.md:147`),
and that mapping is not total:

- `ilog2(0)` **panics** (`argument of integer logarithm must be positive`) where `log2_floor(0)` returns
  `u32::MAX`, because `bit_width(0)` is 0 and the C++ subtracts 1 in `int` before converting to `unsigned`.
- `checked_ilog2(..).unwrap_or(..)` is not const-callable: `E0658 cannot call conditionally-const method
  Option::<u32>::unwrap_or`.
- `checked_ilog2(..).map_or(..)` is **also** not const-callable, `E0658` on `Option::<u32>::map_or`, because the
  default is a closure. This contradicts what the first version of the `bin` doc comment claimed; the mutant
  sweep is what caught it, which is the argument for keeping the harness rather than trusting the prose.
- `match size { 0 => u32::MAX, _ => size.ilog2() }` is const-callable and MSRV-clean and correct, and was
  passed over only because it invents a special case for an input the C++ handles uniformly.

Measured agreement between the chosen form and the `match`/`ilog2` form: zero differences over
`0..200_000`, and zero at every power-of-two boundary `2^k - 1, 2^k, 2^k + 1` for all k, on both
`rustc 1.102.0-nightly` and the pinned `stable-riscv64gc` 1.100.1.

### 16.3 Deviation 1: zero returns `u32::MAX`, and that is deliberate

`bin(0)` is `u32::MAX`. It is not a sentinel anyone may consume: the only real reader is
`direct_cache[bin(size)]` in `dedicated` (`:622`-`:623`), and `direct_cache` has `DIRECT_CACHE_BINS` = 64
entries, so `u32::MAX` is out of bounds. It is unreachable because `allocate` returns early on `!n` (`:827`)
and `:848` calls `bin(c.len / __fib_unit + 1)`, whose `+ 1` keeps the argument positive. Clamping to 0 was
rejected because it would turn a should-not-have-been-asked request into a real bin-0 allocation, while the
faithful value fails loudly at the index. No `debug_assert`, because the value is defined behaviour, not a
provable caller error.

### 16.4 What the harness learned, beyond the kill count

`scripts/mutate-bin-sam.py` needed a three-way classification that the other harnesses do not, and that was
forced by a measurement. The first sweep reported 12 of 21 mutants as `BAD-MUT`, which the existing convention
means "invalid, not a real mutant." They were not invalid: because `bin` is `const` and
`bin_is_const_callable` feeds it into a `static` array length, a wrong value fails *at compile time*. The
classifier could not tell "caught early by the battery" from "not expressible," so it hid twelve kills. The
three buckets are now `KILLED-RUNTIME` (a test failed), `KILLED-CONST` (compile error in `arena_test.rs`, i.e.
the battery caught it earlier), and `KILLED-NOTCONST` (compile error in `arena.rs`, i.e. `const`-ness itself
rejected the spelling).

Then every const-side kill is re-run with the oracles neutered - `bin_is_const_callable` rewritten to read its
values at runtime - so the sweep also answers "would the runtime battery catch this without the const test?"
It would, for all but one: **`bin: drop const` survives every runtime test**, which is the cleanest possible
statement of what that test buys. It is an independent path, not a substitute for assertions, and this is the
evidence for that claim rather than an assumption.

The three survivors are all `[equiv]` with a measurement behind each:

- `intrinsic bit_width instead of the identity`: same value on every input. This is the mutant that proves
  deviation 3 (the spelling) costs behaviour nothing. It also settled the MSRV question behind section 16.1:
  the intrinsic was rejected at pin 1.95 and is clean at 1.102, so the survivor is a fidelity finding now.
- `u32 wrapping_sub, no signed intermediate`: `bit_width()` already returns `u32` and its range is 0..=64, so
  the C++ `static_cast<int>` is a no-op over the whole domain and both routes land on `u32::MAX` at zero.
- `saturating_sub on the signed intermediate`: differs from `- 1` only if the value could pass `i32::MIN`.

Two harness bugs were found by running it, not by reading it, and both are the same bug class as the stale
citations in section 14:

- A pinned `[LO, HI]` range whose lower bound sat at the `pub fn` line *included the in-body comment*, which
  mentions `BITS`. The `u32::BITS not usize::BITS` mutant matched that prose, changed nothing executable, and
  was reported as a **survivor** - a fake gap. Fixed by discovering coordinates from exact line text and
  aborting at startup unless `bin`'s signature and body each match exactly once.
- A hardcoded body line went stale the moment the doc comment grew by three lines, so the first re-run
  mutated the wrong function entirely until the assert caught it.

`bin: u32::BITS` also exposed a subtler version of the same trap: written as `u32::BITS as usize`, the mutant
fails a *type* check rather than a value check, so it would have been counted as a kill for the wrong reason.
`usize::BITS` has type `u32`, so the type-correct comparison is `u32::BITS - size.leading_zeros()`, which now
dies on the value.

The final sweep is 27 mutants: killed=24, survived=3, unclassified=0, both files restored. Of the kills,
KILLED-RUNTIME=3, KILLED-CONST=10, KILLED-NOTCONST=11.

### 16.5 Phase-4 state after `bin`

U5 is down to `cache_whole`, `drop_direct`, and `dedicated`. All three are blocked, and for two different
reasons: `cache_whole` on `purge` (U11), `drop_direct` and `dedicated` on `ValueInitialised for Direct`, which
is blocked on the `runs.rs` `cache_bin` width. Nothing dependency-clean is left in U5.

Of the U6 set (`run_at`, `extent`, `temporal_key`, `forget_temporal`, `quarantine_run`, `release`),
`temporal_key` is the cheapest next unit: it is pure and its tables (`FIB_UNIT`, `FIB_DIRECT_LIMIT`, `RANKS`,
the class tables) are already ported. `run_at` and `extent` look dependency-clean too but need careful
region/window/direct discrimination and pointer casting. `release` is 107 lines and the core free path; it
should not be started while it is the only thing in sight.

**Phase 5 must not start until the user has done the kernel upgrade.** That gate is unchanged and it is
absolute: finishing phase 4 means stopping and reporting, not continuing into phase 5.

## 17. U6 `temporal_key`: a pure method, and the 141 claim that was never reachable

Upstream `temporal_key` is `arena.hpp:687`-`:694`. The range was wrong at first. The convention in this repo is
return-type line through closing brace, the same way `bin` is cited as `:597`-`:601`, so `:687` (the `unsigned`)
through `:694` (the `}`). A range ending at `:695` runs one line past the method into the blank between
members, and two sites in arena.rs had done exactly that. Corrected by `a6fbef0`.

The other three: `5cc5b3f` fixed a stale range in a test header comment, `d1544d6` replaced the one place the
tests cited `arena.rs:438` by number with a symbol reference to the paragraph that names the 143 entries, and
`7513a7f` is the port itself. The `d1544d6` change is the general lesson: correcting a coordinate inside a doc
comment breaks any *other* file that cited that comment by line number, so cite the paragraph by what it is
about, not by where it starts.

Landed as `7513a7f feat(arena): port temporal_key (U6) as a const method`.

### 17.1 Why it is `&self` but not `const fn`

The method is two returns. `:690` handles the class band and reads `__fib_classes_by_size.entries[(n - 1) / 32]`
`.cls`; `:691`-`:693` return `__fib_classes` plus a ternary, whose true arm (`:692`) is
`__fib_ranks.entries[(n + diagnostic + unit - 1) / unit]` and whose false arm (`:693`) is `__fib_rank_count`.
So there are two tables here (`CLASSES_BY_SIZE`, `RANKS`), not three, and five constants (`FIB_UNIT`,
`FIB_DIRECT_LIMIT`, `FIB_DIAGNOSTIC`, `FIB_CLASSES`, `RANK_COUNT`). No field of the arena is read.

Upstream declares it `const` on the arena, so the port keeps `&self` for signature parity rather than promoting
it to an associated function. It cannot be a `const fn`, because indexing a `static` array is not const-callable
under this crate's constraints; `bin` set that precedent. The method is callable but not evaluable at const
time, which is the whole reason the `temporal_key` mutation harness is one-way (17.4) where the `bin` harness
was two-way.

The rank lookup is `(n + FIB_DIAGNOSTIC).div_ceil(FIB_UNIT)`, and that `div_ceil` was forced. Written as the
transcription `(n + d + u - 1) / u`, clippy fires `manual_div_ceil`, and with `-D warnings` in the gate that is
a build failure. `div_ceil` is the same arithmetic and reads better; `d != 0` under doctor and it still agrees.

The index into `RANKS` needs no clamp. The ternary's guard `n <= FIB_DIRECT_LIMIT - FIB_DIAGNOSTIC` is itself
the bound: it caps `n + diagnostic` at `FIB_DIRECT_LIMIT`, so the quotient is at most 64, inside the 512-entry
table. An earlier draft added a defensive `min`; the harness proved it dead (the `dead min clamp` mutant
survived as `[equiv]`), so it was removed rather than left as unreachable insurance.

### 17.2 The zero case is a contract, not a value

`temporal_key(0)` is undefined upstream. C++ computes `entries[(n - 1) / 32]` at `:690`, and with `n = 0` that
is `(0 - 1) / 32` on an unsigned: a huge index far past a 128-entry table. An out-of-bounds read, not a wrapped
small one. The port does not reproduce the UB. It `debug_assert!`s that `n != 0`, naming the caller's
obligation to reject the empty request first, and in release the out-of-range index panics instead of silently
reading past the table. The caller is `launder` (signature `:1067`), which does guard: `if ( !n ) return {};`
at `:1071`, three lines before `last_temporal[temporal_key(n)]` at `:1074`. An earlier note placed that guard at
`:828`, which is not where it is. The zero test follows the debug/release split already used for
`prepare_window`.

### 17.3 The 141 was a ceiling, not a reachable key

This was the real correction. The `LAST_TEMPORAL_LEN` paragraph and two test comments all said the rank arm
tops out at `129 + 12 = 141`. That number is `FIB_CLASSES + (RANK_COUNT - 1)`, which is the largest value the
*formula* could name if rank 12 were ever produced. It is not: `RANKS` reaches 12 only at index 234, and the
reachable unit index stops at 64 where `RANKS[64] = 9`. Measured over the whole band, the largest key
`temporal_key` can produce is **138**, not 141. Index 141 exists in the array but no in-band size ever writes
it; index 142 is reachable, but only through the spare arm (`:757`), never through a rank.

Proving it needed a dense sweep, not sample points. The band test had checked five sizes and asked only that
the key fall in `FIB_CLASSES..FIB_CLASSES+RANK_COUNT`, i.e. 129..142. Every value in that half-open range
passes, so a test that only asserts membership can never separate a band that tops out at 138 from one that
reaches 141; it also accepts 139 and 140, which nothing produces. The fix (commit `14ec6ca`) sweeps every `n`
from `FIB_UNIT` to the limit, tracks the observed max, asserts it is 138, and asserts separately that index 141
is never touched. Both comment corrections are line-count-neutral on purpose: arena.rs is cited as far down as
`:3786`, so a net line insert above that would shift every one of those citations and trip the drift gate.
Keeping the arena.rs edit a 2-for-2 swap is what let `drifted=0` survive. The additions to arena_test.rs start
at its `:6504`, past the highest cited line in that file (`:1846`), so they are free to grow.

### 17.4 The harness, and what it taught

`scripts/mutate-temporal-key-sam.py`, landed as `773fc18`. 26 mutants, killed=22, survived=4, bad=0, and
restored clean. Identical counts under both `--lib` and `--lib --all-features`.

All four survivors are `[equiv]`, but the reason differs per mutant and only two of the four reasons are
unconditional. Measured on this build: `FIB_DIAGNOSTIC` = 0, `DOCTOR` = false (`config.rs:135`, not a feature
flag), `FIB_UNITS` = 511, `RANKS.len()` = 512.
- `dead min clamp` and `wrapping class index` are equivalent by arithmetic that holds in every configuration.
  The reachable index is at most 64, so `.min(511)` never binds, and for `n >= 1` the `wrapping_sub` is the
  ordinary subtraction the code already does. A test cannot kill a mutant that has no input which separates it.
- `limit adds diagnostic` and `rank index ignores diagnostic` are equivalent **only while `FIB_DIAGNOSTIC` is
  0**, because then `LIMIT - 0 == LIMIT + 0` and `n + 0 == n`. Their `[equiv]` tag is a claim about the shipped
  configuration, not about all configurations. That is worth naming, because a `cargo test --all-features` run
  looks like it broadened the sweep and does not: `--all-features` selects `run-batch`, which never touches
  `DOCTOR`. The two are not genuinely covered until a doctor build exists, and the harness takes `--all-features`
  as an argument precisely so that day the sweep is one command, not a rewrite.

Two harness defects surfaced before any result was trustworthy, the same class of bug as the `bin` lane found:
- a `rank index floors` mutant replaced `div_ceil(FIB_UNIT)]` with `/ FIB_UNIT]` and silently dropped the
  leading dot, producing a syntax error (scored BAD-MUT) instead of a floor mutant;
- a mutant targeted `ClassEntry.tier`, a field that does not exist (`ClassEntry` is `cls` + `magazine`).
Both are fixed by having the harness discover coordinates from the signature line and bound them at the
method's own closing brace, and by refusing edits on comment lines, rather than trusting stale line ranges.

### 17.5 Phase-4 state after `temporal_key`

U6 is down from six units to `run_at`, `extent`, `forget_temporal`, `quarantine_run`, `release`. The cheapest
next is `forget_temporal` (`arena.hpp:696`-`:705`): it reads `__fib_lookup`, discriminates direct from run
ranges, and clears `temporal` - small, and its tables exist. It still needs current-source triage because the
direct-versus-run discrimination may pull in region/window helpers the way `bin` did. `run_at` and `extent`
look dependency-clean but need careful acquire reads and pointer/layout reasoning. `release` is the 107-line
core free path and should not be the only thing in sight.

U5 stays blocked: `cache_whole` on `purge` (U11), `drop_direct` and `dedicated` on `ValueInitialised for
Direct`, whose root blocker is the `runs.rs` `cache_bin: usize` versus C++ `unsigned` layout divergence.

**Phase 5 must not start until the user has done the kernel upgrade.** Unchanged, still absolute.

## 18. U7 `run_at`, and the downcast that has no Rust equivalent

Upstream `run_at` is `arena.hpp:665`-`:672`, four body lines. Landed as `dfc70fd feat(arena): port run_at
(U7) as an associated function`, tested by `bdb656d` and `c909835`, mutation-swept by `2e5c871`.

The citation was wrong in the tree before this. `arena.rs` had it as `:666`-`:670`, which starts at the
parameter line and ends one short of the closing brace. Corrected to `:665`-`:672` in the port commit, the
same convention `bin` (`:597`-`:601`) and `temporal_key` (`:687`-`:694`) use.

### 18.1 The blocker, measured

Upstream narrows its argument with `static_cast<__fib_window *>(r)` at `:668`, which works because
`__fib_window` inherits `__fib_region` and the base subobject of a single-inheritance class is at offset 0.
This port uses composition instead of inheritance (`Window { region, .. }` at `runs.rs:482`, `Direct { region,
.. }`), and none of `Region`, `Window`, or `Direct` is `#[repr(C)]` (`region.rs:66`, `runs.rs:292`/`:482`).
Without a layout guarantee the compiler may reorder fields, so a bare pointer cast from `*const Region` to
`*const Window` would be UB regardless of where the field happens to land today.

Measured on this build with a temporary `offset_of!` probe, then removed:

| quantity | value |
|---|---|
| `offset_of!(Window, region)` | 143328 |
| `size_of::<Window>()` | 149552 |
| `size_of::<Region>()` | 40 |
| `offset_of!(Window, runs)` | 248 |
| `offset_of!(Window, start)` | 143368 |
| `offset_of!(Direct, region)` | 88 |
| `size_of::<Direct>()` | 136 |

The first number is not arbitrary and that matters for how much to trust it. `runs` opens at 248 and `Run` is
280 bytes (measured, same probe), so the runs array ends at exactly `248 + 511 * 280 = 143328`. The compiler
placed `region` immediately after the giant array, which is why the first *declared* field is the *last* one in
memory. The `region`-then-`start` adjacency also explains `window_start = 143368 = 143328 + 40`.

What a bare cast would actually do, worked through from measured field offsets rather than asserted. `lookup`
hands back a pointer to the embedded `Region` (`region.rs:386`), and the
`publish` at `region.rs:309` stores
`&Region`, so a
cast to `*mut Window` makes the compiler resolve every field against a baseline 143328 bytes too high. Inside
`Window`, `region` is at 143328, `start` at 143368 and `base` (at offset 8 within `Region`) therefore at 143336,
so `w.start[page]` lands at `R + 143328 + 143368` and `w.base` at `R + 143328 + 143336` - against a `Window`
that is only 149552 bytes. `forget_temporal`'s `run_at(range, p)->temporal` (`arena.hpp:703`) would be reading
well past the object.

`extent`'s direct arm (`arena.hpp:678`-`:679`) is the same shape and worth spelling out, because it reads like
it might be harmless. Measured on `Direct`: `next` 0, `capacity` 16, `region` 88, `live` 128, `temporal` 129,
size 136. With `R` the true region address, `R = D + 88`, so the cast's read of `d->base` (region at 88, ptr at
96) touches `D + 184` and `d->live` touches `D + 216`, which are 48 and 80 bytes past the end of a 136-byte
object. Not a plausible-looking wrong value but an out-of-bounds read, and therefore UB the instant the field is
touched. That is the class of bug a bare cast imports and an `offset_of!`-based narrowing does not.

Two consequences worth stating plainly:

1. Any future narrowing from a `lookup` result must use `offset_of!(Window, region)` / `offset_of!(Direct,
   region)` at the point of use, container-of style. Not a bare cast, and not a hard-coded 143328 either: the
   number is a property of the current `runs.rs`, and `arena.rs` already warns about exactly that class of
   staleness in its layout-guards `const _: ()` block, where the `size_of::<Arena>()` bound is deliberately a
   range because "the embedded non-`repr(C)` types (`Region`, `Run`, `Window`, `Magazine`) may change width with
   a `runs.rs` edit". That note is cited by what it says, not by a line number, for the reason 17.3 gives.

2. This blocks `extent`, `forget_temporal`, and `release`, all of which start from a region pointer. A
   narrowing helper is now a unit of its own, ahead of those three.

### 18.2 The port shape

`run_at` itself dodges the problem by not narrowing. Rust takes `&mut Window`, which every upstream caller
already has in scope, so the cast never appears:

```rust
pub fn run_at(w: &mut Window, p: *const u8) -> Option<NonNull<Run>>
```

Three further choices:

- **`&mut`, not `&`.** The return is a mutable run handle. Returning `NonNull<Run>` derived from a shared
  borrow would let a caller mutate a run through `&Window`, which is unsound. `release_run` already takes
  `&mut Window` for the same reason.
- **Wrapping subtraction.** Matches `region::lookup`'s treatment of its offset from the base, so a `p` below
  `base` produces a huge page that fails the bound loudly instead of panicking inside the subtraction.
- **`debug_assert!` instead of a clamp.** Upstream reads `start[page]` unchecked and is safe because a genuine
  in-window `p` satisfies `page < FIB_UNITS` (`region.bytes <= FIB_UNITS * FIB_UNIT`). An out-of-window `p` is
  a caller bug there and a caller bug here; the assertion names the contract rather than borrowing the panic's
  wording as documentation.

### 18.3 What the tests had to prove, and one that was initially circular

Nine tests total. Eight run over a `BackedWindow` fixture (a boxed `Window` whose `region.base` points at a
leaked `FIB_UNITS * FIB_UNIT` allocation, with `mark(at, units)` writing the real `at + 1` marker protocol
across a span). Coverage: all-zero yields `None`; a marker decodes to the *starting* run not the following one;
every page of a multi-page span resolves to the same run and the page past it yields `None`; two runs resolve to
their own indexes; the page is the floor of the byte offset; the last page of the window is reachable; an
address below base is a contract violation; exactly one page past the window is rejected. The ninth is
end-to-end against the real publisher, using `serialise()` and `new_small(41)` rather than the fixture, because
the fixture's markers are ones the test invented.

That ninth test was a tautology in draft and the premise assertion is what makes it evidence. As first written
it created a granted run `r`, called `run_at`, and compared the result against `r` - but if that run had lived
anywhere other than `runs[at]`, the comparison would still have passed for the wrong reason. `bdb656d` landed
with an explicit `assert_eq!(r.as_ptr(), addr_of_mut!((*w).runs[at]))` *before* the per-page loop, so the
per-page agreement is evidence that the marker decodes to `at`. This is the same defect class the `temporal_key`
sample-point band test had (17.3): a check that passes for a reason unrelated to the property being claimed.

### 18.4 The sweep, and two harness defects found while building it

`scripts/mutate-run-at-sam.py`: 18 mutants over the four body lines, three-way classification, coordinates
discovered from the exact signature text and bounded at the method's own closing brace, with comment lines
refused. That design is not a repeat of 17.4 for style; a pinned `[LO, HI]` range goes stale the moment a doc
comment above the function grows, and then a mutant edits prose and reports a false survivor.

Result in both the default and `--all-features` profiles: **killed=14 survived=4 bad=0 restored=yes**, with
identical counts. The four survivors are all labelled `[equiv]`:

| survivor | why no test can kill it |
|---|---|
| `clamp shadowed by assert` | in a debug build the `debug_assert!` above fires before the clamped index is reachable |
| `marker read relaxed` | single-threaded tests cannot observe ordering; the pair is `publish_run`'s release |
| `marker read seq_cst` | same |
| `zero test as le` | for an unsigned, `first <= 0` is exactly `first == 0`, so no input can separate them |

Two of those labels are honest scope statements, not passes. The ordering pair bounds what this instrument can
prove: killing them needs a concurrency harness, a different tool, and none is claimed here. The clamp mutant's
label is **profile-scoped** - a release sweep would let the clamp become observable - and saying so in the
mutant's name is what distinguishes a measured equivalence from an assumed one.

The first sweep found two real gaps, both from the same missing input. `bound inclusive` (`page < FIB_UNITS` to
`<=`) survived because the below-base test cannot catch it: there the offset wraps to a page vastly larger than
FIB_UNITS, so both `<` and `<=` reject it. The only separating input is `page == FIB_UNITS` exactly, which
`c909835` now feeds, distinguished by *panic message* since correct code fails the assertion while the mutant
reaches the array and fails out of bounds. That killed it.

And two harness bugs had to be fixed before any number was trustworthy:
- an anchor written as `if first == 0 {` never matched, because the crate sets `use_small_heuristics = "Max"`
  and rustfmt collapses that branch onto one line. The anchor moved to the collapsed form. A whitespace-
  sensitive anchor is a claim about how rustfmt formats this file, which is exactly the kind of claim to verify
  rather than assume.
- the clamp mutant reported a bare `SURVIVED`. An unlabeled survivor reads as "your battery has a hole" and
  sends the next reader hunting for a test that does not exist, so it is now `[equiv]` with its cause in the
  name.

### 18.5 A process slip, recorded because it nearly produced a dirty land

`c909835` committed the boundary test while the claim chain was broken. The command was
`acquire <path> "note" 2>&1 | tail -1` followed by `git add && git commit`. Piping through `tail` sets `$?` to
tail's status, so the `locks: DENIED - ... you do not hold its claim` line scrolled out of the shown output and
the refusal was never seen. The commit and the `land` both succeeded anyway, because the file had in fact been
released moments earlier and nothing was contested, so no harm resulted. But the same masking over a genuinely
contended file would produce a land with no claim, which is the failure the guard exists to stop.

Standing rule: never pipe `acquire`/`land` into `tail`, `head`, or `grep`. Run them bare, or capture and check
the status explicitly. The `rc=0` echo on later calls is doing that job.

### 18.6 Phase-4 state after `run_at`

Done: U5 `whole`, U5 `bin`, U6 `temporal_key`, U7 `run_at`. Gates at `2e5c871`: 295 tests default, 294
`--all-features`, `fmt` and `clippy -D warnings` clean, `range_fail=0`, `drifted=0`, pushed.

Remaining U6: `extent` (`:674`-`:685`), `forget_temporal` (`:696`-`:705`), `quarantine_run`, `release`. The
narrowing helper now sits in front of the first two. Note when triaging `forget_temporal` that upstream
`arena.hpp:703` calls `run_at(...)->temporal` with no null check, so a temporal chunk whose address resolves
to no run is a dereference of a possible null there - the Rust version has to decide what `None` means rather
than inherit an unchecked `->`. `extent` is the cheaper of the two: it branches on `range->direct` at `:677`,
needs both narrowings, and then only `Run::index`, `Run::has`, and the class capacity/length reads.

U5 stays blocked: `cache_whole` on `purge` (U11), `drop_direct` and `dedicated` on `ValueInitialised for
Direct`, whose root blocker remains the `runs.rs` `cache_bin: usize` versus C++ `unsigned` divergence.

**Phase 5 must not start until the user has done the kernel upgrade.** Unchanged, still absolute.

## 19. U8 region narrowing landed, and what Miri caught that review did not

`window_of` / `direct_of` landed in `3246af1`, pinned by `2957579`, swept by `f176b68`. These replace the 13
`static_cast<__fib_window *>` / `static_cast<__fib_direct *>` sites section 18 counted.

### 19.1 The shape of the fix

Upstream narrows for free. `__fib_window` inherits `__fib_region` (`fib_runs.hpp:284`), and the base subobject of
a single-inheritance class is at offset 0, so an `__fib_region *` and the `__fib_window *` owning it are the same
number. This port composes (`Window { region, .. }`, `runs.rs:482`), gives none of the three types a `#[repr(C)]`,
and `region::publish` hands out the *inner* field address (`region.rs:331` stores `region as *const Region`), so
`lookup` returns a pointer to something embedded, not to an object base.

The helpers therefore subtract a compile-time `offset_of!` rather than casting. `offset_of!` is evaluated against
the real layout at each use site, so the helpers cannot go stale when `runs.rs` changes width, which is the
failure section 18 warned about and the reason `arena.rs` keeps the `size_of::<Arena>()` guard as a range.

Three deliberate departures from the C++:

1. Null maps to null. Upstream would dereference null at `arena.hpp:668` if `lookup` missed; a caller that forgot
   to test gets a null narrowed pointer it must test again instead of a wild address.
2. `unsafe fn`, not a safe function that trusts its input. The embedding precondition cannot be checked, and the
   body has to read a field to assert on it. Same reasoning `remember_hint` records for its own marker.
3. The returned pointer is `*const`, and deriving `*mut` from it is the caller's problem, guarded by holding the
   arena gate. `gate::Owner` is the port's proof of exclusive access, where the C++ carries that requirement as
   `__fib_gate::owner access{ __gate }` at each call site rather than in the type.

### 19.2 The offsets, measured and kept out of prose

`offset_of!(Window, region)` and `offset_of!(Direct, region)` are printed by the
`narrowing_offset_is_not_zero_and_is_measured_not_assumed` test with a `SAM measured` prefix, alongside
`offset_of!(Region, direct)` and `size_of::<Region>()`. They are deliberately *not* written into the doc comments.

That is a change from the first draft of this unit, and from section 18's own table. A number in prose cannot
detect the layout moving under it; a number in a test either passes or fails. So `window_of`'s comment says the
field "is not at offset 0" and points at the test, instead of restating the figure. The in-body `SAFETY` comment
lost its "offset 33" for the same reason.

The test also asserts `offset_of!(Region, direct) < size_of::<Region>()`. Both helpers read that field, so if it
ever escaped the object the asserts would be reading adjacent memory and still pass.

### 19.3 Miri was the useful instrument here, and it found two real defects

Miri is installed on the active nightly (`miri 0.1.0 (fb83c26bd 2026-12-12)`, with
`miri-riscv64gc-unknown-linux-gnu`). Review and the native suite passed both of the following; only Miri rejected
them.

*Out-of-bounds pointer formation in a landed test.* `run_at_address_below_base_is_a_contract_violation` computed
the sub-base address as `bw.base.sub(FIB_UNIT)`. `sub` requires the result to stay within the same allocation, so
forming a pointer one page *below* the buffer is UB at the moment of arithmetic even though nothing dereferences
it. Now `wrapping_sub`, which is also a safe method, so the surrounding `unsafe` block came off too.

*Alignment violation in a test fixture.* The first `direct_of` test built its `Direct` by leaking a
`vec![0u8; size_of::<Direct>()]` and casting the result. `Vec<u8>` carries alignment 1 through the allocator and
the buffer Miri reported satisfied 4, while `Direct` needs 8: "accessing memory based on pointer with alignment
4, but alignment 8 is required". Replaced with an initialised `Box<Direct>` literal. There is no `impl Direct`
(`runs.rs:555`) and `ValueInitialised for Direct` is still open, so the literal spells all eight fields.

Both fixes are in `2957579`. The general lesson is that a fixture assembled from raw bytes is exactly where
alignment and provenance bugs hide, because the compiler never sees the intended type.

### 19.4 Negative control: the bare cast really is UB, not just ugly

Section 18 argued a bare `region_addr as *const Window` would be wrong. That was inference from layout. It is now
measured. A temporary probe (not landed) did precisely what the C++ does, then read a field through the result:

```rust
let region_addr: *const Region = core::ptr::addr_of!(bw.w.region);
let bare = region_addr as *const Window;
let v = unsafe { core::ptr::addr_of!((*bare).runs_in_use).read() };
```

Miri: `Undefined Behavior: in-bounds pointer arithmetic failed: attempting to offset pointer by 144390 bytes, but
got alloc135410+0x22fe0 which is only 6224 bytes from the end of the allocation`.

So the C++ idiom translated literally is not a style problem and not merely a layout smell; it is an out-of-bounds
access the tooling flags as UB. The probe was removed and the tree confirmed clean afterwards.

### 19.5 The one claim I nearly wrote down wrong

The first draft of this unit, and the `arena.rs` comment, both said the `usize` round-trip form
`(region as usize - off) as *const Window` is "invalid to dereference" and that Miri rejects it. Tested, that is
too strong:

| form | native suite | `cargo miri` | `MIRIFLAGS=-Zmiri-strict-provenance cargo miri` |
|---|---|---|---|
| `region.cast::<u8>().wrapping_sub(off).cast()` | passes | passes | passes |
| `(region as usize - off) as *const Window` | passes | **warning only**, then passes | **error** |

Plain Miri emits `integer-to-pointer cast` and continues, because the `as usize` legitimately *exposes* the
address, so the reverse cast is permitted under exposed-provenance rules. The strict-provenance flag is what turns
it into `unsupported operation: integer-to-pointer casts and ptr::with_exposed_provenance are not supported`. The
code comment now says exactly that, and the documented gate in the U8 section header uses the flag because it is
the only configuration that distinguishes the two spellings.

Nothing about the chosen form was wrong. The *justification* for it was overstated, and the overstated version was
about to be recorded as a tool result. Worth keeping as an example of the same failure as a wrong citation:
asserting what a tool would do, instead of asking it.

### 19.6 The sweep: 26 mutants, 22 killed, 4 labelled

`scripts/mutate-narrow-sam.py`, run against the committed code, identical counts under `--all-features`, and
`arena.rs` verified byte-identical after the sweep.

Killed, and these are the ones that matter: offset set to 0 (which is literally upstream's assumption), the two
offsets swapped, an unrelated field's offset, off by one, `wrapping_add` instead of `wrapping_sub`, scaling by
element size, the null guard dropped or inverted, null mapped to a plausible non-null address, the discriminant
assert neutered or polarity-flipped, and both assert message texts.

Survivors, all `[equiv]`, with the reason measured rather than asserted:

- `[equiv] wo: byte cast signed` - the sign of the intermediate byte type does not affect the address.
- `[equiv] wo: wrapping_sub to sub` - agree on every in-bounds input these tests build; they can only diverge on a
  fabricated pointer, which is outside the contract because narrowing it is UB anyway.
- `[equiv] wo/do: usize round trip` - survives because the address is right. 19.5 is the caveat: it is a measured
  limit of a native-profile sweep, and the strict-provenance Miri gate is what catches it.

Two harness defects surfaced while building it, both fixed in `f176b68`:

1. A mutant that segfaults the test binary produces no `test result:` line, and the inherited classifier scored
   that BAD-MUT. Dropping the null guard is the single most important mutant in this set, so scoring it as "not a
   legal mutant" hides the strongest evidence. `classify` now separates "did not compile" from "ran and died", and
   reports the mechanism.
2. `wrapping_sub` to `sub` was not a legal mutant as first written, because `sub` is an unsafe method and the edit
   failed with E0133. The rewrite adds the `unsafe` block. Worth noting the shape of the mistake: the harness
   blamed the code for a defect in itself.

### 19.7 What U8 unblocked

`extent` (`arena.hpp:674`-`:685`), `forget_temporal` (`:696`-`:705`), and `release` all begin with a `lookup`
result and narrow it, which is why they were blocked. They can now be written against `window_of` / `direct_of`.

Two decisions still open, and neither is about narrowing:

- `extent` calls `run_at(range, p)` where `range` is a region pointer. U7's `run_at` takes `&mut Window`, which is
  how the port sidestepped the downcast. Porting `extent` means choosing between an immutable run locator, a
  contract that obtains `&mut Window` under the gate, or splitting `run_at` into a mutable handle and a read-only
  locator.
- `forget_temporal` at `:703` does `run_at(...)->temporal = false` with no null check, so a temporal chunk that
  resolves to no run dereferences a possible null. The Rust version has to decide what `None` means instead of
  inheriting the `->`.

### 19.8 Process notes from this unit

A stale coordinate in section 18, caught by reasoning and not by any gate. Section 18 was written to warn that a
hard-coded `arena.rs` line number goes stale, and it cited a line by exactly such a number. Adding 88 lines above
it in the same file moved the target, so the paragraph about staleness became the one stale thing in the document.
`31a7cb3` replaced the coordinate with a quote and the item's name; the old number is not repeated here, since
grepping for it is exactly how a reader ends up trusting a dead coordinate. No gate could have caught this:
`check-cited-drift-sam.sh` compares cited lines in *upstream*, and a self-referential coordinate inside one's own
moving file drifts freely. The only reason it was noticed is that the next edit to `arena.rs` landed above it.

`scripts/locks-sam.sh` did its job twice. Acquiring `arena_test.rs` was refused until `arena.rs` was landed, which
forced the two commits the one-file rule asks for instead of one mixed commit. And it refused the untracked
harness script until it was adopted with a stated reason, so provenance is recorded rather than assumed.

Miri limits, so the next reader does not chase them: it refuses the real mapping path,
`mmap/mprotect with protections other than PROT_READ and PROT_READ|PROT_WRITE`, so
`run_at_finds_a_real_published_run` and `lookup_then_narrow_reaches_the_published_window` stay native-only. The U8
header lists which tests are under the Miri filter and why the two are not.

**Phase 5 must not start until the user has done the kernel upgrade.** Unchanged, still absolute.


## 20. U9 `extent` landed, and the locator question it forced

`extent` and `run_at_shared` are `dd0a758`, tested by `9273667`, swept by `c4f992c`. The `Run::index` change that
`extent` depends on is a separate thread of work: `b423d67`, pinned by `b0b4f30`, then narrowed twice by `00c9ef5`
and `ce818ef`.

One naming note before anything else, because it will bite a reader who carries a unit label from this section to
the plan. The two number differently. Plan §8 puts `run_at`, `extent`, `temporal_key`, `forget_temporal`,
`quarantine_run` and `release` together as **U6**, and reserves **U9** for the eight-function foreign-query block
at `arena.hpp:1131`-`:1182`. This lane built them in smaller steps and labelled those steps in build order, so its
U6 is `temporal_key`, its U7 is `run_at`, its U9 is this unit, and region narrowing got a label here (U8) that the
plan's table does not have at all - plan U8 is the public alloc/free surface, a different body of work. Where the
two disagree the function names are the claim, not the numbers.

### 20.1 What the port wrote, and where it differs

Upstream's `extent` is `arena.hpp:674`-`:685`, one branch on `range->direct` and a three-step fall-through. The
port (`arena.rs:4813`-`:4853`) keeps that shape and takes four deliberate departures, which its own doc comment
lists:

1. `static_cast` becomes `window_of` / `direct_of`. This unit is U8's first real consumer; grepping `arena.rs` for
   either name outside its own definitions finds exactly two call sites, both inside `extent`. No landed
   production code called them before.
2. The window arm goes through a new **read-only locator** rather than the landed `run_at`, because `run_at`'s
   signature promises exclusive access. Section 20.2 is about that choice.
3. `has(slot)` is never reached with a negative index. Upstream is safe there because C++'s `&&` short-circuits on
   `slot >= 0`; the port converts the `i32` through `usize::try_from` first, so the rejection is in the type and not
   inherited from operator precedence.
4. No clamp against `RUN_SLOTS`. `index` already answers -1 past `slots`, and `slots` is capped where it is set. If
   the metadata is corrupt, `has` indexes `[AtomicU8; RUN_SLOTS]` and panics. Clamping instead would convert corrupt
   bookkeeping into the value `"not ours"`, which is the one answer `__size_of_alloc` cannot distinguish from a
   genuinely foreign pointer.

Plus a fifth, small: `extent(null, p)` is 0. Upstream dereferences `range->direct` at `:677` before anything else,
so it has no null case to port. The port is total, and 0 is already what `:1134` returns for an unowned pointer.

`extent` is an associated function with no `self` receiver, matching upstream's `static`, and `#[must_use]`. Like
`run_at` in section 18, the reason is the signature: a size query wants a region pointer and an address, not an
arena.

### 20.2 The locator decision, and why it is not cosmetic

Section 19 left this open with three options. The port took the first: a second function.

`ArenaState::run_at` (`arena.rs:4683`) takes `&mut Window`, because U7 needed the signature to license handing out
a writable run. `extent` cannot use it. `__size_of_alloc` (`arena.hpp:1131`-`:1135`) is `const noexcept` and takes
no gate, and `malloc.hpp:501` and `doctor.hpp:762` call it on an address the calling thread was never granted
exclusive access to. Fabricating `&mut Window` there would be a mutable reference to an object another thread may
be in, which is UB regardless of whether anything writes through it.

So `run_at_shared` (`arena.rs:4724`-`:4737`) is `arena.hpp:665`-`:672` read-only: identical body, `&Window` in,
`Option<&Run>` out. Upstream can express that with one function because a C++ pointer does not record write
permission; the port has to say it twice.

The cost is a duplicated marker protocol, and duplication is where transcription errors live. Two things bound
it:

- **No common helper on purpose.** Factoring the page arithmetic out of both would move `run_at`'s body out of the
  span `scripts/mutate-run-at-sam.py` measures, which invalidates landed U7 evidence instead of relocating it. That
  is also why `run_at_shared` got its own mutation battery rather than inheriting U7's: U7's harness bounds itself
  to `run_at`'s signature line, so the copy was measured by nothing until now.
- **Pinned behaviourally instead.** `run_at_shared_and_run_at_agree_on_every_page` runs both forms over every page
  for three marker layouts and requires the same answer, so drift fails a test rather than compiling quietly.

The boundary tests are duplicated for the same reason. `run_at_shared_exactly_one_page_past_the_window_is_rejected`
is not a re-run of `run_at_exactly_one_page_past_the_window_is_rejected`: the bound lives in the copied body, so
`extent`'s own path needs it pinned on its own terms. The `c4f992c` message records that two `run_at_shared`
mutants (`bound inclusive`, `bounds assert never fires`) survived the first version of this harness for exactly
that reason, that the boundary test closed them, and that a below-base input cannot close them either because the
wrapped page number is huge rather than equal to `FIB_UNITS`.

### 20.3 Zero is the only answer that can mean "not ours"

Every arm returns 0 rather than a length it cannot vouch for, and the reason is mechanical: `present`
(`arena.hpp:1143`-`:1147`) is `__size_of_alloc(p) != 0`. A mutant that returns a plausible nonzero number where 0
is correct does not crash anything, it makes the allocator report a dead address as live. Six ways to be "not
ours", and the arm that closes each:

| input | arm that rejects it | test |
|---|---|---|
| null region | the total-function guard | `extent_null_region_is_zero` |
| live direct, address not the base | identity, not containment | `extent_direct_interior_address_is_zero` |
| direct whose `live` cleared | the acquire load | `extent_direct_not_live_is_zero` |
| window page with no marker | `run_at_shared` -> `None` | `extent_unpublished_window_is_zero` |
| pointer that is not a slot start | `index` -> -1 | `extent_classed_run_reports_capacity_per_slot` |
| slot start that is no longer handed out | `has` -> false | `extent_whole_grant_reports_full_extent` |

The order matters and the tests preserve it: locate, then identify the slot, then check liveness. Skipping the last
step reports the size of a freed slot, which is precisely the answer `present` is supposed to refuse.

Two fixture details are load-bearing and both came from running things rather than from reading code:

*`capacity` and `stride_for(cls)` (`runs.rs:841`) are the same number for every real class in this profile*,
because `new_small` sets `capacity = usize(cls) * 32` (`arena.hpp:449`) and the stride rounding at `runs.rs:842`
lands on the same multiple when `FIB_HEAD` and `FIB_RZ` are 0. So a test built on honest-looking metadata cannot
tell a `lengths.get(slot, capacity)` mutant from a `stride` mutant. The classed test overwrites `capacity` with
`0xDEAD` after the per-slot sweep and re-queries, with the message "the reported length is `capacity`, not stride,
slots, or reciprocal" - the only thing that proves where the number came from. The `c4f992c` message calls this the
sweep's second finding: a harness that reports green on a fixture where the two are equal is measuring nothing.

*`new_small` publishes a run without claiming slot 0.* The end-to-end test's middle assertion is `extent == 0` on
a freshly granted run, and that is correct: upstream's `new_small` (`arena.hpp:433`-`:458`) never calls `r->set`, so
liveness belongs to the granting caller (`:586` in `whole`). The first draft asserted the capacity straight after
`new_small`, which would have measured nothing about the liveness arm and would also have failed. The test now
asserts both halves: 0 while unclaimed, `capacity` after `set(0, true)`, 0 for the never-claimed slot 1.

### 20.4 `Run::index`: corrected, tested, and *not* reachable in this profile

`Run::index` (`runs.rs:458`) now computes the offset with `wrapping_sub`. Upstream's difference is unsigned, so a
pointer below the run address wraps to a huge value, the exact-offset test fails, and the answer is -1. A plain Rust
`-` on `usize` panics on that same input in a debug build and wraps in release, which makes a size query's answer
depend on the assertion profile. That is the change in `b423d67`, pinned by `b0b4f30`.

The reachability claim needed walking back twice, and the walking-back is part of the record:

- `b423d67`'s message asserted the plain-subtract panic was live through `ArenaState::extent` in the shipped
  profile. `00c9ef5` measured that it is not. `run_at` resolves a page and `new_small` sets the run's address to
  that page's start plus `FIB_HEAD` (`arena.hpp:450`), so a below-address pointer needs `FIB_HEAD > 0`, and
  `FIB_HEAD` is 0 here. The first slot sits exactly on the page boundary.
- `ce818ef` caught the same overstatement repeated in the test header that had been written alongside it, and
  narrowed that test's claim to what it actually pins: those fixtures set `address` directly, so they pin the -1
  semantics for every profile, including ones where the header band does exist.

So the honest form is: the semantics were wrong, they are now right, they are pinned by tests that manufacture the
header gap, and no pointer reachable through `extent` in the shipped profile exercises it. `extent_below_the_run_address_is_zero`
is where that manufactured gap lives (`HEAD_GAP = 64`), and it asserts the setup on every offset - that
`run_at_shared` really does resolve the run for a below-address pointer - because otherwise the following 0 would
prove nothing.

**`FIB_HEAD = 0` is a property of the shipped profile, not a theorem.** `FIB_DIAGNOSTIC` (`config.rs:125`) is 0
unless `DOCTOR` (`config.rs:135`) is on, `FIB_RZ` (`config.rs:128`) is 0 unless `REDZONE` is on, and
`FIB_HEAD` is their sum (`config.rs:131`). `head_is_zero_in_the_shipped_profile` (`config.rs:533`) pins all three
at 0 and separately pins the gated widths (`HDR_OFFSET == 32`) so flipping a switch moves exactly one constant.
Flipping either switch moves every run's user address and makes the header band real, which is the shape upstream
wrote this arithmetic for.

### 20.5 The sweep: 52 entries, 43 killed, 9 labelled, measured again in this session

`scripts/mutate-extent-sam.py` sweeps two spans, found by exact signature text rather than by hardcoded line ranges:
`extent` at `arena.rs:4813`-`:4853` and `run_at_shared` at `arena.rs:4724`-`:4737`. Parsing the `MUTANTS` list gives
**52** entries, tagged 41 plain, 9 `[equiv]`, 2 `[compile]`. The harness does not print a total anywhere - its
summary lines are `killed=/survived=/bad=` and "equivalences asserted" - so the 52 has to be derived from the file.

Re-run in this session against the committed code, exit 0, `arena.rs` verified byte-identical afterwards:

```text
killed=43 survived=9 bad=0 restored=yes
equivalences asserted: 9
```

Per-status, counted off the same log: 41 `KILLED-RUNTIME`, 2 `KILLED-COMPILE`, 9 `SURVIVED`. Note how the 43
splits. The two compile-kills are the narrowing swap in each arm: `window_of` returns `*const Window` and
`direct_of` returns `*const Direct`, so writing the wrong one is not a bug a test has to catch, it is a type error.

The nine survivors, each labelled `[equiv]` in the harness list, with the line the log reports for the edit:

- `arena.rs:4825`, two - `ex: direct live read relaxed`, `ex: direct live read seqcst`. No single-threaded test can
  see a memory ordering; the harness docstring says so outright, and names `publish_run`'s release store and
  `release`'s store to `Direct::live` as the counterparts that would need a concurrency harness.
- `arena.rs:4734`, two - `rs: marker read relaxed` (same reason) and `rs: clamp shadowed by assert`. The second
  replaces `page` with `page.min(FIB_UNITS - 1)`; it survives because any input that reaches the index has already
  tripped the `debug_assert` above it, and the sweep runs a debug binary. The harness comment calls this "a property
  of the test profile, not of the code".
- `arena.rs:4844`, three, and `arena.rs:4845`, one - `ex: cls test inverted`, `ex: cls test always true`,
  `ex: cls test always false`, `ex: lengths slot wrong`. They survive for one measured reason: `Lengths` is the
  redzones-erased zero-sized form (`runs.rs:217`) whose `get` returns its capacity argument (`runs.rs:221`, upstream
  `fib_runs.hpp:108`-`:112`), so both arms of the length expression evaluate to the same number today.
- `arena.rs:4736`, one - `rs: zero test as le`, because `first` is a `u16` and `<= 0` is `== 0`.

The survivors are a statement about what a debug-profile single-threaded sweep can see, not about the code being
untested. The `cls` branch survives on value but its *shape* is pinned by
`extent_whole_grant_reports_full_extent`, which uses a `cls == 0` run, so a redzone switch that makes
`__fib_lengths<true>::get` (`fib_runs.hpp:124`-`:128`) read the per-slot table changes behaviour visibly instead of
silently.

**A number in the tree that does not reconcile.** `c4f992c`'s message opens "49 mutants over extent and
run_at_shared: 43 killed, 9 labelled equivalences, 0 invalid edits". 43 + 9 = 52, which is the list length, while
"49" plus the 2 `[compile]` entries is 51. The message is internally inconsistent as well as inconsistent with the
file, and the file's list was the same 52 entries at `c4f992c` as at HEAD, so nothing landed between them changed
the count: 49 is a miscount in the message. Recorded rather than quietly repeated, because the number in prose is
the only one of the two that nobody re-derived.

### 20.6 Miri: 18 verified, the sweep still never completed

`extent` and `run_at_shared` are pointer-arithmetic code whose whole job is forming and following addresses, so
strict provenance is the relevant configuration. It has not finished, and the history is worth recording exactly
because a handoff summary had already drifted on it.

The filter the U9 header documents (`arena_test.rs:7122`-`:7125`) carries five prefixes, and `cargo test -- --list`
with those prefixes selects **20 tests** (10 `extent_*` and 4 `run_at_shared_*` from this unit, plus 6 of U8's
`narrowing_*` / `window_of_*` / `direct_of_*`). So the counts below are over the combined U8+U9 selection, not over
this unit's 14 tests; the 14 is what the native run reports, because its filter is only
`arena::arena_test::extent arena::arena_test::run_at_shared`.

| run | selection | result |
|---|---|---|
| first attempt, documented filter verbatim | 20 | **aborted**: `extent_matches_a_published_small_grant` reaches `map_reserved` (`va.rs:110`) and its `libc::mmap` (`va.rs:115`); `mmap/mprotect with protections other than PROT_READ and PROT_READ\|PROT_WRITE`. 7 tests had printed `ok`, no `test result:` line |
| second attempt, sweep not skipped | 19 by libtest's own count | **incomplete**: 14 tests printed `ok`, then the log stops mid-`run_at_shared_and_run_at_agree_on_every_page` with no `test result:` line and no UB reported. That is internally consistent - it is a single-threaded run that hung 15th of 19, leaving 4 unstarted. 19 is one short of today's 20, so that attempt's filter differed by one test, and which one is not recoverable from the log. |
| this session, pristine tree, `-Zmiri-strict-provenance`, sweep and real-mapping test both skipped | 18 | 18 passed, 0 failed, exit 0, no UB reported, 1.91 s |

So 18 of the 20 are verified under strict provenance, and the 18 is arithmetically the 20 less the sweep less
`extent_matches_a_published_small_grant` (checked by `--list` with those two filtered out). Of this unit's 14
tests, 12 are verified. The two outstanding are
`run_at_shared_and_run_at_agree_on_every_page`, which has never completed under Miri in any attempt, and
`extent_matches_a_published_small_grant`, which Miri cannot run at all because of the real mapping.

Why the sweep is the slow one, concretely: it builds a `BackedWindow`, queries all `FIB_UNITS` pages under each of
three layouts, and makes **two** locator calls per page (shared at `arena_test.rs:7171`, mutable at
`arena_test.rs:7174`), so 511 pages times 3 layouts times 2 forms. The window arrays it walks are
`[Run; FIB_UNITS]` (`runs.rs:497`) and `[AtomicU16; FIB_UNITS]` (`runs.rs:505`). `FIB_UNITS` is 511 on this profile,
defined as `(SHEET_ALIGN - FIB_GUARD) / FIB_UNIT` (`config.rs:46`) and pinned by
`unit_count_is_511_on_this_profile` (`config.rs:505`). Every call is pointer arithmetic Miri interprets against a
live allocation; the other 18 tests touch a handful of pages each and the whole 18 finish in under two seconds.

A third attempt at the sweep was started in this session with the two blocking tests skipped, so it ran the sweep
alone. It produced `running 1 test` and then nothing for 834 seconds, and was cancelled. That is not evidence of a
hang in the code - the same test finishes natively in milliseconds - but the gate stays open until a run actually
terminates.

The header at `arena_test.rs:7127` says `extent_matches_a_published_small_grant` "is excluded". It is not excluded
by the command two lines above it; the prefix `arena::arena_test::extent` selects it, which is why the verbatim run
aborts as the first row shows. The same mismatch exists for U8's two real-mapping tests, which section 19's closing
note lists as native-only. Worth a follow-up commit to `arena_test.rs` adding the two `--skip` arguments to the
documented command. Not done here: this section owns only this document.

### 20.7 What U9 unblocks

`extent` is the value producer for the whole const-query block. With it landed, the remaining members are thin:

- `__size_of_alloc` (`arena.hpp:1131`-`:1135`) is `lookup` + an owner identity test + `extent`. Both halves exist:
  `region::lookup` (`region.rs:386`) and `Region::owner` as `Option<Owner>` (`region.rs:71`), where `Owner` is
  `NonNull<c_void>` (`region.rs:60`) precisely so identity comparisons need no type, and the
  `extent` helper (`arena.rs:4813`) takes the
  `*const Region` that `lookup` returns with no conversion. What is missing is the arena's own address as an
  `Owner` value to compare against - the same forward-declaration shape as upstream's `class __arena;`
  (`fib_region.hpp:14`).
- `__shared_size_of_alloc` (`:1137`-`:1141`), `present` (`:1143`-`:1147`), `is_valid_block` (`:1149`-`:1153`) are
  one-line wrappers over it. `has_provenance` (`:1155`-`:1160`) needs the lookup and owner test but not `extent`.
- `total_usage`, `total_usage_of_class`, `__available_buffer` (`:1162`-`:1182`) depend on none of this: they are
  single acquire loads, and `arena.rs`'s module header already made the case for them being atomic rather than
  plain - "Shape decision 2: four counters are atomics, by foreign-read evidence" (`arena.rs:72`), which names
  `free_pages`, `mapped_bytes`, `tier_bytes[5]`, `pending` as "reached from outside the owner thread"
  (`arena.rs:74`) and cites exactly these three loads at `:1165`, `:1174`, `:1181`. The fields are
  `AtomicUsize` (`arena.rs:844`, `arena.rs:846`, `arena.rs:861`).
- `resize` (`:1184`) cannot ask "how big is this" until `__size_of_alloc` exists: `:1189` is its `old`, and the
  `if ( !old ) return nullptr;` at `:1190` is one of the seven return paths plan §9.7 tabulates, which also says to
  assert `old` via `__size_of_alloc` for each case. `malloc.hpp:501`, `malloc.hpp:566` and `doctor.hpp:762` are the
  callers that need it.
- Upstream's second `extent` consumer is `freeze` at `:1264`, where `!extent(r, p)` is the "is this ours and live"
  test before `mprotect`. That lands in the freeze/purge block.
- `release` (`:716`) has the same `run_at` + `index` + `has` + length sequence inline at `:728`-`:733`, but it
  *writes* (`:738` onward, and the `d.live` release-store at `:756`), so it needs the mutable handle and the gate,
  which is still the open `&mut Window` question from section 19. What `extent` settled is only the read side.
- `forget_temporal` (`:696`-`:705`) is unchanged in its blocker: it needs mutable `run_at`, and `:703` dereferences
  a possible null that the Rust version must decide about rather than inherit.

Still open for this unit as the plan defines it: plan §9.6's acceptance is a concurrent-read test (one thread
allocating, another spinning on `total_usage` / `is_valid_block` / `present`, asserting absence of UB-shaped
behaviour). That test needs the queries to exist first, so it belongs to the query block rather than to `extent`
alone. The ordering doc's Results table already classes `mapped_bytes`, `free_pages`, `tier_bytes[5]` as
"atomic, cross-thread via stats", which is the same set.

### 20.8 Process notes

**A Miri run that reported three failures was my fault, not the code's.** The first confirm run showed 9 passed /
3 failed with `left: 0, right: 416`-shaped assertion mismatches on the classed tests (`miri-u9-confirm-sam.log`,
which also echoes its own flag as `MIRIFLAGS=`, empty). Cause: the mutation sweep was running concurrently and
rewriting `fibmalloc-core/src/arena.rs` between the Miri build and the Miri execution, so the binary under test was
a mutant. Nothing detected it at the time except that the failures were assertion mismatches rather than UB, which
is not what a provenance error looks like. Re-run against an `arena.rs`-clean tree gave 18/18 with the flag echoed
as `-Zmiri-strict-provenance`. The general hazard: `mutate-*.py` restores the file byte-identically, so it leaves no
lock and no trace of the interleaving; any sweep that writes source files needs excluding against any other run that
compiles them, including a review run in another lane.

**The `fib_runs.hpp:168` citation is one line early.** Three places cite `:168` for
`usize d = uintptr_t(p) - uintptr_t(address)` (`runs.rs:441`, `runs_test.rs:214`, and this unit's own
tests at `arena_test.rs:7430`); `fib_runs.hpp:168` is `{` and the expression is at `:169`. The method is
`:166`-`:174`. Re-read from the header rather than copied from the source comment, per the lane rule. Not propagated
into this document's own citations, and left for a follow-up that also repairs the three source comments, so that
the fix and the claim land together.

**The first count of the parallel harness port was wrong, and it was wrong because of how I counted.**
`fibmalloc-core/src/tools/mutate_rounds.rs` (the tooling lane's port of the sweep harness, untracked at the time of
checking) carries the same 52 `ex:`/`rs:` mutant names. A first pass over it suggested 37 were tagged equivalent
against the Python list's 9, which would have turned this section's survivor count into a labelling dispute. Parsing
the entries properly gives 9 `.equiv()`, 2 `.compile()`, 41 untagged: the same partition. The error was in the
counting, not the code - a `Mutant::new` call spans many lines and the file holds several sweeps, so a regex that
swept forward from each name picked up `.equiv()` tags belonging to unrelated entries. Recorded because it is the
same failure shape as the `49` in `c4f992c`'s message: a number taken from a tool run that was not itself
questioned. Here the tool was three lines of Python, and the lesson is §19.5's - assert what the tool did, not what
you expect it to have done.

**No self-referential line numbers in this section**, per the rule `31a7cb3` established after section 18 caught
itself citing its own file by a number it had just moved. Coordinates into `arena.rs`, `runs.rs`, `config.rs`,
`region.rs`, `arena_test.rs`, `va.rs` and the two upstream headers were each re-opened and read before use, rather
than carried from the commit messages or from the earlier pass over this unit; the tree moved twice while it was
being prepared (`4593cbd`, `6398c5d`, both tools-only) and `arena.rs` last changed in `e41c88b`.

**Phase 4 state after U9.** Done: U5 `whole`, U5 `bin`, U6 `temporal_key`, U7 `run_at`, U8 narrowing, U9 `extent`
and the shared locator. Gates: the 14 U9 tests pass natively; the sweep is 43 killed of 52, 9 labelled equivalent,
0 bad edits, tree restored; 18 of the 20 tests the combined U8+U9 Miri filter selects pass under
`-Zmiri-strict-provenance`, which is 12 of this unit's 14, with the agreement sweep never completed and the
real-mapping test not runnable. `extent` and `run_at_shared` have no production caller yet, so nothing in the crate
reaches them from an API entry point; the first will be `__size_of_alloc`.

**Phase 5 must not start until the user has done the kernel upgrade.** Unchanged, still absolute.

## 21. `purge` landed, and which of the older blockers that removed

Sections 14 through 18 each repeat a claim about what is blocked: `cache_slot` and `cache_whole` wait on `purge`,
planned as U11, and so `take_slot`, `small`, `dedicated` and `drop_direct` wait behind them. `purge` itself has
landed, in `40e844b` as an `evict` then a `discard_window` at `arena.rs:2721`-`:2763`, tested by `440441f`. The plan's
caller list was wrong in both directions and was corrected in `79d96bc`.

The blocked-on-`purge` framing needs reading against the source rather than carrying forward, because it overstates
what landed. Upstream calls `purge` from six places: `cache_slot` (`:487`), `cache_whole` (`:567`), `release`
(`:784`), `__release_worker_cache` (`:921`), `__hot_pop` (`:1000`) and `reset_page` (`:1321`). None of those six
exists in our port yet, so `purge` currently has no production caller and is reachable only from its own tests.
Implementing it removed a dependency from the plan; it did not unblock code that was waiting to be wired up.

That is the useful reading of the older notes: they named the last unimplemented *callee* in a block, which is not
the same as a function ready to be written. The six names the notes listed as waiting, `cache_slot`, `cache_whole`,
`take_slot`, `small`, `dedicated` and `drop_direct`, are each an `arena.hpp` unit (`:483`, `:562`, `:500`, `:528`,
`:620`, `:604`), and none of them exists in our port; they depend on each other and on the run-supply state they
share, so no single unit was being held up by `purge`.

U11 still needs `freeze` (`arena.hpp:1259`-`:1294`, three overloads) and `reset_page` (`arena.hpp:1297`-`:1322`),
and both are absent. `reset_page` is why the plan lists `gate::Exclusive` as a U11 dependency: it opens by taking one
at `:1299` and bails through `fail_state()` if the acquisition fails, then ends in the `purge(w, false)` at `:1321`.

The five `purge` tests are
`purge_forgets_refs_debits_tier_bytes_and_discards_the_window` at `arena_test.rs:7549`,
`purge_sizes_the_debit_from_the_topology_node_and_not_from_the_run` at `arena_test.rs:7608`,
`purge_debits_only_runs_that_still_have_a_node` at `arena_test.rs:7654`, and
`purge_forwards_recycle_to_the_discard` at `arena_test.rs:7712`, plus
`evict_whole_purges_the_entire_hint_table` at `arena_test.rs:2657`, which predates the unit (`8f0a0b6`) and covers eviction. All four unit
tests run in release; the two-test gap between the debug and release library suites is the pair of region-type
`should_panic` tests under `debug_assertions` at `arena_test.rs:7063` and `arena_test.rs:7081`, not a purge test
that was skipped.

The citation repair this required is method, not lane work, and it is recorded in section 12 of the tools workspace
doc. The short version: adding 102 lines to a file the corpus cites as deep as line 4158 does not require every later
edit to stay line-neutral, it requires the tool to renumber what it moved, which `fib-citation-sam --shift` now does.

## 22. U5 tail landed, and the `arena.rs:528` claim sections 14 through 18 kept repeating

Sections 16, 17 and 18 each say `cache_whole`, `drop_direct` and `dedicated` are blocked, and section 14 names
the blocker: `[ValueInitialised]` for `Direct`, with `arena.rs:528`-`:540` quoted as the note that "deliberately
declines to implement it" and the `runs.rs` `cache_bin` width divergence given as the reason. That is no longer
what the code says, and part of it was never the reason.

The note at `arena.rs:528`-`:544` on `Direct` was rewritten when the impl landed (commit a03e39e). It no longer
declines; it explains why the earlier refusal was unfounded: the field set is complete (`region`, `next`, `prev`,
`capacity`, `cache_bin`, `live`, `temporal`, `deferred`, matching `fib_runs.hpp:308`-`:314` member for member),
and the only thing the header could be read for that `runs.rs` did not already fix was the `{}` state of each
member. The impl is at `arena.rs:546` for `ValueInitialised`. The `cache_bin: usize` versus `unsigned` divergence
is still real and still open: it
is now recorded as a fidelity gap, not a blocker, because every Rust site uses the Rust size and stays
self-consistent. It does not gate `dedicated`, and the note says so.

Commit e6976f6 landed `cache_whole` (`arena.rs:4310`), and commit be96679 landed
`drop_direct` (`arena.rs:4407`). That same commit landed
`dedicated` (`arena.rs:4559`), so all three of the functions the older sections listed as blocked now exist.
Section 21 already warned that its own framing overstated the blockers, and it was right about `purge`:
`cache_whole` was not waiting on a function that did not exist, it was waiting on the caller set. Six upstream
call sites of `purge` were named there, `:487`, `:567`, `:784`, `:921`, `:1000`, `:1321`, and only
`:567` of those is landed now, inside `cache_whole`.

Four things came out of writing the code that reading the header had not settled.

1. `drop_direct` accounts from `region.bytes`, not from `capacity` and not from `reservation`. Upstream reads
   `d.bytes` at `arena.hpp:612`-`:613`, and `bytes` is the backed length. That is the value handed to
   `__fib_back` at `arena.hpp:648`.
   `len`, ported as `Region::reservation`, is the rounded mapping that `__fib_unback` releases; it differs from
   `bytes` by guard and alignment padding, and `Direct::capacity` differs from both by `FIB_DIAGNOSTIC`. The
   tests assert `mapped_bytes` and `tier_bytes[4]` move by `region.bytes`, because picking the wrong field
   skews the totals silently.
2. `drop_direct` does not clear `live`. `__fib_publish` (`fib_region.hpp:76`-`:89`) writes only the
   `__fib_regions` directory at `fib_region.hpp:23`; the release-store marking a descriptor dead is
   at `arena.hpp:756`, inside the C++ `release` method. A
   descriptor sitting on `idle_direct` is therefore still `live`, and an early test that asserted otherwise was
   asserting a bug. Reachability comes from the directory and the lists, not from that byte.
3. `bin(0)` is `u32::MAX`, not a small index. `arena.rs:4183`-`:4189` preserves the C++ signedness deliberately,
   and `usize::BITS - 0 - 1` wraps through the `i32` intermediate. So `dedicated(0)` is the one input where
   upstream's own subscript `direct_cache[index]` (`:623`) runs past the 64-entry cache, and the port bounds-checks
   and refuses instead (`arena.rs:4562`). A draft deviation note had described this as bounding an index that
   could be at most 63, which made the check look redundant; it is load-bearing.
4. Two requests in the same bin can come back with different capacities. `bin` is only a power-of-two index:
   530,000 and 600,000 share bin 19, whose rounding step on this profile is 32,768 bytes, so they round to
   557,056 and 622,592. That is what makes the `d->capacity >= size` test at `arena.hpp:626` reachable from a
   cached reuse, and why `dedicated_drops_a_cached_direct_that_is_too_small` is the test that exercises the
   `:630` path. (700,000 and 715,000 both round to 720,896, so a pair like that would not reach it.)

Reuse behaviour, measured rather than derived: a cached direct of sufficient capacity returns the same chunk
pointer with no re-accounting; `drop_direct` unpublishes, unlinks from `large`, debits both counters by
`region.bytes`, unbacks, and pushes the descriptor onto `idle_direct`; and the very next grant tends to pop that
same descriptor off `idle_direct`, so pointer inequality is not a valid proof of a different object in a test.
An unmappable request returns an empty chunk, does not touch `mapped_bytes`, does not link into `large`, and
still parks the descriptor on `idle_direct` via the `:649`-`:655` arm, which is ported as `reclaim_direct`.

Gates for the tail: 340 release and 342 debug library tests, up from 332 and 334 at `cache_whole`; 8 new tests in
`arena_test.rs` appended after line 8,126, so no existing `arena_test.rs` citation moved. `cargo fmt --check` and
`cargo clippy --release --all-targets` clean. The shift for the 292-line `arena.rs` insertion moved 12
coordinates by +292 across the 10 renumbered lines of README and this file, and each renumbered pair was
re-checked against the moved content with zero mismatches. The drift gate reports 0 changed against the
baseline.

## 23. U6a landed: `forget_temporal` and `quarantine_run`, and the drift gate that caught a self-inflicted README error

Plan rows `arena.hpp:697`-`:705` and `:708`-`:713`, the first two of the five units left in U6. Ported as
`ArenaState::forget_temporal` at `arena.rs:4918` and `ArenaState::quarantine_run` at `arena.rs:5028`, in a
218-line pure insertion at `arena.rs:4855` (`git diff --numstat` reports 218 added, 0 deleted). Seven tests
followed in a 216-line pure insertion at `arena_test.rs:8419`.

Neither function has a production caller yet, and both say so in a `#[allow(dead_code)]` reason clause: upstream
reaches `forget_temporal` from `freeze` and `quarantine_run` from two arms of `release` (`:795`, `:817`), and
`release` is U6b. `arena_test.rs` is the only caller of either so far.

### 23.1 What the port does differently, and why each one is load-bearing

`forget_temporal` is four lines in the C++ and it turns on `__fib_lookup`, which returns a region pointer that the
header then branches on with `range->direct`. Three deviations came out of porting it:

1. `:701` and `:703` use a `static_cast` to the container type after testing the tag. The Rust port goes through
   the narrowing accessors instead, because they already own the tag test, so the two arms read as the same shape
   as `drop_direct` and `run_at` rather than as raw pointer casts.
2. A non-null `last.ptr` that no longer resolves is not a case the C++ handles - it dereferences whatever the
   lookup returned. The port clears the memo either way, because clearing the memo is the half of the operation
   that is always safe, and it asserts in debug on the half that is not.
3. The `run_at` leg can return `None` when no run starts on the page. Upstream has no such outcome. The port
   skips only the flag write behind a `debug_assert` and still normalises the chunk.

`quarantine_run` is where the interesting divergence is, and it is worth stating precisely because it looks like a
bug in the C++ until you read the caller.

1. Upstream subscripts `quarantined[r.rank]` with no bound (`:710`). `rank` is a `u8` and the array is
   `__fib_rank_count` long (`arena.hpp:33`), 13 on this profile, so a rank at or above the count is an
   out-of-bounds write. The port reads the bound and refuses.
2. Upstream releases the displaced head unconditionally (`:712`). Quarantining a run that is *already* the head
   for its rank therefore releases the head it just installed, and `quarantined[rank]` is left pointing at a run
   that `release_run` may have returned to the pool. That is not reachable from upstream's own code: `:234` tests
   `quarantined[r.rank] == &r` before it lets a reclaim happen, so a run sitting on the quarantine is never handed
   back to `quarantine_run`. The divergence is defensive, not a fix for a live upstream bug, and the comment says
   so rather than claiming credit. The port asserts in debug and releases nothing in release.

### 23.2 Probing before asserting, which caught a test that would have passed for the wrong reason

`quarantine_run_refuses_a_rank_outside_the_array` was drafted to assert two things: that no quarantine slot is
written, and that the run survived unreleased. The second assertion is false in release for a reason that has
nothing to do with the rank guard. The tests build synthetic runs, and a boxed synthetic run starts at `node: 0`
(`runs.rs:357`). `release_run_for` (`arena.rs:3188`) already refuses a node-0 run on its own account
(`arena.rs:3203`), so `node` reads zero whether or not the bounds check exists. The assertion would have stayed
green with the guard deleted. It was removed; the array-state witness is the load-bearing check, and the real
displacement release path is covered by `quarantine_run_releases_the_displaced_head_and_undoes_its_reclaim_block`,
which drives a genuine grant that does hold a node.

The general form, which is the third time this lane has needed it: a field that is already zero for an unrelated
reason cannot witness that code declined to touch it.

### 23.3 The README edit was not line-neutral, and the drift gate found it

Two README coordinates moved with the 218-line insertion, `arena.rs:5284` to `:5293` and `arena.rs:5409` to <!-- citation-check:ignore -->
`:5418`, and both were re-checked against the content they point at rather than trusted from arithmetic: `:5418` is
the `size_of::<MpscFreeQueue<64>>() == 4224` assertion, `:5293` is the `const`-assertions paragraph that is the 350th
grep hit for `#[test]` and not a test.

The README also gained one line, the docs index entry for `riscv-isa-capability-sam.md`. That pushed
`* Heads-up when auditing a binary yourself` from 229 to 230, which is the line two comments elsewhere cited by
number: `scripts/check-citations-sam.sh` and `fibmalloc-sam-tools/src/citation.rs`. Both used it as an illustration
of basename ambiguity between upstream's README and ours. The `--drift` gate reported both as hard findings before
anything was committed, which is exactly what it is for.

The fix was not to renumber them to 230. A prose example that asserts a specific coordinate in a file that grows is
a standing drift liability, and renumbering only postpones the same finding; the second run would have had to move
them again to 231, because drift compares the citation against the baseline content *at the new number*. Both
mentions were rewritten to name the file without a line number. The point of those sentences is that a bare
`README.md` is ambiguous, which does not need a coordinate to be true. `hard=0`, `drift=0` after that.

### 23.4 Tool limit found: `--shift` cannot repair a citation already pushed past the baseline file

`fib-citation-sam --shift fibmalloc-core/src/arena.rs` was run against this insertion and reported
"shift +218: 0 coordinate(s) to rewrite, 237 examined and left alone", with `left alone: 2 (no such line at
baseline)`, while two README coordinates demonstrably needed the shift. Those two are the two. The earlier +209
repair had already been applied to the working file, so the citations named `arena.rs:5284` and `arena.rs:5409` <!-- citation-check:ignore -->
against a HEAD blob that is 5217 lines long. Neither coordinate exists in the baseline, so the tool has no baseline
content to match and declines to touch them.

The limit is precise, and it is not a bug in the matching rule: a second shift against the same baseline cannot be
applied to a coordinate that the first shift already pushed past the end of the baseline blob. Repairing the same
insertion twice is therefore unsupported as written. It was not worked around by weakening a check. The +9 was
applied by hand after reading the content at both new coordinates, and `--drift` confirmed the result independently.
A follow-up for the tools repo: `--shift` should match on the *cited text* rather than requiring the old coordinate
to exist in the baseline, or take an explicit pre-insertion revision, so a twice-repaired citation is still
repairable.

### 23.5 Inline `asm!` review, integrated

A review of the inline-asm approach for these extensions ran on the board, and two of its findings are now in
`docs-sam/riscv-isa-capability-sam.md` section 9. I reproduced the one that changes the recommendation myself:

```text
$ rustc +nightly -O --crate-type=lib --emit=obj -o v.o v.rs        # no -C target-feature
$ llvm-objdump -d v.o | grep ctz
       0: 60151513    ctz     a0, a0
$ llvm-readelf -A v.o | grep -A1 "TagName: arch"
        Value: rv64i2p1_..._zca1p0_zcd1p0                          # no zbb
```

Compiling the same source with `-C target-feature=+zbb` does declare `zbb1p0`. So `.option arch, +zbb` inside an
asm block emits a real Zbb instruction into an object that claims the arch lacks it, the attribute merge at link
time propagates the unwidened string, and the result runs here and `SIGILL`s on a board without the extension with
no build failure. That is a direct argument for the explicit-flag policy this workspace already chose, and it is now
recorded with the command that shows it.

The review also reported that `options(nomem)` on a `cbo.zero` miscompiles, the following load coming back stale. I
could not reproduce that in two shapes, an aligned static buffer and a stack buffer under `#[inline(never)]`; both
variants zeroed the line and read back `0x00`. The advice to omit `nomem` from a CMO stands anyway, because it is
the conservative reading of the documented semantics and the cost of getting it wrong is a silent miscompile, but the
README attributes the demonstration to the reviewer rather than to this tree. The CMO encodings it corrected
(`cbo.zero` = `0x0045200f`, `cbo.flush` = `0x0025200f`, `cbo.inval` = `0x0005200f`, `cbo.clean` = `0x0015200f`) I
did verify, and verified independently, by asking `llvm-mc` rather than by hand-decoding a table.

### 23.6 Gates for U6a

347 release and 349 debug library tests, up from 340 and 342 at section 22, the +7 being this unit. The two-test
debug/release gap is unchanged and still the pair of region-tag `should_panic` tests under `debug_assertions`, not a
skipped U6a test; the new `should_panic` deviation tests run in both profiles because they assert release behaviour,
which is the behaviour the release binary ships. `out_of_range=0`, `drift=0`, `hard=0` from `fib-citation-sam
--drift`; the range script reports 3083 citations with `quote_mismatch=105`, unchanged from the pre-U6a baseline
after one adjacency fix; the bare script reports 5729 citations, 0 range failures.

## 24. U6b landed: `release`, and the two things a probe caught that reading the C++ could not

Plan rows `arena.hpp:716`-`:822`, the third of the five units in U6 and by a wide margin the largest single
function ported so far: 107 upstream lines with seven distinct exit paths. Ported as `ArenaState::release` at
`arena.rs:5167`, closing at `arena.rs:5521`, inside a 450-line pure insertion at `arena.rs:5073` (`git diff
--numstat` reports 458 added / 8 removed for the whole file; `git diff -U0` shows the 450-line insertion, and the
remaining eight added and eight removed are line-neutral citation-shift and doc edits). Twenty-one tests followed
in a 627-line pure insertion at `arena_test.rs:8635` (630 added / 3 removed overall, same line-neutral shape), and
two config constants in a 15-line pure insertion at `config.rs:323` (15 added / 0 removed, exact).

`release` is the free path, so this is the unit where the port stops being able to defer the question of who is
allowed to call it. Sections 20 and 23 could leave that open because nothing outside the arena reached them.

### 24.1 The owner-token decision, and why the internal method does not take one

The plan lists `release` among the methods whose upstream form is unguarded on `this`, and the obvious port is to
thread `&gate::Owner<'_>` through it the way the module doc describes at `arena.rs:66`. Measured first:
`Gate::new` and `Owner::new(gate)` are both public, but no existing `ArenaState` method takes an owner token, and
the tests do not construct one. Adding `owner: &Owner<'_>` to this single method, unused in its body, would give
the signature the appearance of an enforcement it does not provide.

So `release` takes no token, and the enforcement is deferred to the public `Arena` wrapper where it actually
belongs (`Arena::free`, U7/U8). An ignored parameter on an internal state method is weaker than a token carried
by the public entry point, and easier to delete later by accident. This is a semantic API choice, not an
oversight, and it is written into the function's own doc so the next reader does not "fix" it by adding a
parameter nobody checks.

### 24.2 What the port does differently, and why each one is load-bearing

1. `remote` is not ported. Upstream's only real use is the `ABC_DOCTOR` block at `:747`-`:752`, and `DOCTOR` is
   false (`config.rs:135`, hard-asserted off at `config.rs:401`), so the parameter would be dead on arrival.
2. `range` becomes `Option<NonNull<Region>>` rather than a defaulted pointer, because `__pop_known` (`:1044`)
   exists precisely to avoid repeating a lookup it just performed. A test (`release_accepts_a_pre_resolved_region_and_skips_the_lookup`)
   pins that the two forms behave identically.
3. `claimed` is kept even though every free-time wipe is compiled out here. It feeds the scrub length at `:739`,
   and `ZERO_ON_FREE`, `POISON_ON_FREE` and `FULL_ON_FREE` are all false, so the value is invisible in this
   profile. Dropping it would make the port unable to express a profile the upstream header supports, so it
   stays and a test (`release_of_a_short_claim_frees_the_whole_grant_anyway`) records that a short claim is
   accepted rather than silently dropped.
4. `direct_cache[d.cache_bin]` is bounds-checked. Upstream subscripts a 64-entry array with a `u32` at `:769`
   with nothing between the read and the write. The port asserts in debug and drops the descriptor in release.
5. The `!range->frozen` guard at `:740` is not evaluated at all. Every wipe it protects is absent from this
   profile, so reading the atomic would be a dead load on a free path; the three later `frozen` reads that do
   gate behaviour (`:760`, `:765`, `:816`) are all ported.
6. `park` returns `bool` here and the result is consumed, where upstream's is `void` at `:551`-`:559`. The port
   tests the rank before reaching `park` and releases on refusal, so behaviour agrees and the `bool` is not
   silently discarded.

### 24.3 Probing caught two things reading the C++ could not have told me

**The descriptor is not the payload.** The first draft of `release_on_a_direct_grant_caches_it_and_refuses_a_second_free`
asserted that `direct_cache[bin]` equalled the chunk pointer `c.ptr`, and it failed: `0x7fffbcfab000` against
`0x7fbfb7e00000`. Both are correct. A `Direct` lives in the metadata mapping and its `region.base` points into the
payload mapping, and `region.cast::<Direct>()` is wrong by `offset_of!(Direct, region)` = 88 for exactly that
reason. This is the same trap section 19 records for the `window_of` direction, now hit from the other side,
which is the argument for keeping the narrowing accessors as the only way across the boundary. The fix was to
compare against `direct_of(lookup(c.ptr))`, not to invent a second spelling.

**`mapped_bytes` rises on a displacing retire.** `release_retiring_a_direct_parks_it_aside_and_displaces_the_previous_one`
asserted `mapped_bytes` fell after the displaced descriptor went through `drop_direct`, and it failed. The
arithmetic was mine, not the code's: the displacing grant is 3 MB and the displaced one 700 KB, so the counter
goes up even though a mapping was genuinely torn down. Asserting the direction of a total is a bad witness
anyway. The test now follows the `large` list instead and asserts the displaced descriptor is no longer on it,
which is something only `drop_direct` does, and is a stronger claim at the cost of four lines.

Also verified by probe rather than inference: a foreign arena's `release` refuses the pointer and leaves the
descriptor live; an interior pointer into a direct is refused by the `:725` base test; a double free of a classed
slot is refused by the liveness byte with no accounting damage (`used` stays, one bit set); and `release_run_for`
is reached through `vacant[cls]` pointing elsewhere, which is the `:798` disambiguation the tests name.

### 24.4 `node.rank` versus `r.rank`, and the tombstone clause that cannot decide anything

The first draft special-cased node 0 when deriving a rank. That was wrong and the probe showed it: upstream reads
`__fib_topology.nodes[r->node]` with no special case, and `release` uses `node.rank` for both the temporal key and
the `parked_count` limit test while `park` itself uses `r.rank`. Measured that the two agree for every run the
landed paths can produce, because `reserve_run` copies the node rank onto the run (`arena.rs:3127`), and measured
that `node.rank` is in range by construction (`NODE_COUNT` 1023, max rank 12, `RANK_COUNT` 13). The port clamps
anyway, as a Rust-side guard against a corrupt node value rather than as a translation of anything upstream does.

The other finding is negative and worth recording so nobody re-derives it: `TOMBSTONE_LARGE` is unreachable as a
decider on this profile. `:807` takes any tier-3 whole grant when `retire` is false, which is the case where the
`tier == 3` clause at `:815` would otherwise matter, and when `retire` is true the `retire` half already decided
it. `TOMBSTONE_HUGE` does fire, because `:807` excludes tier 4. So only one of the two constants I had to add
for `:815` changes behaviour here, and `release_parks_a_large_whole_grant_rather_than_quarantining_it` pins the
actual outcome rather than the one the constant appears to ask for.

### 24.5 Gates for U6b

Measured on this board after the final edits (under the then-current `mitts` runner, since superseded):

| check | result |
|---|---|
| `mitts +nightly clippy -p fibmalloc-core --all-targets` | 0 errors, 0 warnings |
| `mitts +nightly test -p fibmalloc-core --lib` | 370 passed, 0 failed |
| `mitts +nightly test -p fibmalloc-core --release --lib` | 368 passed, 0 failed |
| `scripts/check-citations-sam.sh` | 3172 citations, `out_of_range=0`, `quote_mismatch=105` (the pre-U6b figure) |
| `fib-citation-sam` | `hard=0`, exit 0, `out_of_range=0`, `reversed=0`, `unresolved=0`; `--drift` tallies 26, all classified below |

The 2-test release/debug gap is unchanged in kind: the same two `#[cfg(debug_assertions)]` narrowing tests. The
count went from 347/349 to 368/370 and `README.md` now carries the measured figures, with the prose-hit coordinate
corrected to `arena.rs:5743` (that line is `arena.rs:5991` in the tree section 25 describes, after U7a's insertion)
and the grep total to 371 (370 attributes, 1 prose). `cargo fmt` ran after the tests
were written, grew the `arena.rs` insertion from 449 to 450 lines and the `arena_test.rs` one from 598 to 627, and
shifted three coordinates by `+1`; the sizes above are the post-format ones, and every gate in the table was
re-run after it.

### 24.6 What `--drift` printing 26 before a commit actually means

The plain audit exits 0 with `hard=0`. The `--drift HEAD` run tallies 26, and that number is expected, not a
failure to fix: `drift` compares the baseline blob against the working tree **at the same coordinate**
(`line_at(base, c.line)` vs `line_at(cur, c.line)`), so a renumbering that has already been applied and is now
correct necessarily fires, because `cur:463` and `base:463` are different lines. The gate is a pre-commit guard,
and it goes quiet once the repair is committed, since the baseline then becomes the repaired tree.

Classified mechanically rather than by eyeball, and every one of the 26 lands in one of two buckets. Twenty
are `config.rs` citations whose target moved by `+15` with the tombstone insertion, and each was tested by
trimmed-content equality of `current:N` against `HEAD:config.rs:N-15` rather than by trusting the arithmetic:
eleven cited from `arena.rs`, five from this file, four from `arena_test.rs`. The remaining six are three
coordinates written in section 24 that name lines existing only inside this unit's own insertions
(`arena.rs:5073`, `arena.rs:5167`, `config.rs:323`), each cited from two places, which is the gate correctly
reporting there is no baseline for a brand-new line. Nothing was left unexplained.

The two pre-U6b coordinates in section 23's prose about the earlier U6a repair are a different case again: they
name the values those citations held *before* the U6a repair, so they describe a past tree and renumbering them
would falsify the history being recorded. They are exempted with the script's documented line-level exemption
marker, the mechanism that exists for quoting a citation you are refuting or historicising rather than asserting.
This section deliberately does not restate those numbers, because writing them again here would create two more
citations needing exemption. The run reports `ignored=16` lines and keeps `out_of_range=0`, `reversed=0`,
`unresolved=0`, and the quote gate is unchanged at 105, so the exemptions removed only what they were meant to.

One measurement note about the tool itself, worth a follow-up in the tools repo: the printed `moved to :N`
suggestion is not the fix for these findings. `relocate` tracks where the *baseline* line's content ended up, so
for an already-repaired citation it points one shift further on (`config.rs:468` suggests `:478`, which is where
HEAD's `:463` comment now lives, not what the citation means). Taking the suggestion at face value would move a
correct citation into a wrong one. That is also why the classification above compared content at the stated
coordinate against `HEAD:N-15` instead of consuming the tool's numbers.

### 24.7 Process note: never use `git stash` to get a citation baseline

While diffing `quote_mismatch` against the committed tree I ran `git stash`, re-ran the script, and let the pop
happen on the same command line. The command was backgrounded, the script took longer than expected, and the pop
had not happened when I moved on. Two consequences, both bad: any edit I made in that window would have gone into
the stash instead of the tree, and a crash between the two halves would have left the work recoverable only from
a stash nobody would think to look in. The tree did pass through exactly that state, and `git stash list` was the
only thing that showed it.

The tool already reads its baseline from git (`--baseline REV`, default `HEAD`), so no stash was ever needed.
`--shift` plus `--apply` is the whole procedure, and it refuses a target that was not purely inserted into, which
is a stronger precondition than the stash recipe's implicit one.

## 25. U7a landed: `allocate`, `boot`, `release_spare`, and the plan dependency that was not true

Section 24 closed U6b and left the plan's U7 as the next unit. Before writing any of it, U7's stated dependency
was checked rather than trusted, and it is wrong. The plan lists U7 as depending on U2-U6 only. Three of its six
bodies call functions that have not landed:

| U7 body | upstream | calls | unit that ports the callee |
|---|---|---|---|
| `__adopt_worker` | `arena.hpp:899`-`:910` | `__maybe_drain` (`:1499`) | U8 |
| `__release_worker_cache` | `:913`-`:933` | `sync_remote` (`:1424`) | U12 |
| `~__arena` | `:866`-`:887` | `__remote_drain` (`:1396`) | U12 |

None of those five names has a definition anywhere in the arena module or its test file: a `grep` for `fn` followed
by each name returns nothing in either file. They appear only in comments that record the dependency, which is why
reading the file for absence is not enough and the definition search is. So none of the three bodies can be written
without inventing a callee or leaving a stub. U7 is therefore split: U7a is `allocate`, `boot` and
`release_spare`, whose callees are all landed; U7b is the three above, deferred until U8 and U12. A dependency
edge that only holds for half a unit is a defect in the plan, not in the code. The plan is not edited
retroactively; this section is the record.

Nothing is declared ahead of the unit that has to satisfy it. The comment above the new block names the three
bodies held back and the callee that holds each one, so the block records the split rather than hiding it behind
an empty function.

### Why these three go on `Arena` and not `ArenaState`

The module's shape decision 1 (`arena.rs:55`) is that `Arena` contains a `Gate` and `ArenaState` does not, so any
body that acquires the gate belongs on the outer type. Two of the three U7a bodies acquire one. The upstream
owner declarations are at `arena.hpp:938` and `arena.hpp:893`.

The third, `allocate`, reaches the gate through the other two rather than holding one itself, which is what
section 24 promised about the internal methods: they take no owner token, and the enforcement site is the public
wrapper. `Arena::allocate` calling `Arena::boot` is the first working example of that arrangement.

`release_spare` is named for the upstream wrapper, not for the ungated leaf, so the wrapper/leaf pair stays split
the way the C++ splits it. The leaf is already landed at `arena.rs:5534`. Collapsing the two would have moved the
gate into the state type and broken decision 1.

### What was measured before any assertion was written

Every expected value in the six tests came from a probe run against the Rust, not from reading the C++. The
probes are not in the file; what they returned:

| probe | result |
|---|---|
| fresh arena | `provisioned=false`, `window_count=0`, `hint_class=1`, `cadence=0` |
| after `boot` | `provisioned=true`, `window_count=1`, `hint_class=129`, `hint_filled=0`, `mapped_bytes=61440` |
| second `boot` | returns true, no further window, no new backing |
| tier lengths | 1 and 32 give 32; 4095 gives 4096; 4096 gives 4096; 4097 gives 8192; 262144 gives 364544; 262145 gives 278528; 1<<20 gives 1<<20 |
| `dedicated` at 262144 | len 262144, so the tier below gives a *different* length at that boundary |
| `dedicated` on huge sizes | `usize::MAX>>1`, `(MAX>>1)+1`, `MAX`, 1<<40 all return the empty chunk, none panic |
| `allocate(usize::MAX)` on a fresh arena | `provisioned=false`, `window_count=0`: the guard fired first |
| `allocate(usize::MAX >> 1)` on a fresh arena | `provisioned=true`, `window_count=1`: the guard passed, so boot ran |
| cadence with no standby | stays 0 after an allocate |
| cadence with a standby alive | 5 then 75 after 70 more allocates |
| the cadence arm, started at 30 | standby touched 1 then 6: the arm did not fire |
| the cadence arm, started at 31 | standby touched 1 then 13: the arm fired |
| purge with recycle on a full trimmed window | the spare base is non-null, spare bytes 2093056 |
| `release_spare` after that | the spare base is null, spare bytes 0 |

Two rows are worth more than the rest.

**The constraint guard is only observable through boot.** Reading `arena.hpp:828` and `:830` in order suggests a
test that a huge request returns an empty chunk. It does, but it also returns empty with the guard deleted,
because the dedicated tier refuses the size on its own bin bound. That assertion would therefore pass against a
port missing the guard entirely. The ordering is visible in side effects instead: the largest representable
request never provisions, the next one down does. The test `allocate_refuses_zero_and_oversize_before_it_boots`
asserts those two, which is also what kills the mutant that drops the guard.

**The spare only exists after a recycle discard.** The condition that takes the backing is
`arena.rs:1756-1761`, and it needs six things at once: the hot path enabled, recycle requested, the window
marked for trim, the region not frozen, the spare empty, and the byte count exactly one full window. A plain
prepare-then-recycle-discard was tried first and filled nothing; the measured byte count was 258048 and the trim
flag was false. Both had to be arranged deliberately. The flag is written by hand in the test for the same reason
section 24's purge test writes it: the rule that computes it is pinned elsewhere, and re-driving nine windows
here would retest that rule instead of this wrapper.

### Deviations, and one that was false when first written

The port of `allocate` keeps four deviations, recorded in its doc comment at `arena.rs:5867-5890`. Deviation 1 as
first written claimed the half-address-space reject was kept because it guards an overflow in the rank arm
below. That is not true, and the correction matters more than the original claim:

* `div_ceil(n + d)` *is* `(n + d + 4095) / 4096` by definition, since the method adds the divisor minus one and
  divides. The expanded form and the port's form are the same expression, not an overflow-avoiding rewrite.
* the rank arm is unreachable for a huge request regardless, because `arena.hpp:836` caps it at 262144 and
  everything larger goes to the dedicated tier, which refuses it.
* what the guard uniquely decides is whether a fresh arena pays for a boot. That is the only observable
  difference between the two orderings, and it is what the test now asserts.

A deviation note that invents a safety property is worse than no note, because the next reader trusts it instead
of re-deriving it. The claim was caught by checking the arithmetic on the page. The citation gate cannot see
this class of error: it compares quoted identifiers against the cited line, and every identifier here was
correctly placed.

Deviation 3, the ceiling-division form of the rank index, and deviation 4, the explicit rank argument to the
cadence's prepare call, both survived that audit. A fifth deviation written during the same pass asserted that
the two rank expressions diverge when the diagnostic size is nonzero, with a derivation that did not hold up. It
was deleted rather than hedged, because it duplicated deviation 3 and got it wrong.

### The off-by-one that was not there

`arena.hpp:832` is `if ( standby && !(++cadence & 31) ) prepare_window(8);`. Porting it as increment-then-test
looks like a post-increment bug against a C++ pre-increment, and mid-session my own code was flagged as having
exactly that bug and a fix was queued. The upstream text says otherwise: the increment is pre, its result is what
gets masked, and that is what the Rust does. **The fix was not applied.** Had it been, the port would fire one
request late, and the cadence test would have had to be written against the wrong behaviour to pass. Re-reading
the source before fixing a suspected defect is the cheapest intervention available, and this is the case that
documents it.

Both directions of the boundary are asserted, at 31 and at 30, precisely because a one-request phase error
passes a test that only checks the firing side.

### Mutation results

Ten mutants were applied one at a time to `arena.rs`, each reverted before the next. Nine were killed by these
six tests:

| mutant | killed by |
|---|---|
| drop the constraint reject | `allocate_refuses_zero_and_oversize_before_it_boots` |
| cadence post-increment instead of pre | `cadence_fires_prepare_window_at_the_thirty_two_boundary` |
| increment cadence outside the standby test | `cadence_advances_only_while_a_standby_exists` |
| boot skips the class-demand loop | `boot_provisions_one_window_and_leaves_the_demand_loop_at_the_end` |
| `arena.hpp:836` `<=` becomes `<` | `allocate_tier_boundaries_are_exclusive_then_inclusive` |
| `arena.hpp:834` `<` becomes `<=` | the tier test and both cadence tests |
| `release_spare` skips the leaf call | `release_spare_drops_the_retained_mapping` |
| the cadence arm never prepares a window | `cadence_fires_prepare_window_at_the_thirty_two_boundary` |
| boot never sets the provisioned flag | the boot test and the ordering test |
| **`release_spare` skips the gate acquire** | **nothing: it survived** |

Two of those rows needed a second attempt, and both attempts are tooling lessons rather than test lessons.

The `:836` comparison appears twice in the file: at `arena.rs:4243` inside the temporal key and at `arena.rs:5925`
inside this unit. A replace-first mutation hit the former, the six tests passed, and that would have been recorded
as a coverage gap that did not exist. Retargeting the later occurrence is what produced a real result.

The `:834` mutant initially survived, and the reason is a genuine alias rather than a weak assertion: at the
boundary value the small tier and the whole tier both return length 4096, so the returned chunk cannot
distinguish the paths. The test now settles it with a side effect instead. Taking the small path marks that class
active and maps a further run; the whole path does neither. Asserting that a fresh arena which allocated the
boundary value has no active class, where the equivalent direct call does, is what kills it. The verification was
rerun after the witness was added: the mutant now fails the tier test and both cadence tests.

The survivor is recorded as such in the test comment rather than worked around. With one thread, taking the gate
and immediately releasing it leaves the same field values as never taking it, so no in-process assertion
distinguishes the two. The acquisition is kept because upstream has it and because it is the serialisation point
once U8's callers exist. A threading test that forced the ownership observable would be testing the gate module,
which already has its own coverage.

### Errors the citation gate caught, and the ones it could not

The insertion first produced 117 rows against a baseline of 105 measured in a detached worktree at the previous
commit, and every one of the extras was a real disagreement between a new sentence and the line it pointed at.
They fell into three shapes:

* a chained bare coordinate after a qualified one, where the second coordinate carried the first one's
  identifiers into its window;
* several names sharing one coordinate on one line, when only some of them appear within twelve lines of it;
* a possessive formed by appending an apostrophe to an identifier, which tokenises as the shorter name and then
  fails to match the target's longer spelling. The fix is to write the name the way the target line spells it.
  This shape was not new: it was the one `config.rs:390` had been reporting since before this unit, and fixing
  the phrasing cleared that pre-existing row too.

Both of the first two shapes are the same defect: one line making several claims against one coordinate. The
repair is to give each claim its own line, or to cite a range, which is what the gate does when a coordinate
carries a range and which is also the honest citation for a multi-line arm.

Two further errors were not catchable by that gate because they were bare coordinates with no quotation beside
them, and the gate only checks what a quotation claims:

* a claim that the provisioned flag default-initialises at `arena.hpp:24`. Line 24 is the class's opening brace;
  the flag is at `:42`.
* a claim that the spare arm of the discard path sits at `arena.rs:1755`. The function starts at `:1714` and the
  arm spans `:1756-1761`. The same sentence placed the dedicated tier's rounding at `:4584-:4591`; it is
  `:4582-:4592`.

A third problem was neither of these: the new test text interpolated the flag name with braces inside an
assertion message, and the braces made it a positional format argument. That was a compile error and appeared
immediately.

### Renumberings this insertion causes

`arena.rs` gains one hunk of 248 inserted lines starting at `:5725` plus one modified line, and `arena_test.rs`
gains a pure insertion of 260 lines starting at `:9236`. Everything at or after the old 5725 in the arena module
therefore moved by 248, and the test file's tail by 260.

Two citations in other documents pointed into the shifted range: the layout-guard prose and the sheet-granule
assertion. Each was repaired by searching the current tree for the text the citation describes and taking the line
it landed on, not by applying +248 to the number. That distinction is the point: arithmetic is only safe when the
whole change is a pure insertion, and this one is not, since a doc line was also edited. Matching the content costs
one grep and is correct either way. The queue-size assertion at `arena.rs:6116` and the README coordinates that
name it moved with the same insertion and were checked the same way.

`README.md` also carried three now-stale figures, refreshed by measurement: 374 release and 376 debug passes, 377
grep hits for the test attribute, of which 376 are attributes and one is the prose hit the file already
documented. The 2-test profile gap is unchanged in kind and unchanged at exactly 2, which is the check that the
six new tests are profile-neutral.

### Tool observations

`--shift` refused both edited files, and the two refusals mean different things:

* for the arena module it reported that the file was not purely inserted into, naming the 20 baseline lines that
  lie outside the common prefix and suffix. That count is the doc-comment edit plus the prose the insertion
  pushed past the alignment boundary, and the refusal is correct: no uniform shift exists for a mixed change.
* for `README.md` it reported that the file did not grow at all, which is true of an in-place edit. The tool
  repairs insertions, not substitutions.

`--drift HEAD` tallies two rows, both of them coordinates in this document whose target line changed because of
the insertion rather than because a citation was wrong, and the plain audit for the same tree reports no hard
findings. The drift rows were printed while the structured field for hard findings stayed empty, and the exit code
followed the structured field: this is the same counter reuse section 24 noted.

Both rows were then confirmed to be what they looked like, which is the check that distinguishes a shift artifact
from a wrong citation. One names the arena module's `const` prose line, which section 24 already annotates as
moving from `:5743` to `:5991`; the other names the deviations block this section cites as `:5867-5890`, and the
text at those two coordinates is the same block, the row landing on the heading because the insertion moved the
block's start. Rerunning the drift gate after the commit took the tally to zero
over 952 coordinates compared, against 946 before, exactly as the mechanism section 24 describes predicts: the
baseline becomes the repaired tree, so a citation that is correct in the new tree has nothing left to disagree
with.

A scratch tool was written to make citation rewrites cheap enough to do honestly. The full gate takes about four
minutes, so the loop "rephrase a sentence, recheck it" costs four minutes per sentence. The tool transcribes the
gate's own rules, including the candidate-file resolution and the twelve-line window, and reproduces 115 of the
116 rows the gate reports on this tree; the missing row is a pre-existing one in a document this unit does not
touch, caused by a span the transcription treats as out of scope. It is a mirror for speed, not a substitute: the
real gate is what the numbers below come from.

### Final state of the unit

| gate | value |
|---|---|
| `cargo fmt --check` | clean |
| debug `--lib` | 376 passed, 0 failed |
| release `--lib` | 374 passed, 0 failed |
| clippy, `--all-targets` | 0 warnings |
| `check-bare-citations-sam.sh` | 6239 citations, 0 range failures |
| `check-citations-sam.sh` | 3253 citations, out_of_range 0, unvendored 376, absent 84, quote_spans 444, quote_mismatch 104 |
| `fib-citation-sam` (plain) | exit 0, hard 0, soft 554 |
| `fib-citation-sam --drift HEAD` | exit 0, hard 0, drift 2 rows over 946 compared |
| baseline measured at U6b in a detached worktree | 3172 citations, quote_mismatch 105 |

The final count is one row *below* the baseline, not above it: no row survives from the new text in `arena.rs` or
`arena_test.rs`, and the possessive fix also cleared a row that had been reported since before this unit. The
baseline was measured by checking out the previous commit into a second worktree rather than by stashing, which
is the rule section 24 recorded: a stash moves the working tree, and a gate run against a tree you did not mean
to test produces a number that describes the wrong thing.

Three clippy warnings were fixed on the way. The allocate method is `#[must_use]` and three test call sites
discarded the result; those tests are about a counter, not a chunk, so an explicit void binding is the honest
spelling. Silently dropping the attribute would have hidden that the return value is ignored on purpose.

## 26. The U7a gate that U7a broke: an emitted count was being called a source count

Section 25's numbers were all correct and nothing it claimed was false. What it did not cover was the workspace gate
suite, because it lists only the gates that run inside the repository: fmt, the two test profiles, clippy, and the
three citation tools. `citation_gate_sam`, `bare_gate_sam`, `topology_gate_sam` and `mutate_gate_sam` all passed
against the U7a submodule when the workspace suite was run. `disasm_gate_sam` failed three tests, so the parent
pointer was not bumped. It stays at U6b until the correction below is committed, so that no recorded state claims a
green workspace that was never green.

The failure was not in the allocator. U7a changes nothing about fences. It added three gated entry points, and the
gate read that as a change in the fence design.

```text
U6b build   fence rw,rw = 3   sections: Gate::acquire, Gate::try_acquire_exclusive, Gate::exclusive_with_barrier_result
U7a build   fence rw,rw = 6   the same three, plus Arena::boot, Arena::allocate, Arena::release_spare
```

Each of those arena sections holds exactly one `fence rw,rw`, which is the body of `Gate::acquire` copied in by the
inliner, and the U7a build's total is therefore two source expressions and four copies of them. The source has
always had exactly two: `gate.rs:303` in `owner_barrier`, and `gate.rs:440` on the borrower path. The gate asserted
the emitted total and its comment described that total as a claim about the source rather than about inlining, which
is the one thing the measurement showed it was not. The count had been 3 across every build tried before U7a, so the
claim survived on evidence too thin to support it.

Two details made the mistake easy to make and are worth recording.

First, 3 is not twice 2 by accident but also not 2 plus a barrier site. `gate.rs:303` sits in `owner_barrier` and
`gate.rs:440` in `Exclusive::new`, and both are unconditionally compiled: the const block at `gate.rs:52` asserts
`MULTITHREAD_SAFE`, so a profile without it fails to build rather than dropping either fence. The emitted 3 was
therefore a coincidence of inlining, not a count of three source expressions as the failure text claimed.

Second, a source scan has to look past prose to count. `gate.rs:286` is a comment that quotes `fence(Ordering::SeqCst)`
verbatim in the act of explaining the barrier, so counting that spelling without excluding comments returns 3 for the
source as well and appears to confirm the very claim under test. The scan stops at the first column-0 `#[cfg(test)]`,
skips comment lines, and matches `fence(` and `Ordering::SeqCst` separately so an added `use` does not change the
result. No production source in this crate opens a `/* */` block comment, and lines starting with `*` are real code
(`arena.rs:360` dereferences a slot), so the comment rule is line comments only.

The assertion was replaced with what is actually known, splitting the two quantities that had been conflated:

| claim | how it is checked now |
|---|---|
| the source declares two `fence(Ordering::SeqCst)` expressions | read from the tree, not the binary; adding a third fails with its coordinates |
| each emitted `fence rw,rw` is a copy of one of them | provenance: the section's mangled module is gate or arena, nothing else |
| a body holds its barrier once | exactly one `fence rw,rw` per owning section |
| no barrier is lost between builds | live total must not fall below the recorded total |
| the emitted total itself | printed, not pinned |

The recorded artifact keeps its pinned 3, because that is a fact about a checked-in file naming a specific pre-U7a
rlib, and changing it should be a deliberate act someone notices. The live build no longer has to match it. One row of
the final gate table should not be read as a weakening: `absent` is 84 in section 25's table and 85 here. The extra
row is the workspace test path named in the gate-strength correction note further down, which resolves in the
workspace and not inside this submodule. Naming a sibling crate that way is not new, since section 23 already cites a
file under `fibmalloc-sam-tools` and that row is one of the 84; it is reported rather than hidden, which is the point.

The provenance anchor is `14fibmalloc_core4gate` rather than a bare `gate`, and the reason is a real section name
that a loose match accepts: a `runs` function whose signature mentions an arena type contains the substring `5arena`
without being arena code, so it would be licensed to carry a fence it did not earn.

The fix was then checked against the failure it is supposed to catch, by adding a third `fence(Ordering::SeqCst)` to
`region.rs` in a public function so it survives codegen. The census test failed and quoted the fence's file and line in
that temporarily modified tree, which is the behaviour the pinned total used to approximate by accident and now states
directly. The line number it printed is deliberately not cited as a coordinate here: it belonged to the edited file,
and the probe was reverted in the same session, so `region.rs` is byte-identical to HEAD and that line now holds
something else. Citing it would have been a bare coordinate that is in range, passes the gate, and points a reader at
the wrong text, which is the exact shape section 25 warns about.

Gate-strength doc §4 had the same conflation, in a table that maps each source site to the sections holding it. That
mapping is correct for the build it measured and wrong as a general claim, so a dated correction was appended rather
than the table rewritten: the section records that U7a moved the emitted count to 6 with no change to fence code, and
names the three new owning sections.

The README's docs index said this lane holds "sections 1-20". It had 24 sections when U6b committed, 25 after U7a, and
26 now, so the range was already wrong at U6b and would have gone wrong again every unit however often it was
refreshed. It now says append-only, which cannot go stale.

```text
workspace gate suite against U7a, after the correction
  citation_gate_sam   27 passed, 0 failed, 1 ignored
  bare_gate_sam       33 passed, 0 failed
  disasm_gate_sam     13 passed, 0 failed
  topology_gate_sam   12 passed, 0 failed
  mutate_gate_sam     82 passed, 0 failed
```

The repository's own gates were rerun on the corrected tree. They are unchanged where the correction should not reach
them, and moved only by the citations this section and the gate-strength note added. The four citation rows below are
self-referential, since the tools count citations in this file too, so they were written last, after the prose was
final; a further edit that adds or removes a coordinate moves them again.

```text
cargo fmt --check            clean
debug --lib                  376 passed, 0 failed
release --lib                374 passed, 0 failed
clippy --all-targets         0 warnings
check-bare-citations-sam.sh  6251 citations, 0 range failures   (was 6239)
check-citations-sam.sh       3267 citations, out_of_range 0, unvendored 376, absent 85, quote_spans 445,
                             quote_mismatch 104                 (was 3253, absent 84, quote_spans 444)
fib-citation-sam             exit 0, hard 0, soft 556           (was soft 554)
fib-citation-sam --drift     0 changed over 961 compared        (was 946)
```

`quote_mismatch` landing back on 104 took a rewording. The first draft of the paragraph above put `MULTITHREAD_SAFE`
after the coordinate `gate.rs:440` in the same sentence, and the quote gate paired them, reading a claim about the
borrower fence against a line that does not contain it. The fix was to put the `gate.rs:52` coordinate immediately
before the symbol so the pairing is the intended one. That is the defect section 25 names as one line making several
claims against one coordinate, met again from the other side: not a wrong citation, but a correct citation whose
symbol had a different coordinate standing between them.

## 27. The phase 5 kernel gate is closed, and the one kind of claim a gate cannot make about itself

Sections 14 through 20 each restate "phase 5 must not start until the user has done the kernel upgrade", and section
15 records it as a standing preference. Those lines were correct when written and are now spent: the upgrade is done.

What closed it is observation, which the original wording explicitly said was impossible. The README's version of the
gate argued that it could never be confirmed from the board, because the *required* version was never recorded. That
was the real defect, and it is worth naming as a pattern: a gate stated as a comparison against an unstored target
cannot be evaluated by anyone, so it persists after its cause is gone. A gate stated as an observable condition
("the board runs a kernel that provides X") would have been closed the first time someone ran `uname -r`.

```text
uname -r                              7.3.9-300.0.riscv64.omni.fc45.riscv64
kernel-core install times (rpm -q)    7.3.7 Thu 2026-12-03, 7.3.8 Mon 2026-12-07, 7.3.9 Thu 2026-12-17
boot time (uptime -s)                 2026-12-18 04:30 UTC, i.e. after the 7.3.9 install
journalctl --list-boots               last boot 2026-12-18 15:15 EST
```

The boot time is the load-bearing row. A newer package on disk would not be an upgrade, since the running kernel is
what a measurement describes; booting after installation is what makes the claim about this session's numbers true.
7.3.7 and 7.3.8 remain installed, so `rpm -q kernel-core` alone would list three kernels and say nothing, which is
probably part of how "still pending" survived as a documented state.

The lane's earlier sections are left as they were written. Section 15's "*Superseded the same day*" note establishes
that convention for this file, and a chronological log where every stale line is edited away stops being evidence of
what was believed when. The README carried a live phase 5 section stating this gate; it has been removed, because
the gate is closed and the board history behind it is not something a reader of this library needs. This section
stands as the record of it.

Nothing about phase 4 changed: U7b is still blocked on U8 and U12 callees, which is a code dependency, not a board
dependency, and section 26's gate correction is unaffected by the reboot. Worth stating explicitly because the two
things were recorded side by side and share the word "gate".

Section 14 predicted a different situation, and it is worth recording why that prediction does not apply here rather
than quietly dropping it. It recorded that `CARGO_TARGET_DIR` resolves under `/mnt/rust-ramdisk`, which `df -T` still
shows as a 32 GiB `tmpfs`, and concluded a reboot would force a full cold build. In this session `CARGO_TARGET_DIR` is
unset and both `target/` trees are plain directories on `/home`, which is `btrfs` on the NVMe, so the caches survived
the restart. The mtime of `rs-fibmalloc/target/CACHEDIR.TAG` is 2026-12-18 00:09 and the boot was 04:30: a tmpfs
artifact would have been born after its own boot. Section 14 was correct about the configuration it was written
against; it was a claim about an environment variable, and environment variables outlive neither shells nor
sessions.

## 28. The README ledger had two pointers to one fact, and only one of them moved

Refreshing the phase 4 progress state for U7a turned up a documentation defect that was not about U7a. The README
carried `Current state as of \`9deb4c3\`` in its header and `36 of the 74` in its ledger. Those two claims were
inconsistent with each other, and neither was wrong on its own.

Measured the same way the README says to measure it (name-match upstream's member functions against `arena.rs`,
generic-aware), the landed count per commit is:

```text
9deb4c3  29    a9494d5  33    e6976f6  34    be96679  36
12ceefc  29    8072c77  33    a03e39e  33    e19f148  39
                                   6d822ad  42
```

`12ceefc` introduced the anchor. At that commit the page also read `29 of the 74` and listed `cache_slot`,
`take_slot`, `small`, `cache_whole`, `drop_direct` and `dedicated` among the gaps, which was true: none of them
had an `fn` anywhere in the crate at `9deb4c3`. So the anchor was accurate when written. What happened next is
the defect. `a9494d5`, `e6976f6` and `be96679` each moved functions from the gap list to the landed list and
raised the count, and none of them touched the anchor. By the time the header still said `9deb4c3`, the page was
describing `be96679` or later while naming a commit four ports behind it.

The general shape: one fact had two representations, a number and a commit, and the update discipline covered
only the number. A commit anchor in prose is a claim that the commit *is* the state described, and unlike the
count it cannot be checked by looking at the page, because checking it means re-deriving the state from a
different tree. Nothing in the harness did that, so the drift was invisible until someone recomputed the ledger
for an unrelated reason.

Partial remedy taken here: `scripts/arena-ledger-sam.sh` reproduces the count, the denominator and every gap
name from upstream's header and `arena.rs`, so the number is no longer hand-maintained. It prints `74 / 42 / 32`,
which is what the README now says. The anchor is still hand-maintained and still has no check; a real fix is a
gate that asserts the named commit's measured ledger equals the stated one, which is cheap now that the
measurement is a script.

Two smaller notes from the same pass:

* The old gap sentence said `The 38 gaps include every allocator entry point` and then listed 23 names. "Include"
  was the right word, so the sentence was not false: `allocate`, `release` and `boot` really had been gaps when it
  was written. What was wrong was the count, which had been carried down from 45 across revisions that closed
  functions without re-deriving it. The list is now exhaustive (all 31 remaining gaps plus `__arena()`, which needs
  no body), which also means it can no longer quietly drift, because an exhaustive list is falsified by any name
  that lands.
* The ledger counts *names*, not declarations: `pop`, `ts_pop` and `freeze` each collapse several upstream
  functions into one entry. Implementing one overload marks the name landed, so 32 remaining names understates the
  remaining declarations. The README now says so rather than implying one number equals the other.
* In editing the test figures I replaced `167` with `165` while "correcting" it, having mis-added `27+33+13+12+82`.
  The sum was already right; the error was in the re-check, not the original. The reason the page can be checked
  at all is that it lists every component alongside the total, which is what let the arithmetic be caught by
  redoing it rather than by trusting it.

## 29. U8a landed: `pop` and `ts_pop`, and choosing the slice by callee readiness

U8 is the queue-side surface: the block from `push` through the last `ts_pop` overload, `arena.hpp:955`-`:1128`,
which the plan extends with one more body further down the file, `__maybe_drain` at `:1499`-`:1504`. The unit
was split by what each body calls, not by how the declarations group in the header.

**The scoping correction, first.** The initial plan had `__containing_block` deferred as "blocked on a missing
region-level `run_at`". That was wrong. Upstream's `run_at(range, p)` (`:666`) is four lines: cast the region to
a window, take the page index of `p` against `w->base`, read `w->start[page]`, return `&w->runs[first - 1]`. Both
of its parts are already landed here: `window_of` (`arena.rs:6275`) narrows a region pointer to its window, and
`ArenaState::run_at` (`arena.rs:4683`) takes exactly the window-and-pointer pair. So `__containing_block`,
`__pop_known`, `__hint_pop` and `__hot_pop` are landable now; they were mis-classified as blocked. The genuinely
blocked ones are `launder`, which calls `sync_remote`, and `__maybe_drain`, which calls `__remote_drain`, both
U12 with no representation in this tree, and per the lane rule neither was stubbed.

**What landed and why that slice.** The six `pop`/`ts_pop` declarations (`:1091`-`:1128`) collapse to two Rust
methods, `Arena::pop` and `Arena::ts_pop`, each `(&mut self, p: *mut u8, claimed: usize) -> bool`. The collapse is
honest rather than convenient: upstream's three arms of each set differ only in the pointer/length pair handed to
`release` (`:1095` passes `0`, `:1102` passes `c.len`, `:1107`/`:1127` build a chunk and forward), so one
`claimed` argument expresses all three. The port's ledger already counts names rather than declarations, which is
what makes a two-method landing the correct unit of record.

These two methods are also the thing `ArenaState::release`'s deviation note said was coming: "when U7/U8 add
`Arena::free`, that is where the token appears" (`arena.rs:5165`). `ArenaState::release` is gate-free on purpose,
and the owner scope is opened at the entry point, as upstream does at `:1093`, `:1100`, `:1113`, `:1120`. So U8a
is the first place the `(&mut ArenaState, &Owner<'_>)` shape from shape decision 1 is exercised by a real free
caller rather than asserted in prose. The token is re-entrant (`gate.rs:312`), which is what lets the future
`resize` (`:1192`, `:1215`) reach `pop` through its own owner scope without the nesting being a deadlock.

The null polarity is the one thing in the wrappers that must not be normalised: `pop` reports null as success
(`!p ||`, `:1095`) and `ts_pop` reports it as failure (`p &&`, `:1115`). A test pins both directions, because a
"cleanup" that made them agree would silently invert an upstream contract.

**Citations, and the part deliberately not repaired.** `arena.rs` grew by 108 lines inserted at `:5973`, which
moved two coordinates. `fib-citation-sam --shift fibmalloc-core/src/arena.rs` found four sites naming a moved
line, and they are not the same kind of site:

| file | coordinate | decision |
|---|---|---|
| `README.md:66` | `arena.rs:6116` | live pointer to the queue-size assertion, now `6224` | <!-- citation-check:ignore -->
| `README.md:132` | `arena.rs:5991` | live pointer to the prose `#[test]` hit, now `6099` | <!-- citation-check:ignore -->
| `fibmalloc-arena-lane-sam.md:2072` | `arena.rs:5991` | left alone | <!-- citation-check:ignore -->
| `fibmalloc-arena-lane-sam.md:2313` | `arena.rs:6279` | left alone | <!-- citation-check:ignore -->

The two lane-doc hits are inside sections 25 and 26, which record what the coordinates were *at that point in
history* ("that line is `arena.rs:5991` in the tree section 25 describes, after U7a's insertion"). Renumbering a
historical statement to match a tree it explicitly does not describe would turn an accurate record into a false
one. The tool cannot tell those two cases apart from the live README pointers, so it was run in dry mode, the four
sites were read, and only the two live ones were changed by hand. `--shift` re-running now reports exactly the
two narrative sites, which is the check that the repair was neither missed nor over-applied.

`README.md` was 515 lines when that table was written, which is why the `README.md:214`/`:219`/`:223`/`:229`/`:231` <!-- citation-check:ignore -->
citations elsewhere in the tree did not move at the time. U8b's documentation pass took the file to 661 lines, so
those rows are coordinates in a document that has since grown; the table above is exempted rather than renumbered.
Figures were re-measured, not derived: debug lib 376 to 379, release lib 374 to 377,
`#[test]` attributes 376 to 379, the grep total 377 to 380, the library workspace 398 to 401, the combined
release run 648 to 651. The 2-test release/debug gap is unchanged at exactly 2, which is the profile-neutrality
check on the three new tests.

One pre-existing figure was fixed while measuring rather than carried forward: the README said
`arena_test.rs` (9,495 lines) when `HEAD` already had 9,518 and the tree now has 9,589.

**Test design note.** The three tests assert on the wrappers, not on `ArenaState::release`'s internals, because
U6 covered those. The witnesses are the null polarity, the owner-scope release (`gate.is_active()` false after
each call, including on the refusal path), accept-then-refuse on a double free, and foreign-pointer rejection
through the `:719` owner check. None of them reads a counter whose value batch adoption changes, so all three are
expected to pass in the default, `--all-features`, and release profiles without a `cfg` gate. That is a deliberate
change from U7's test style, where four default-magazine tests had to be gated out of `run-batch`.

**Ledger movement, and what section 28's numbers now mean.** `scripts/arena-ledger-sam.sh` reports 44 landed and
30 remaining as of this commit, up from 42 and 32. Section 28's "32 remaining names understates the remaining
declarations" is a quote of the README's then-current figure inside a section recording a past correction, so it
was left as written rather than silently renumbered; this paragraph is where the change belongs. The gap in
*declarations* also narrowed, since U8a took all six of the `pop`/`ts_pop` declarations rather than one overload
of each, which is the case the earlier note warned about: one name landed does not always mean the whole
overload set landed. It did here, for these two names.

## 30. U8b landed: the queue primitives, and five guesses the source did not support

U8b took `push`, `__hot_pop`, `__hint_pop`, `__pop_known` and `__containing_block`, the set section 29
predicted as landable now. Ledger moves 44 to 49 of 74; `scripts/arena-ledger-sam.sh` reports 49 landed and 25
remaining, which is exactly five, and the 25 are 13 queue-side, 11 remote-side and `arena`. Code is `912bb8b`.

| upstream | ours | shape |
|---|---|---|
| `arena.hpp:954`-`:986` | `arena.rs:6749`-`:6905` | `Arena::push`, the only public entry |
| `arena.hpp:988`-`:1007` | `arena.rs:5581`-`:5655` | `ArenaState::hot_pop`, private |
| `arena.hpp:1009`-`:1024` | `arena.rs:5698`-`:5749` | `ArenaState::hint_pop`, private |
| `arena.hpp:1026`-`:1045` | `arena.rs:5826`-`:5898` | `ArenaState::pop_known`, `pub unsafe fn` |
| `arena.hpp:1047`-`:1065` | `arena.rs:5956`-`:6022` | `ArenaState::containing_block`, `pub(crate)`, static |

Each name was a single declaration upstream, checked against the header rather than assumed from U8a's case:
`:955`, `:989`, `:1010`, `:1027`, `:1048` are the five signature lines and none has an overload partner. So no
overload set is hiding behind a landed name, which was the caveat section 29 raised for `pop` and `ts_pop`.
`__containing_block` is `static` upstream and is a function here rather than a method, which is also why the
ledger matches it: it name-matches `fn containing_block(` regardless of visibility.

**Five expectations that the reading got wrong, all settled by measurement.** Each was written into a test as a
guess from the C++ and each failed when run, so the recorded value is the observed one.

1. A fresh grant is already outstanding in `hot`. After `allocate` the slot reads `available = false`, not true,
   so `hot_pop` accepts it and arms it. The guess was the reverse.
2. A second `hot_pop` on the armed slot is refused. Only the outstanding slot is ever accepted.
3. A direct `pop` immediately after a successful `hot_pop` on the same pointer returns false. `release` sees the
   slot already free and bails before it reaches the `hot` clear, so the refusal happens *before* the hot clear,
   not after. Re-marking the slot live through `push` is what makes a subsequent `pop` succeed and clear `hot`.
4. `hint_pop` hits a fresh grant with no explicit `remember_hint` call, because the `allocate` path stamps the
   hint itself. A test that hand-stamped first was testing the wrong thing.
5. `pop_known` on a direct grant does not unmap. It falls through to `release` and parks the direct region in
   `direct_cache`. The upstream `:1029`-`:1035` direct arm reads like an unmap path; it is a bookkeeping one.

`recent[]` magazines turned out to be a poor witness. They are written by `push` and read by `hint_pop`, but in
this profile the observable queue state is better read through `hot`, `parked` and `direct_cache`, so the tests
assert on those. Passing a foreign window to `pop_known` trips our own `run_at` debug assertion, so the
`pop_known` tests state the contract in the safety comment instead of trying to witness a violation, and the
`unsafe fn` carries the precondition where a caller reads it.

**The owner-scope deviation, which is real and named in the code.** Upstream opens one `__fib_gate::owner` for
the whole of `push` (`:957`), covering both the queue fast path and the `allocate` fallback. Rust cannot hold
that token across `allocate`, which takes its own, so `push` narrows the scope to the queue and re-enters the
gate on the miss. `push_reenters_the_gate_it_narrowed` pins exactly that, because it is a behaviour difference
from upstream rather than an implementation detail. Six numbered deviations sit in the body; the `LAUNDER` arm
is compile-time dead under `config.rs:459` and debug-asserts if the pin flips, because `launder` needs
`sync_remote` and is deferred to U12 rather than stubbed.

**`freeze` stayed out, and why is a test-design fact not a scope choice.** Hand-flipping `frozen` violates
`release_run`'s tracked-state invariant, so the frozen-region arm of `pop_known` cannot be reached by a
unit test that does not first break an assertion the release path owns. It needs the reclaim path that legitimately
produces a frozen region. Deferred with the reason recorded rather than tested falsely.

**Drift this unit caused, and the correction map for the live pointers.** U8b inserted 501 lines at 5523 and 269
more at 6475, both inside `impl ArenaState`/`impl Arena`, so every `arena.rs:NNN` citation at or above 5523 moved.
Of the 84 `arena.rs` references in this document, 72 sit below the first insertion and still land correctly. Four
are live pointers that need +501 and are listed here rather than edited in place, because this document is
append-only:

| written | section | now | target |
|---|---|---|---|
| `5534` | 25 | `6035` | `pub fn drop_spare`, the leaf `release_spare` delegates to |
| `5607` | 29 | `6108` | `pub unsafe fn window_of` |
| `5867` | 24 | `6368` | the `/// # Deviations` block on `allocate` (body at `:6393`) |
| `5925` | 25 | `6426` | the second `:836` comparison |

The other eight shifted references are history rather than live pointers, and each says so where it stands. Four
(`5991`) and three (`6116`) are the repair table in section 28, whose right-hand column already carries their
U8a-era successors `6099` and `6224`; those two themselves moved under U8b, to `6869` and `6994`, which is what
`README.md` now cites. The table is left as written for the same reason section 28 left section 25's numbers
alone. One more (`5743`, at `:2072`) is the prose-hit coordinate as it read when section 24 recorded it,
annotated in the same sentence with its own supersession. Nothing in this document therefore needs a mechanical
renumber to stay honest; the live four are the whole of it.

**README.md figures, and the discovery that one table row was stale before this unit.** All five functions moved
from gaps to landed, and the counts went 377/379 to 390/392 with `run-batch` at 387. The run-batch drop is
compile-time, not failure: five tests are gated out of that build by `#[cfg(not(feature = "run-batch"))]`, four in
`arena_test.rs` at `:7777`, `:7803`, `:7882`, `:7912`, which assert the default LIFO magazine, and one in
`runs_test.rs` at `:565`, which asserts batching is off. `-- --list` gives 392 names in the default build and 387
there with none added.

Recounting the `unsafe` table for U8b found the row was already wrong before U8b touched the file. It read 7
declarations and 91 blocks; the true figures at `5bf7237` were 9 and 123. The other five rows were exact, so the
stale row is specific to the file every unit grows, which is the same failure mode section 28 described for the
state anchor: a figure that only a full re-count catches, and no gate re-derives. Two claims in that section also
failed measurement. `arena.rs` has 148 `unsafe {` blocks against 106 with a `SAFETY:` token within eight lines, so
the page's "every block has a `// SAFETY:` comment" was false for that file and true for the other five. And the
`#[test]` attribute count is 393 grep hits against 392 real tests, the extra one being the prose line, which is
why the prose-line pointer had to move with the rest.

Gates, all run: `cargo fmt -p fibmalloc-core --check` clean; `cargo clippy -p fibmalloc-core --all-targets --
-D warnings` clean; 13 U8b tests pass filtered; debug lib 392, release lib 390, `run-batch` lib 387, external
suites 11 and 11, all 0 failed. Quote screen after the README edits: 3637 citations, `out_of_range=0`,
`quote_mismatch=116`, the README-tagged share being the two pre-existing `config.rs:318` lines the citation gate
resolves through its `(upstream)` marker and the quote gate does not. Citation gate `hard=0`.

## 31. U9 landed: the foreign/const queries, and what the call graph actually said about U12

U9 took the eight-function const block, `arena.hpp:1131`-`:1182`, and it landed as one unit: `size_of_alloc`,
`shared_size_of_alloc`, `present`, `is_valid_block`, `has_provenance`, `total_usage`, `total_usage_of_class`,
`available_buffer` (`arena.rs:6223`), plus a private `const_owner` helper (`arena.rs:6075`) because four of the eight
need the owner identity and none of them can take an `Owner` token across a `&self` boundary. Code is `7918341`. The ledger moves
49 to **57 of 74**; `scripts/arena-ledger-sam.sh` reports 17 remaining, which is 13 queue-side plus `arena` and the
remote batch, and the remaining names are `adopt_worker arena consume drain_inbox drain_remote freeze launder
maybe_drain poll_remote pop_overflow reclaim_subtree release_worker_cache remote_drain remote_push reset_page
resize sync_remote`.

Three things this unit settled that section 30 left open, and the first one was a claim this lane had been
repeating without checking it.

**U12 is not blocked by missing primitives; it is blocked by its own design.** The README and the section 30
narrative both implied `consume`, `drain_inbox`, `sync_remote` and `pop_overflow` were independently landable
names waiting on an earlier unit. Reading the actual upstream call graph says otherwise: `consume`
(`arena.hpp:1381`) calls `__hot_pop` (`:1386`), `__hint_pop` (`:1386`), `__pop_known` (`:1388`) and `release`
(`:1392`) - all four landed by U6b/U8b, so `consume`'s callees exist *now*. The real constraint is the other
edge: `reset_page` (`arena.hpp:1297`, U11) calls `sync_remote()` at `arena.hpp:1308`, while `sync_remote`
(`arena.hpp:1424`, U12) calls `consume` (`:1427`, `:1432`) and `pop_overflow` (`:1432`) and nothing in U11. So
the dependency runs U11 -> U12 in the plan, and U12's bodies do not reach back into U11. That is a sequencing
and test-coupling blocker, not an absent-function blocker, and saying it precisely matters because "blocked on
missing callees" invites stubbing. `launder` (`arena.hpp:1068`, U8) calls `sync_remote()` at `arena.hpp:1075`,
and `__maybe_drain` (`arena.hpp:1499`) calls `__remote_drain` at `:1503`; both must stay compile-time dead rather
than fake-filled, which is the same rule section 30 recorded for the `LAUNDER` arm of `push`.

**Two safe-looking queries need an `unsafe fn` refusal, recorded in the code.** `size_of_alloc` (`arena.rs:6108`)
and `has_provenance` (`arena.rs:6169`) dereference the *region* that `lookup` returns for `p`, never `p` itself.
Clippy's `not_unsafe_ptr_arg_deref` sees a raw-pointer argument flow into an `unsafe` block and asks for
`unsafe fn`. Marking them `unsafe fn` would misstate the contract - there is no precondition on the caller's
pointer beyond what the safe queries upstream have - and it would break the foreign-thread design, because the
whole point of U9 is that a non-owner thread reaches these through `&self`. So both carry a targeted
`#[allow(clippy::not_unsafe_ptr_arg_deref)]` (`arena.rs:6107`, `:6168`) with the reason beside it, rather than a
crate-level suppression. The three `unsafe` blocks U9 added are at `arena.rs:6119`, `:6127`, `:6174`, and all
three have a `// SAFETY:` line, which is why U9 moved the `arena.rs` block count to 151 and the documented count
to 109 without adding to the 42 undocumented ones.

**One test was wrong in a way only debug arithmetic shows.** `available_buffer` (`arena.rs:6223`) reads
`free_pages`, and the first version of its test stored `free_pages = 3` on an arena that still had provisioned
windows tracked. `untrack_window` then decremented below what was there, which is invisible in release wrapping
and a panic in debug. The fix is to drain the windows before seeding the counter, which is also the honest
fixture: `available_buffer` is about the unbacked reserve, not about tracked windows standing in the way.

**The done-when this unit did not meet, stated rather than glossed.** Plan §9.6 predicted a two-thread test:
one arena allocating in a loop, another spinning on the usage and validity queries. U9 shipped six single-threaded
value and refusal tests instead, and `arena_test.rs` contains no `thread::spawn` at all, so the concurrency half of
U9's done-when is deferred. The atomic-read property §9.6 existed to protect is exercised only through the
owner-mismatch test (`arena_test.rs:10182`) and the fail-closed test (`:10217`), not through a race. §9.6's own
text concedes no value assertion is possible under a race, so the deferred half buys sanitizer coverage and nothing
else; recording it as open is what keeps the ledger honest.

**Gates, all run for this unit.** `cargo +nightly fmt --check` clean; `cargo +nightly clippy --release -p
fibmalloc-core --all-targets -- -D warnings` clean; debug lib **398**, release lib **396**, `run-batch` 392 debug
/ 390 release, external suites 11 and 11, all 0 failed. The `#[test]` attribute count is 398 real attributes in
`fibmalloc-core/src`; the extra grep hit is `arena.rs:7036`, prose about the const-assertion convention, which is
why the README cites the attribute count and not the grep count. Two tests are `cfg(not(test))`-inverted so they
compile away in release, which is the whole of the 398/396 gap. Citation gate `hard=0`; quote screen 3681
citations, `out_of_range=0`, `quote_mismatch=104`.

**The golden captures, and the policy decision they forced.** `target/.harness-baseline-sam/quote-full-sam.txt`
and `quote-show-sam.txt` hold shell-era evidence. `CLASS_PRECISE` in `config.rs` is a 5-line insertion, so seven
`QUOTE_MISMATCH` verdict lines legitimately moved their config.rs row by five (120->125, 260->265, 280->285,
313->318, 463->468, and the two old-313 span rows). A full regeneration would have rewritten the capture to
current-tree output (734 lines, `3681 citations; quote_spans=488`), which destroys the property that makes it
evidence about the retired shell. So the surgical refresh moved only those coordinates and left every shell-era
total intact: the capture still reads `3381 citations; out_of_range=0 unvendored=382 absent=140 quote_spans=444
quote_mismatch=104`, and `fibmalloc-sam-tools` `tests/quote_gate_sam.rs` passes all 60 including the three
capture comparisons. `README.md` is not in the screened scope, so README prose cannot move a verdict site. Once
this section was appended the screen reads 3714 citations with 499 spans, `quote_mismatch` still 104, and the
verdict *set* is unchanged, which is what the parity capture is compared against.

**Successor to that paragraph: the pin is gone, and why it had to go.** The sentence above is left as written and is
superseded, because the parity it describes no longer holds as stated and two of its claims were already in tension.
`quote_mismatch` staying exactly 104 while citations grew by 44 is only possible if new prose never touches a verdict
site, which the pin also silently forbade in the other direction: repairing a stale citation *removes* a verdict, so the
absolute total punished the exact work the screen exists to prompt. Measured, the number was worse than brittle. The
capture is now tracked at `fibmalloc-sam-tools/tests/data/quote-full-sam.log` instead of living only in ignored
`target/.harness-baseline-sam/`, and stamping its provenance was the step that broke the story: the closest library
commit is `7918341`, and today's port over a clean worktree at that ref reports **105** verdicts against the 104
recorded. The delta is two stale coordinates in this very document, one pointing at `FIB_DIAGNOSTIC` five lines off and
one pointing inside `size_of_alloc` for `window_of`. So the shell-era log disagrees with the committed tree at the
commit that best matches it, which means it was captured from a dirty working tree and `104` was reachable by no tree at
all. The gate now derives its expectation claim by claim: each captured verdict whose claim is still literally written at
its citing site must still be reported, a note flip does not count as loss, prose growth is allowed, and repairs that
retire a claim are allowed with the retirement reason recorded. The companion rule needs no oracle at all: every verdict
the screen prints must be literally explained by its own citing line, which is what catches a screen that invents or
replays findings. Current measurements: 5091 citations, `out_of_range=0`, `quote_mismatch=123`; against the capture,
18 added and 0 removed; of the 104 captured claims, 104 are still asserted and 0 retired, with 0 unexplained verdicts.
Only `QUOTE_MISMATCH` lines are carried into the tracked capture, so the other classes survive as summary floors rather
than as sets. The paragraph's README claim does hold and was re-checked at the source: `default_docs` screens
`docs-sam` markdown and `fibmalloc-core` Rust, nothing else.

**Drift this unit caused, and the live pointers that needed a hand.** U9 opens `size_of_alloc` at `arena.rs:6108`
as a net 163-line insertion, and a 4-line net shift from `ae27e61` sits below it, so coordinates in the lane's
section 30 drift table moved as follows. `drop_spare` `6035`→`6039`; the `allocate` `/// # Deviations` block `6368`→`6535`
(the body is at `:6560`); the second `:836` comparison `6426`→`6593`. `window_of` `6108`→`6275`. README's live
pointers are re-derived in place rather than listed, because the README is not append-only: `arena.rs:7036` and
`:7161` are current, `:7157` was the comment line and `:7161` is the assertion. Section 30's table is left as
written; this paragraph is its successor.

---

## 2026-12-21 (coordinator, 06:07Z) - README restructure and what it means for this document's tables

The README was reorganised from a single long page into a hub plus focused docs, so coordinates in older rows of
this lane file that name README lines may now point at different prose. This append records the mapping rather
than editing the historical rows, in keeping with the rule above that this document is append-only.

| Old README location (at `52b0518`, 712 lines) | Now |
|---|---|
| `README.md` §Status, §Phase 4 landed/not-landed (old 24-146) | `docs-sam/fibmalloc-implementation-status-sam.md` |
| `README.md` §Tests, §Gates, §Harness language, §Known open defect (old 148-180, 246-303, 368-436) | `docs-sam/fibmalloc-test-harness-sam.md` |
| `README.md` §Dependencies + §Unsafe (old 182-192, 324-366) | split: dependency rule to `docs-sam/fibmalloc-usage-sam.md`, the unsafe table stays in the README summary, full prose in `fibmalloc-implementation-status-sam.md`'s sibling docs |
| `README.md` §Where the gating tools live onward (old 453-712) | `docs-sam/citation-runs-sam.md` |
| new content | `README.md` (148 lines) now carries the capability dashboard and the document map |

Verified by screen, not by memory, 06:07: `fib-citation-sam` reports **zero** out-of-range or absent findings on
`README.md`. The repair table at this file's `:2616`-`:2628` (the one whose left column reads as coordinates) was
left untouched as the previous note requires; it refers to README content by line, and those lines now live in
the relocated files above.

Unchanged facts to anchor future reads: library HEAD `52b0518` (parent gitlink still `dc34129`, the bump waits on
the U10 commit), `arena.rs` still dirty at +204/-0 single hunk, `resize` still absent at HEAD, and the ledger
still prints remaining=16 / landed=58 of 74.
