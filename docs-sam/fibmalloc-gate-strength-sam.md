# Gate fence strength on the Milk-V Titan (UltraRISC UR-DP1000 / C100)

Question this lane answers, and only this question: are the two unconditional
`fence(Ordering::SeqCst)` calls in the Dekker pair in `fibmalloc-core/src/gate.rs`
necessary *for correctness on this board*, or can they be weakened?

The cost of those fences was settled in a different lane and is not relitigated
here. This document separates four things that are easy to conflate and that the
answer depends on staying apart:

1. what the RISC-V ISA requires (RVWMO / Ztso normative text),
2. what this toolchain emits (rustc/LLVM lowering, confirmed by disassembly),
3. what this hardware appears to enforce (measured violations, with controls),
4. whether any `std`-spellable weakening is justifiable from 1-3.

Verdict up front: **keep `fence(Ordering::SeqCst)`**. No measured result here
supports weakening it, and one measured result (a fence the ISA calls a no-op
behaving as a full barrier) is decisive evidence that negative empirical results
cannot prove ordering semantics on this hart.

All four questions below are answered from files and binaries built and run in
this session on the board. Raw logs are committed under `docs-sam/data/`.


## 0. The two sites under test

Both are unconditional SeqCst fences between a publish store and a poll load on
the *other* thread's flag - the textbook Dekker StoreLoad hazard.

`fibmalloc-core/src/gate.rs` (515 lines):

- `gate.rs:302-304` - owner side. `fn owner_barrier()` whose body is a single
  `core::sync::atomic::fence(Ordering::SeqCst);` at `gate.rs:303`.
- `gate.rs:440` - borrower side. Inline `core::sync::atomic::fence(Ordering::SeqCst);`
  immediately before `while gate.active.load(Ordering::Acquire) {` at `gate.rs:441`.

The two flags are declared adjacently with no padding:

- `gate.rs:133` `active: AtomicBool,`
- `gate.rs:135` `requested: AtomicBool,`

So the **real gate layout is cache-adjacent**. The probe's split layout (flags on
separate lines) is a deliberate sensitivity amplifier, not a faithful copy of the
struct; it is used because adjacent-line coherence can mask a hazard that the
`SeqCst` fence exists to close. When a result differs by layout, the split result
is the conservative one to act on.


## 1. What the ISA requires

Source: the RISC-V unprivileged manual chapters, fetched and read this session. The
chapter was renamed; it lives under `src/unpriv/`, not `src/`, which is why the older
`src/rvvma.adoc` path 404s. Local copies (in `$JCODE_SCRATCH_DIR/strength-sam/`):

- `mm-explanatory-sam.adoc` (78341 bytes) - fence semantics prose.
- `ztso-sam.adoc` (2236 bytes) - Ztso/RVTSO.
- `rvwmo-sam.adoc` (30082 bytes), `memory-models-sam.adoc` (510 bytes).

### 1.1 FENCE has ten meaningful encodings; the other seven are no-ops

`mm-explanatory-sam.adoc:651-655`, quoted verbatim:

> The FENCE encoding currently has nine non-trivial combinations of the four bits
> PR, PW, SR, and SW, plus one extra encoding FENCE.TSO which facilitates mapping
> of "acquire+release" or RVTSO semantics. The remaining seven combinations have
> empty predecessor and/or successor sets and hence are no-ops.

This is the sentence that makes the headline experiment (§3.3) meaningful. The
empty-set encoding `fence 0,0` (pred=0, succ=0) is not merely "the ISA does not
forbid it from ordering" - the ISA says it **is a no-op**, i.e. it is required to
have *no* ordering effect. Any ordering observed from it is therefore the
microarchitecture doing more than the instruction promises.

### 1.2 Fences that look redundant still must be emitted for non-Ztso portability

`mm-explanatory-sam.adoc:48-53`:

> Some fences and/or memory ordering annotations in code written for RVWMO may
> become redundant under RVTSO; the cost that the default of RVWMO imposes on Ztso
> implementations is the incremental overhead of fetching those fences (e.g., FENCE
> R,RW and FENCE RW,W) which become no-ops on that implementation. However, these
> fences must remain present in the code if compatibility with non-Ztso
> implementations is desired.

Read against the ISA-advertisement check in §2.4 and §3 (this board does not
advertise Ztso), this cuts against weakening, not for it: a fence that would be a
no-op on a *different* hart still has to be present for this one.

### 1.3 RVWMO does not give a relaxed pair a StoreLoad edge

The Dekker pair (store x=1; load y / store y=1; load x) is exactly the pattern
RVWMO may reorder unless a fence, an SC-ordered access, or a strong RMW separates
the store from the subsequent load on each thread. The load of the *other* flag
must observe a store that the *other* thread ordered after its own store; nothing
in the bare `store(Release)`/`load(Acquire)` spelling supplies that edge on a
weakly-ordered hart. That is why `gate.rs` carries a separate fence rather than
relying on the Acquire load. §3 measures this: the unfenced pair violates
violently.

### 1.4 What Ztso actually is, and why it is not available here

`ztso-sam.adoc:46-47`:

> In spite of the fact that ext:ztso[] adds no new instructions to the ISA, code
> written assuming RVTSO will not run correctly on implementations not supporting
> ext:ztso[].

FENCE.TSO is `fm=100` on the FENCE opcode, an encoding of the existing FENCE, not a
new instruction. The hardware may execute it without trapping yet make no RVTSO
guarantee, because RVTSO is a *memory model* claim about all accesses, not a single
instruction. §2.4 confirms this board advertises neither Ztso nor Zihintpause, yet
`fence.tso` and `pause` both execute without SIGILL (they are reached in this session's
battery and std backoff respectively). That mismatch is a reason to treat "it didn't
crash" as evidence about the decoder, not about the memory model.

Two "no ordering" claims that look similar are not the same strength, and this
document keeps them apart. `pause` (`0x0100000f`) has *succ* = 0, so it is one of the
seven encodings §1.1 calls no-ops and it grants no ordering **on any conforming
implementation**; that is a property of the encoding itself. `fence.tso` has non-empty
pred and succ nibbles and carries RVTSO meaning only where the extension is
implemented; here it is an unadvertised-extension execution. A zero-violation count on
`acqrel-acqrel` therefore shows the instruction does not trap and the pair did not
break in that run. It does not show `fence.tso` was demonstrated safe as an AcqRel
fence, and §3's zeros must not be read that way.


## 2. What this toolchain emits (confirmed by disassembly, not assumed)

rustc `1.102.0-nightly (fb83c26bd 2026-12-12)`, target `riscv64gc-unknown-linux-gnu`.

