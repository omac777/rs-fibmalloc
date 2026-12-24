# RISC-V ISA capability on the Milk-V Titan, measured on the silicon

Board: Milk-V Titan, UltraRISC UR-DP1000, 4x CP100 (RVA22-profile rv64gc cores), Fedora RISC-V,
kernel `7.3.9-300.0.riscv64.omni.fc45.riscv64`.

Everything below was established by executing the instruction on this board, not by reading a spec, a
`/proc/cpuinfo` line, or a toolchain's extension table. Where those three disagree, they disagree in
**both** directions, which is the reason this file exists.

The measurements came from a per-probe sweep (68 one-instruction probes, each in its own process so a trap
is attributed to exactly one mnemonic), classified against the verdict taxonomy below: executed cleanly,
trapped as an illegal instruction, trapped as a misaligned address, trapped as a load/store fault, or
refused at assembly time. The sweep harness itself is not committed - re-derive a figure by assembling and
running the single instruction against the taxonomy if a number is questioned, and record the outcome in
this file's table rather than in a side artifact.

## The three questions, which are not one question

An earlier draft of this investigation collapsed these and published wrong results as a consequence. Keep
them apart.

| question | who answers it | how this file answers it |
|---|---|---|
| Can the **toolchain spell** it? | clang's integrated assembler / GNU `as` | `-mattr=+EXT`, `.option arch, +EXT` |
| Does the **CPU decode** it? | the silicon | exit status + `si_code == ILL_ILLOPC` |
| Is it **permitted to user space**? | the kernel and supervisor CSRs | not separable from the second by a trap alone - see counters |

`ASM-REJECT` is a toolchain fact and implies nothing about hardware. `SIGILL` is a hardware fact, and
implies nothing about whether the toolchain could have been coaxed into spelling the mnemonic. Both of my
early wrong conclusions came from reading one as the other.

## Advertised versus usable

`/proc/cpuinfo` on this board says, verbatim:

```
isa		: rv64imafdch_zicbom_zicbop_zicboz_ziccamoa_ziccif_ziccrse_zicntr_zicsr_zifencei_zihpm_za64rs_zaamo_zalrsc_zca_zcd_zba_zbb_zbc_zbs_zkt_svade_svvptc
```

Three things are wrong about reading that as the usable set:

1. **It omits things that work.** `zihintpause` is not listed, and `pause` executes. `ztso` is not listed,
   and `fence.tso` executes. An absent name is not an absent instruction.
2. **It lists things that do not work.** `zicntr` and `zihpm` are listed; `rdcycle` and `rdinstret` trap.
   An advertised name is not a usable counter.
3. **It says nothing about privileged extensions.** `ch` is the H hypervisor extension. It is real silicon,
   and it is not a user-space target feature, so no `-C target-feature` can make use of it.

`-C target-cpu=native` reports a *fourth* set, and its CPU name line still reads `generic-rv64`, which
confused an earlier reading of this data. The CPU-name line and the effective feature list are different
outputs of the same flag; check the features.

## Known-good, measured

45 probes executed cleanly. This is the list to build against.

| extension | instructions verified on this board |
|---|---|
| Zba | `sh1add` `sh2add` `sh3add` `add.uw` `slli.uw` `zext.h` |
| Zbb | `andn` `orn` `xnor` `clz` `ctz` `cpop` `rev8` `orc.b` `sext.b` `sext.h` `min` `max` `minu` `maxu` `rol` `ror` `rori` |
| Zbc | `clmul` `clmulh` `clmulr` |
| Zbs | `bset` `bclr` `bext` `binv` |
| Zicbom | `cbo.clean` `cbo.flush` `cbo.inval` |
| Zicboz | `cbo.zero` |
| Zicbop | `prefetch.r` `prefetch.w` `prefetch.i` |
| Zihintpause | `pause` |
| Zihintntl | `ntl.p1` `ntl.pall` `ntl.all` |
| Ztso | `fence.tso` (not advertised by cpuinfo) |
| Zcd | compressed `fld`/`fsd` (see the note: Zcd has no mnemonic of its own) |
| core D | `feq.d`/`fle.d`/`flt.d` with an **integer** destination |
| Zicntr | `rdtime` only - not `rdcycle`/`rdinstret`, see below |

Two corrections to the earlier scratch findings, both of which were my own test bugs rather than board
behaviour. They are recorded because the wrong versions were briefly believed here:

