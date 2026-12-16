# RISC-V `FENCE` encodings used by this port, measured from the toolchain

This file exists because two documents in `docs-sam/` carried a wrong `fence.tso` encoding and a wrong
bit-level description of `pause`, both repeated from the same original analysis. The mistakes survived
review until an independent probe lane (phase 4, gate strength) tried to reproduce them. Rather than
patch the constant in place again, the layout and every value below are pinned to commands that can be
re-run on this machine.

## Field layout (established by the assembler, not read off a diagram)

`FENCE` is opcode `0x0F`, `funct3 = 000` (MISC-MEM), `rd = x0`, `rs1 = x0`. The operands occupy:

| field | bits | values (per `llvm-mc`) |
|---|---|---|
| `fm` | 31:28 | `0` = normal, `8` = TSO |
| `pred` | 27:24 | bit 0 = `W`, bit 1 = `R`; `1`=`w`, `2`=`r`, `3`=`rw` |
| `succ` | 23:20 | bit 0 = `W`, bit 1 = `R`; same mapping |
| 19:12 | — | zero (all valid forms) |

The layout was derived, not copied: `llvm-mc -show-encoding` on the six named forms gives
`fence w,0` → `[0x0f,0x00,0x00,0x01]`, `fence 0,w` → `[0x0f,0x00,0x10,0x00]`, `fence r,0` → `...0x02`,
`fence 0,r` → `...0x20`, `fence rw,rw` → `[0x0f,0x00,0x30,0x03]`, `fence r,rw` → `[0x0f,0x00,0x30,0x02]`.
Little-endian byte order, so `fence rw,rw` = `0x0330000f`. The `w,0` / `0,w` pair is what pins which
nibble is the predecessor set.

## The values

| instruction | encoding | notes |
|---|---|---|
| `fence rw,rw` | `0x0330000f` | SeqCst fence, the gate's fence |
| `fence r,rw` | `0x0230000f` | acquire |
| `fence rw,w` | `0x0310000f` | release |
| `fence.tso` | `0x8330000f` | `fm=8, pred=rw, succ=rw` |
| `pause` | `0x0100000f` | `fm=0, pred=w, succ=0` — the Zihintpause hint, see below |

Counts of `fence*` in the disassembled `fibmalloc-core` test binaries, from the gate-strength lane:
281 `fence r,rw`, 56 `fence rw,w`, 34 `fence rw,rw`, 27 `0x0100000f` (`pause`, from `spin_loop`), and one
`fence.tso`. Re-measuring the same-named artifact on this tree gives 278 / 53 / 31 / 24, so treat every one
of those as specific to a build, not a property of the source: they move with inlining and with what else
gets linked. A census without its artifact path and profile is not a number anyone can check.

`0x0100000f` counts as `pause`, not as a fence, despite sharing the opcode.

### What actually emits `fence.tso` here: nothing

The lowering rule is real and was measured directly. `rustc -O --emit=asm --crate-type=cdylib` over the four
`atomic::fence` calls gives `AcqRel` → `fence.tso`, `SeqCst` → `fence rw,rw`, `Acquire` → `fence r,rw`,
`Release` → `fence rw,w`. An earlier revision of this document then stated that the single `fence.tso` in
the test binary came from the `compare_exchange_weak(.., AcqRel, ..)` at `fibmalloc-core/src/va.rs:177`. That
attribution was wrong in both directions, and it was copied from a worker's report instead of reproduced:

- A compare-and-swap does **not** lower to a fence on this target. The same `compare_exchange_weak(..,
  AcqRel, ..)` call compiled standalone emits `lr.d.aq` / `sc.d.rl` at `-O` and `lr.d.aq` / `sc.d` at
  `-C opt-level=0`: the ordering is carried in the LR/SC bit encoding, with no separate fence instruction.
  `va.rs:177` is therefore not a fence site at all.
- The crate contains no `fence(Ordering::AcqRel)` call. `grep` over `fibmalloc-core/src` finds exactly two
  explicit fences, `gate.rs:303` and `gate.rs:440`, both `SeqCst` (`fence rw,rw`).
- The `fence.tso` seen in debug test binaries is inside the un-specialised body of
  `core::sync::atomic::fence` itself, which at `-C debug-assertions=on` is emitted as a four-way dispatch
  containing one of each: `0x0310000f`, `0x0230000f`, `0x8330000f`, `0x0330000f`, each followed by a jump to
  a common exit. It is present because a generic function was not inlined and its ordering argument was not
  constant-folded, not because any allocator code asks for TSO ordering.
- In the shipped artifact it is absent. Extracting every member of `target/release/libfibmalloc_core.rlib`
  (3 members, 614,744 bytes) and scanning for the byte sequence `0f 00 30 83` gives **zero** matches.

So the Ztso exposure in the code this crate ships is nil, and the portability worry below applies to a
hypothetical future `fence(Ordering::AcqRel)`, not to the current build. That is the useful conclusion, and
it is worth stating precisely rather than as "we emit one of these": the way to establish it is the byte
scan of the release rlib plus the standalone CAS probe, both of which are short.

## Correcting three earlier claims in our docs