### 2.1 The gate-shaped lowering: release store + SeqCst fence + acquire load

Oracle source `probes-sam/gate-fence-codegen-sam.rs` (184 lines) compiled to
`$JCODE_SCRATCH_DIR/strength-sam/gate-fence-codegen-sam.s`. The gate pattern
`store(Release)` then `fence(SeqCst)` then `load(Acquire)` lowers to three fences
around the data ops:

```
    fence   rw, w      <- from store(Release)
    sb                 <- the publish store
    fence   rw, rw     <- from fence(Ordering::SeqCst)
    lb                 <- the poll load
    fence   r, rw      <- from load(Acquire)
```

The release-store `fence rw,w` and acquire-load `fence r,rw` come for free with
the orderings but do **not** close the StoreLoad race: `rw,w` orders writes before
writes, `r,rw` orders reads before later accesses. Neither forces the *store before
the later load* edge. The middle `fence rw,rw` is the one doing that work, and it
is exactly what `fence(Ordering::SeqCst)` emits.

### 2.2 Every fence spelling lowers to a real FENCE; their encodings

From the primary build `g4-split-sam` (`gate-strength-g4rebuild.log`; the `gs3` build
gives the same set) plus the oracle asm, raw encoding to source instruction:

The four `std` fence orderings were disassembled individually from the oracle asm
(`f_seqcst`, `f_acquire`, `f_release`, `f_acqrel`), not inferred. Each raw
`fence a,b` probe spelling was read out of the binary by encoding:

| encoding     | objdump mnemonic        | count in primary | source of this instruction                        |
|--------------|-------------------------|------------------|---------------------------------------------------|
| `0x0330000f` | `fence rw,rw`           | 96               | `fence(SeqCst)` (gate) = raw id5 `rw,rw`          |
| `0x0230000f` | `fence r,rw`            | 1147             | `fence(Acquire)` = raw id9 `r,rw` = acquire-load  |
| `0x0310000f` | `fence rw,w`            | 643              | `fence(Release)` = raw id10 `rw,w` = release-store|
| `0x8330000f` | `fence.tso`             | 16               | `fence(AcqRel)` (only spelling that emits it)     |
| `0x0320000f` | `fence rw,r`            | 16               | raw id6 (no std fence spelling)                   |
| `0x0130000f` | `fence w,rw`            | 16               | raw id7 (no std fence spelling)                   |
| `0x0120000f` | `fence w,r`             | 16               | raw id8: the true RVWMO store-load fence          |
| `0x0110000f` | `fence w,w`             | 16               | raw id11 (no std fence spelling)                  |
| `0x0220000f` | `fence r,r`             | 16               | raw id12 (no std fence spelling)                  |
| `0x0000000f` | `fence unknown,unknown` | 16               | raw id13 `fence 0,0` (ISA no-op, §1.1)            |
| `0x0100000f` | `fence w,unknown`       | 5                | `pause` = `core::hint::spin_loop()` (§2.3)        |

The seven encodings that the raw variants alone produce (`fence.tso`, `rw,r`, `w,rw`,
`w,r`, `w,w`, `r,r`, `0,0`) appear exactly 16 times each, which is
the check that no variant silently lost or gained a barrier: each raw fence id is
instantiated once per monomorph that uses it, and the ISA-optional encodings
(`fence.tso`, `fence 0,0`) survive codegen rather than being folded away. The other three
(`rw,rw` 96, `r,rw` 1147, `rw,w` 643) are inflated well past 16 because the probe's
acquire loads and release stores emit them too, which is the same overlap §2.1 describes
for the gate.

Two notes. First, `fence(Ordering::AcqRel)` lowers to **`fence.tso`** (`0x8330000f`),
not to a two-set RVWMO fence, while `fence(Acquire)`/`fence(Release)` lower to the
same `r,rw`/`rw,w` that the acquire-load and release-store already emit. Second, the
empty-set fence is a legal encoding that LLVM's integrated assembler accepts;
standalone GNU `as` rejects the literal `fence 0,0` mnemonic, and `fence.rigid` is
not a real mnemonic at all (rejected by `as`). The probe reaches the encoding via the
raw `fence 0,0` asm form, which LLVM does assemble.

### 2.3 The `0100000f` in the binary is the spin loop, not the gate

`0x0100000f` = `pause` = what `core::hint::spin_loop()` lowers to. Objdump renders it
`fence w,unknown` because the `-march` in play does not advertise `Zihintpause`; the
field layout (`pred=W, succ=0`) is the reason, see
`docs-sam/riscv-fence-encodings-sam.md:34` and `:100-110`. Its 5 sites in the primary binary are std paths,
not the gate: 2 in `std::sys::sync::rwlock::futex::RwLock::read_contended`, 2 in
`std::sys::sync::mutex::futex::Mutex::lock_contended`, 1 in
`std::sys::pal::unix::stack_overflow::handler_signal` (attributed by function via
`objdump -d | awk` on the primary build). It is **not** a degenerate ordering fence and
it is benign. The gate's own fences are `fence rw,rw` (SeqCst), confirmed in §2.1.

### 2.4 The target attributes do not list Ztso, so `fence.tso` would be unadvertised

The emitted ELF attribute string (from the oracle asm built this session):

```
rv64i2p1_m2p0_a2p1_f2p2_d2p2_c2p0_zicsr2p0_zifencei2p0_zmmul1p0_zaamo1p0_zalrsc2p0_zca1p0_zcd1p0
```

No `ztso`. So an explicit `fence(AcqRel)` -> `fence.tso` would be LLVM choosing a
short encoding on the assumption the target tolerates it, not a claim that the memory
model here is RVTSO. `rustc --print target-features` lists `ztso` as selectable but it
is off by default, and `--target-cpu=native` resolves to `generic-rv64`. Verified here:
`/proc/cpuinfo` reads `rv64imafdch_zicbom_..._zaamo_zalrsc_zca_zcd_zba_zbb_zbc_zbs_zkt_svade_svvptc`,
and `grep -c ztso` / `grep -c zihintpause` over it both return **0**.

### 2.4.1 The risk is latent, not live: nothing in this crate emits `fence.tso`

The lowering rule in §2.2 is real but unused, and that distinction changes what the
measurement is evidence for. Reproduced this session on an isolated scratch probe
(`$JCODE_SCRATCH_DIR/strength-sam/casprobe-sam.rs`, built `rustc -O --edition 2021
--crate-type=cdylib --emit asm`):

- `compare_exchange_weak(.., AcqRel, Acquire)` emits `lr.d.aq` / `sc.d.rl` and **no
  fence instruction at all** (0 matches for `fence` in that function body). On this
  target a CAS carries its ordering in the LR/SC bit encoding, not in a FENCE.