- **`fle.d`/`feq.d`/`flt.d` are core D, not Zcd**, and they write a **GPR**, not an FPR. Probing them as
  `fle.d ft2, ft0, ft1` yields `invalid operand for instruction` from both assemblers, which looks exactly
  like an unsupported extension and is not one. clang emits them routinely: compiling `a <= b` on two
  doubles under `-march=rv64gc` gives `fle.d a0, fs0, fs1`. Rust inline `asm!` cannot bind an FPR as an
  output register, so the natural way to obtain these is to let the compiler emit them from Rust `<=` on
  `f64`, not to write them by hand.
- **Zcd is an encoding choice, not a mnemonic set.** `c.fldsp` and `c.fsdsp` are not accepted spellings by
  either assembler - `unrecognized instruction mnemonic`, which is a toolchain fact and a reason not to
  conclude anything about the CPU. Asking for `fld`/`fsd` with `+zcd` makes the assembler compress them:
  `fsd fa0, 0(sp)` assembles to the 2-byte `a02a` and `fld ft0, 0(sp)` to `2002`, and both execute.

## Known-bad, measured

**SIGILL (opcode did not decode) - 16 probes.** These are hardware results:

- `v` / `vsetvli`. No vector unit. Confirmed independently: `csrr a0, 0xc20` (the `vlenb` read some
  tooling probes to detect V) also traps with `ILL_ILLOPC`, so the vector CSRs are absent too, not merely
  unconfigured. `rvv` intrinsics and vector-length tuning are dead ends on this part.
- `zawrs` / `wrs.nto`. (Also `wrs.wto` is unspellable, so only one of the pair is a hardware verdict.)
- `zabha` byte/halfword atomics: `amoswap.b`, `amominu.b`. Sub-word atomics are unavailable, so an
  `AtomicU8`/`AtomicU16` CAS loop cannot be lowered to a single instruction here.
- `zicond` / `czero.eqz`, `czero.nez`. The **most surprising** result on the board: both assemblers accept
  these, so this is a clean hardware verdict, not a toolchain gap. Conditional-zero is absent, so
  branchless select on this ISA has to come from `min`/`max`/`mv` tricks or a real branch.
- `zcb` / `c.mul`, `c.not`. Zcb is absent while Zba/Zbb/Zbc/Zbs are present, which is a legal combination
  under RVA22 - Zcb is not part of it.
- `zfh`, `zfbfmin` half-precision and BF16 conversions.
- `zkn` (`aes64im`, `sha256sig0`), `zkr` (`seed`): no crypto unit.
- `zicntr` `rdcycle`, `rdinstret`. See the caveat below - this one is **not** a clean hardware verdict.

**ASM-REJECT (toolchain cannot spell it) - 7 probes.** Silent on hardware:

`zihintntl:ntl.vall`, `zawrs:wrs.wto`, `zihpm:rdhpmcounter3`, `zacas:cas.d`, `zabha:lr.b`,
`zcb:c.zext`, `zalasr:ll.d`.

Because two earlier findings turned out to be my own operand spelling, every one of these was re-checked
with a maximally-permissive `-mattr` set and with both assemblers before being called a toolchain gap.
They survive that: `ntl.vall`, `wrs.wto`, `ll.d`, `lr.b`, and `c.zext`/`c.zext.h` are rejected by clang and
by GNU `as` 2.47 alike, so the verdict is about these toolchains and not about a mistyped probe. The one
exception is `rdhpmcounter3`, described below.

Two of these deserve a note, because "the toolchain cannot spell it" is a statement about LLVM 23.1.4 and
binutils 2.47, not about the Titan:

- `zacas` is the interesting one for a 128-bit allocator path, and the measurement is narrower than it
  first looks. rustc **accepts** `+zacas` as a target-feature name, but neither assembler here will spell
  `cas.b`, `cas.h`, `cas.w`, or `cas.d` even when the extension is explicitly requested. So there is no
  way to reach the hardware question with this toolchain, and **hardware support for Zacas on the Titan is
  unproven in both directions** - which is not the same as proven absent, and is why `.cargo/config.toml`
  does not enable it. Someone with a newer LLVM, or with the encodings from the ratified spec, can settle
  it in one probe; the honest reading of this row is that no assembler-generated encoding was ever
  executed on the board.
