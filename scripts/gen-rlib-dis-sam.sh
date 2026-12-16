#!/usr/bin/env bash
# Regenerate docs-sam/data/gate-strength-rlib-dis-sam.txt from a release build of fibmalloc-core.
#
# Why a script and not a pasted transcript: the previous artifact was extracted by hand from one rlib in
# scratch, and the scratch copy disappeared (§3.0 hygiene note 1, and the reason scripts/pins-sam.txt exists).
# This reproduces the census from any release build of the crate.
#
# Why the pause split matters: llvm-objdump renders encoding 0x0100000f as "fence w, 0". That is `pause`
# (Zihintpause, fm=0 pred=W succ=empty), emitted by spin_loop, not a memory fence. Counting it inflates a
# fence census from 60 to 71 here. The encodings doc states the rule at docs-sam/riscv-fence-encodings-sam.md:110.
#
# Toolchain provenance is read out of each object's .comment section rather than from the ambient rustc, the
# same reason scripts/run-gates-sam.sh has a banner stage: an ambient `rustc --version` can name a toolchain
# that never touched the artifact.
set -euo pipefail
RLIB=${1:?usage: gen-rlib-dis-sam.sh <path-to-libfibmalloc_core-*.rlib>}
OUT=${2:-/dev/stdout}
D=$(mktemp -d)
trap 'rm -rf "$D"' EXIT
cp "$RLIB" "$D/"
(cd "$D" && ar x "$(basename "$RLIB")")

# Every rcgu.o member, newest first if more than one exists.
OBJS=$(cd "$D" && ls *.rcgu.o 2>/dev/null || true)
[ -n "$OBJS" ] || { echo "no rcgu.o member in $RLIB" >&2; exit 1; }

{
  echo "# Gate fence-site disassembly, production release rlib (riscv64gc). GENERATED, do not hand-edit."
  echo "# Source rlib: $(basename "$RLIB") ($(stat -c%s "$RLIB") bytes)"
  echo "# Members (from ar t, so the copied rlib itself is not listed): $(ar t "$RLIB" | tr '\n' ' ')"
  echo "# Producer (from each object's own .comment, not the ambient rustc):"
  for o in $OBJS; do (cd "$D" && llvm-readelf --string-dump=.comment "$o" 2>/dev/null | grep -o 'rustc version.*' | head -1); done | sort -u | sed 's/^/#   /'
  echo "# Regenerate: scripts/gen-rlib-dis-sam.sh <rlib> > docs-sam/data/gate-strength-rlib-dis-sam.txt"
  echo
  echo "## fence census, pause excluded"
  echo "# 0x0100000f is 'pause' (fm=0,pred=W,succ=0). llvm-objdump prints it as 'fence w, 0'; it is NOT a fence."
  for o in $OBJS; do
    echo "# object $o: $(stat -c%s "$D/$o") bytes"
  done
  for o in $OBJS; do (cd "$D" && llvm-objdump -d "$o"); done \
    | grep -E '^\s+[0-9a-f]+:\s+[0-9a-f]+\s+fence' \
    | grep -v '0100000f' \
    | sed -E 's/.*\s+fence(\s+\S+,?\s*\S*)?.*/fence\1/' | sed 's/[[:space:]]\+/ /g' \
    | sort | uniq -c | sort -rn
  echo
  echo "## pause instructions mislabelled 'fence w, 0' by llvm-objdump (excluded above)"
  # `grep -c` prints 0 and exits 1 on no match, so count through `grep | wc -l` to stay pipefail-safe.
  echo -n "  count = "; { for o in $OBJS; do (cd "$D" && llvm-objdump -d "$o"); done | grep '0100000f' || true; } | wc -l
  echo
  echo "# fence.tso count (0 expected: no TSO fence anywhere in the crate):"
  echo -n "  count = "; { for o in $OBJS; do (cd "$D" && llvm-objdump -d "$o"); done | grep 'fence\.tso' || true; } | wc -l
  echo
  echo "## which functions hold the three source-level fence rw,rw sites"
  for o in $OBJS; do
    (cd "$D" && llvm-objdump -d "$o") | awk '/^[0-9a-f]+ <.*>:/{s=$0; sub(/^[0-9a-f]+ </,"",s); sub(/>:$/,"",s)} /fence[[:space:]]+rw,[[:space:]]*rw/{print "  " s " @ " $1}'
  done
  echo "# These are objdump's printed SYMBOL LABELS, not section names. One is Owner3new rather than"
  echo "# Gate7acquire; see the section-vs-label note below before attributing any site to a function."
  echo
  echo "## the ELF sections holding a fence rw,rw (section NAMES, from -h)"
  # Match the name field only. `grep -o '\.text\.'` also matches INSIDE `.rela.text.`, which is a
  # relocation section holding no code, so an -o scan double-lists every function and then asks
  # objdump to disassemble a section that has no instructions in it.
  for o in $OBJS; do
    (cd "$D" && llvm-objdump -h "$o") | awk '$2 ~ /^\.text\./ && $2 ~ /Gate7acquire|try_acquire_exclusive|exclusive_with_barrier_result/ {print "  " $2}'
  done
  echo "# Per-section fence rw,rw counts (each must be 1 for the 3-site claim to hold):"
  for o in $OBJS; do
    (cd "$D" && llvm-objdump -h "$o") | awk '$2 ~ /^\.text\./ && $2 ~ /Gate7acquire|try_acquire_exclusive|exclusive_with_barrier_result/ {print $2}' | while read -r s; do
      printf '  %s  ' "$( (cd "$D" && llvm-objdump -d --section="$s" "$o") | grep -cE 'fence[[:space:]]+rw, *rw')"
      echo "$s"
    done
  done
  echo
  echo "## section-name vs symbol-label disagreement (why attribution needs care)"
  echo "# llvm-nm lists these as T symbols, all at object-relative address 0:"
  for o in $OBJS; do (cd "$D" && llvm-nm "$o") 2>/dev/null; done | grep -E 'Gate7acquire|Owner3new|try_acquire_exclusive|exclusive_with_barrier_result' || true
  # grep -c prints the 0 itself and also exits nonzero, so guarding it with `|| echo 0` prints twice.
  echo -n "# ELF sections whose name contains Owner3new (0 means Owner::new has no code of its own): "
  { for o in $OBJS; do (cd "$D" && llvm-objdump -h "$o"); done | awk '$2 ~ /Owner3new/' | wc -l; }
  echo
  echo "## full bodies of the three sections holding fence rw,rw"
  for o in $OBJS; do
    for s in $( (cd "$D" && llvm-objdump -h "$o") | awk '$2 ~ /^\.text\./ && $2 ~ /Gate7acquire|try_acquire_exclusive|exclusive_with_barrier_result/ {print $2}'); do
      echo "### $o  $s"
      (cd "$D" && llvm-objdump -d --section="$s" "$o")
    done
  done
  echo
  echo "## branch relocations (WHY objdump's printed targets are wrong in an unlinked .o)"
  # llvm-objdump -R printed nothing on these objects; readelf -r is what yields the section-scoped entries.
  # grep can legitimately find nothing here, so `|| true` keeps `set -e` from truncating the artifact.
  for o in $OBJS; do
    (cd "$D" && readelf -r "$o" 2>/dev/null | grep -A4 -E 'rela\.text\..*(Gate7acquire|try_acquire_exclusive|exclusive_with_barrier_result)' | head -20) || true
  done
} > "$OUT"