- an explicit `core::sync::atomic::fence(Ordering::AcqRel)` compiled in the same crate
  *does* emit `fence.tso`.

So the defensible statement is: **LLVM would lower an explicit `fence(AcqRel)` to
`fence.tso`, and this crate does not write one.** `grep` over `fibmalloc-core/src/`
finds no `fence(Ordering::AcqRel)`; the only two explicit fences in the crate are
`gate.rs:303` and `gate.rs:440`, both SeqCst, both confirmed to lower to `fence rw,rw`
(§2.1). The `AcqRel` at `va.rs:177` is a `compare_exchange_weak`, which as just
measured emits no fence, so it is not a fence site and no claim here depends on it.

That makes the encoding risk latent (it applies to a future edit or another build
profile) rather than live. I confirmed it by byte-scanning a release build of the crate
itself. Built read-only into scratch (`cargo build --release -p fibmalloc-core
--target-dir $JCODE_SCRATCH_DIR/strength-sam/libchk-target-sam`, finished in 6.16 s,
repo `target/` untouched), then `ar x` on
`.../release/build/fibmalloc-core/09ebe0f72feca9f7/out/libfibmalloc_core-09ebe0f72feca9f7.rlib`
(215,996 bytes, 3 members) and `objdump -d` over the members:

```
29  0x0230000f  fence r,rw      (acquire, from acquire/release atomic ops)
28  0x0310000f  fence rw,w      (release)
 3  0x0330000f  fence rw,rw     (SeqCst: the gate fences)
 0  0x8330000f  fence.tso       <-- none
```

The scan is sensitive rather than vacuously empty: it finds 60 fences in total, and
the three `fence rw,rw` disassemble one apiece inside `Gate::acquire`,
`Gate::try_acquire_exclusive`, and `Gate::exclusive_with_barrier_result` - all three
`pub` and all defined before the `#[cfg(test)]` block at `gate.rs:460`, so they are
production code. Three instances from two source sites is what inlining `owner_barrier`
and `Exclusive::new` into multiple entry points predicts. No `fence.tso` anywhere, and
the other two members (`lib.rmeta`, `lib.rmeta-link`) contribute 0 fences each.

Artifact identity, since a bare "29/28/3" is not reproducible without it: this is the
rustc-produced rlib in the build directory
(`$SC/libchk-target-sam/release/build/fibmalloc-core/09ebe0f72feca9f7/out/`
`libfibmalloc_core-09ebe0f72feca9f7.rlib`, 215,996 bytes, 3 members), not the
post-link `target/release/libfibmalloc_core.rlib`. `docs-sam/riscv-fence-encodings-sam.md:141-145`
reports **the same 29 / 28 / 3 and zero `fence.tso`** for two other release artifacts
(658,236 and 618,524 bytes), using a `perl -0777` byte match where I used `xxd -p` plus
`objdump -d`. Different artifacts and different scan implementations agreeing on the
census is real corroboration, though both ultimately lean on the same objdump decoding.

The debug unit-test binary does contain one `0x8330000f`, but
`docs-sam/riscv-fence-encodings-sam.md:126-133` attributes it to the un-inlined four-way
dispatch body of `core::sync::atomic::fence` (holding `0x0310000f`, `0x0230000f`,
`0x8330000f`, `0x0330000f`), where the ordering argument is not a constant, rather than
to allocator code requesting TSO. That debug-binary attribution is cited to that
document; my own scan above is of the release artifact.

### 2.5 Placement audit across variants

`probes-sam/extract-lowering-sam.sh` (38 lines) walks each `litmus::<OWNER,
BORROWER, MODE>` monomorph and prints the memory-op skeleton. Output for the primary
build is committed as `gate-strength-g4lower.log` (41 lines: header plus 40 data rows).
Of those 40, 26 place a FENCE instruction in the barrier slot; the other 14 are the
no-barrier and nop/clobber controls, where objdump shows `sb` immediately followed by
`lb` because nops do not disassemble as fences, plus the atomic-op modes, where the
ordering comes from an AMO or SC pair instead of a FENCE. Per-row first-slot census:
6 rows `fence rw,rw`, 4 `r,rw`, 2 each of `rw,w`, `rw,r`, `w,rw`, `w,r`, `w,w`, `r,r`,
`fence.tso`, and `fence unknown,unknown`. For every two-sided
raw-fence variant the barrier instruction sits exactly between `sb` and `lb`:

```
... fence rw,w  sb  <BARRIER UNDER TEST>  lb  fence r,rw ...
```

The `g4lower.log` census of that slot counts the ten barrier forms the probe can put
there: `fence rw,rw`, `r,rw`, `rw,w`, `rw,r`, `w,rw`, `w,r`, `w,w`, `r,r`, `fence.tso`,
and `fence unknown,unknown` (the `fence 0,0` no-op), plus rows where the slot is
empty, which are the `mode!=0` and no-barrier variants. For the `nop`/clobber controls
objdump shows `lb` where a fence would be, because nops do not disassemble as fences.
This is what makes the zeros in §3 attributable to the fence form in that slot, not to
the slot being empty.


## 3. What this hardware appears to enforce

### 3.0 Methods and artifact map

Probe source: `probes-sam/gate-strength-sam.rs` (699 lines). It models the gate shape
(publish flag -> barrier -> poll other flag -> enter -> hold -> re-read -> exit) rather
than a bare textbook Dekker, with thread-local stats so instrumentation does not perturb
the window, and one padded shared `INSIDE` counter to detect simultaneous entry into
both sections. `OVERLAPS` = rounds where both threads were inside the guarded section at
once; `inside_left=0` on every row of every log, so the counter accounting never leaked.

Three knobs: `hold` (iterations spent inside the section, widens the detection window),
`gap` (iterations between attempts, `probes-sam/gate-strength-sam.rs:263-315`), and
`--cfg flag_split` (layout). Layouts:

- **split** (`g4-split-sam`, `--cfg flag_split`): the two flags on separate cache lines.
  This is the *sensitive* configuration and the primary one for every claim below.
- **adjacent** (`g4-adj-sam`): flags share a line, matching the real gate struct
  (`gate.rs:133`/`:135` are adjacent, unpadded). Under-reports the hazard ~10-20x.