- `rdhpmcounter3` is a spelling artifact rather than a toolchain gap: LLVM's canonical form is
  `csrr a0, 0xc03`. Written that way it assembles, and it then traps the way `rdcycle` does - so it moves
  from ASM-REJECT to the counter caveat above, not into known-good.

## The counter caveat, stated as a limit rather than a conclusion

`rdcycle`, `rdinstret`, and `csrr a0, 0xc03` all trap with `si_code == ILL_ILLOPC` (1). That looks like
"the CPU does not implement the counter", and I initially wrote it down as such. It is not separable from
"the supervisor has not enabled it", because RISC-V delivers a *denied* counter access as an illegal
instruction trap. Same signal, same `si_code`, same everything observable from user space.

The available evidence favours genuine absence, without proving it:

- `kernel.perf_user_access` is `1`, which is the knob that permits legacy user counter access, so the
  permission that would normally block these is already open.
- `rdtime` executes. The `time` CSR is reachable, so the trap is per-counter rather than a blanket denial
  of the whole CSR range.

Conclusion this file is willing to publish: **do not plan around cycle or instruction counters on this
board. `rdtime` works and is enough for wall-clock timing.** Whether `rdcycle` is absent silicon or
machine-level CSR state is a question that needs M-mode access or a datasheet, not another user-space
probe. A test that cannot distinguish two hypotheses should say so instead of picking the tidy one.

## Command switches

### rustc: use an explicit feature list

The project policy is in `.cargo/config.toml:44`, mirrored at the workspace root:

```toml
rustflags = [
    "-C", "link-arg=-B/home/fedora/.cargo/bin",
    "-C", "link-arg=-fuse-ld=wild",
    "-C", "target-feature=+zba,+zbb,+zbc,+zbs,+zicbom,+zicboz,+zicbop,+zihintpause",
]
```

Every name above is accepted by rustc 1.102-nightly, and every one of them was executed on this board
before being listed. The features rustc will accept but this file does **not** recommend, with the reason:

| feature | rustc accepts | recommendation | why |
|---|---|---|---|
| `+zacas` | yes | do not enable | unverifiable here: the feature name is accepted but no assembler can spell `cas.*`, so no encoding was ever run on the board |
| `+ztso` | yes | do not enable | `fence.tso` executes, but the memory model is not TSO - only the hint is present. Enabling it licenses *relaxations*, not one instruction |
| `+zihintntl` | yes | optional | `ntl.p1`/`pall`/`all` verified; no measured allocator win yet |
| `+zawrs` | yes | do not enable | `wrs.nto` SIGILLs |
| `+zabha`,`+zicond`,`+zcb` | yes | do not enable | all SIGILL |
| `+zicntr`,`+zihpm` | yes | do not enable | `rdcycle`/`rdinstret` trap; `rdtime` needs no flag |
| `+v` | yes | do not enable | no vector unit |
| `+zkn`,`+zkr` | yes | do not enable | no crypto unit, and irrelevant to an allocator |

Why a list rather than `-C target-cpu=native`, even though `native` enables a compatible set:

1. The list is a **statement of the ISA assumption** the code is allowed to make. `native` is a question
   asked of whatever machine happens to run the build, so a build cache produced on one host silently
   carries that host's assumptions.
2. `native` pulls in `zicntr`/`zihpm`, which are traps on this board, and emits a `zicfiss` warning whose
   only effect is to make a clean build look unclean.
3. `native` does not tell a reader that Zbb was deliberate, which matters when someone asks why an
   allocator binary contains `ctz`.

### Standalone reproduction, without cargo

```sh
rustc -O --target riscv64gc-unknown-linux-gnu \
  -C target-feature=+zba,+zbb,+zbc,+zbs,+zicbom,+zicboz,+zicbop,+zihintpause \
  -C linker=clang -C link-arg=--target=riscv64-linux-gnu -C link-arg=--ld-path=wild \
  src/main.rs -o out
```

`wild` is a linker, not a driver, so it is reached through clang with `-B` pointing at the directory
holding `ld.wild`. gcc is not used anywhere in this project's build path by owner directive.

### Inspecting what a build actually assumed

