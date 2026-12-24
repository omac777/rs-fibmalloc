# Using rs-fibmalloc

Written 2026-12-21 06:05. What works today, what it looks like, and what you cannot use yet. Honest scope:
this port currently offers an **arena you drive explicitly**, not a drop-in allocator. The process-level
surfaces (`impl GlobalAlloc`, the C symbols) are designed but not built; their open decisions are in the parent
workspace's `API-SPEC-sam.md` §3.2.

## The dependency contract

`fibmalloc-core` depends on `libc` and nothing else - verified, not asserted:

```sh
mitts tree -p fibmalloc-core    # must print libc and nothing else
```

The crate ships `#![cfg_attr(not(test), no_std)]`: an allocator cannot depend on an allocator.

## What a caller can do today

Everything below is exercised by `fibmalloc-core/tests/uc_slice_test.rs` (scenarios UC-01..UC-08, green on this
board as of 05:51). The shape is: create an arena, boot it, allocate chunks, use the memory, free the chunks.

```rust
use fibmalloc_core::arena::Arena;

let mut arena = Arena::new();       // no syscalls yet
assert!(arena.boot());              // maps the first window; returns false on failure, never panics
let chunk = arena.allocate(1024);   // Chunk { ptr: *mut u8, len: usize }; len >= request, or ptr is null
if !chunk.ptr.is_null() {
    // SAFETY: chunk.ptr is live for chunk.len bytes from this arena, this thread.
    unsafe { *chunk.ptr.add(1023) = 42 };
    // Usable-size query, proven by the callee - a pointer from elsewhere reads 0 and frees false:
    assert!(arena.state.present(chunk.ptr));
    assert!(arena.pop(chunk.ptr, 0));           // free
}
```

Resizing (`arena.resize(p, new_len, keep)`): grows by taking a fresh grant and copying `min(keep, old, new)`
bytes, and shrinks in place (same pointer, contents intact). A foreign or dead pointer returns null and is
left alone. Freeing from a *different* thread than the allocating arena does not work yet - the inbox exists
as a field but no path drains it, so cross-thread free is refused rather than silently miscounted.

An arena hands its memory back when it goes out of scope: `Arena` implements `Drop`, which calls
`Arena::teardown` (windows, dedicated ranges, spare, standby, and idle descriptors). Explicit
`a.teardown()` is available too, and a later scope-exit drop on the same arena is inert.

## What you cannot use yet

| Want | Status |
|---|---|
| `malloc`/`free` replacement for a C program | not built; needs the C ABI decision (parent `API-SPEC-sam.md` D1) |
| `#[global_allocator]` for a Rust program | not built; same decision family, plus the threading contract |
| `calloc` / `aligned_alloc` / `realloc` as free functions | not built; the guarantees they need are met at `Arena` level today |
| returning an arena's memory to the OS | works at `Arena` level (`Arena::teardown`, and `Drop` on scope exit); not reachable as a free function or `GlobalAlloc` method yet |
| multithreaded arenas | the type is `!Send + !Sync` structurally, which is protection by absence, not a design |

## Where the examples come from

The usage scenarios mirror the upstream C++ README example (`abc::alloc(128)` / write last byte / `dealloc`) and
its test tree (`tests/simple.cpp`, `realloc.cpp`, `alignment.cpp`, the `abi/standalone.c` boot-then-stdlib shape).
The mapping is 1:1 and is kept in `../../API-SPEC-sam.md` §2; the Rust tests that embody it are §2.1 of that
document and `fibmalloc-core/tests/uc_slice_test.rs` here.
## The idea

fibmalloc is a buddy allocator whose split rule is Fibonacci rather than
binary. A rank-`r` block splits into rank `r-1` and rank `r-2`, so block sizes
are Fibonacci numbers (`1, 2, 3, 5, 8, 13, ...` pages) instead of powers of
two. Consequences that shape the whole port:

* A buddy pair is **unequal-sized**. Two free blocks coalesce only when their
  ranks differ by one or two and they share a parent, which is why the release
  path cannot be reasoned about the way a power-of-two buddy allocator can.
* Requests round up far less. A 4 KiB request costs 4 KiB, not the next power
  of two.
* The tree is bounded: rank 12 is the deepest level in the shipped profile, so
  a window is at most 511 units and the whole topology fits in a 10,300-byte
  `static` table built at compile time.
## Unsafe

`fibmalloc-core` ships `#![cfg_attr(not(test), no_std)]` - an allocator cannot depend on an allocator.
`unsafe_code` is `warn` at the crate root and the gate runs clippy with `-D warnings`, so a new `unsafe`
anywhere turns into a build failure. Phases 1 and 2 contain no `unsafe` at all: `config.rs`, `topology.rs`,
`tree.rs`, and `sync.rs` each compile to zero `unsafe fn` and zero `unsafe` blocks, and that is enforced by
the per-module allow list below rather than by the crate as a whole.

`unsafe` is permitted by module-level `#![allow(unsafe_code, reason = ...)]`, which keeps the signal for every
other module. Where it stands, counted as `unsafe fn` declarations and `unsafe { }` blocks, with comment and
doc-prose lines excluded so the count is of code:

| module | `unsafe fn` | `unsafe` blocks | why |
|---|---|---|---|
| `region.rs` | 3 | 12 | `mmap`/`munmap`/`mprotect` for address translation |
| `va.rs` | 2 | 9 | the same syscalls for the VA reservation |
| `runs.rs` | 0 | 3 | raw-pointer field access |
| `gate.rs` | 0 | 2 | `membarrier` |
| `mpsc.rs` | 6 | 11 | the plain-`usize` consumer cursor, which is the C++ data member |
| `arena.rs` | 10 | 151 | `NonNull` list surgery |

Separately from those counts, `mpsc.rs` carries one `unsafe impl` (the `Sync` claim for the ring) and no file
carries an `unsafe trait`. The table's method matters: the same grep without excluding prose reports different
numbers, because the documents discuss `unsafe` at length.

The claim that used to sit here, that every block has a `// SAFETY:` comment, is not true and has been replaced
by the measurement. Counting a block documented when the token appears within eight lines above it, all 37 blocks
outside `arena.rs` are documented, so those five files do meet the standard. In `arena.rs`, 109 of 151 blocks are,
leaving 42 that are not. Of those 42, 33 carry an ordinary comment in the three lines above rather than the
`SAFETY:` token, and the remaining 9 (`:1341`, `:1410`, `:5268`, `:5270`, `:5359`-`:5361`, `:5463`, `:5464`) have
no comment at all: they are single-field raw-pointer reads and writes inside the safe functions `prepare_window`
and `release`, where the interesting precondition is on the argument and is stated on the function. The window
matters: on strict adjacency only 29 of the 37 outside `arena.rs` read as documented, which is why it is stated
rather than assumed.
U8b is not what moved this either. Measured the same way at `5bf7237`, before U8b landed, `arena.rs` had 123
blocks, 83 documented and 40 undocumented; U8b added 25 blocks and 2 undocumented ones, so 23 of its 25 carry the
keyword. U9 added three more (`arena.rs:6119`, `:6127`, `:6174`), all with a `SAFETY:` line, so it moved the block
count to 151 and the documented count to 109 without adding to the 42 undocumented set. Whether to hold `arena.rs`
to the standard the other five files meet is an open question, not a claim this page should have been making.

`Owner<'g>` borrows the gate, so `&mut self` for owner-gated methods keeps interior mutability at zero and
forces foreign access through explicit raw-pointer discipline. That is upstream's semantics: the borrower
uses `Exclusive`, not `Owner`.