Build (this host's working link spelling), toolchain
`rustc 1.102.0-nightly (fb83c26bd 2026-12-12)`, target `riscv64gc-unknown-linux-gnu`,
`-O -C codegen-units=1`:

```bash
SC=$HOME/.jcode/scratch/strength-sam
rustc -O --edition 2021 -C codegen-units=1 --cfg flag_split \
  -C linker=clang -C link-arg=-B$HOME/.cargo/bin -C link-arg=-fuse-ld=wild \
  probes-sam/gate-strength-sam.rs -o $SC/g4-split-sam   # drop --cfg for g4-adj-sam
```

Harts: pinned 5 and 6. The board is shared with a live web server on 0-3; hart 8 does not
exist and `pin(8)` fails with `-22` (verified earlier in this lane).

Every number below names the artifact and log it came from. Logs are committed under
`docs-sam/data/`:

| what | artifact | log |
|------|----------|-----|
| 20M battery, split | `g4-split-sam` | `gate-strength-30403434fk.log` (header line 1) |
| 20M battery, adjacent | `g4-adj-sam` | `gate-strength-30403434fk.log` (header line 70) |
| 150M split confirmation | `g4-split-sam` | `gate-strength-g4primary.log` (JOB A), `gate-strength-g4-150m-b2.log` |
| hold sweep, split + adjacent | `g4-split-sam`, `g4-adj-sam` | `gate-strength-g4holdsam.log` |
| gap sweep | `g4-split-sam` | `gate-strength-g4primary.log` (JOB B) |
| single-hart instruction cost | `g4-split-sam` | `gate-strength-g4primary.log` (JOB C) |
| barrier-slot placement audit | `g4-split-sam` | `gate-strength-g4lower.log` |
| fence census + rebuild provenance | `g4-split-sam`, `g4r-split-sam` | `gate-strength-g4rebuild.log` |
| hold sweep driver (raw, unlabeled - kept, not cited) | `g4-split-sam` | `gate-strength-54739124gc.log` |
| prior replication (pre-`gap` build) | `gs3-split-sam`, `gs3-adj-sam` | `gate-strength-462073510e.log`, `-828052sisb.log`, `-0719787zpi.log`, `-2190873syc.log`, `-374408wnol.log`, `-994179de5m.log`, `-7578613a4j.log` |

Three measurement-hygiene facts that changed results during this session, recorded
because they are the reason to read magnitudes skeptically:

1. **Concurrent runs on the same harts invalidate counts.** An earlier 150M batch ran
   while a gap sweep was also pinned to 5/6; its `f00-f00` row showed `ns/round=179`
   against the uncontended `~100`, i.e. the threads were descheduling. That batch was
   discarded and every number quoted here is from a strictly serialised run. The discarded
   captures are kept but banner-marked `SUPERSEDED - DO NOT CITE`:
   `gate-strength-g4150.log` and `gate-strength-g4gap.log`. A row whose `ns/round` is far
   above the single-hart cost is the tell.

2. **Argument slots differ per subcommand, and a wrong slot silently fabricates zeros.**
   `main` reads hart pins from argv slots 4 and 5 for *every* subcommand
   (`probes-sam/gate-strength-sam.rs:666-674`), but `sens` ignores the hold slot
   (`:630`). So `sens N 5 6` puts `cpu_a=6, cpu_b=<default 6>` and reports
   `layout=split cpus=6,6`: both threads on one hart. Observed that way, the no-barrier
   `none` control reads **OVERLAPS=0** at every hold. That is the correct result for one
   hart (no cross-hart StoreLoad reordering to find) and it is a useful control on the
   detector itself, but it is exactly the shape a bug would produce. The working spelling
   is `sens N 64 5 6`, which reports `cpus=5,6` and fires normally.

3. **Magnitude is build-sensitive; sign is not.** `gs3` and `g4` differ only by the
   runtime `gap` knob. Two-sided fence zeros and control firings replicate exactly. But
   one-sided counts moved ~100x between the two builds at the same n, hold and layout
   (e.g. `w-r_none` split 20M: 696,406 in `gs3`, 3,087 in `g4`). Treat one-sided numbers
   as order-of-magnitude evidence that the hazard is cross-thread, never as a rate. The
   instruction sequence is identical in the barrier slot (§2.5, `gate-strength-g4lower.log`),
   so the shift is loop-codegen/alignment scheduling, not a removed fence.

### 3.1 Two-sided fences: all clean, both layouts, both at 20M and 150M

All numbers from the primary build. 20M split and 20M adjacent from
`gate-strength-30403434fk.log` (n=20,000,000 hold=64 gap=0); 150M from
`gate-strength-g4primary.log` (JOB A) and `gate-strength-g4-150m-b2.log`
(n=150,000,000 hold=64 gap=0). OVERLAPS:

| variant        | barrier form            | split 20M | adj 20M | split 150M |
|----------------|-------------------------|-----------|---------|------------|
| `sc-sc`        | `fence(SeqCst)` (gate)  | 0         | 0       | 0          |
| `acq-acq`      | `fence(Acquire)`        | 0         | 0       | 0          |
| `rel-rel`      | `fence(Release)`        | 0         | 0       | 0          |
| `acqrel-acqrel`| `fence.tso`             | 0         | 0       | 0          |
| `rwrw-rwrw`    | raw `fence rw,rw`       | 0         | 0       | 0          |
| `rwr-rwr`      | raw `fence rw,r`        | 0         | 0       | 0          |
| `w-rw_w-rw`    | raw `fence w,rw`        | 0         | 0       | 0          |
| `w-r_w-r`      | raw `fence w,r`         | 0         | 0       | 0          |
| `r-rw_r-rw`    | raw `fence r,rw`        | 0         | 0       | 0          |
| `w-w_w-w`      | raw `fence w,w`         | 0         | 0       | 0          |
| `r-r_r-r`      | raw `fence r,r`         | 0         | 0       | 0          |
| `f00-f00`      | raw `fence 0,0` (no-op) | 0         | 0       | 0          |
| `scops`        | SC store + SC load      | 0         | 0       | 0          |
| `amo-aqrel`    | `swap(AcqRel)` + Acq ld | 0         | 0       | 0          |

Counting fence spellings only (the two `mode!=0` rows in the table, `scops` and
`amo-aqrel`, derive ordering from an atomic op rather than a fence; `amo-relaxed` is
the third such form and is handled in §5). Ten distinct fence instructions appear
across the twelve fence rows. Four
carry the store->load edge (`W` in pred, `R` in succ): `rw,rw` (rows `sc-sc` and
`rwrw-rwrw`, same instruction), `rw,r`, `w,rw`, `w,r`. Five do not, yet all measured
clean: `r,rw` (rows `acq-acq` and `r-rw_r-rw`), `rw,w` (row `rel-rel`), `w,w`, `r,r`,
and `0,0`. The tenth is `fence.tso` (row `acqrel-acqrel`), which is neither case: its
nibbles read `pred=rw, succ=rw` with `fm=8`, and on a hart that does not implement
Ztso the meaning of `fm=8` is not defined by the model at all, so its zero says
nothing about AcqRel safety (see §5, item 3).

Note the aliasing this exposes: `sc-sc` and `rwrw-rwrw` emit the identical
`fence rw,rw`; `acq-acq` and `r-rw_r-rw` both emit `fence r,rw`; `rel-rel` and the
`rw,w` form both emit `fence rw,w`. So the two most tempting "correct weakening"
spellings available in `std` carry **no store-to-load edge at all** on paper:
`fence r,rw` has pred={r} succ={r,w}, `fence rw,w` has pred={r,w} succ={w} - and yet
both measured 0 at 20M and 150M rounds. They are clean here for the same reason
`fence 0,0` is clean (§3.3), not because they order the pair.

### 3.2 The unfenced pair and the controls all fire (so the zeros are not free)

Primary build `g4-split-sam` / `g4-adj-sam`, n=20M hold=64
(`gate-strength-30403434fk.log`, split block and adjacent block):

| variant      | what it is               | split 20M | adj 20M |
|--------------|--------------------------|-----------|---------|
| `none`       | no barrier at all        | 1,442,998 | 77,832  |
| `nop-nop`    | one nop                  | 1,491,369 | 9,016   |
| `clob-clob`  | empty asm clobber        | 1,392,703 | 20,328  |
| `nop3-nop3`  | three nops               | 1,547,458 | 11,880  |
| `nop8-nop8`  | eight nops               | 1,522,211 | 15,834  |

The same controls fire at n=150M on the primary build
(`gate-strength-g4-150m-b2.log`: `nop-nop` 11,738,129; `clob-clob` 10,846,060;
`nop8-nop8` 11,913,443; `none` 10,960,369 in `gate-strength-g4primary.log` JOB A), so
the firing is not a short-run artifact and the 150M zeros are not a slow-loop artifact.

Delay-matching, checked from the same rows: in the contended 20M split battery the fence
variants complete a round in 77-107 ns while `nop-nop` takes 122 ns and `w-r_none` 143 ns,
so the controls are *slower* than the fences they are meant to match, not faster. In the
single-hart cost mode (§4) the fence rows sit 6.8 ns above the no-barrier baseline
(50.56-50.94 vs 43.93) and one-to-eight nops sit within 0.2 ns of it (43.75-43.89).
Without delay-matched controls every zero would be unfalsifiable ("maybe the extra
instruction just desynchronised the loops"). The controls put comparable or *longer*
delay in the same slot and still fire, while ten distinct fence encodings in that same
slot read 0 (§3.1). Adjacent is ~20x less sensitive than split at the same n (`none`:
77,832 vs 1,442,998), because adjacent-line coherence merges the two flags' visibility.
That is exactly why the split numbers are the ones to trust for "is the hazard real": the
real gate layout would *under*-report it.

### 3.3 `fence 0,0` is the load-bearing result

`f00-f00` = both sides run `fence 0,0` (encoding `0x0000000f`, 16 instruction sites in
the primary binary per the `gate-strength-g4rebuild.log` histogram, and placed in the
barrier slot by §2.5 / `gate-strength-g4lower.log`). Per §1.1 the ISA says this fence is
a **no-op**, required to order nothing. Yet, all from the primary build:

- two-sided `f00-f00`: **0 overlaps** at 20M split, 20M adjacent, 150M split
  (`gate-strength-g4primary.log` JOB A, `ns/round=100`, i.e. uncontended), and every
  hold length 0/1/16/256/1024 in both layouts (`gate-strength-g4holdsam.log`);
- one-sided `f00_none`: **4,599** (split 20M), **271,136** (split hold sweep h=0),
  **29,501** (150M);
- one-sided `none_f00`: **7,320** (split 20M), **65,488** (150M).

So a no-op-on-paper fence closes the Dekker pair on this hart, while eight real nops in
the same slot do not. The reading consistent with the ISA is that **this microarchitecture
drains (or blocks on) the store buffer for the FENCE encodings tested here, regardless of
their pred/succ bits** - all eight of the nine both-sets-non-empty RVWMO forms that were
tested, plus `fence.tso`, plus the empty-set no-op. That
is the single most important caveat in this document: measured "clean" is a property of
C100's decoder, not a proof of ISA-level ordering. It also means the narrow RVWMO fences
in §3.1 that read 0 (`w-w`, `r-r`) are clean for the same hardware reason, not because
RVWMO permits them to close the pair.

Scope limit on that generalisation, stated precisely. RVWMO has 16 pred/succ combinations:
nine with both sets non-empty, and the seven no-ops §1.1 describes. Ten distinct encodings
were placed in the barrier slot (§3.1) - eight of the nine both-non-empty forms
(`rw,rw`, `r,rw`, `rw,w`, `rw,r`, `w,rw`, `w,r`, `w,w`, `r,r`) plus `fence.tso` plus the
empty-set `fence 0,0`. Not tested there: `fence r,w` (the one both-non-empty form missing),
and six of the seven no-op encodings (`0,r`, `0,w`, `0,rw`, `r,0`, `rw,0`, and `w,0`, which
is exactly `pause`). "Every encoding tested drains" is therefore evidence about this hart's
behaviour, not a proof that the hardware ignores pred/succ universally. The discriminating
follow-up, if anyone wants it, is `pause` in the barrier slot: it shares `succ=0` with
`fence 0,0`, so the drain theory predicts it closes the pair, while a decoder that keys on
a non-empty successor set predicts it does not. This lane did not run it.

That follow-up is cheap if anyone wants it: add one arm `14 => raw_fence!("fence w,0")`
next to the existing `13 => raw_fence!("fence 0,0")` at `probes-sam/gate-strength-sam.rs:96`,
plus matching VARIANTS entries. `docs-sam/riscv-fence-encodings-sam.md:21-22` records
`llvm-mc -show-encoding` accepting `fence w,0` as `[0x0f,0x00,0x00,0x01]`, which makes it
likely the integrated assembler accepts the mnemonic too, but this session did not compile
that spelling, so it needs a one-line check before use.

Note the asymmetry that makes §3.3 stronger than a bare zero: the same encoding is a
full barrier *two-sided* and useless *one-sided*. If the hardware simply ignored the
instruction, two-sided would fire. If it always enforced full RVWMO-plus ordering
regardless of the slot contents, one-sided would not fire. Both readings are excluded by
the same binary.

### 3.4 One-sided fences fire (so the hazard is genuinely cross-thread)

Every variant where only one thread fences still shows overlaps. Primary build,
n=20M hold=64, split and adjacent (`gate-strength-30403434fk.log`):

| variant       | owner / borrower | split 20M | adj 20M |
|---------------|------------------|-----------|---------|
| `w-r_none`    | fence / none     | 3,087     | 11      |
| `none_w-r`    | none / fence     | 2,981     | 4       |
| `w-w_none`    | fence / none     | 4,907     | 9       |
| `none_w-w`    | none / fence     | 7,998     | 4       |
| `r-r_none`    | fence / none     | 2,692     | 73      |
| `none_r-r`    | none / fence     | 2,746     | 36      |
| `rw-r_none`   | fence / none     | 5,417     | 6       |
| `none_rw-r`   | none / fence     | 8,760     | 7       |
| `f00_none`    | fence / none     | 4,599     | 11      |
| `none_f00`    | none / fence     | 7,320     | 13      |

These are the counts the §3.0 caveat applies to: same variant, same n, same hold,
same layout, ~100x lower than the `gs3` build recorded (`w-r_none` 3,087 vs 696,406).
The *sign* replicates, the magnitude does not, which is why they are reported as "every
one-sided form fires" and never as a rate. The 150M run on the primary build shows the
same one-sided firing with `ns/round` consistent with a serialised run (`f00_none`
29,501 at ns/round=167, `none_f00` 65,488 at ns/round=148).

Both sides need their own store->read edge. But note `w-r_sc-sc` and `sc-sc_w-r` read
**0** in both layouts: when one side uses SC-ordered atomic ops, it is strong enough
alone to close the pair against a weakly-fenced other side. Strong RMW/SC ops and fences
are not interchangeable across a half-pair.

### 3.5 Answer to the question, paired with sensitivity per the DM

The question: does a weaker form *actually* close the pair, or only appear to
because the measured window is too short? Answer: **the window is not the reason.**

Hold sweep on the primary build (`gate-strength-g4holdsam.log`), harts 5/6, split
layout. n=10M for hold 0/1/16 and n=5M for hold 256/1024, so each cell keeps the wall
clock under the shared-board budget. `none` is the positive control; the four two-sided
rows are forms whose ISA pred/succ would predict failure:

| hold iters | `none` (control) | `sc-sc` (gate) | `w-w_w-w` | `r-r_r-r` | `f00-f00` | `w-r_none` | `f00_none` |
|------------|------------------|----------------|-----------|-----------|-----------|------------|------------|
| 0     | 1,298,672 | 0 | 0 | 0 | 0 | 348,868 | 271,136 |
| 1     |   835,111 | 0 | 0 | 0 | 0 |  84,719 |  52,906 |
| 16    | 2,511,382 | 0 | 0 | 0 | 0 | 310,256 | 102,116 |
| 256   |    99,044 | 0 | 0 | 0 | 0 |     111 |      81 |
| 1024  |    40,744 | 0 | 0 | 0 | 0 |      12 |       2 |

Adjacent layout, same build and harts, narrower set (`gate-strength-g4holdsam.log`
ADJACENT block): `none` 4,734 / 20,895 / 3,848 at hold 0 / 16 / 1024, while `sc-sc` and
`f00-f00` are 0 at every one of those six cells.

The control `none` fires at every window length in both layouts. The fence variants are
0 at every window including the tightest (hold=0, no artificial window at all). So the
zeros are not a too-short-window artifact: the detector proves it can see violations at
each window, and the fence forms still report none. The two one-sided columns are the
same detector working on the same binary with only one side fenced, which is why the
columns cannot be explained by the harness going blind.

The `gs3` build independently replicates this (`gate-strength-374408wnol.log`, n=30M
split: `none` 1,919,824 / 5,256,322 / 9,495,567 / 700,200 / 234,035 across hold
0/1/16/256/1024 against 0 for `sc-sc`, `w-w`, `r-r`, `f00` at every one of those cells).
Two honesty notes about that older run, both of which are why the primary sweep above
was re-run from scratch: its `hold=4096` block timed out for three variants and the
driver interleaved the timeout messages with the results, so line 27 reads
`hold=4096 hold=4096 hold=4096 w-w_w-w ...` and only `w-w_w-w`, `r-r_r-r`, and `none`
are reliably labelled at that window (`none` = 67,974); and a second raw capture
(`gate-strength-54739124gc.log`) lost the variant column entirely for the same reason,
which is why it is kept as raw data but not cited for any number. The primary sweep
invokes the binary one variant at a time and labels each row itself, so no cell in the
table above depends on parsing driver output.

The paired conclusion: weaker forms appear to close the pair **because the hardware
makes every FENCE encoding a full drain**, not because the weaker form's ordering is
sufficient. §3.3 proves the hardware, not the ISA, is doing the work.

### 3.6 The `gap` knob did not behave as a workload model (instrument limitation)

A `gap` parameter was added to space attempts apart, on the theory that real allocator
traffic interleaves unrelated work between gate operations. It is **not** a clean model
of workload sparseness and the result is reported as a negative one
(`gate-strength-g4primary.log` JOB B, split, hold=64, n=1M):

| gap | `none` | `w-r_none` | `sc-sc` | `f00-f00` |
|-----|--------|------------|---------|-----------|
| 0     | 68,403 | 143  | 0 | 0 |
| 16    | 32,157 | 1,637 | 0 | 0 |
| 256   | 49,337 | 5    | 0 | 0 |
| 1024  | 42,332 | 16   | 0 | 0 |
| 4096  |  9,089 | 7    | 0 | 0 |

Two problems are visible in the table. The control is non-monotonic (68k, 32k, 49k,
42k, 9k), so `gap` is not simply thinning the hazard; it changes how the two loops
phase-lock against each other. And the one-sided `w-r_none` count *rises* from 143 at
gap=0 to 1,637 at gap=16 before falling again, which is the opposite of what a
sparseness model predicts. `ns/round` grows from 106 to 23,038 across the sweep, i.e.
the knob mostly changed scheduling rather than memory-system pressure.

What the sweep does support is narrower and still useful: the two-sided fence zeros are
**invariant** across a 4096x change in attempt spacing, while the unfenced control keeps
firing at every spacing. That is a further reason the zeros are not an artifact of the
workload being too dense or too sparse. It is not a quantitative exposure estimate, and
no recommendation in §5 depends on it.

## 4. Is there any cost reason to weaken? (context only)

Single-hart cost mode on the primary build `g4-split-sam`, best of 3 x 3,000,000 rounds,
no cross-core traffic, hart 5 (`gate-strength-g4primary.log` JOB C; the `gs3` run
`gate-strength-7026716cec.log` reproduces every fence row to within 0.24 ns/round, with
the no-barrier baseline differing by 0.80 ns: 44.73 vs 43.93). This is instruction-cost
context; the contended barrier-cost analysis is a settled, separate lane and is not
re-run here.

```
release+acquire (no barrier)        43.93 ns/round   <- baseline, but broken pair
control: empty asm clobber          44.07 ns/round
control: nop                        43.89 ns/round
control: nop x3                     43.86 ns/round
control: nop x8                     43.75 ns/round
control: fence 0,0                  50.76 ns/round   <- no-op fence, still pays fence cost
release+fence(Acquire)              50.76 ns/round
release+fence(Release)              50.61 ns/round
raw fence r,rw                      50.58 ns/round
raw fence w,r                       50.61 ns/round
raw fence rw,r                      50.56 ns/round
raw fence w,rw                      50.66 ns/round
raw fence w,w                       50.77 ns/round
raw fence r,r                       50.92 ns/round
raw fence rw,rw                     50.77 ns/round
gate today (fence SeqCst)           50.76 ns/round
fence(AcqRel) -> fence.tso          50.94 ns/round
SC store + SC load                  58.58 ns/round
AcqRel swap + Acq load              38.42 ns/round   <- cheapest correct RMW form
SeqCst swap + Relaxed load          31.36 ns/round   <- payload-broken, do not use
SC ops PLUS fence(SeqCst)           66.21 ns/round
```

No fence form is cheaper than another: every FENCE encoding costs 50.6-50.9 ns,
**including `fence 0,0`** - a no-op still pays the full drain. So there is no
performance argument for any particular weak fence. The spread across the twelve fence
cost rows (50.56-50.94) is comparable to the cross-build agreement above, which is itself
consistent with §3.3: the hardware is executing them all as the same full-barrier
operation. The `RMW` spellings (`swap(AcqRel)`, 38.42) are a separate design question
about whether the gate wants a read-modify-write instead of a fence, which this lane does
not decide.


## 5. Recommendation and the limits of the negative result

**Recommendation: keep both `fence(Ordering::SeqCst)` calls exactly as written
(`gate.rs:303`, `gate.rs:440`). Do not weaken.**

Reasoning, in order of strength:

1. **The ISA does not license weakening.** Only four two-sided spellings actually
   carry the store->load edge: a fence needs `W` in its predecessor set **and** `R`
   in its successor set, which among my variants means `rw,rw` (SeqCst), `rw,r`,
   `w,rw`, `w,r`. Their zeros are ISA-expected. The other five measured-0 spellings do
   not carry that edge: `fence(Acquire)` -> `r,rw` has no `W` in pred, `fence(Release)`
   -> `rw,w` has no `R` in succ, `w,w` and `r,r` are store-store / load-load only, and
   `0,0` is a spec no-op (§1.1). RVWMO gives the bare store-release/load-acquire pair
   no StoreLoad edge at all (§1.3). So five spellings that the ISA says must *not*
   close the pair measured clean, and nothing in the manual licenses weakening to them.
   Note the field layout and encodings are pinned in
   `docs-sam/riscv-fence-encodings-sam.md:28-34`, and its `:205-209` works the same
   arithmetic independently (3x3 = nine both-non-empty forms, +1 TSO = 10, of 4x4 = 16
   possible nibble pairs the remaining seven have an empty set); I cite it rather than
   restating bit fields.

2. **The empirical zeros are not evidence of correctness.** The strongest single
   finding (§3.3): a fence the ISA mandates be a no-op closes the pair here, while
   delay-matched nops do not. If `fence 0,0` measures clean, then "measured clean"
   carries no ordering information on this board. Every narrow-fence zero in §3.1 is
   clean for the *same* hardware reason. Negative results prove nothing about the
   memory model; they only prove this hart did not reorder in this run.

3. **`fence.tso` is not shown to be a safe AcqRel fence by anything here.** What the
   measurements establish about it is narrow: it does not trap on this hart, and it
   costs the same as any other fence (§4). What they do **not** establish is the
   semantics. `fence(AcqRel)` lowers to `fence.tso` (`fm=8`) on a target whose
   attribute string has no `ztso` and whose cpuinfo advertises neither `ztso` nor
   `zihintpause` (§2.4). Per `ztso-sam.adoc:46-47`, code written assuming RVTSO "will
   not run correctly on implementations not supporting ext:ztso[]", and RVTSO is a
   whole-memory-model claim, not a single instruction. So a zero-overlap count on
   `acqrel-acqrel` must not be read as "`fence.tso` verified as an AcqRel fence".
   In practice the exposure is latent rather than live: a CAS on this target emits no
   fence at all, and the crate's release artifact contains zero `fence.tso` bytes
   (§2.4.1), so nothing in `gate.rs` depends on TSO semantics today.
   Also worth keeping distinct from that: `pause` (`0x0100000f`, `pred=W, succ=0`)
   grants no ordering *by design on every implementation*, per the normative Zihintpause
   text quoted in `docs-sam/riscv-fence-encodings-sam.md:185-187` - "because the successor set
   is null, however, `pause` does not *mandate* any particular memory ordering—hence, it
   truly is a HINT". That is a different claim from Ztso absence, and `pause` is one of
   the seven spec no-op encodings, whereas `fence.tso` is an encoding whose extension
   this platform has not promised.

4. **Real layout under-reports the hazard.** The gate stores its flags adjacent
   (`gate.rs:133/135`), and adjacent is ~18x less sensitive than split at the same n and
   hold (`none`: 77,832 vs 1,442,998, §3.2). A
   weakening "validated" on the adjacent layout would be validated on the layout
   most likely to hide the very bug it permits.

5. **No cost is recovered by weakening** (§4). Every fence form, including the no-op,
   costs the same 50.6-50.9 ns. There is nothing to gain.

If a cheaper gate is ever wanted, the path is a design change (use a strong RMW so
the publish and the acquire edge come from one instruction, `amo-aqrel` at 38.42
ns/round, `0` overlaps in §3.1), not weakening the existing fence. That is out of
scope for this lane; this lane's answer is narrower and firm: on this board the
SeqCst fence cannot be justified to remove *from measurement*, because the
measurement is rigged in the hardware's favour by §3.3.

One tension between §3.3 and item 3 is worth naming rather than leaving implicit,
because a reader will hit it: `pause` and `fence 0,0` are both in the ISA's set of
seven no-op encodings, yet §3.3 concludes this hardware treats FENCE-family encodings
as full drains regardless of their pred/succ bits. Both statements are about different
levels. "`pause` mandates no ordering" is a claim about what the ISA requires an
implementation to do; "every FENCE encoding drains here" is a claim about what this
particular implementation happens to do. C100 is free to make a no-op stronger than the
ISA asks, and §3.3 is evidence that it does. What it cannot do is make a strong fence
weaker, which is why the ISA analysis in §1, not the measurement, is the binding
constraint for portability. `pause` was not run in the barrier slot (§3.3), so this
document makes no measured claim about its effect here.

### Caveats and what would change the conclusion

- Single board, single hart revision, harts 5/6, this rustc. The `fence 0,0`-is-a-
  full-barrier finding is a microarchitectural observation about C100; on a different
  RVWMO implementation that honours pred/succ, a narrow fence could be a real no-op
  and the pair would violate. That is the portability risk, stated as the reason not
  to weaken rather than discovered after the fact.
- Zeros are absence-of-detection in this run, not proofs. I deliberately do **not**
  use §3's zeros to claim a weak fence is safe; §3.3 is included precisely to show
  why that claim would be invalid.
- `amo-relaxed` (`swap(SeqCst)` + `load(Relaxed)`) measures 0 overlaps because a
  SeqCst RMW is not itself StoreLoad-reordered. It is **flagged payload-broken and
  must not be used**: the relaxed poll gives the arena writes it is meant to order no
  acquire edge, so the gate would be mutually-excluding the flags while failing to
  order the data behind them. Recorded as a floor, not an option.
- The `gap` knob (§3.6) is a failed instrument and is reported as such. No claim here
  uses it quantitatively.
- The primary hold sweep (§3.5) does not test `hold=4096`; the `gs3` run did and timed
  out for three of five variants there. The claim rests on hold 0-1024 in both layouts
  plus 20M and 150M at hold=64.

### Artifact provenance

The measured binaries live in `$JCODE_SCRATCH_DIR/strength-sam/`, which is disposable, so
the committed logs are the durable record. To tie them to the committed source, the probe
was rebuilt in this session from `probes-sam/gate-strength-sam.rs` at HEAD using the
§3.0 command:

```
7e944110986ccb368305fa2610c3e284  g4-split-sam    (the binary every number above is from)
7e944110986ccb368305fa2610c3e284  g4r-split-sam   (rebuilt from committed source)
```

Byte-identical (4,858,552 bytes, `gate-strength-g4rebuild.log`). So the committed probe
source reproduces the exact binary the measurements came from, and the logs are not the
record of some unreproducible build. The one `dead_code` warning rustc emits during that
rebuild is harmless and expected.

### Reproduction

```bash
cd /home/fedora/milkv-titan-f45-vibe-jcode/gate-strength-sam
SC=$HOME/.jcode/scratch/strength-sam
# split (sensitive, primary) and adjacent (real gate layout) binaries:
rustc -O --edition 2021 -C codegen-units=1 --cfg flag_split \
  -C linker=clang -C link-arg=-B$HOME/.cargo/bin -C link-arg=-fuse-ld=wild \
  probes-sam/gate-strength-sam.rs -o $SC/g4-split-sam
# drop --cfg flag_split for g4-adj-sam

$SC/g4-split-sam list                          # every variant id + its owner_bar/borrower_bar/mode
$SC/g4-split-sam all   20_000_000 64 5 6 0     # 20M battery, split
$SC/g4-adj-sam   all   20_000_000 64 5 6 0     # 20M battery, adjacent
$SC/g4-split-sam f00-f00 150_000_000 64 5 6 0  # headline no-op fence, 150M
$SC/g4-split-sam sens    3_000_000 64 5 6      # detector sensitivity
$SC/g4-split-sam cost    3_000_000 64 5        # single-hart instruction cost
$SC/g4-split-sam none       5_000_000 64 5 6 4096   # gap knob (see §3.6 caveat)

# fence census, and the barrier-slot placement audit behind every zero:
objdump -d $SC/g4-split-sam | grep -E "fence" | \
  awk '{for(i=1;i<=NF;i++) if($i ~ /^fence/) {print $(i-1), $i; break}}' | sort | uniq -c | sort -rn
sh probes-sam/extract-lowering-sam.sh $SC/g4-split-sam

# the crate itself (no fence.tso), built read-only into scratch:
cargo build --release -p fibmalloc-core --target-dir $SC/libchk-target-sam

# std refuses a relaxed fence, on the building toolchain:
rustc probes-sam/fence-relaxed-rejected-sam.rs    # error: memory fences cannot have Relaxed ordering
```

Run these one at a time. Two probes pinned to the same harts concurrently produced
contaminated counts in this session (§3.0, hygiene note 1); the tell is a `ns/round` far
above the single-hart cost.

Verified this session (file lengths checked before citation):
`gate.rs` 515 lines; `gate-strength-sam.rs` 699; `gate-fence-codegen-sam.rs` 184;
`extract-lowering-sam.sh` 38; `fence-relaxed-rejected-sam.rs` 10.

Rust source citations below come from the only installed tree that ships
`rust-src`, `~/.rustup/toolchains/nightly-2026-08-02-riscv64gc-unknown-linux-gnu/`. The
binaries were built by the default `nightly-riscv64gc-unknown-linux-gnu` (rustc
1.102.0-nightly, 2026-12-12), which has no source component installed. That is a
version gap worth stating: these *prose* citations are from 2026-08-02, while every
*lowering* claim in §2 was read directly out of the binary the building toolchain
produced, so none of it depends on the two trees agreeing.

`core/src/sync/atomic.rs` 4621 lines: `pub const fn fence(order)` at `:4489`, arms
`:4493-4496`, `Relaxed => panic!("there is no such thing as a relaxed fence")` at
`:4497` (and `:4582`). Separately confirmed live on the *building* toolchain:
`rustc probes-sam/fence-relaxed-rejected-sam.rs` emits
`error: memory fences cannot have `Relaxed` ordering` - so the absence of a relaxed
fence is a compiler-side fact on the toolchain that compiles the gate, not only a
documentation claim from the other tree.

Std uses the same idiom the gate uses: `mpmc/array.rs:176-177` and `:260-261`, and
`mpmc/list.rs:304-305` - each an `atomic::fence(Ordering::SeqCst);` immediately
followed by a `load(Ordering::Relaxed)` of the *other* queue variable. Structurally
identical to the gate: SeqCst fence plus a relaxed poll of the other side, not a
spell-the-fence-away pattern. Checked across all of `std/src/sync/`: there are
exactly three `fence(Ordering::_)` calls (`array.rs:176`, `array.rs:260`,
`list.rs:304`) and **all three are `SeqCst`** - std never uses an `Acquire`, `Release`,
or `AcqRel` fence anywhere in its synchronisation primitives. Rust's own production
channel code treats a SeqCst fence on both sides of a two-variable handshake as the
price of correctness, which is the same judgement `gate.rs` makes.