```sh
# effective target features for the crate being built
cargo +nightly rustc -p fibmalloc-core --release -- --print cfg 2>/dev/null | grep -E 'target_feature|target_cpu'
# the attribute the object really carries (this is the ground truth, not the flag list)
llvm-readelf -A /mnt/rust-ramdisk/target-fibmalloc-sam/release/libfibmalloc_core.rlib | grep -E 'zba|zbb|zbs|zicb'
# count the instructions the flags bought
llvm-objdump -d libfibmalloc_core.rlib | grep -cE '\b(ctz|clz|cpop|andn|orn|min|max|minu|maxu|sh[123]add|add\.uw|zext\.h|bset|bclr|bext|binv)\b'
```

## Does it pay? Measured, on the allocator

`fibmalloc-core`, release, same source, only the target features differing:

| metric | rustc default (`generic-rv64`) | with the list above |
|---|---|---|
| instruction lines in emitted asm | 8,515 | 7,728 (-9.2%) |
| Zbb/Zba/Zbs mnemonics | 0 | 463 |
| `mul`-family instructions | 45 | 33 |

The `mul` drop is the interesting one: with no Zbb, `ctz`/`clz`/`cpop` are synthesised as multiply-shift or
binary-search sequences, and a buddy allocator's rank and size-class scans are *made of* those operations.
Across the crate objects in the shipped rlib the bit-manipulation count goes 0 to 418. The gains land in
`reserve_run`, `release_run`, `evict`, `prepare_window`, `region::index_range`, and
`runs::StackMagazine::evict`, which is the hot set, not dead code.

## Where inline assembly is and is not useful

Tested on a 2 MiB aligned buffer, pinned to one core, best of 60 reps, re-dirtied every rep so the
compiler cannot hoist the work out of the loop:

| | memset | `cbo.zero` |
|---|---|---|
| time to zero 2 MiB | 81.7 us / 85.1 us | 59.8 us / 56.3 us |

`cbo.zero` is about **1.45x** faster, because it invalidates a cache line and writes zeros without first
reading it, so it skips a full cache-miss fill per line. This is a real, reproducible win, and it is
**not currently used** by this allocator: `malloc` has no obligation to return zeroed memory, and there is
no bulk-zeroing step in the hot path. It belongs to a `calloc`-style path or to `ZERO_ON_FREE`, and
recording the number is not a licence to inject the instruction somewhere it does not belong.

Alignment is not advisory for CMO: `cbo.zero` targets the whole line containing the address, so a
misaligned pointer silently clears a neighbour's data. The probe uses `#[repr(align(64))]`. An earlier
apparent "CMO is broken on this board" was exactly this bug plus a hand-computed encoding, which is the
cautionary tale below.

The `ctz` comparison settles the general question:

| configuration | compiler `ctz` | inline `asm` `ctz` |
|---|---|---|
| default `generic-rv64` | slow (fallback sequence) | ~15% faster - asm wins |
| `+zbb,+zba` | uses `ctz` directly | slower than the compiler |

So the honest ranking is: **explicit target features first, Rust intrinsics second, inline asm last.**
Once the compiler knows the extension, hand-written asm only removes optimisation opportunities, because
`asm!` is an opaque block the optimiser cannot see through, schedule around, or eliminate. And `.word`
with a hand-computed encoding is worse than either: it bypasses the assembler's *validation* without
bypassing the CPU's *decode*, so a single wrong nibble is a SIGILL in a release build. That is precisely
how this investigation first "discovered" that CMO did not work.

Inline asm still has a narrow, genuine use here: instructions the target-feature model does not expose
(`ntl.*`, and vendor extensions), where `.option arch, +EXT` inside the asm block is the clean route,
since it is assembler validation rather than hardware absence you are working around.

## Where these numbers came from, and what to trust

This file's own findings corrected itself three times, and each correction is recorded above rather than
quietly applied: the `fle.d` operand class, the Zcd mnemonic model, and the counter trap's ambiguity. The
mechanism that caught them is the same one worth reusing - run the probe, and when a probe *fails*, test
the probe before believing the finding. A coordinate that resolves against the wrong same-named file reports
a true statement as a defect; check which tree you resolved it in.

Cross-reference: `docs-sam/riscv-fence-encodings-sam.md` for the bit-level `FENCE` and `pause` encodings,
which is where the `fence.tso` value that two earlier documents had wrong is pinned to `llvm-mc` output.

## 9. Inline `asm!` as a way to get around this list: mostly a trap

