// Measure micron's `__chunk<byte>` so `arena.rs`'s `Chunk` is a fact, not an inference. It also pins two
// further arena.rs claims that are properties of the C++ language rather than of any struct, since both were
// first written as prose and both were wrong (see the trailing section).
//
// Why this file exists: `fibmalloc-core/src/arena.rs` claims `sizeof == 16` and
// `alignof == 16` for `micron::__chunk<byte>` and uses `#[repr(C, align(16))]` as a
// result. That claim needs a reproducible check, and the crate cannot compile micron on
// this board, so the check is a standalone `-fsyntax-only` probe with static_asserts.
//
// Run (micron is NOT vendored; it is read from a scratch checkout, commit e9d603da,
// MICRON_ABI == 9 per src/version.hpp:14, which satisfies fibmalloc's own
// static_assert(MICRON_ABI == 9) at upstream src/version.hpp:47):
//
//   for T in x86_64-linux-gnu aarch64-linux-gnu; do
//     clang++ -target $T -std=c++23 -fsyntax-only \
//       -I ~/.jcode/scratch/fib-src-sam/micron-sam/src \
//       probes-sam/chunk-layout-sam.cpp && echo "$T PASS"
//   done
//
// Both targets pass all twelve asserts. `riscv64-unknown-linux-gnu` cannot be probed at
// all: micron's `bits/__arch.hpp` has no RISC-V arm, so a native compile dies at
// `:65` with `#error "Unsupported architecture. Is your compiler working properly?"`
// (the ladder runs `:24` `__wasm64__` / `:26` `__wasm32__` / `:35` x86_64 / `:42`
// aarch64 / `:50` arm / `:57` i386 / `:65` error). That makes 16/16 an LP64 figure
// assumed to carry to RISC-V, which is stated as such in arena.rs rather than hidden.
//
// Not built by any target. `probes-sam/` is inert: no `mod` reaches it and the
// orphan-module gate scans only `fibmalloc-core/src`.

#include "types.hpp"                        // for `micron::byte` (aliased at :141)
#include "memory/allocation/kmemory.hpp"    // __chunk at :22

using chunk_byte = micron::__chunk<byte>;

// The two members, in this order: `T *ptr;` (`kmemory.hpp:23`) then `usize len;` (`:24`).
// `arena.hpp` corroborates the order independently of the definition, from brace-init
// positions: `take_slot` returns `{ p, r->lengths.get(...) }` (`:524`) and `whole` returns
// `{ r->address, r->capacity }` (`:594`), read back as `if ( !c.ptr )` (`:840`) then
// `c.len` (`:842`).
static_assert(sizeof(chunk_byte) == 16, "sizeof(__chunk<byte>)");
static_assert(alignof(chunk_byte) == 16, "alignas(16) is explicit on the struct");
static_assert(__builtin_offsetof(chunk_byte, ptr) == 0, "ptr is the first member");
static_assert(__builtin_offsetof(chunk_byte, len) == 8, "len is the second");

// The array case is the one that appears at `arena.hpp:37`,
// `chunk last_temporal[__fib_classes + __fib_rank_count + 1]{}` = 143 entries.
// Worth being precise about what this proves and what it does not. An earlier comment
// here claimed size 16 alone "would be satisfied by an align-8 pair; stride 16 is what
// makes the 143-entry footprint", implying the array size depends on the alignment. It
// does not: the pair below shows the homogeneous array is 2288 bytes at align 8 and at
// align 16 alike, because two 8-byte members pack identically either way. So this
// assertion pins the footprint, but it is NOT a detector for a lost `alignas`.
static_assert(sizeof(chunk_byte[143]) == 2288, "143-entry footprint");
static_assert(alignof(chunk_byte[143]) == 16, "array keeps the element alignment");

// The alignment is only load-bearing when a chunk sits after a smaller member. That is
// the shape a future container could have, and it is the case the arena.rs `Chunk` doc
// cites, so it is pinned here rather than asserted in prose. Both figures reproduce
// exactly in Rust: `#[repr(C)] struct { u8, Chunk }` gives 32, and with a bare
// `#[repr(C)]` chunk it gives 24.
struct alignas(16) chunk_after { byte *tag; chunk_byte c; };
struct chunk_after_unaligned { byte *tag; struct { byte *p; usize l; } c; };
static_assert(sizeof(chunk_after) == 32, "alignas(16) forces padding after the tag");
static_assert(__builtin_offsetof(chunk_after, c) == 16, "chunk lands on a 16-byte boundary");
static_assert(
    sizeof(chunk_after_unaligned) == 24,
    "without alignas the same members give 24 - so the 32 above is the alignment, not the fields"
);
static_assert(__builtin_offsetof(chunk_after_unaligned, c) == 8, "unguarded case lands at 8");

// --- beyond __chunk: one more arena.rs claim that is a language fact, not a layout guess ---
//
// arena.rs's `hint_index` narrows the mix multiplier to u32 (`(window as u32).wrapping_mul(..) as usize`)
// while C++ writes `window * 0x9e3779b9u` on a `uintptr_t window`. A comment in arena.rs once justified
// that with "the u suffix keeps the product 32-bit". It does not. Usual arithmetic conversions widen
// `unsigned` to `uintptr_t`, so the C++ product is 64-bit and the Rust form keeps only its low 32 bits.
// The two agree because the result is consumed only through `& (hint_count - 1)`, the low 8 bits.
// Pinned rather than asserted in prose:
static_assert(sizeof(uintptr_t{} * 0x9e3779b9u) == 8, "the u suffix does not keep the product 32-bit");
static_assert(sizeof(uintptr_t{}) == 8, "LP64; the low-bit argument needs no more than this");
// The low 8 bits really are equal for every window value the mask can see: (a*b) mod 2^k depends only on
// (a mod 2^k) and (b mod 2^k), so truncating `window` before the multiply cannot change slot selection.