1. **`fence.tso` is `0x8330000f`, not `0x8340000f`.** The old text said `fm=8, pred=0011, succ=0100`.
   `succ=0100` sets bit 2 of the successor nibble, which is not a defined predecessor/successor bit at
   all; `fm` is 4 bits (31:28), not 3, so no field-width reinterpretation rescues it. Evidence:
   `llvm-mc` assembles `fence.tso` to `[0x0f,0x00,0x30,0x83]` (also with `-mattr=+ztso`), and
   `llvm-objdump -d` prints the bytes `0f 00 40 83` as a bare `.word 0x8340000f` — it does not
   recognise that word as any instruction. GNU binutils agrees: this host is riscv64, so `/usr/bin/as`
   (GNU assembler 2.47.20260726) assembles `fence.tso` to section bytes `0f 00 30 83` = `0x8330000f`, and
   `fence rw,rw` to `0f 00 30 03`. LLVM and binutils, assembled and disassembled, agree on the value.
2. **`pause` is not "a reserved bit of `pred`".** The old text described `pred=0001` as a reserved hint
   bit. `pred=0001` is `W`, an ordinary predecessor set. Normative text,
   `src/unpriv/zihintpause.adoc` of the riscv/riscv-isa-manual `main` branch as fetched 2026-12-16
   (`zihintpause-sam` section "Extension for Pause Hint"):
   > `pause` is encoded as a `fence` instruction with *pred*=`W`, *succ*=`0`, *fm*=`0`, *rd*=`x0`, and
   > *rs1*=`x0`. … The choice of a predecessor set of W is arbitrary, since the successor set is null.
   > Because the successor set is null, however, `pause` does not *mandate* any particular memory
   > ordering—hence, it truly is a HINT.

   The operational conclusion both documents drew (hint costs retirement time, grants no ordering) was
   right; only the bit-level story was wrong. `pause` decodes to predecessor set `W`, successor set
   **empty**, on every valid form, and an empty successor set is precisely why it grants no ordering.
3. **The `fence.tso` in a debug test binary is not our fence**, contrary to the first revision of this
   document, which repeated a worker's attribution to `va.rs:177` without reproducing it. See the section
   above: a CAS carries its ordering in `lr`/`sc` bits and emits no fence here at all.

## What the fence no-op rule actually says

From `src/unpriv/mm-explanatory.adoc`, section "Fences" (`<<overlapping-ordering, Rule 4>>`), fetched
same date:

> The FENCE encoding currently has nine non-trivial combinations of the four bits PR, PW, SR, and SW,
> plus one extra encoding FENCE.TSO which facilitates mapping of "acquire+release" or RVTSO semantics.
> The remaining seven combinations have empty predecessor and/or successor sets and hence are no-ops.

The count checks out from the layout above: a non-trivial fence needs both sets non-empty, so
`pred ∈ {W,R,RW}` × `succ ∈ {W,R,RW}` = nine, plus `FENCE.TSO` = ten. Of the 4×4 = sixteen possible
nibble pairs, the remaining seven have an empty predecessor and/or successor set. **`pause` is one of
those seven** (`pred=W, succ=0`), which is the formal reason it mandates no ordering — it is not a
fence with weak effects, it is a no-op encoding carrying a retirement hint.

## Portability caveat on `fence.tso`, if we ever call one on purpose

The board's advertised ISA (`/proc/cpuinfo`, recorded in `fibmalloc-micron-dependency-sam.md` §6)
contains neither `ztso` nor `zihintpause`, yet both instructions execute without trapping. For
`fence.tso` that silence is not permission: the Ztso chapter says the extension "adds no new
instructions to the base integer and floating-point instruction sets" and that conforming software
"will not run correctly on implementations not supporting ext:ztso[]". Per the section above, the current
shipped artifact emits no `fence.tso` at all, so this is a rule for future code rather than a live defect.
If an AcqRel fence is ever needed explicitly, write `fence(Ordering::SeqCst)` (→ `rw,rw`) or split it into
`Release` then `Acquire` (`rw,w`, `r,rw`), and let the ordering come from the atomics themselves rather
than from a fence whose encoding the platform has not promised. The `fence.tso` that `fence(AcqRel)`
produces is LLVM's choice, not ours, and it is a choice this board has not agreed to honour.

## How to re-verify

From any directory with `clang`/`llvm-mc` from this toolchain:

```sh
cd "$JCODE_SCRATCH_DIR"   # throwaway names, all with the -sam marker
printf '.text\nfence.tso\nfence rw,rw\nfence r,rw\nfence rw,w\n' > fence-sam.s
llvm-mc -triple=riscv64 -show-encoding fence-sam.s      # the four encodings above
as -o fence-sam.o fence-sam.s && objdump -s -j .text fence-sam.o   # 0f003083 0f003003
printf '.text\n.word 0x8340000f\n' > bad-sam.s
clang --target=riscv64 -c bad-sam.s -o bad-sam.o
llvm-objdump -d bad-sam.o                               # prints .word, not a known insn
printf 'pub fn w(f:&std::sync::atomic::AtomicBool){while !f.load(std::sync::atomic::Ordering::Relaxed){std::hint::spin_loop()}}' > spin-sam.rs
rustc -O --emit=asm --crate-type=lib --crate-name=spin_sam spin-sam.rs -o spin-sam.s
grep -n 'option\|pause' spin-sam.s                      # +zihintpause, then pause
```

Note: there is no `riscv64-*-as` cross-prefix binary installed here. Because the host is riscv64, the
binutils to use are the native `/usr/bin/as` and `objdump`; searching for a cross-prefix name returns
nothing and can wrongly suggest GNU as is unavailable.

Spec sources (fetch, do not trust local copies):
`https://raw.githubusercontent.com/riscv/riscv-isa-manual/main/src/unpriv/zihintpause.adoc` and
`.../src/unpriv/mm-explanatory.adoc`. The older `src/rvvma*` paths return 404; the chapters were
renamed upstream.