The natural follow-up question is whether `asm!` can buy instructions the compiler will not emit,
or let us use an extension without putting it in `RUSTFLAGS`. It can, and it is still usually the
wrong tool here. The reason is an allocator-specific one: **the compiler is a better scheduler than
an `asm!` block can be.** A `cbo.flush` or a `prefetch.r` earns its keep by sitting close to the
access it is preparing, and the optimiser is exactly the thing that knows where that access ends up
after unrolling, hoisting, and inlining. A non-`nomem` `asm!` is an opaque read/write memory clobber
that LLVM cannot see through, schedule around, or move, so wrapping such a hint in asm tends to
*degrade* placement in the tight loops where it matters most. This is a general property of the
memory-clobber model, not something observed on this board.

Three things were measured here, and two of them are load-bearing against `asm!`:

**`.option arch` makes the ELF architecture attribute lie, and that is silent.** A block wrapped in
`.option push` / `.option arch, +zbb` / `.option pop` assembles a real Zbb instruction on a target
that does not have Zbb, and the resulting object file declares an arch string with no `zbb` in it:

```text
$ rustc +nightly -O --crate-type=lib --emit=obj -o v.o v.rs   # no -C target-feature
$ llvm-objdump -d v.o | grep ctz
       0: 60151513   ctz     a0, a0                    # a real Zbb instruction
$ llvm-readelf -A v.o | grep -A1 "TagName: arch"
        TagName: arch
        Value: rv64i2p1_..._zca1p0_zcd1p0              # ...which the file does not declare
```

Building the identical source with `-C target-feature=+zbb` *does* declare `zbb1p0`. So the flag
records what the object used and the asm directive does not. The consequence is concrete: the
attribute merge at link time propagates the unwidened string, so a binary produced this way runs on
a Titan and `SIGILL`s on a board without the extension, with no diagnostic and no build failure - it
fails on the customer's hardware instead of ours. That is a bad trade for an allocator that other
people build. It survives LTO unchanged, so it is not repaired by optimisation either.

**Rust has no `options(volatile)` on any target, and no `alignstack` on riscv64.** These are GCC
extended-asm keywords; the complete option set this rustc accepts on riscv64 is `att_syntax`,
`may_unwind`, `nomem`, `noreturn`, `nostack`, `preserves_flags`, `pure`, `raw`, `readonly`, with
`att_syntax` itself then rejected as x86-only. The non-eliminability people reach for `volatile` to
get in C is already the Rust default: an `asm!` with no `nomem` is a memory clobber, so LLVM may
neither delete it nor move it across memory operations.

**The memory option is a correctness choice, not a performance one, and it is per-instruction.**
`nomem` tells LLVM the asm does not touch memory, which is a licence to reorder and constant-fold
around it. That is right for `prefetch.r`/`prefetch.w`, which have no architectural result, and wrong
for a cache-management op that changes memory contents and for a `fence`, whose entire purpose is an
architectural ordering result. Getting it backwards is not slow, it is unsound.

For `.word` specifically: the encodings must come from the assembler, never from hand-decoding a
spec table. `llvm-mc` on this toolchain gives, for `cbo.zero (a0)` = `0x0045200f`,
`cbo.flush (a0)` = `0x0025200f`, `cbo.inval (a0)` = `0x0005200f`, `cbo.clean (a0)` = `0x0015200f`.
A wrong function bit or selector is not a lint, it is an illegal instruction at run time, and the
failure lands on whatever path actually executes the asm rather than the one that was tested.

Recommendation for this project: keep `-C target-feature`. It is honest about what the binary
requires, it lets LLVM schedule the hints, and it keeps every instruction visible to the assembler's
validation, which is what caught the `fle.d` and Zcd mistakes in the first place. If asm is ever
used, guard it with `cfg(target_feature = ...)` plus a `compile_error!` so a build for a board that
lacks the extension stops at compile time instead of at the first `SIGILL`.

A note on evidence. The review this section distills also reported that `options(nomem)` on a
`cbo.zero` miscompiled - the following load returned stale data because LLVM constant-folded it. I
could not reproduce that: both the `nomem` and the default variant zeroed the line and read back
`0x00` here, in an aligned static buffer and in a stack buffer under `#[inline(never)]`. The advice
to omit `nomem` from a CMO stands regardless, because it is the conservative reading of the documented
semantics and the cost of being wrong is a silent miscompile. The specific demonstration is the
reviewer's, not a result of this tree's.
