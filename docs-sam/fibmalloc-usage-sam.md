# Using rs-fibmalloc

Written 2026-12-21 06:05, entry-point section rewritten 05:11Z. What works today, what it looks like, and what
you cannot use yet. Honest scope: this port offers both an **arena you drive explicitly** (`Arena`, `Heap`) and a
drop-in surface - `Allocator` implements `GlobalAlloc` and `fibmalloc-abi` exports the 13 C symbols as a
`cdylib`/`staticlib`. Both are verified by execution (installed-for-real, `LD_PRELOAD` interposition). "Drop-in
surface exists" is not "a product ships it": the open decisions in the parent workspace's `API-SPEC-sam.md` §3.2
are about which contract to adopt, and nothing in either repo installs the facade yet.

## The dependency contract

`fibmalloc-core` depends on `libc` and nothing else - verified, not asserted:

```sh
cargo tree -p fibmalloc-core    # must print libc and nothing else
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
left alone. To free from a *different* thread than the allocating arena, take a producer handle:

```rust
let remote = arena.remote_free_handle();   // RemoteFree<'a>: Send + Sync, borrows the arena
// On another thread: accepts only live blocks of this arena; false for null/foreign/full.
assert!(remote.free(ptr, len));
// Back on the owner: releases queued blocks and returns how many were drained.
let n = arena.reclaim_remote();            // Heap::reclaim_remote() is the same route
```

The producer queues into a bounded `MpscFreeQueue<64>` inbox with a second `MpscFreeQueue<64>` overflow ring
(at most 128 outstanding blocks; a further push returns `false`). `Arena::teardown` drains the remote path
first, so dropping the arena releases queued blocks before unmapping.

An arena hands its memory back when it goes out of scope: `Arena` implements `Drop`, which calls
`Arena::teardown` (windows, dedicated ranges, spare, standby, and idle descriptors). Explicit
`a.teardown()` is available too, and a later scope-exit drop on the same arena is inert.

## What works now, and where each surface stops short

| Want | Status |
|---|---|
| `malloc`/`free` replacement for a C program | works as an artifact: `fibmalloc-abi` builds a `cdylib`/`staticlib` exporting the 13 libc names, and `LD_PRELOAD` interposition is verified by test (`tests/abi_interpose_sam.rs`). Not wired into any shipped product, and the parent spec's D1 scope decision is still open. |
| `#[global_allocator]` for a Rust program | works: `Allocator` implements `GlobalAlloc` (`alloc`, `dealloc`, `realloc`, `alloc_zeroed`) and an installed-for-real test proves the process routes through it. The threading contract is a single process-wide arena behind a lock, not per-thread arenas. |
| `calloc` / `aligned_alloc` / `realloc` as free functions | all 13 are exported: `malloc`, `calloc`, `realloc`, `free`, `cfree`, the alignment five (`aligned_alloc`, `memalign`, `valloc`, `pvalloc`, `posix_memalign`), `malloc_usable_size`, `malloc_trim`, `mallopt`. Validation is per-entry, not blanket: the alignment family rejects non-power-of-two alignments (`aligned_alloc` also rejects a size that is not a multiple), `calloc` rejects an overflowing multiply, `posix_memalign` returns `EINVAL` below pointer alignment. Two entries are deliberately *not* full implementations of their C semantics: `malloc_trim` releases spare pages only, and `mallopt` returns 0 for every option because the port has no runtime tunables (the topology is compile-time). The Rust spellings are `Allocator::*` and `Heap::*`. |
| returning an arena's memory to the OS | works at `Arena` level (`Arena::teardown`, and `impl Drop for Arena` calling it on scope exit; `fibmalloc` re-exports `Arena`, so this is reachable from the facade). A `Heap` hands its memory back the same way, through its `arena: Arena` field - there is no separate `impl Drop for Heap`. As a free function `malloc_trim` releases *spare* pages only (it calls `Allocator::release_spare`) - it is not a teardown, and it cannot unmap the reservation of a live arena. |
| multithreaded arenas | `Arena`, `ArenaState`, and `Heap` are `!Send + !Sync` (single-owner); cross-thread *free* goes through `RemoteFree<'a>` (`Send + Sync`) obtained from `Arena::remote_free_handle`, with the owner draining through `Arena::reclaim_remote`/`Heap::reclaim_remote` or teardown (dashboard row 10, D3). `Allocator` is `Send + Sync` through the process-wide lock. |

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
`unsafe_code` is `warn` at the crate root (`fibmalloc-core/src/lib.rs`), so a new `unsafe` shows up as a
clippy warning; pass `-D warnings` to make it a build failure instead. Phases 1 and 2 contain no `unsafe` at
all: `config.rs`, `topology.rs`,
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

`Owner<'g>` borrows the upstream `__fib_gate`, so `&mut self` for owner-exclusive methods keeps interior mutability at zero and
forces foreign access through explicit raw-pointer discipline. That is upstream's semantics: the borrower
uses `Exclusive`, not `Owner`.
