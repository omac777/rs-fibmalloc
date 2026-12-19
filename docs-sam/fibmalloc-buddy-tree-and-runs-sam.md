# fibmalloc Fibonacci buddy tree and runs: read-only C++ map + proposed Rust types

Scope: `src/fib_tree.hpp` (294 lines), `src/fib_region.hpp` (158 lines), `src/fib_runs.hpp` (322 lines),
plus the operations those headers expose as used from `src/arena.hpp` (1565 lines).
Reference tree: `$JCODE_SCRATCH_DIR/fib-src-sam/fibmalloc`, upstream `github.com/rfgplk/fibmalloc`
(commit `a7d1b6729e15a4c63fd11ef734c67ac68e4c134a`, "Update README.md"). Read-only lane: no C++ build,
no Rust build, no tests run. Every number below is either quoted from a line or derived by the probe
scripts listed in the appendix, which recompute the `consteval` topology with plain Python.

Config assumptions, stated once because they change every constant:

| Macro | Value used here | Source |
|---|---|---|
| target profile | `config_amd64.hpp` (also the `#else` default for riscv64) | `config.hpp:29-35` |
| `__sheet_align_log2` | 21 (2 MiB) on 64-bit, 16 (64 KiB) on 32-bit | `config_fib.hpp:12-16` |
| `__system_pagesize` | `micron::page_size` = 4096 on the board. Corroborated two ways: `bits/__arch.hpp:123-128` gives 65536 only for arm64/wasm32 and 4096 otherwise, and `getconf PAGESIZE` on this board returns 4096 | `config_amd64.hpp:33`, `kmemory.hpp:17` |
| `__fib_guard` | 4096 (guard pages default on) | `config_fib.hpp:37-40`, `config_amd64.hpp:177-180` |
| `__fib_doctor` | false unless `ABCMALLOC_DOCTOR_HELP` | `config_fib.hpp:108-112` |
| `__default_redzone` | false unless `MICRON_ABC_REDZONE` | `config_amd64.hpp:228-232` |
| `__default_zero_on_free` / `poison_on_free` / `full_on_free` | false / false / false | `config_amd64.hpp:196-201, 220-223` |
| `__hdr_offset` | `sizeof(micron::simd::i256)` = 32, now **cross-verified**, not inferred: the upstream `static_assert` passes for `--target=x86_64-linux-gnu` (`__m256i`) and `--target=aarch64-linux-gnu` (`int32x4x2_t`). Unmeasurable on riscv64, because the native build dies earlier at `simd/types.hpp:14` with "no SIMD type backend matched" | `metadata.hpp:53`; evidence in `fibmalloc-micron-dependency-sam.md` §6 |
| `__class_small/medium/large/huge` | 512 / 4096 / 32768 / 262144 | `config_amd64.hpp:43-54` |
| `__va_reservation_size` / `__va_free_granules` | 256 GiB / 131072 | `config_fib.hpp:20-34` |
| `FIBMALLOC_RUN_BATCH`, `FIBMALLOC_SUBTREE_RECLAIM` | 0, 0 | `config_fib.hpp:56-61` |
| `FIBMALLOC_RUN_HINT_COUNT` | 256 | `config_fib.hpp:62-64` |

The "hardened" variant (`__fib_doctor` + `MICRON_ABC_REDZONE` + any of the on-free scrubs on) is
carried alongside as a second column where it changes a size.

---

## 1. Compile-time constants (`fib_tree.hpp:15-19`)

```
15  inline constexpr usize __fib_unit = 4096;
16  inline constexpr usize __fib_window_bytes = __sheet_align;
17  inline constexpr usize __fib_units = (__fib_window_bytes - __fib_guard) / __fib_unit;
18  inline constexpr u16 __fib_nil = 0;
19  static_assert(__fib_window_bytes > __fib_guard && __fib_units <= 512);
```

Evaluated: `__fib_unit = 4096`, `__fib_window_bytes = 2097152`, `__fib_units = 511`, `__fib_nil = 0`.

- Node ids are `u16`, `0` is the reserved nil/sentinel id, every real id is `1..=count`.
- `__fib_units <= 512` is what keeps `count <= 1023` inside `u16` and keeps the per-run slot arrays
  (`live[128]`, `dead[2]`, `vacant_bits[2]`) big enough, because no run exceeds 128 slots.
- 32-bit profile: `__fib_window_bytes = 65536`, `__fib_units = (65536-4096)/4096 = 15`.

## 2. `struct __fib_node` (`fib_tree.hpp:21-24`)

```
21  struct __fib_node {
22    u16 start, parent, child, sibling;
23    u8 rank;
24  };
```

| Field | Type | Offset | Line | Meaning |
|---|---|---|---|---|
| `start` | `u16` | 0 | 22 | first 4 KiB unit of the block inside the window |
| `parent` | `u16` | 2 | 22 | enclosing node id, `0` for a forest root |
| `child` | `u16` | 4 | 22 | left (rank-1) child id, `0` when `rank == 0` |
| `sibling` | `u16` | 6 | 22 | the other child of the same parent; `0` for forest roots |
| `rank` | `u8` | 8 | 23 | Fibonacci index; block spans `sizes[rank]` units |

`sizeof = 10`, `alignof = 2` (the 4 `u16` dominate; the trailing `u8` pads to the 2-byte alignment).
All five fields are POD; the whole array is a read-only compile-time table after `consteval`.

## 3. `struct __fib_shape` and the topology (`fib_tree.hpp:26-64`)

```
26  struct __fib_shape {
27    u16 sizes[16]{ 1, 2 };
28    u16 roots[16]{};
29    __fib_node nodes[2 * __fib_units + 1]{};
30    u16 count{}, root_count{};
31    u8 max_rank{};
```

Field map: `sizes@0` (32 B), `roots@32` (32 B), `nodes@64` (10230 B), `count@10294`, `root_count@10296`,
`max_rank@10298`; `sizeof(__fib_shape) = 10300`, `alignof = 2`.

**Independently confirmed by the phase 1 Rust port (2026-12-15).** These offsets were derived from a System-V
alignment model rather than a compiled binary, because upstream cannot build on riscv64. `FibShape` in
`fibmalloc-core/src/topology.rs` reproduces them from `#[repr(C)]` and the field types above. Two tests carry
the assertion: `shape_size_is_dominated_by_the_node_table` checks every `FibShape` offset plus
`size_of == 10300`, and `node_and_layout_sizes_are_pinned` checks `FibNode` (10) and `FibLayout` (70) with the
same offset-by-offset treatment. Both pass, which is a second derivation of the same numbers by a different
route. Two notes from doing it:

- `root_count` is `u16`, not `u8`, because `:30` declares `u16 count{}, root_count{};`. A Rust port that
  "tidies" it to `u8` silently changes `sizeof` from 10300 to **10298** and shifts nothing else (align stays 2,
  so `max_rank` moves from 10298 to 10297), which breaks the offsets a debugger reads. Measured directly with
  `rustc` on this toolchain, both variants. The port keeps `u16`. The same trap applies to `__fib_layout`,
  where one specifier covers `mask` and a naive reading gives 76 instead of 70.
- `__fib_layout` also reproduces exactly, including the odd packing (`roots@0..29`, `mask@30..31`,
  `heads@32..63`, `count@64`, `pages@66`, `max_rank@68`, `sizeof = 70`, `alignof = 2`), by declaring `mask`
  as `u16`. That is safe rather than a truncation risk because `:63` bounds ranks to 12, so only 13 of the 16
  bits are reachable; the port asserts it as a `const` check.

**The 70-byte stride is now checked against the linker's output, not just the struct.** `__fib_layouts[4]` being
280 bytes is only useful to the external inspector if the array is really four consecutive packed records, which
is a property of the emitted object rather than of the type definition. A unit test cannot observe it: within one
translation unit the compiler is free to merge duplicates of a `const` regardless of how it was declared. So
`fib-topology-sam` unpacks the built rlib and reads the section map of every codegen object inside it, asserting
exactly one `.rodata` section per table at its expected byte size (this replaces `check-topology-footprint-sam.sh`,
retired 2026-12-19). Measured on riscv64 with rustc 1.102.0-nightly (fb83c26bd), 2026-12-15:

| table | copies | bytes | expected |
|---|---|---|---|
| `TOPOLOGY` | 1 | 10300 | `sizeof(__fib_shape)` |
| `LAYOUTS` | 1 | 280 | 4 x 70, the inspector's stride |
| `RANKS` | 1 | 512 | `FIB_UNITS + 1` |
| `YIELDS` | 1 | 338 | 13 x 13 x 2 |

The `LAYOUTS` row is the one that guards the offset table in this document: if `FibLayout` ever changes size,
the stride silently stops matching what `inspect.hpp:123` publishes, and this check is what catches that at
gate time rather than at debugger time. The same table is the reason the four shipped arrays are `static`
rather than `const` in the port - a `const` item is inlined at every use site, which for a 10,300-byte shape
would multiply read-only data and pollute the cache of a real allocator.

`sizes` is the Fibonacci sequence starting 1, 2 (`:50`), so `sizes[r]` is the unit count of a rank-`r`
block: `1 2 3 5 8 13 21 34 55 89 144 233 377 610 987 1597`.

### `build` (`fib_tree.hpp:33-46`) - pre-order forest construction

```
33    consteval u16
34    build(u16 start, u8 rank, u16 parent)
35    {
36      const u16 id = ++count;
37      nodes[id] = { start, parent, 0, 0, rank };
38      if ( rank != 0 ) {
39        const auto left = build(start, rank - 1, id);
40        const auto right = build(start + sizes[rank - 1], rank == 1 ? 0 : rank - 2, id);
41        nodes[id].child = left;
42        nodes[left].sibling = right;
43        nodes[right].sibling = left;
44      }
45      return id;
46    }
```

Exact facts:

- Pre-order numbering: a node gets its id before its children (`:36`), so ids inside a subtree form a
  contiguous ascending range. That is what makes `child == id + 1` (`:79`) and `__fib_right` (`:68-72`)
  legal without a stored right-child field.
- A rank-`r` node splits into ranks `(r-1, r-2)`, not into equal halves; `sizes[r-1] + sizes[r-2] == sizes[r]`
  keeps the address span exact (`:40`).
- Special case at `r == 1`: `sizes[-1]` does not exist, so the right child is forced to rank `0`
  (`rank == 1 ? 0 : rank - 2`, `:40`). Splitting rank 1 yields two rank-0 blocks of one unit each,
  i.e. the only place where a node has two children of equal rank.
- `sibling` is mutual between the two children (`:42-43`) and stays `0` for forest roots (`:37`).
  The coalescing loop in `__fib_tree::release` depends on reading the sibling of *any* node, including
  the child of a root; the roots' own `sibling == 0` is deliberately what stops coalescing at the top
  (see `:270-274`).
- `child` is `0` exactly for rank-0 leaves.

### `__fib_shape()` ctor (`fib_tree.hpp:48-58`) - greedy partition of 511 units

```
48    consteval __fib_shape()
49    {
50      for ( u8 i = 2; i < 16; ++i ) sizes[i] = sizes[i - 1] + sizes[i - 2];
51      u16 at = 0;
52      for ( int i = 15; i >= 0; --i ) {
53        if ( sizes[i] > __fib_units - at ) continue;
54        if ( !root_count ) max_rank = i;
55        roots[root_count++] = build(at, i, 0);
56        at += sizes[i];
57      }
58    }
```

Descending first-fit over Fibonacci sizes fills exactly 511 units. Measured result (probe 1):

| root i | node id | `start` | rank | units | nodes in subtree | `2*units-1` |
|---|---|---|---|---|---|---|
| 0 | 1 | 0 | 12 | 377 | 753 | 753 |
| 1 | 754 | 377 | 9 | 89 | 177 | 177 |
| 2 | 931 | 466 | 7 | 34 | 67 | 67 |
| 3 | 998 | 500 | 4 | 8 | 15 | 15 |
| 4 | 1013 | 508 | 2 | 3 | 5 | 5 |

`count = 1017`, `root_count = 5`, `max_rank = 12`, largest id used `1017` out of capacity `1022`
(index 0 is nil, `1018..1022` are unused and permanently zero).

Node count identity used at `:62`: a rank-`r` subtree has `2*sizes[r] - 1` nodes. Proof sketch: with
`N(r) = 1 + N(r-1) + N(r-2)` and `N(0) = N(-1) = 1`, `N(r) = sizes[r+2] - 1 = 2*sizes[r] - 1`.
Hence `count = sum(2*sizes - 1) = 2*511 - 5`.

```
61  inline constexpr __fib_shape __fib_topology{};
62  static_assert(__fib_topology.count == 2 * __fib_units - __fib_topology.root_count);
63  static_assert(__fib_topology.max_rank <= 12);
64  inline constexpr usize __fib_rank_count = __fib_topology.max_rank + 1;
```

`__fib_rank_count = 13` (ranks 0..=12). `__fib_topology` is `inline constexpr`, so it lands in
`.rodata`/`.data.rel.ro` as a 10300-byte global table; `inspect.hpp:123` publishes its address to the
debugger through the `.micron.fibmalloc.roots` section (`inspect.hpp:122-123`), and its `count` is
published as `node_count` (`:54`).

## 4. `__fib_right` and the pre-order assert (`fib_tree.hpp:66-83`)

```
66  // a full subtree of n pages has 2n minus 1 nodes
67  // preorder lets us skip the left subtree in one step
68  inline constexpr u16
69  __fib_right(u16 id, unsigned rank) noexcept
70  {
71    return id + 2 * __fib_topology.sizes[rank - 1];
72  }
```

Bit/arithmetic trick: the right child id equals `id + (nodes in left subtree) + 1` = `id + 2*sizes[rank-1] - 1 + 1`.
Requires `rank >= 1`; the only caller (`take`) guarantees it because the loop runs only while
`source != rank` with `source >= rank >= 0`, so `source >= 1`.

```
74  static_assert([] {
75    for ( u16 id = 1; id <= __fib_topology.count; ++id ) {
76      const auto &node = __fib_topology.nodes[id];
77      if ( !node.rank ) continue;
78      const auto right = __fib_right(id, node.rank);
79      if ( node.child != id + 1 || __fib_topology.nodes[node.child].sibling != right || __fib_topology.nodes[right].sibling != node.child )
80        return false;
81    }
82    return true;
83  }());
```

This is the soundness certificate for replacing stored child pointers with arithmetic: every non-leaf
satisfies `child == id+1`, `nodes[child].sibling == right(id, rank)`, `nodes[right].sibling == child`.
Verified for all 1017 nodes by probe 1.

## 5. `struct __fib_layout` - per-shape prefix (`fib_tree.hpp:85-116`)

```
85  // use a prefix of the same tree for the smaller startup windows
86  struct __fib_layout {
87    // fit the rank index into the unused root slots
88    // NOTE: the inspector depends on the offsets and stride of this layout
89    u16 roots[15]{}, mask{}, heads[16]{}, count{}, pages{};
90    u8 max_rank{};
```

Offset table (`sizeof = 70`, `alignof = 2`): `roots@0..29`, **`mask@30..31`**, `heads@32..63`,
`count@64`, `pages@66`, `max_rank@68`, tail padding `69`. The whole array
`__fib_layouts[4]` is 280 bytes.

The trick in `:87-89`: `roots` needs at most 5 entries (only 5 forest roots exist) but 15 slots are
declared, so `mask` is packed into the otherwise-unused tail of `roots` instead of starting a new
aligned group. All four of `mask`, `count`, `pages` and the `roots` elements share the single `u16`
type specifier of `:89`, so `mask` is a `u16` (not a `u32`) and no field needs 4-byte alignment; the
struct ends up 70 bytes with `max_rank` as the only `u8`. It costs no extra bytes over the 5 real
roots and gives the external inspector a fixed stride: the descriptor publishes the `__fib_layouts`
address (`inspect.hpp:123`, in the `.micron.fibmalloc.roots` section) so the debugger must know the
70-byte element size. `off_layout` (`inspect.hpp:27`, built at `:68`) is a different thing - it is
`__builtin_offsetof(__fib_window, layout)`, i.e. the shape-index field at 149544.

```
92    consteval void
93    cover(u16 id)
94    {
95      const auto node = __fib_topology.nodes[id];
96      if ( node.start >= pages ) return;
97      if ( node.start + __fib_topology.sizes[node.rank] <= pages ) {
98        roots[count++] = id;
99        heads[node.rank] = id;
100       mask |= 1u << node.rank;
101       if ( node.rank > max_rank ) max_rank = node.rank;
102       return;
103     }
104     cover(node.child);
105     cover(__fib_topology.nodes[node.child].sibling);
106   }
```

`cover` walks the forest and stops descending at the first node fully inside the prefix (`:97`). It
records that node as an initial free-list root (`:98`), its rank head (`:99`), and rank bit (`:100`).
Because it descends left then right, `roots[0..count]` comes out in ascending `start` order and forms
an exact tiling of `0..pages` (asserted at `:120-132`). Rank heads are unique per rank because the
tiling never repeats a Fibonacci size (greedy Zeckendorf-style partition).

```
108   consteval __fib_layout(usize bytes)
109   {
110     const usize native_window = micron::min(__fib_window_bytes, micron::max(bytes, __system_pagesize * 2));
111     pages = (native_window - __fib_guard) / __fib_unit;
112     for ( unsigned i = 0; i < __fib_topology.root_count; ++i ) cover(__fib_topology.roots[i]);
113   }
114 };
115
116 inline constexpr __fib_layout __fib_layouts[]{ 65536, 262144, 1048576, __fib_window_bytes };
```

`pages` is clamped into `[2*pagesize, sheet_align]` then guard-stripped, so the four shapes are
15 / 63 / 255 / 511 usable units. The `max(bytes, 8192)` floor guarantees at least 1 unit after the
guard even for a pathological tiny request.

Measured layout table (probe 1, all four pass the assert at `:120`):

| shape | request bytes | `pages` | `count` | `popcount(mask)` | `max_rank` | roots (id, start, rank, units) | `mask` |
|---|---|---|---|---|---|---|---|
| 0 | 65536 | 15 | 2 | 2 | 5 | (8,0,5,13) (36,13,1,2) | `0x22` |
| 1 | 262144 | 63 | 2 | 2 | 8 | (5,0,8,55) (117,55,4,8) | `0x110` |
| 2 | 1048576 | 255 | 3 | 3 | 11 | (2,0,11,233) (471,233,6,21) (517,254,0,1) | `0x841` |
| 3 | 2097152 | 511 | 5 | 5 | 12 | (1,0,12,377) (754,377,9,89) (931,466,7,34) (998,500,4,8) (1013,508,2,3) | `0x1294` |

`heads[]` per shape, exactly as `init` will copy it:

- shape 0: `heads[1] = 36`, `heads[5] = 8`
- shape 1: `heads[4] = 117`, `heads[8] = 5`
- shape 2: `heads[0] = 517`, `heads[6] = 471`, `heads[11] = 2`
- shape 3: `heads[2] = 1013`, `heads[4] = 998`, `heads[7] = 931`, `heads[9] = 754`, `heads[12] = 1`

```
118 // greedy splitting gives us at most one root per rank
119 // the initial free lists therefore need no links
120 static_assert([] {
121   for ( const auto &layout : __fib_layouts ) {
122     if ( micron::popcount(layout.mask) != layout.count ) return false;
123     unsigned covered = 0;
124     for ( unsigned i = 0; i < layout.count; ++i ) {
125       const auto &root = __fib_topology.nodes[layout.roots[i]];
126       if ( root.start != covered ) return false;
127       covered += __fib_topology.sizes[root.rank];
128     }
129     if ( covered != layout.pages ) return false;
130   }
131   return true;
132 }());
```

Three guarantees from one assert: (a) one head per rank, so the initial lists are single-element and
`links[]` may stay zeroed (`:119`); (b) the roots tile the prefix with no gap; (c) they end exactly at
`pages`. The Rust port must reproduce this as a `const`-time test.

## 6. `__fib_yields` (`fib_tree.hpp:134-145`)

```
134 // number of grants at each rank after splitting a single root
135 inline constexpr auto __fib_yields = [] {
136   struct table {
137     u16 entries[__fib_rank_count][__fib_rank_count]{};
138   } result;
139   for ( unsigned root = 0; root <= __fib_topology.max_rank; ++root ) {
140     result.entries[root][root] = 1;
141     for ( unsigned target = 0; target < root; ++target )
142       result.entries[root][target] = result.entries[root - 1][target] + result.entries[root == 1 ? 0 : root - 2][target];
143   }
144   return result;
145 }();
```

`entries[r][t]` = number of rank-`t` blocks obtainable from one untouched rank-`r` block by optimal
splitting. Row-major, `13*13*2 = 338` bytes, `alignof 2`. Diagonal is 1 (`:140`); the recurrence mirrors
the split `(r-1, r-2)` (`:142`), with the `r == 1` clamp matching the rank-1 special case at `:40`.
Note the table is *only* a supply estimate for prefetch pacing (`arena.hpp:357`); it is not used by
`take`, which walks the real tree.

Full table (probe 1), rows = source rank, columns = target rank 0..12:

```
 0 [1,  0,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,  0]
 1 [2,  1,   0,   0,   0,   0,   0,   0,   0,   0,   0,   0,  0]
 2 [3,  1,   1,   0,   0,   0,   0,   0,   0,   0,   0,   0,  0]
 3 [5,  2,   1,   1,   0,   0,   0,   0,   0,   0,   0,   0,  0]
 4 [8,  3,   2,   1,   1,   0,   0,   0,   0,   0,   0,   0,  0]
 5 [13, 5,   3,   2,   1,   1,   0,   0,   0,   0,   0,   0,  0]
 6 [21, 8,   5,   3,   2,   1,   1,   0,   0,   0,   0,   0,  0]
 7 [34, 13,  8,   5,   3,   2,   1,   1,   0,   0,   0,   0,  0]
 8 [55, 21,  13,  8,   5,   3,   2,   1,   1,   0,   0,   0,  0]
 9 [89, 34,  21,  13,  8,   5,   3,   2,   1,   1,   0,   0,  0]
10 [144, 55, 34,  21,  13,  8,   5,   3,   2,   1,   1,   0,  0]
11 [233, 89, 55,  34,  21,  13,  8,   5,   3,   2,   1,   1,  0]
12 [377,144, 89,  55,  34,  21,  13,  8,   5,   3,   2,   1,  1]
```

Column 0 is the Fibonacci sequence itself, as it must be.

**Clarified by the phase 1 Rust port.** `entries[r][t]` counts the rank-`t` **nodes inside a rank-`r`
subtree**, which is what the upstream comment at `:134` says ("number of grants at each rank after splitting a
single root"). Read that way the row sum is the subtree node count `2*sizes[r] - 1`, so rows sum to
`1, 3, 5, 9, 15, 25, 41, 67, 109, 177, 287, 465, 753` for ranks 0..12, not to `sizes[r]`. Note this is not a
doubling sequence past rank 4: rank 5 is 25, not 27. It does **not** conserve byte span: `sum_t entries[r][t] * sizes[t]` overstates
`sizes[r]` because a node and its descendants are both counted. A greedy split of one block yields a *partition*
of these nodes, never all of them, which is why the table is only an upper-bound supply estimate for prefetch
pacing. Verified by `yields_rows_match_subtree_node_counts` in
`fibmalloc-core/src/topology_test.rs`, which checks the row-sum identity for every rank and column 0 against
`sizes`.

## 7. `struct __fib_tree` - the runtime free lists (`fib_tree.hpp:147-280`)

```
147 struct __fib_tree {
148   struct link {
149     u16 next, prev;
150   };                                    // sizeof 4, align 2
152   link links[2 * __fib_units + 1]{};   // 4092 B @0
153   u16 heads[16]{};                     //   32 B @4092
154   u16 mask{};                          //    2 B @4124
156   enum : u8 { inactive, available, split, occupied };   // declares no member
158   u8 state[2 * __fib_units + 1]{};     // 1023 B @4126  (unaligned on purpose)
159   usize *inventory{};                   //    8 B @5152  (5149..5151 padding)
160 };                                     // sizeof = 5160, alignof = 8
```

| Member | Type | Offset | Size | Line | Notes |
|---|---|---|---|---|---|
| `links` | `link[1023]` | 0 | 4092 | 152 | intrusive DL list per node id; index 0 unused but allocated |
| `heads` | `u16[16]` | 4092 | 32 | 153 | one list head per rank; only `0..=__fib_topology.max_rank` used |
| `mask` | `u16` | 4124 | 2 | 154 | bit `r` set iff list `r` is non-empty; every read promotes to `unsigned` |
| `state` | `u8[1023]` | 4126 | 1023 | 158 | 4-valued; `inactive` is the zero state; starts unaligned at an odd offset |
| `inventory` | `usize*` | 5152 | 8 | 159 | borrowed counter array owned by the arena, or null |

Two details that are easy to get wrong when transcribing: `mask` is a `u16`, not a `u32`, because the
member declarators in `:153-154` share the `u16` type specifier, and the enumerator declaration at
`:156` introduces no data member, so `state` begins immediately at 4126. `inspect.hpp:72-74` publishes
`__builtin_offsetof(__fib_tree, heads / mask / state)` (4092, 4124, 4126) for exactly this reason, and
`:69-71` publishes `off_tree` = 264 plus `off_first_unit`/`off_runs` inside the window.

`enum : u8 { inactive = 0, available = 1, split = 2, occupied = 3 }` (`:156`). `inactive` doubles as
"node does not exist in this prefix" because the whole struct is zero-initialised (`:220-221`).

Move/copy are all deleted (`:161-165`), so a tree only ever lives at a fixed address inside its
window; that is what lets `links` store ids rather than pointers.

### 7.1 `track` (`fib_tree.hpp:167-179`)

```
167   void
168   track(usize *bins) noexcept
169   {
170     if ( bins == inventory ) return;
171     for ( unsigned bits = mask; bits; bits &= bits - 1 ) {
172       const auto rank = micron::countr_zero(bits);
173       usize count = 0;
174       for ( auto id = heads[rank]; id; id = links[id].next ) ++count;
175       if ( inventory ) inventory[rank] -= count;
176       if ( bins ) bins[rank] += count;
177     }
178     inventory = bins;
179   }
```

Re-points the accounting target. Walks each non-empty list with the isolate-lowest-bit idiom
(`bits &= bits - 1`, `:171`) and counts nodes (`:174`), then moves that count from the old bins to the
new. Loop invariant: `count` equals the length of `heads[rank]`'s chain at call time; the delta
applied to old and new bins is identical, so `inventory[r]` always equals the number of available
nodes of rank `r` across all trees pointing at those bins. Cost is O(free nodes), which is why it is
only called on ownership change (`arena.hpp:194` after `init`, `arena.hpp:371` before dropping).
Both decrements are guarded by null checks (`:175-176`), so `nullptr` means "untracked" in either
direction; `track(nullptr)` is the detach used by `untrack_window`.

### 7.2 `insert` / `remove_head` / `erase_buddy` (`fib_tree.hpp:181-217`, private)

```
182   [[gnu::always_inline]] void
183   insert(u16 id, unsigned rank) noexcept
184   {
185     const u16 next = heads[rank];
186     links[id] = { next, 0 };
187     if ( next ) links[next].prev = id;
188     heads[rank] = id;
189     mask |= 1u << rank;
190     if ( inventory ) ++inventory[rank];
191     state[id] = available;
192   }
```

Push-front into a DL list with a `0`-terminated head (`:186-188`). `prev == 0` means "I am the head",
which is how `erase_buddy` distinguishes the two cases without a back-pointer to the head slot.
Invariant after `insert`: `heads[rank] == id`, `links[id] == {old_head, 0}`, `mask` bit set,
`state[id] == available`, `inventory[rank]` incremented by exactly one.

```
194   [[gnu::always_inline]] void
195   remove_head(unsigned rank, u16 next) noexcept
196   {
197     heads[rank] = next;
198     if ( next )
199       links[next].prev = 0;
200     else
201       mask &= ~(1u << rank);
202     if ( inventory ) --inventory[rank];
203   }
```

Pops the head and repairs the new head's `prev` (`:199`) or clears the rank bit (`:201`).

```
205   [[gnu::always_inline]] void
206   erase_buddy(u16 id) noexcept
207   {
208     const auto [next, prev] = links[id];
209     const unsigned rank = __fib_topology.nodes[id].rank;
210     if ( prev ) {
211       links[prev].next = next;
212       if ( next ) links[next].prev = prev;
213       if ( inventory ) --inventory[rank];
214     } else
215       remove_head(rank, next);
216     state[id] = inactive;
217   }
```

O(1) arbitrary removal, only ever called on a *known available* node (the buddy), which is why no
membership check is needed. Rank is read from the immutable topology, never from the list (`:209`).
Structured binding on the `link` (`:208`) is the only C++20-ism in the file besides `consteval`.

### 7.3 `init` (`fib_tree.hpp:219-237`)

```
219 public:
220   // NOTE: the tree must already be zeroed
221   // sse2 and neon copy the rank index in two loads
222   void
223   init(unsigned shape = 3) noexcept
224   {
225     const auto &layout = __fib_layouts[shape];
226 #if ABC_FIB_SIMD
227     micron::memcpy(heads, layout.heads, sizeof(heads) / sizeof(*heads));
228 #else
229     for ( unsigned i = 0; i < __fib_rank_count; ++i ) heads[i] = layout.heads[i];
230 #endif
231     mask = layout.mask;
232     for ( unsigned bits = mask; bits; bits &= bits - 1 ) {
233       const auto rank = micron::countr_zero(bits);
234       state[heads[rank]] = available;
235       if ( inventory ) ++inventory[rank];
236     }
237   }
```

Facts and traps:

- `ABC_FIB_SIMD` is `1` only when micron finds SSE2 or NEON (`config_fib.hpp:120-125`), so on this
  RISC-V target it is `0` and the scalar `__fib_rank_count`-element loop at `:229` is the live path;
  the `memcpy` at `:227` is dead code there. A Rust port does not need the SIMD branch at all, but it
  must keep the 16-entry `heads` array so the layout table stays identical.
- `shape` is an index into a 4-element array with no bounds check; `arena.hpp` stores it as
  `w->layout` and only ever passes 0..3 (`arena.hpp:147-148`, and `arena.hpp:182`).
- The SIMD branch copies `sizeof(heads)/sizeof(*heads) = 16` **elements**, i.e. 32 bytes (`:227`). The
  scalar branch copies only `__fib_rank_count = 13` elements (`:229`). They agree because
  `layout.heads[max_rank+1..15]` is always zero, so the extra bytes are no-ops on a zeroed tree.
  Precondition at `:220` is load-bearing: `links`, `state` and the unused heads must already be 0.
- `mask` is assigned wholesale (`:231`), not OR-ed, so `init` on a live tree would corrupt it. The
  only caller is `prepare_window` right after the placement-new zeroing at `arena.hpp:142`/`:144` (init call is `arena.hpp:182` and `spare` reuse at `:156-159` bypasses it, which is safe only because `:142` re-zeroes).
- No `links` are written: the initial lists have length 1 (`:119`), so `{next=0, prev=0}` from zeroing
  is already correct.
- `inventory` is normally null at this point (`arena.hpp:194` calls `track` afterwards), so the
  `++inventory[rank]` at `:235` is the "not yet accounted" path.
- The `spare` fast path (`arena.hpp:156-159`) re-uses a recycled region and still reaches `init`,
  because `arena.hpp:142` placement-news the whole window to zero first. That two-step (`new (w)
  __fib_window{}` and then maybe overwriting the region subobject) is what makes the zeroed-tree
  precondition at `:220` hold on every call; a Rust port must not fold the two steps together.

### 7.4 `take` - find and split (`fib_tree.hpp:239-263`)

```
239   [[gnu::always_inline, gnu::flatten]] u16
240   take(u8 rank) noexcept
241   {
242     if ( rank > __fib_topology.max_rank ) [[unlikely]]
243       return __fib_nil;
244     const unsigned eligible = mask & (~0u << rank);
245     if ( !eligible ) return __fib_nil;
246     unsigned source = micron::countr_zero(eligible);
247     u16 id = heads[source];
248     remove_head(source, links[id].next);
249
250     while ( source != rank ) {
251       state[id] = split;
252       const u16 left = id + 1, right = __fib_right(id, source);
253       const unsigned left_rank = source - 1;
254       const unsigned right_rank = source == 1 ? 0 : source - 2;
255       // take the smaller child first including the right leaf at rank one
256       const bool go_right = right_rank >= rank;
257       insert(go_right ? left : right, go_right ? left_rank : right_rank);
258       id = go_right ? right : left;
259       source = go_right ? right_rank : left_rank;
260     }
261     state[id] = occupied;
262     return id;
263   }
```

Step by step:

1. `:242-243` reject ranks above `max_rank` (12); the callers obtain `rank` from `__fib_ranks` so this
   is a defensive bound, not a normal path.
2. `:244` `mask & (~0u << rank)` = "ranks I can serve from", i.e. bits `rank..15`. `~0u` is `unsigned`
   (32-bit) so the shift is well defined for `rank <= 12`.
3. `:246` `countr_zero` picks the **smallest** eligible rank - best-fit, so larger blocks are preserved.
4. `:248` pop the head unconditionally: `mask` bit set implies `heads[source] != 0`, so `id` is never
   nil here.
5. Split loop invariant (`:250-260`): at the top of each iteration `id` is a node of rank `source >=
   rank` that is not on any list, and all previously yielded buddies are on their rank lists with
   `state == available`. Each iteration marks the *interior* node `split`, materialises both children
   arithmetically, publishes only the *untaken* child, and descends into the taken one.
6. `:252` `left = id + 1` is pre-order; `right` uses `__fib_right`.
7. `:254` re-derives the rank-1 special case exactly as `build` did at `:40` - the two sites must stay
   in sync, and that duplication is a port hazard worth a comment in Rust.
8. `:256` `go_right = right_rank >= rank`: the *smaller* child (rank-2) is followed only when it can
   still serve the request; otherwise the left (rank-1) child is kept as the returned block and the
   right (smaller) child is parked. At `source == 1, rank == 0` this prefers the right leaf, matching
   the comment at `:255`.
9. Termination: `source` strictly decreases each iteration (`left_rank = source-1`, `right_rank <=
   source-2`), and both are `>= rank` by construction, so the loop runs at most `12` times and always
   ends with `source == rank`.
10. `:261` only the returned node becomes `occupied`; the interior chain stays `split`, which is what
    `reclaim_subtree` later tests (`arena.hpp:258, 263`).

Postcondition: the returned `id` satisfies `state[id] == occupied`, `nodes[id].rank == rank`, and the
multiset of `available` blocks plus `occupied`/`split` interiors covers each original block exactly.
Probe 2 exercised 400 randomised interleavings per shape (300 operations each) and found no grant
outside `pages`, no lost units, and full recovery to the initial `mask` after draining.

### 7.5 `release` - coalesce upward (`fib_tree.hpp:265-279`)

```
265   [[gnu::always_inline, gnu::flatten]] void
266   release(u16 id) noexcept
267   {
268     for ( ;; ) {
269       const auto &node = __fib_topology.nodes[id];
270       // leave the sentinel and siblings beyond the prefix inactive
271       if ( state[node.sibling] != available ) {
272         insert(id, node.rank);
273         return;
274       }
275       erase_buddy(node.sibling);
276       state[id] = inactive;
277       id = node.parent;
278     }
279   }
```

- Entry state: `id` is `occupied` (normal path) or `split` (subtree reclaim, `arena.hpp:421` after
  `release_run` on interior nodes) and not on any list.
- Loop invariant: each iteration consumes exactly the block `id` and, if coalescing happens, leaves
  its `split` parent as the new candidate; total free units are unchanged either way.
- `:271` reads `state[0]` for the five forest roots (`sibling == 0`: ids 1, 754, 931, 998, 1013),
  which is permanently `inactive` because index 0 is never inserted. That single sentinel check stops
  coalescing at the top of each tree, so no explicit "is root" test is needed. The "siblings beyond the
  prefix" half of the `:270` comment covers the layout roots of the smaller shapes, whose siblings are
  real node ids whose `start` is outside the prefix: in shape 0 (`pages = 15`) the prefix root is node
  36 (rank 1, `start = 13`) with sibling 39 at `start = 15`; in shape 2 (`pages = 255`) node 517
  (rank 0, `start = 254`) has sibling 518 at `start = 255`. Those siblings are never inserted, so
  coalescing stops at the prefix boundary instead of climbing into the unused remainder.
- `:276` marks the *freed* child inactive while its buddy is being erased; the parent then becomes a
  new candidate, and if the loop exits, `insert(id, rank)` re-lists at the highest coalesced rank.
- Termination: `id` strictly moves up the tree, and roots have `sibling == 0 != available`, so the
  loop ends within `max_rank + 1` iterations.
- The only out-of-band reads are `state[0]` (from `:271` on a forest root) and, in `__fib_layout::cover`
  at `fib_tree.hpp:105`, `nodes[node.child].sibling` for a non-leaf. Both index 0 and the unused tail
  ids `1018..1022` are permanently zero, so every phantom read is defined. The maximum value any
  `sibling` field holds is `count` (measured 1017), so the arrays are never indexed above their built
  region even though they are 1023 long.
- `release` never touches `pages_in_use`/`free_pages`; that is the caller's job (`arena.hpp:422-428`).

### 7.6 `__fib_ranks` - size to rank (`fib_tree.hpp:282-292`)

```
282 inline constexpr auto __fib_ranks = [] {
283   struct table {
284     u8 entries[__fib_units + 1]{};
285   } result;
286   u8 rank = 0;
287   for ( usize n = 1; n <= __fib_units; ++n ) {
288     if ( n > __fib_topology.sizes[rank] ) ++rank;
289     result.entries[n] = rank;
290   }
291   return result;
292 }();
```

`entries[n]` = smallest rank whose block covers `n` units, i.e. an upper_bound table over `sizes`,
monotone non-decreasing, `entries[0] == 0` unused. `sizeof = 512`. The specification is
`sizes[entries[n]-1] < n <= sizes[entries[n]]`, with rank 0 covering only `n == 1`. An earlier revision of
this document claimed probe 1 had verified that with zero violations while publishing the table below, but the
table contradicted it, so that claim was not a measurement. It is now verified by the Rust port. Selected values:

**Corrected 2026-12-15 by the phase 1 Rust port.** The left half of this table was wrong and contradicted
the specification printed three lines above it: `3..4 -> 2` fails at n=4 and `5..7 -> 3` fails at n=7, as do
the upper bounds of the ranges for ranks 4, 5 and 6. A rank covers the half-open interval
`(sizes[r-1], sizes[r]]`, so rank 3 starts at 4, not 5. The old rows used doubling ranges instead of
Fibonacci ranges, which coincide at the bottom and drift apart above n=3.

| units `n` | rank | | units `n` | rank |
|---|---|---|---|---|
| 1 | 0 | | 34 | 7 |
| 2 | 1 | | 35..55 | 8 |
| 3 | 2 | | 56..89 | 9 |
| 4..5 | 3 | | 90..144 | 10 |
| 6..8 | 4 | | 145..233 | 11 |
| 9..13 | 5 | | 234..377 | 12 |
| 14..21 | 6 | | 378..511 | 13 (out of range: callers clamp, see below) |
| 22..33 | 7 | | | |

That interval property holds exactly for every `n` in `1..=377`, with zero violations: `n=5` is rank 3 because
`sizes[2] = 3 < 5 <= sizes[3] = 5`, and `n=6` is rank 4 because `5 < 6`. The corrected rows are generated from
the recurrence at `:288` and cross-checked against an independent reimplementation in
`fibmalloc-core/src/topology_test.rs` (`rank_table_matches_a_reimplementation_of_the_upstream_recurrence`,
all 377 in-range values) plus `rank_table_is_a_true_upper_bound_and_monotone`, which re-derives the interval
property per `n` rather than only at the boundaries.

`rank` can reach 13 inside the loop (`:288` increments without a bound check) but only for `n > 377`;
no caller asks for those. `arena.hpp:438` clamps `pages` to `sizes[max_rank] = 377` before indexing,
and `arena.hpp:692, 837, 981` index with `(n + diag + 4095)/4096` where `n <= __fib_direct_limit =
262144 = 64 units`. A Rust port should either bound the table or add a debug assert, because the C++
relies on caller-side clamping.

## 8. `fib_region.hpp` - address to region translation

### 8.1 `struct __fib_region` (`fib_region.hpp:16-21`)

```
16  struct __fib_region {
17    __arena *owner{};
18    byte *base{};
19    usize bytes{}, reservation{};
20    bool direct{}, frozen{}, outside{};
21  };
```

`owner@0`, `base@8`, `bytes@16`, `reservation@24`, `direct@32`, `frozen@33`, `outside@34`;
`sizeof = 40`, `alignof = 8`. 32-bit: `owner@0 base@4 bytes@8 reservation@12 direct@16 frozen@17
outside@18`, `sizeof = 20`, `alignof = 4`.

| Field | Meaning | Evidence |
|---|---|---|
| `owner` | owning `__arena`, used as the provenance check | `arena.hpp` `range->owner != this`; `inspect.hpp:66` builds `off_owner` |
| `base` | first usable byte, 2 MiB-aligned | `__fib_back` `:125-136` |
| `bytes` | usable (mapped RW) length; equals `layout.pages * 4096` for windows | `__fib_publish:79` uses `reservation`; lookup `:116` uses `bytes` |
| `reservation` | full VA span including both guards | `:125-145` |
| `direct` | region is a `__fib_direct`, not a window | `run_at`/`extent` dispatch `arena.hpp:666-686` |
| `frozen` | `mprotect(PROT_READ)`; releases are not re-accounted | `arena.hpp:280, 401-430, 664` |
| `outside` | VA lies outside the arena pool reservation, so it lives in the radix | `:128-137` |

`__fib_regions[__va_free_granules]` (`:23`) is the flat lookup table: 256 GiB / 2 MiB = **131072
pointers = 1 MiB** of zero-initialised global array, indexed by `(addr - __va_base) >> 21`.

### 8.2 `__fib_map` / `__fib_unmap` (`:25-36`)

Thin `mmap(nullptr, len, prot, MAP_PRIVATE|MAP_ANONYMOUS, -1, 0)` wrappers that map an error return to
`nullptr` (`:29`). Rust: one `libc::mmap` wrapper returning `Option<NonNull<u8>>`; no `unsafe` beyond
the FFI call.

### 8.3 `struct __fib_radix` and the outside-VA index (`:38-48`)

```
38  // one radix entry can cover a whole aligned subtree outside the reservation
39  // WARNING: readers walk the directory without a lock so keep its pages mapped
40  struct __fib_radix {
41    uintptr_t entry[256]{};
42    __fib_radix *child[256]{};
43  };
```

`entry@0` (2048 B), `child@2048` (2048 B on 64-bit), `sizeof = 4096`, `alignof = 8`. Exactly one page
per node on 64-bit, two pages on 32-bit (4096 vs 3072 bytes: `entry` still 2048, `child` 1024).
`__fib_outside_root` is a single static node (`:45`) and `__fib_radix_lock` an `atomic_flag` (`:46`)
guarding all writers; readers are wait-free (`:96-101`).

```
47  inline constexpr unsigned __fib_top_shift = ((sizeof(uintptr_t) * 8 - __sheet_align_log2 - 1) / 8) * 8;
```

Floor-rounding of available key bits into whole 8-bit levels: 64-bit gives `((64-21-1)/8)*8 = 40`, so
the key `(addr >> 21)` is indexed with shifts `40, 32, 24, 16, 8, 0` - six levels, covering `2^61`
bytes of key space (the whole 64-bit VA space shifted by 21 needs 43 bits, so 6 levels = 48 bits is
enough). 32-bit: `((32-16-1)/8)*8 = 8`, two levels.

Entry encoding (`:58, 87-88, 99`): bit 0 is a tag. `entry & 1` means "leaf holding `region | 1`";
otherwise it is a pointer to the next level (`:100`). `0` means empty. Leaves are tagged because a
`__fib_region*` is at least 2-byte aligned, and the tag survives the whole publish path via
`reinterpret_cast<uintptr_t>(&range) | 1u`.

#### `__fib_index_range` (`:49-73`) - range publish/withdraw

```
50  __fib_index_range(__fib_radix &dir, unsigned shift, uintptr_t first, usize count, uintptr_t value) noexcept
51  {
52    while ( count ) {
53      const usize span = usize{ 1 } << shift;
54      const usize part = micron::min(count, span - (first & (span - 1)));
55      const auto index = (first >> shift) & 255;
56      uintptr_t &entry = dir.entry[index];
57      if ( part == span ) {
58        micron::atom::store(&entry, value ? value : reinterpret_cast<uintptr_t>(dir.child[index]), micron::atomic_release);
59      } else {
60        auto *next = dir.child[index];
61        if ( !next && value ) {
62          next = static_cast<__fib_radix *>(__fib_map(sizeof(__fib_radix), micron::prot_read | micron::prot_write));
63          if ( !next ) return false;
64          dir.child[index] = next;
65          micron::atom::store(&entry, reinterpret_cast<uintptr_t>(next), micron::atomic_release);
66        }
67        if ( next && !__fib_index_range(*next, shift - 8, first, part, value) ) return false;
68      }
69      first += part;
70      count -= part;
71    }
72    return true;
73  }
```

Invariants and subtleties worth porting carefully:

- `first`/`count` are in units of the sheet granule (2 MiB), not bytes (`:87` divides by `__sheet_align_log2`).
- `:54` computes the remainder of the current aligned span, so a range is decomposed into maximal
  aligned power-of-two chunks (standard radix bulk-fill). When a chunk exactly fills a span (`:57`),
  one entry covers the whole subtree - the comment at `:38`.
- `:58` on withdraw (`value == 0`) restores the entry to the child pointer if a child exists, else to
  `0`. `value ? value : child` is the whole withdrawal semantics: a leaf is only removed at the level
  where it was written, and interior nodes are preserved because readers may be mid-walk (never freed,
  per `:39`).
- `child[]` is written non-atomically (`:64`) but only under `__fib_radix_lock` (`:86`) and only before
  the release store of `entry` (`:65`), so a reader that sees the child pointer also sees `child[]`.
- `shift - 8` at `:67` never underflows in practice: recursion only happens when `part < span`, which
  implies `span > 1`, hence `shift >= 1` and, since `shift` is a multiple of 8, `shift >= 8`. But
  `shift` is `unsigned`, so `0 - 8` would wrap; the port should use `i32`/checked shift.
- Failure mid-range leaves a partially published table; the caller handles it by publishing `false`
  (`arena.hpp:182-184`).

#### `__fib_publish` (`:75-89`), lookups (`:91-117`)

```
78    const auto addr = reinterpret_cast<uintptr_t>(range.base);
79    const auto count = range.reservation >> __sheet_align_log2;
80    if ( !range.outside ) {
81      usize first = (addr - reinterpret_cast<uintptr_t>(__va_base.get(relaxed))) >> __sheet_align_log2;
82      for ( usize i = first; i < first + count; ++i )
83        micron::atom::store(&__fib_regions[i], active ? &range : nullptr, micron::atomic_release);
84      return true;
85    }
86    micron::free_guard<> guard{ &__fib_radix_lock };
87    return __fib_index_range(__fib_outside_root, __fib_top_shift, addr >> __sheet_align_log2, count, ...);
```

The in-reservation path writes one pointer per 2 MiB granule covering the *reservation* (so the guard
granules are also mapped to the region), using plain release stores. Note `first` is computed with a
`relaxed` read of `__va_base` (`:81`) - correct only because the reservation address never changes
after init (`va_reserve.hpp:73`).

`__fib_lookup_outside` (`:91-103`) is the cold walker: acquire loads (`:97`), leaf test `entry & 1`
with `entry - 1` to untag (`:99`), descent otherwise, `nullptr` on empty or after the last level
(`:102`). `__fib_lookup` (`:105-117`) picks flat vs radix then applies the real membership test:

```
116   return r && addr - reinterpret_cast<uintptr_t>(r->base) < r->bytes ? r : nullptr;
```

`addr - base` is unsigned, so an address *below* `base` wraps to a huge value and fails the test. This
single expression is the whole bounds check; port it as `addr - base < bytes` on `usize` (wrapping) or
as an explicit two-sided check, and keep the "no underflow panic" property.

#### `__fib_back` (`:119-147`) - the alignment trick

```
122     const auto padded = checked::add(bytes, __fib_guard + __sheet_align_mask);
123     if ( padded.overflow ) return false;
125     const usize len = padded.value & ~__sheet_align_mask;
127     if ( len <= __va_reservation_size ) base = __va_carve_reserved(len);
128     const bool outside = !base;
129     if ( outside ) {
130       if ( len > ~usize{} - __sheet_align ) return false;
131       auto *raw = __fib_map(len + __sheet_align, prot_none);
132       if ( !raw ) return false;
133       const usize skip = (-reinterpret_cast<uintptr_t>(raw)) & __sheet_align_mask;
134       base = raw + skip;
135       if ( skip ) __fib_unmap(raw, skip);
136       __fib_unmap(base + len, __sheet_align - skip);
137     }
138     if ( mprotect(base, bytes, PROT_READ|PROT_WRITE) != 0 ) { ... }
145     region = { owner, base, bytes, len, direct, false, outside };
```

- `:122-125` rounds `bytes + guard` up to a multiple of 2 MiB: add `guard + (align-1)` then mask off the
  low bits. Checked add guards against a size near `usize::MAX`.
- `:133` the classic "align a fresh mapping by unmapping the head" trick: `skip = (-raw) & (align-1)`
  is the two's-complement negation form of round-up. It over-requests one granule (`:131`) so the
  tail unmap at `:136` (`__sheet_align - skip`, which is `> 0` because `skip < align`) always leaves
  `len` bytes from `base`.
- The mapping starts `prot_none` and only the first `bytes` become RW (`:138`), leaving the trailing
  guard unmapped and the leading guard present-but-inaccessible. In-reservation regions are carved
  from the arena pool (`:127`), which is why `__fib_regions` can be indexed by granule.
- Resulting in-page address layout for a window (default config, `bytes = 2093056`):

```
  base-4096 .. base-1        leading guard (PROT_NONE, inside `reservation`)
  base      .. base+bytes-1  usable units 0..510 (unit i at base + i*4096)
  base+bytes .. base+len-1   trailing guard (unmapped outside / PROT_NONE carved)
```

  So `reservation (len) = bytes + 4096`, and for shape 3, `bytes = 511*4096 = 2093056`, `len = 2 MiB`.

`__fib_unback` (`:149-156`) just mirrors the choice: `munmap` for `outside`, `__va_release` otherwise.

## 9. `fib_runs.hpp` - runs, slots, magazines, windows

### 9.1 Derived constants (`:13-17`)

```
13  inline constexpr usize __fib_max_run = usize(__fib_topology.sizes[__fib_topology.max_rank]) * __fib_unit;   // 377*4096 = 1544192
14  inline constexpr usize __fib_direct_limit = micron::min(__fib_max_run, usize(__class_huge));                 // min(1544192, 262144) = 262144
15  inline constexpr usize __fib_diagnostic = __fib_doctor ? __hdr_offset : 0;                                    // 0 (32 with doctor)
16  inline constexpr usize __fib_rz = __default_redzone ? __default_redzone_size : 0;                             // 0 (16 with redzone)
17  inline constexpr usize __fib_head = __fib_diagnostic + __fib_rz;                                              // 0 (16/32/48)
```

`__fib_direct_limit = 262144` is the ceiling for buddy-path requests; larger goes to `dedicated`.

### 9.2 `__fib_classes_by_size` (`:19-42`)

```
19  inline constexpr auto __fib_classes_by_size = [] {
20    struct table {
21      struct entry {
22        u8 cls, magazine;
23      };
24      entry entries[128]{};
25      unsigned count{};
26    } result;
27    for ( usize i = 0; i < 128; ++i ) {
28      const usize n = (i + 1) * 32;
29      constexpr u16 medium[]{ 576, 768, 1024, 1280, 1536, 2048, 2560, 3072, 4096 };
30      usize capacity = n;
31      if ( n > 512 )
32        for ( auto limit : medium )
33          if ( limit >= n ) { capacity = limit; break; }
34      const auto cls = u8(capacity / 32);
35      if ( !i || result.entries[i - 1].cls != cls ) ++result.count;
36      result.entries[i] = { cls, u8(result.count - 1) };
37    }
38    return result;
39  }();
```

The 32-byte granularity table maps a request `< 4096` to one of **25** size classes. Below 512 the
capacity is exact (classes 1..16 = 32..512 in 32-byte steps); above 512 requests snap to the 9 `medium`
steps, giving classes `18, 24, 32, 40, 48, 64, 80, 96, 128`. `sizeof = 128*2 + 4 = 260`, `align 4`.
`magazine` is the dense index `0..24` used to size `recent[]` (`arena.hpp:78`), i.e. 25 slot caches
instead of 129. Probe 3 confirms `count = 25` and the class set.

```
44  static_assert(
45      [] {
46        for ( usize n = 1; n < __fib_unit; n += 32 )
47          if ( usize(__fib_classes_by_size.entries[(n - 1) / 32].cls) * 32 - n > n / 2 + 31 ) return false;
48        return true;
49      }(),
50      "the last-slot reuse interval must include the first request in each size class");
```

This ties the class snapping to the hot-slot reuse rule at `arena.hpp:964`
(`capacity - n <= n / 2 + 31`): worst slack measured is 47 bytes *below* the bound, so any request that
rounds up to a class is still grantable from that class's cached last slot.

```
52  static_assert(
53      [] {
54        if ( __fib_class_demand[0] ) return false;
55        for ( unsigned cls = 1; cls < __fib_classes; ++cls )
56          if ( __fib_class_demand[cls] && __fib_classes_by_size.entries[cls - 1].cls != cls ) return false;
57        return true;
58      }(),
59      "FIBMALLOC_CLASS_DEMAND must index supported slot sizes");
```

`__fib_classes = 129` (`config_fib.hpp:86`) with `entries[cls - 1].cls == cls` forcing user demand
lists to use only real classes.

### 9.3 `__fib_claims<Scrub>` (`:61-90`)

Empty primary template with no-op `put`/`get` (`:63-74`); the `true` specialisation stores
`usize sizes[128]{}` (`:77`, 1024 bytes, 8-aligned) indexed by slot. Instantiated through
`__fib_deferred` with `__default_zero_on_free || __default_poison_on_free || __default_full_on_free`
(`:97`), i.e. only when a free-time scrub needs the claimed length to know how far to write. The
`[[no_unique_address]]` at `:97` collapses the empty case to 0 bytes. Comment `:61-62` states the
design rule: spill bits live *in the run* so a remote free works with a full ring and no heap left.

### 9.4 `struct __fib_deferred` (`:92-98`)

```
92  struct __fib_deferred {
93    __fib_deferred *next{};
94    byte *base{};
95    u64 ready[2]{}, retire[2]{};
96    u16 stride{};
97    [[no_unique_address]] __fib_claims<...> claimed;
98  };
```

Default config: `next@0`, `base@8`, `ready@16`, `retire@32`, `stride@48`, empty claimed, tail pad ->
**`sizeof = 56`, align 8**. With scrubbing: `claimed@56`, `sizeof = 1080`.

It is an intrusive overflow-list node (`arena.hpp:1334-1378`): a run or direct mapping whose remote
frees did not fit the MPSC ring links itself here via `next`, remembers the slot geometry (`base`,
`stride`) so the owner can recompute the address (`arena.hpp:1412`), marks which slots are pending in
the 128-bit `ready` bitmap, whether each was a tombstone in `retire`, and the caller-claimed size in
`claimed`. `stride == 0` is the whole-grant/direct case (one slot at `base`).

### 9.5 `__fib_lengths<Enabled>` (`:100-129`)

```
115 template<> struct __fib_lengths<true> {
116   u16 requested[128]{};
117
118   void put(unsigned slot, usize n) noexcept
119   {
121     micron::atom::store(&requested[slot], u16(n), micron::atomic_release);
122   }
123
124   usize get(unsigned slot, usize) const noexcept
125   {
127     return micron::atom::load(&requested[slot], micron::atomic_acquire);
128   }
129 };
```

Enabled iff `__default_redzone` (`:143`). Disabled version returns the run capacity unchanged
(`:109-112`). The `true` version records the *user* length per slot (needed because capacity is
rounded up to the class) so `size_of`/free can locate the trailing canary. `sizeof = 256`, align 2.
Both `put` and `get` are atomics even though the owner is the only writer, because a foreign thread
may read `extent()` concurrently (`arena.hpp:674-685`). In Rust this must be `[AtomicU16; 128]`, not
`[Cell<u16>; 128]`. Note the `u16(n)` truncation: `n < 4096` on the redzone path (only small classes
use it) so it fits, but a port should assert it.

### 9.6 `struct __fib_run` (`:131-175`) - the central record

```
131 struct __fib_run {
132   __fib_window *window{};
133   __fib_run *next{}, *prev{};
134   u8 live[128]{};
135   u64 dead[2]{}, vacant_bits[2]{};
136   byte *address{};
137   u32 capacity{}, reciprocal{};
138   u16 node{}, stride{}, slots{}, used{}, retired{};
139   u8 cls{}, tier{}, magazine{};
140   bool listed{}, parked{}, temporal{}, trim{};
141   u8 rank{};
142   __fib_deferred deferred{};
143   [[no_unique_address]] __fib_lengths<__default_redzone> lengths{};
144 };
```

Default (64-bit, no redzone, no scrub) offsets and sizes; `sizeof = 280`, `alignof = 8`:

| Field | Type | Off | Size | Line | Written/read by |
|---|---|---|---|---|---|
| `window` | `__fib_window*` | 0 | 8 | 132 | owner set at `arena.hpp:328`; back-pointer for purge/evict |
| `next`, `prev` | `__fib_run*` | 8, 16 | 8, 8 | 133 | `active[cls]` list and `parked[rank]` list, reused (`listed`, `parked` distinguish) |
| `live` | `u8[128]` | 24 | 128 | 134 | per-slot liveness; read atomically, written atomically in `set` |
| `dead` | `u64[2]` | 152 | 16 | 135 | retired/tombstoned slot bits (`arena.hpp:812, 815`) |
| `vacant_bits` | `u64[2]` | 168 | 16 | 135 | free-slot allocator bitmap, owner-private |
| `address` | `byte*` | 184 | 8 | 136 | first grant address = `window->base + node.start*4096 + __fib_head` |
| `capacity` | `u32` | 192 | 4 | 137 | `cls*32` for small runs (`arena.hpp:449`), `bytes - diag` for whole grants (`:582`) |
| `reciprocal` | `u32` | 196 | 4 | 137 | magic multiplier for `/stride`, `arena.hpp:445` |
| `node` | `u16` | 200 | 2 | 138 | tree node id currently backing this run; `0` = run unused |
| `stride` | `u16` | 202 | 2 | 138 | bytes between slots, multiple of 32, `0` for whole grants |
| `slots` | `u16` | 204 | 2 | 138 | `min(128, bytes/stride)`, `1` for whole grants |
| `used` | `u16` | 206 | 2 | 138 | live + cached charge; see `:177-178` comment |
| `retired` | `u16` | 208 | 2 | 138 | tombstoned slots |
| `cls` | `u8` | 210 | 1 | 139 | size class, `0` = whole-grant run |
| `tier` | `u8` | 211 | 1 | 139 | 0..4 from `__fib_tier` (`:316-320`) |
| `magazine` | `u8` | 212 | 1 | 139 | dense slot-cache index 0..24 |
| `listed` | `bool` | 213 | 1 | 140 | is in `active[cls]` |
| `parked` | `bool` | 214 | 1 | 140 | is in `parked[rank]` |
| `temporal` | `bool` | 215 | 1 | 140 | launder()'s sticky address (`arena.hpp:696-706`) |
| `trim` | `bool` | 216 | 1 | 140 | window is trim-eligible (`live_objects` bookkeeping on) |
| `rank` | `u8` | 217 | 1 | 141 | rank at reservation time (rank of `node`, cached for `parked[]`/`quarantined[]` indexing) |
| `deferred` | `__fib_deferred` | 224 | 56 | 142 | overflow-remote-free node (padding 218..223 for alignment) |
| `lengths` | `__fib_lengths` | 280 | 0 | 143 | 0 bytes here; 256 at 280 when redzone is on (`sizeof(__fib_run)` = 536) |

Variants: redzone only (`lengths` 256 B, `deferred` still 56 B) -> `lengths@280`, **`sizeof = 536`**.
Scrub only (`deferred` 1080 B, no `lengths`) -> `deferred@224..1303`, **`sizeof = 1304`**. Both ->
`deferred@224..1303`, `lengths@1304`, **`sizeof = 1560`** (the two options are additive). 32-bit
default: `sizeof = 256`.

`sizeof` matters: the run array is `runs[__fib_units]`, so 280 B * 511 = 143080 B of the 149560 B
window, versus 1560 * 511 = 797160 B in the hardened build. `inspect.hpp` publishes `run_size` and
`off_run_node` so the external debugger keeps working across these variants.

#### Run bitmap methods (`:145-164`)

```
145   u64 allowed(unsigned word) const noexcept
146   {
148     const int n = int(slots) - int(word * 64);
149     return n >= 64 ? ~u64{} : n > 0 ? (u64{ 1 } << n) - 1 : 0;
150   }
```

Lowest-`n`-bits mask `((1<<n)-1)` with the two edge cases handled by the `int` comparison, so `n == 64`
never shifts out of range and `n <= 0` yields 0. Verified values: `slots = 1 -> (0x1, 0x0)`,
`slots = 64 -> (0xffff…, 0x0)`, `slots = 65 -> (0xffff…, 0x1)`, `slots = 128 -> (all, all)`.
Used once per new run (`arena.hpp:447-448`).

```
152   u64 unused(unsigned word) const noexcept { return vacant_bits[word]; }        // :153-156
158   bool has(unsigned slot) const noexcept                                       // :160-162
      { return micron::atom::load(&live[slot], micron::atomic_acquire); }
164   bool set(unsigned slot, bool on) noexcept;                                    // decl here, body :296-306
```

`has` is acquire because a foreign thread may test liveness while the owner flips it; `set` is the
only writer and uses release.

#### `index` - address to slot by magic multiply (`:166-174`)

```
166   int index(const void *p) const noexcept
167   {
168     const usize d = reinterpret_cast<uintptr_t>(p) - reinterpret_cast<uintptr_t>(address);
169     const u32 slot = (u32(d >> 5) * reciprocal) >> 16;
170     // whole grants have a single slot with zero stride
171     // check the exact offset since reciprocal multiplication rounds down
172     return slot < slots && usize(slot) * stride == d ? int(slot) : -1;
173   }
```

Bit/arithmetic detail:

- `d >> 5` divides the byte offset by 32 first, so the multiply is on units of 32 bytes and `d` up to
  655360 fits `u32` (probe: max `d = 127*4096 = 520192`).
- `reciprocal = ceil(65536 / (stride/32))` (`arena.hpp:445`), so `slot = floor((d/32) * ceil(65536/q) / 65536)`
  is `>= floor(d/stride)` and equals `d/stride` for every `d < 128*stride`, given `q = stride/32 <= 2048`
  (`cls <= 128`) and `d/32 <= 20807`. The upper bound on the error is `(q-1)/65536 * ... < 1` for these
  magnitudes; the multiply never overflows `u32` either (`20807 * 65537 < 2^32`).
- Because the estimate can round down/up at non-slot offsets, `:172` validates with the exact test
  `slot * stride == d`; a wrong estimate therefore returns -1 instead of a wrong slot. Probe 2 checked
  all 128 classes x all slot counts x all exact slot starts under four `(head, rz)` combinations and
  found 0 mismatches at exact starts (so real grants always map correctly), while *interior* offsets
  are rejected by the equality test as designed.
- Whole grants have `stride == 0`, `slots == 1`: `d == 0` gives `slot = 0` and `0*0 == 0` passes; any
  other `d` fails the equality (and `d >> 5` is still in range) so the run's single address is exact.
- Unsigned wrap: `p < address` makes `d` huge; `u32(d >> 5)` truncates, so the result is arbitrary but
  the `slot < slots && slot*stride == d` test rejects it because `d` is far beyond `128*stride`. Keep
  it in Rust as `wrapping_sub` + the same two tests, not a checked subtraction (which would panic on a
  foreign pointer).

#### `set` (`:296-306`) - liveness plus the window live-object counter

```
296 inline bool
297 __fib_run::set(unsigned slot, bool on) noexcept
298 {
299   micron::atom::store(&live[slot], u8(on), micron::atomic_release);
300   if ( !trim ) return false;
301   if ( on ) { ++window->live_objects; return false; }
302   return --window->live_objects == 0;
303 }
```

Returns `true` only for "this was the last live object in a trim-eligible window", which the callers
turn into `purge(*w)` (`arena.hpp:486-489, 566-568, 783-785`). `trim` mirrors the window flag at
creation (`arena.hpp:331`), so `live_objects` is only maintained for windows that can be purged;
`window->live_objects` is a plain `unsigned` (`:292`) mutated from the owner thread, and the
`--` underflow is impossible only because every `set(_, false)` is preceded by a `has()` check.

### 9.7 `__fib_cached_slot` and the two magazines (`:177-282`)

```
177 // only the owner can cache a slot and it stays charged to used until eviction
178 // the live byte stays clear until the next grant
179 struct __fib_cached_slot {
180   byte *ptr;
181   __fib_run *run;
182   unsigned slot;
183 };                     // sizeof 24, align 8 (12 on 32-bit)
```

`FIBMALLOC_RUN_BATCH = 0` -> flat LIFO array (`:187-230`): `depth = 48` entries, `count` at 1152,
`sizeof = 1160`. `put` fails when full (`:195`) so the caller falls back to `vacate_slot`
(`arena.hpp:496`). `take` pops the top (`:209`). `refill` (`:213-216`) just writes back the remaining
bitmap. `evict` (`:218-229`) walks the array **backwards** (`for ( unsigned i = count; i--; )`) and
compacts by swap-with-last (`slots[i] = slots[--count]`), which is safe only because order does not
matter and the iteration index never revisits the swapped element; porting it as a Rust
`retain_mut`-style loop needs care (the C++ version is effectively `retain` in reverse).

`FIBMALLOC_RUN_BATCH = 1` -> single-run bitmap magazine (`:232-282`):

```
232 template<> struct __fib_magazine<true> {
233   __fib_run *run{};
234   u64 bits{};
235   unsigned word{};                 // sizeof 24, align 8
237   [[gnu::always_inline]] bool put(byte *, __fib_run &r, unsigned slot) noexcept
238   {
240     if ( bits && (run != &r || word != slot / 64) ) return false;
241     run = &r; word = slot / 64; bits |= u64{ 1 } << (slot % 64);
244     return true;
245   }
253   take() { const unsigned slot = unsigned(micron::countr_zero(bits)) + 64 * word;   // :256
             bits &= bits - 1;                                                          // :257
             return { run->address + usize(slot) * run->stride, run, slot }; }         // :258
261   refill(__fib_run &r, unsigned index, u64 rest) {
264     if ( !bits ) { *this = { &r, rest, index }; r.used += micron::popcount(rest);     // :265-266
                      r.vacant_bits[index] = 0; }                                        // :267
268     else r.vacant_bits[index] = rest; }
272   evict(inside) { if ( bits && inside(run) ) { run->vacant_bits[word] |= bits;         // :277
                        run->used -= micron::popcount(bits); *this = {}; } }              // :278-279
```

Tricks: `slot/64` and `slot%64` instead of shifts/masks on a `u64` word; `bits &= bits - 1` to clear
the lowest set bit; `countr_zero(bits) + 64*word` to rebuild the absolute slot; a full-struct
assignment `*this = {}` as the reset. Note `refill` charges `used` by `popcount(rest)` when adopting a
fresh run and zeroes that word's vacant bits, whereas the flat magazine leaves `used` alone: in batch
mode the cached slots stay charged to the run until eviction, which is exactly the comment at `:177`.

### 9.8 `struct __fib_window` (`:284-294`)

```
284 struct __fib_window: __fib_region {
285   __fib_window *next{}, *prev{};
286   __fib_window *next_rank[__fib_rank_count]{}, *prev_rank[__fib_rank_count]{};
287   __fib_tree tree{};
288   __fib_run runs[__fib_units]{};
289   u16 start[__fib_units]{};
290   u16 runs_in_use{}, pages_in_use{};
291   usize touched{};
292   unsigned layout{}, live_objects{};
293   bool trim{}, retained{};      // retained windows count against the worker budget
294 };
```

Single inheritance from `__fib_region` (`:284`) makes `static_cast<__fib_window*>` on a `__fib_region*`
legal whenever `direct == false` (`arena.hpp:668`); the Rust port must reproduce this as a `#[repr(C)]`
struct whose first field is the region, or an explicit `Region` view.

Default-config offsets (`sizeof = 149560`, align 8). Hardened (redzone+scrub) values in brackets:

| Field | Off [hardened] | Size | Line | Purpose |
|---|---|---|---|---|
| region base | 0..34 [0..34] | 40 | 284 | `owner/base/bytes/reservation/direct/frozen/outside` |
| `next`, `prev` | 40, 48 [40, 48] | 8, 8 | 285 | arena window list (`arena.hpp:191-193`), and `idle_window` reuse (`:139-144`, `:161-162`) |
| `next_rank[13]` | 56 [56] | 104 | 286 | per-rank window lists for `ranks[]` |
| `prev_rank[13]` | 160 [160] | 104 | 286 | back links (owner-thread only) |
| `tree` | 264 [264] | 5160 | 287 | the buddy free lists |
| `runs[511]` | 5424 [5424] | 143080 [797160] | 288 | one slot per *unit*, only indices equal to some `node.start` are live |
| `start[511]` | 148504 [802584] | 1022 | 289 | per-unit 1-based run index: `start[i] = at + 1` |
| `runs_in_use`, `pages_in_use` | 149526, 149528 [803606, 803608] | 2, 2 | 290 | counts (`arena.hpp:333-334`) |
| `touched` | 149536 [803616] | 8 | 291 | prefault watermark in units (`arena.hpp:168-180`) |
| `layout`, `live_objects` | 149544, 149548 [803624, 803628] | 4, 4 | 292 | shape index 0..3; live grants for trim |
| `trim`, `retained` | 149552, 149553 [803632, 803633] | 1, 1 | 293 | trim eligibility; retention-budget membership |

`sizeof(__fib_window) = 149560` default, `803640` hardened, `4168` on the 32-bit profile (15 units,
`__fib_rank_count = 6`).

`start[]` is the address-to-run side table (`arena.hpp:341-348` publish, `:419` clear, `:666-672`
lookup): `runs[start[page] - 1]`, with 0 meaning "no run starts here". Storing `at + 1` is the trick
that lets 0 be the empty value while `at == 0` is a legal run start.

`runs[]` being indexed by unit rather than by run means at most one run per unit, always the run that
starts there; `arena.hpp` guards every scan with `if ( r.node )`.

### 9.9 `struct __fib_direct` (`:308-314`)

```
308 struct __fib_direct: __fib_region {
309   __fib_direct *next{}, *prev{};
310   usize capacity{};
311   unsigned cache_bin{};
312   bool live{}, temporal{};
313   __fib_deferred deferred{};
314 };
```

Default (64-bit, no redzone, no scrub): `region@0..34`, `next@40`, `prev@48`, `capacity@56`,
`cache_bin@64`, `live@68`, `temporal@69`, `deferred@72..127`, **`sizeof = 128`** (align 8). With the
scrub variant `deferred` becomes 1080 bytes and `sizeof = 1152`. 32-bit, no scrub: `region@0..18`,
`next@20`, `prev@24`, `capacity@28`, `cache_bin@32`, `live@36`, `temporal@37`, `deferred@40`,
**`sizeof = 88`**. `inspect.hpp:75-77` publishes `off_direct_next` = 40, `off_direct_live` = 68,
`off_direct_capacity` = 56 for the default config, and `inspect.hpp:59` publishes `direct_size` = 128.
`live` is a plain `bool` in the struct but is always touched via atomics
(`arena.hpp:627, 645, 758, 843`) because `__fib_lookup` callers can be foreign. `cache_bin` is
`log2_floor(size)` used to recycle the mapping (`arena.hpp:622-636`).

### 9.10 `__fib_tier` (`:316-320`)

```
316 inline u8
317 __fib_tier(usize n) noexcept
318 {
319   return n <= __class_small ? 0 : n < __class_medium ? 1 : n <= __class_large ? 2 : n <= __class_huge ? 3 : 4;
320 }
```

Boundaries (measured): `n <= 512 -> 0`, `513..4095 -> 1`, `4096..32768 -> 2`, `32769..262144 -> 3`,
`> 262144 -> 4`. Note the deliberate mixture of `<=` and `<`, and that small runs call it with
`capacity - 1` (`arena.hpp:451`) so a 512-byte class is tier 0 while a 544-byte class is tier 1.
Tier 3/4 are the tombstone/quarantine triggers (`arena.hpp:815-819`) and `cache_whole` refuses
tier > 3 (`arena.hpp:565`).

## 10. End-to-end in-page layouts (default config, 64-bit, shape 3)

Small-class run (`arena.hpp:433-458`), e.g. `cls = 32` (capacity 1024):

```
 window base + node.start*4096      run start (page boundary)
   +0    .. +__fib_head-1           head room: diagnostic header + leading redzone (0 by default)
   address = base + start*4096 + __fib_head
   slot k at address + k*stride, stride = ceil32(capacity + head + rz)   [arena.hpp:435]
   ...
   last slot ends at address + (slots-1)*stride + capacity <= run end
   slack = run_bytes - slots*stride  (measured 0..2048 depending on class)
```

Run geometry table from probe 3 (default `head = 0`, `rz = 0`), `goal = cls > 16 ? 16 : 8`
(`arena.hpp:437`), `pages = ceil(stride*goal/4096)` clamped to 377, rank via `__fib_ranks`:

| cls | capacity | stride | goal | pages | rank | run bytes | slots | slack |
|---|---|---|---|---|---|---|---|---|
| 1 | 32 | 32 | 8 | 1 | 0 | 4096 | 128 | 0 |
| 2 | 64 | 64 | 8 | 1 | 0 | 4096 | 64 | 0 |
| 8 | 256 | 256 | 8 | 1 | 0 | 4096 | 16 | 0 |
| 12 | 384 | 384 | 8 | 1 | 0 | 4096 | 10 | 256 |
| 16 | 512 | 512 | 8 | 1 | 0 | 4096 | 8 | 0 |
| 17 | 544 | 544 | 16 | 3 | 2 | 12288 | 22 | 320 |
| 18 | 576 | 576 | 16 | 3 | 2 | 12288 | 21 | 192 |
| 32 | 1024 | 1024 | 16 | 4 | 3 | 20480 | 20 | 0 |
| 48 | 1536 | 1536 | 16 | 6 | 4 | 32768 | 21 | 512 |
| 80 | 2560 | 2560 | 16 | 10 | 5 | 53248 | 20 | 2048 |
| 128 | 4096 | 4096 | 16 | 16 | 6 | 86016 | 21 | 0 |

Whole-grant run (`arena.hpp:575-595`): `slots = 1`, `stride = 0`, `capacity = sizes[rank]*4096 -
__fib_diagnostic`, grant at the page boundary, `tier = __fib_tier(size)`.

Direct mapping (`arena.hpp:618-663`): `step = max(pagesize, min(2 MiB, 2^floor_log2(size) / 16))`,
`bytes = round_up(size + step - 1 + diag, step)`, `capacity = bytes - diag`, header (if doctor) after
the payload (`arena.hpp:846-849` puts `block_header` at `c.ptr + c.len` for `n >= __fib_unit` and at
`c.ptr - 32` for small).

## 11. Operations on the tree as used by `arena.hpp`

| Operation | Lines | What it does with the buddy tree |
|---|---|---|
| `prepare_window` | `134-204` | picks a shape so `__fib_layouts[next_layout].max_rank >= minimum_rank` (`:147-149`), maps `layout.pages * 4096` bytes, prefaults (`:168-180`), then `tree.init(layout)` (`:182`), publishes the region (`:183`), splices into `windows` (`:191-193`), `tree.track(inventory)` (`:194`) and `sync_ranks(w, 0, w.tree.mask)` (`:195`) |
| `sync_ranks` | `112-133` | diffs `previous ^ current` rank masks with the isolate-lowest-bit idiom (`:114`), inserting/removing the window from the arena's per-rank intrusive window lists; `rank_mask` mirrors "some window has a free node at rank i" |
| `reserve_run` | `295-339` | best-fit: `possible = rank_mask & (~0u << rank)` (`:298`); on exhaustion, un-parks a victim only when `parked_count[i] >= 2` (`:302-311`, "keep one grant per rank"), or reclaims (`:313`), or grows the pool (`:316`); then `w.tree.take(rank)` (`:322`), rebuilds `w.runs[node.start]` in place with `r = {}` (`:327`), charges `runs_in_use`/`pages_in_use`/`free_pages` |
| `publish_run` | `341-348` | writes `start[i] = at + 1` for every unit of the grant with release stores, one store per page |
| `advance_window` | `350-366` | supply model: `supply += inventory[source] * __fib_yields.entries[source][rank]` (`:357`); pre-faults a proportional batch `min(64, max(2, (remaining+supply)/(supply+1)))` (`:362-364`) |
| `release_run` | `400-431` | drops hints, unlists, clears `start[]` to 0 for the whole grant (`:419`), `w.tree.release(r.node)` (`:421`), re-accounts `sync_ranks` + `free_pages` unless frozen (`:422-425`), optionally discards an over-limit idle window (`:430`) |
| `can_reclaim` | `228-244` | scans `runs[first..end]` and refuses if any live run is temporal/retired/quarantined/provisioned-class or has `used != 0` (then double-checks each `live[slot]`) |
| `reclaim_subtree` | `246-273` | pre-order skip scan: `root_end = id + 2*sizes[rank] - 1` (`:253`), advance `++id` through `split` interiors above the target rank (`:258-259`), otherwise jump `id += 2*units - 1` over a whole subtree (`:269`); on finding a large-enough fully-reclaimable node it evicts and releases the runs inside `node.start .. node.start+units` |
| `reclaim_for` | `275-293` | bounded search: at most 8 window links and 2 candidates (`:278`), skips `frozen`/`trim`/`runs_in_use == 0`/too-small-layout windows (`:280`), whole-window reclaim first, subtree only if `__fib_subtree_reclaim` |
| `evict<Whole>` | `1219-1256` | drains the hot slot (`:1227-1233`), all 25 magazines (`:1237`), and unlinks runs whose `node.start` is inside the range (`:1238-1251`); `:1225` uses unsigned wrap: `unsigned(start - first) < end - first` tests half-open membership in one compare) |
| `untrack_window` / `discard_window` / `purge` | `368-398`, `1324-1332` | `tree.track(nullptr)` then mask-to-0 rank sync (`:371-372`), `__fib_publish(w,false)`, then either keep the backing as `spare` (`:388-389`) or `__fib_unback` |
| hint table | `63-76`, `456`, `1010-1024`, `1026-1042` | direct-mapped page->run cache: `hint_index(page) = (page ^ (window*0x9e3779b9)) & (count-1)` with `window = page / (2MiB/4KiB)` (`:67-68`), tag stored as `page + 1` so `0` means empty (`:75`), `alignas(64)` (`arena.hpp:61`) |

## 12. Proposed Rust types and the invariant that makes each unsafe block sound

Module shape suggested by the mapping: `config.rs` (consts), `topology.rs` (const-built tables),
`tree.rs` (`FibTree`), `region.rs` (regions + VA index), `run.rs`, `window.rs`, `magazine.rs`,
`arena.rs`. Everything below is `#[repr(C)]` only where an offset is externally observable (the `FIBI`
descriptor and the shared-memory inspector); pure-internal structs may use `#[repr(Rust)]` once the
descriptor is ported to publish its own offsets.

```rust
// topology.rs - no unsafe at all; `const` blocks replace consteval.
#[repr(C)]                                     // sizeof 10, align 2  (fib_tree.hpp:21-24)
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FibNode {
    pub start: u16,
    pub parent: u16,
    pub child: u16,
    pub sibling: u16,
    pub rank: u8,
}

pub const FIB_UNITS: usize = 511;              // fib_tree.hpp:17
pub const NODE_COUNT: usize = 2 * FIB_UNITS + 1;   // 1023, index 0 = nil (fib_tree.hpp:18)
pub const MAX_RANK: u8 = 12;                   // fib_tree.hpp:63
pub const RANK_COUNT: usize = MAX_RANK as usize + 1;

pub const SIZES: [u16; 16] = { /* 1,2, then a[i]=a[i-1]+a[i-2] */ 0 };  // :27,:50

pub struct FibShape { pub sizes: [u16; 16], pub roots: [u16; 16], pub nodes: [FibNode; NODE_COUNT],
                      pub count: u16, pub root_count: u16, pub max_rank: u8 }   // :26-31, sizeof 10300
pub const TOPOLOGY: FibShape = build_topology();   // mirrors build()/ctor, fib_tree.hpp:33-58
pub const YIELDS: [[u16; RANK_COUNT]; RANK_COUNT] = build_yields();   // :135-145
pub const RANKS: [u8; FIB_UNITS + 1] = build_ranks();                 // :282-292
pub const LAYOUTS: [FibLayout; 4] = build_layouts();                  // :116
```

Soundness: none (pure `const`). Required `const` assertions to keep the C++ `static_assert`s:
`count == 2*FIB_UNITS - root_count` (`:62`), `max_rank <= 12` (`:63`), the pre-order/sibling identity
for every node (`:74-83`), and the layout tiling/popcount check (`:120-132`). These become
`const { assert!(...) }` blocks or `#[test]`s; without them every unsafe indexing downstream loses its
justification.

```rust
// tree.rs
#[repr(C)]                                     // sizeof 4, align 2   (fib_tree.hpp:148-150)
#[derive(Clone, Copy, Default)]
pub struct Link { pub next: u16, pub prev: u16 }

#[repr(u8)]                                    // fib_tree.hpp:156
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NodeState { Inactive = 0, Available = 1, Split = 2, Occupied = 3 }

#[repr(C)]                                     // sizeof 5160, align 8 (fib_tree.hpp:147-159)
pub struct FibTree {
    pub links: [Link; NODE_COUNT],             // :152
    pub heads: [u16; 16],                      // :153
    pub mask: u32,                             // :154 (C++ u16; widened, see note)
    pub state: NodeStates,                     // :158 -> wrapper over [u8; NODE_COUNT]
    pub inventory: Option<NonNull<usize>>,     // :159
}
```

Notes per field, with the invariant each unsafe use needs:

1. `mask` as `u32` instead of `u16`: the C++ field is `u16` (`fib_tree.hpp:154`) but every use is an
   `unsigned` expression (`mask & (~0u << rank)`, `:244`; `mask |= 1u << rank`, `:189`) and `init`
   assigns from the layout's mask (`:231`). Widening removes a silent-truncation hazard at no cost
   (the struct has padding available), and also decouples the port from the 70-byte
   `__fib_layout` stride. Keep the invariant `mask < (1 << RANK_COUNT)`, i.e. bits 13..15 always clear.
2. `state` as `[u8; NODE_COUNT]` plus `NodeState` conversions, or `NodeStates(NewType)` with
   `get(id) -> u8`/`set(id, NodeState)`. `state[0]` must stay `Inactive` forever: the sentinel is the
   termination condition of `release` (`:271`). *Invariant*: no code path may insert or list node id 0.
   Every caller passes ids from `heads[]`/`take`, and heads are only ever set to real ids, so this is
   structurally true; keep a debug assert in `insert`.
3. `inventory: Option<NonNull<usize>>` (or `NonNull<[usize; RANK_COUNT]>`) is the only genuinely
   borrowed raw pointer here. *Soundness invariant*: when non-null it points to the first element of a
   live `inventory` array owned by the `Arena` that also owns this tree's window; the tree is only
   reachable through that arena; all mutation happens on the owner thread while it holds
   `__fib_gate::owner`. In Rust the honest expression is a lifetime:
   `struct FibTree<'inv> { inventory: Option<&'inv UnsafeCell<[usize; RANK_COUNT]>> }` is *not*
   usable because the field is re-pointed at runtime (`track`, `:167-179`) and the window is
   self-referential (`__fib_window` owns the tree, the arena owns the window). Recommended: keep
   `NonNull` but confine every dereference to a single private helper
   (`fn bump(&mut self, rank: usize, delta: i8)`), marked `// SAFETY:` with the two lines above, and
   make `track` take `&mut self` plus the new bins so the borrow checker still sees the aliasing
   intent. A stronger design drops `inventory` from the tree entirely and returns deltas to the
   caller (arena applies them); that removes the field and all its unsafe, at the cost of touching
   `insert/remove_head/erase_buddy/track/init` signatures. That refactor is worth it and is the
   recommendation for the port.
4. Indexing by `u16` id: `debug_assert!(id < NODE_COUNT as u16)` in helpers instead of
   `get_unchecked`. If `get_unchecked` is used later for hot-path speed, the justifying invariant is
   "ids are produced only by `build` (`1..=count`) and `take` (`child = id+1`, `__fib_right`) which the
   `:74-83` const assert proves stay `<= count`".
5. `take`/`release` become `&mut self` methods with no unsafe at all once 3 is resolved, provided
   `countr_zero`/`trailing_zeros` are used on `u32` (`bits.trailing_zeros()`), `mask & !(1 << rank)`,
   and the `source == 1 ? 0 : source - 2` special case is written exactly once and shared with the
   const `build` via a `const fn right_rank(source: u8) -> u8` so the two sites cannot drift
   (`:40` vs `:254`).
6. `init` preconditions become types: take `shape: u8` and index `LAYOUTS[shape as usize]` (bounds
   checked, 4 entries), and require the tree to be freshly zeroed by constructing it with
   `FibTree::ZEROED` rather than mutating an existing one - then the `:220` NOTE disappears as a
   documented hazard and becomes enforced.

```rust
// region.rs
#[repr(C)]                                     // sizeof 40, align 8 (fib_region.hpp:16-21)
pub struct Region {
    pub owner: Option<NonNull<Arena>>,
    pub base: Option<NonNull<u8>>,             // C++ `byte*`, null until __fib_back succeeds
    pub bytes: usize,
    pub reservation: usize,
    pub direct: bool, pub frozen: bool, pub outside: bool,
}

#[repr(C)]                                     // sizeof 4096, align 8 (fib_region.hpp:40-43)
pub struct FibRadix {
    pub entry: [AtomicUsize; 256],             // tagged: bit0 = leaf
    pub child: [UnsafeCell<*mut FibRadix>; 256],
}

pub static OUTSIDE_ROOT: FibRadix = FibRadix::EMPTY;
pub static RADIX_LOCK: AtomicBool = AtomicBool::new(false);
pub const TOP_SHIFT: u32 = ((usize::BITS - SHEET_ALIGN_LOG2 as usize - 1) / 8 * 8) as u32;  // :47
pub static REGIONS: [AtomicPtr<Region>; VA_FREE_GRANULES] = ...;   // :23, 1 MiB of statics
```

Unsafe blocks and their invariants in `region.rs`:

- `index_range` writing `dir.child[i]` non-atomically: sound while (a) all writers hold `RADIX_LOCK`
  (mutual exclusion), (b) the store to `entry[i]` is a release *after* the child write, and readers use
  acquire, and (c) a `*mut FibRadix` once published is never freed or unmapped (`:39` WARNING). In Rust,
  (c) is the load-bearing one: keep child nodes in a `Vec<Box<FibRadix>>` owned by a never-dropped
  global, or leak them deliberately (`Box::leak`), and document that the array element is only ever
  replaced by a *newly allocated* pointer, never a stale one.
- Untagging a leaf `entry - 1` then `as *const Region`: requires the tag bit convention plus the
  alignment guarantee `align_of::<Region>() >= 2`, and that the region is still mapped. The second part
  is guaranteed by `__fib_publish(range, false)` always preceding `__fib_unback` (`arena.hpp:379-380`
  order, `:1047-1051`), and by readers being on the owner thread or inside the gate; a foreign reader
  is only ever used by `size_of`-style paths that revalidate (`arena.hpp:871-880`). Port as
  `NonNull` + an explicit `// SAFETY:` citing that ordering.
- `addr - base < bytes` as a wrapping compare (see `:116`): use `wrapping_sub`, never a checked
  subtraction, and never `slice::contains` on a foreign pointer (which is UB in Rust for a pointer
  outside the allocation).
- `__fib_back`'s `skip = (-(raw as isize)) as usize & MASK` (`:133`) plus `munmap` of head/tail: the
  resulting `base..base+len` must be a single allocation; `ptr::from` / `NonNull::new` after the
  unmaps is sound because the remaining span is still one mapping (the unmaps only trim its ends).
  Assert `skip < ALIGN` so the tail length `ALIGN - skip` is in `1..=ALIGN`.

```rust
// run.rs - split the one C++ struct along its ownership lines.
#[repr(C)]                                     // sizeof 280 default / 1560 hardened (fib_runs.hpp:131-143)
pub struct Run {
    pub window: NonNull<Window>,
    pub next: Option<NonNull<Run>>, pub prev: Option<NonNull<Run>>,  // :133
    pub live: [AtomicU8; 128],                 // :134 - foreign readers exist, keep atomics
    pub dead: [u64; 2], pub vacant_bits: [u64; 2],   // :135 - owner-only
    pub address: NonZeroUsize,                 // :136, keep as address to allow arithmetic
    pub capacity: u32, pub reciprocal: u32,    // :137
    pub node: u16, pub stride: u16, pub slots: u16, pub used: u16, pub retired: u16,  // :138
    pub cls: u8, pub tier: u8, pub magazine: u8,     // :139
    pub listed: bool, pub parked: bool, pub temporal: bool, pub trim: bool,           // :140
    pub rank: u8,                              // :141
    pub deferred: Deferred,                    // :142
    pub lengths: Lengths,                      // :143 -> const-generic or enum
}

pub struct Allowed;                            // free const fn: (slots, word) -> u64  (:145-150)

#[repr(C)]                                     // sizeof 56 / 1080 (fib_runs.hpp:92-98)
pub struct Deferred {
    pub next: Option<NonNull<Deferred>>,
    pub base: usize,                           // address, or 0
    pub ready: [u64; 2], pub retire: [u64; 2],
    pub stride: u16,
    pub claimed: Claims,                        // enum Claims { None, Sizes(UnsafeCell<[usize;128]>) }
}
```

Rust-specific mapping decisions worth taking deliberately:

- `live` as `[AtomicU8; 128]` (128 bytes, same size) removes the data race the C++ has between
  `has()`'s acquire load (`:161`) and the plain `u8(on)` release store inside `set` (`:299`) and lets
  `index`/`has` be safe functions. This is a strict improvement, not a behaviour change: the release
  store stays, the relaxed-ness never existed.
- `lengths` as a const-generic bool mirrors `__fib_lengths<Enabled>` (`:102-129`); when enabled it
  must be `[AtomicU16; 128]`.
- `Run::index` becomes safe:
  `fn index(&self, p: usize) -> Option<usize>` with
  `let d = p.wrapping_sub(self.address); let slot = ((d >> 5) as u32).wrapping_mul(self.reciprocal) >> 16;`
  then `if slot < self.slots as u32 && (slot as usize) * self.stride as usize == d { Some(...) }`.
  Add a `debug_assert_eq!` that a full 64-bit offset never aliases into a false accept: the C++ relies
  on `u32(d >> 5)` truncation making a bogus `d` fail the exactness test. A safe Rust version can and
  should instead first test `d < self.slots as usize * self.stride as usize`, which is cheaper to
  reason about and equivalent; keep the equality test for `stride == 0`.
- `used` vs `vacant_bits` invariants: `used == popcount(live) + cached_slots` and
  `vacant_bits[word]` only ever has bits below `allowed(word)` set. `allowed` is a const fn; add a
  debug-only checker (`__doctor_check_struct` at `arena.hpp:1527-1547` is the C++ equivalent, plus the
  `used != live` test at `:1549-1560`) and run it in tests after every operation sequence.
- Intrusive lists (`next/prev`, `next_rank/prev_rank`, `Deferred::next`) are the main `unsafe` source.
  Port each as a small generic `IntrusiveList<T: Link>` with `NonNull` cursors and these invariants:
  a node is in at most one list at a time (guaranteed in C++ by `listed`/`parked` flags, which must be
  ported and asserted), every list is null-terminated (`0`/`None`), heads may be identified by a
  `prev == None` test, and all list mutation happens under the owner gate. The `while (*link != &r)`
  unbounded search in `arena.hpp:1244-1246` (unlink from `parked[rank]`) should become a checked walk
  with a depth bound, since an infinite loop there is a hang rather than a crash.

```rust
// window.rs
#[repr(C)]                                     // sizeof 149560 default / 803640 hardened (fib_runs.hpp:284-294)
pub struct Window {
    pub region: Region,
    pub next: Option<NonNull<Window>>, pub prev: Option<NonNull<Window>>,
    pub next_rank: [Option<NonNull<Window>>; RANK_COUNT],
    pub prev_rank: [Option<NonNull<Window>>; RANK_COUNT],
    pub tree: FibTree,
    pub runs: [Run; FIB_UNITS],
    pub start: [u16; FIB_UNITS],               // per-unit run index + 1, 0 = none (:289, :346)
    pub runs_in_use: u16, pub pages_in_use: u16,
    pub touched: usize,
    pub layout: u32, pub live_objects: u32,
    pub trim: bool, pub retained: bool,
}

#[repr(C)]                                     // sizeof 128 default / 1152 scrub (fib_runs.hpp:308-314)
pub struct Direct { pub region: Region, pub next: Option<NonNull<Direct>>, pub prev: Option<NonNull<Direct>>,
                    pub capacity: usize, pub cache_bin: u32, pub live: AtomicBool, pub temporal: bool,
                    pub deferred: Deferred }
```

Soundness notes for `Window`/`Direct`:

- These objects are placement-new'd into `mmap`'d metadata pages (`arena.hpp:89-95`,
  `fib_region.hpp` metadata mapping), so the port will do `ptr::write(window_ptr, Window::ZEROED)`.
  Unsafe justification: the destination is `align_of::<Window>()`-aligned within a mapping of at
  least `size_of::<Window>()` readable/writable bytes, and `Window` is `Copy`-free but all-bit-patterns
  valid (no `bool`/`Enum` invariant violation because `Region`'s pointers are `Option<NonNull>` and
  every integer starts 0). If any field gains a validity invariant (for example `address:
  NonZeroUsize` inside every `Run`), that struct can no longer be "all zeros valid", so keep the
  pointer-shaped fields as raw `usize`/`Option<NonNull>` in the in-window arrays.
- `Region` is 40 bytes with 3 trailing padding bytes; `Direct`/`Window` inherit it as field 0 so the
  C-style cast `static_cast<__fib_window*>(region_ptr)` maps to `&raw const w.region` plus a
  `direct` flag test (`arena.hpp:668, 677`). Use `ptr::addr_of!` / `NonNull::cast`, never
  `transmute`, and add a `const_assert!(core::ptr::eq(&w as *const Window as *const Region,
  &w.region))` style check (or the `offset_of!` equivalent) to lock the inheritance assumption.
- `start[]` publishes slot geometry to foreign readers with release stores and `run_at` loads with
  acquire (`arena.hpp:347` stores, `:670` loads), so in Rust it must be `[AtomicU16; 511]`, not `[u16; 511]`.
  This is the one field where the C++ relies on a `u16` atomic without declaring one (`byte`/`u16`
  plain array + `atom::store`), so an atomic type is the faithful port and removes `unsafe`.
- `live_objects` is a plain `unsigned` mutated through `Run::set` from the owner thread only; keep
  `Cell<u32>`/plain field and document the gate invariant (`:300-305`).

Magazine port: keep `const BATCH: bool` as a generic parameter (`fib_runs.hpp:185-282`). The flat
variant's `evict` becomes a `retain`-in-place written forward with `swap_remove` semantics, or the
same reverse loop translated literally plus a comment proving the swap target is already visited. The
batch variant's `*this = {}` becomes `*self = Magazine::default()`.

Gate/atomics: `__fib_gate::owner` (`fib_gate.hpp:24-58`) becomes a RAII guard struct; note that when
`__default_multithread_safe` is false the C++ compiles the guard to nothing, so the Rust port needs a
zero-sized guard type plus the same `#[cfg]`-style feature switch, otherwise single-threaded builds
get needless atomics. `micron::atom::store/load(&x, release/acquire)` on non-atomic fields becomes
`AtomicPtr`/`AtomicUsize`/`AtomicU16`/`AtomicU8` fields, which changes `sizeof` only through
alignment (all the affected types are naturally aligned, so `#[repr(C)]` sizes stay as tabulated).

## 13. Port hazard list (things the C++ gets away with that Rust must not)

1. `__fib_layout`'s `mask` living inside the unused tail of `roots[15]` (`fib_tree.hpp:89`) gives a
   70-byte `alignof 2` struct whose address is published to the debugger as part of `__fib_layouts`
   (`inspect.hpp:123`). The descriptor itself (`inspect.hpp:22-33`, built at `:44-95`) publishes every
   other size and offset this family depends on: `region_size`, `window_size`, `direct_size`,
   `run_size`, `shape_node_size`, `off_tree`, `off_tree_heads`, `off_tree_mask`, `off_node_states`,
   `off_runs`, `off_first_unit`, the direct and run field offsets, and `live_slot_bytes`. A Rust port
   that changes any repr must republish the whole table, not just one field.
2. `init`'s SIMD/scalar head-copy length mismatch (`:227` vs `:229`) is only benign because of the
   zero-tail property. Port the 16-entry copy and note why.
3. `__fib_ranks.entries[n]` can return 13 for `n > 377` (`:288`), which would index `heads[13]` in
   `take` - prevented only by caller clamping (`arena.hpp:438`, `:692`, `:837`, `:981`). Rust should
   clamp in the table builder and add a debug assert.
4. `__fib_index_range`'s `shift - 8` on an `unsigned` (`:67`): fine as argued, but a Rust `u32`
   subtraction in debug builds panics on a hypothetical 0; use `checked_sub` or `i32`.
5. `mask &= ~(1u << rank)` (`:201`) and `mask & (~0u << rank)` (`:244`) assume rank < 32; ranks are
   bounded by 12 (`:63`), so a Rust `u32` is safe. But note the widths are inconsistent across the
   code base: the *layout* and *tree* mask fields are both `u16` (`:89`, `:154`, one type specifier per
   declarator list) while every expression using them is `unsigned` (`mask |= 1u << rank`, `:189`;
   `mask = layout.mask`, `:231`). Widening both to `u32` in Rust costs nothing (padding absorbs it) and
   removes the truncation class of bug, provided the inspector offsets are republished.
6. `Run::index` unsigned wrap behaviour (`:168`) is the *mechanism* rejecting foreign pointers; do
   not "fix" it with checked arithmetic in the hot path.
7. `state[node.sibling]` reads index 0 and indexes up to 1022 while only 1017 nodes exist
   (`:271`); the array must stay `NODE_COUNT` long with zeroed tail. Do not shrink it to `count`.
8. `used` includes cached slots (`arena.hpp:237-238` comment) - a remote free keeps a slot live until
   the owner drains it, so `can_reclaim` is conservative. Reproduce exactly or the reclaim tests will
   disagree.
9. `__fib_publish`'s `relaxed` read of `__va_base` (`fib_region.hpp:81`) assumes the reservation base
   is immutable; if the Rust port allows re-reserving, this becomes a real race.
10. `deferred.base`/`stride` are written only when the node first enters the overflow list
    (`arena.hpp:1363-1372`) and read at drain (`:1412`); a slot freed twice into the same descriptor
    relies on the `ready[word] & bit` duplicate check (`:1362`). Keep that check; it is the only
    double-free guard on the remote path.

## 14. Verification performed (read-only lane)

- No C++ and no Rust build was run (lane is explicitly read-only; upstream cannot compile on
  riscv64 because micron has no riscv64 branch - recorded in `.jcode/skills/cpp-rust-tooling/SKILL.md`).
- `fib_tree.hpp:33-58`, `:68-72`, `:92-113`, `:135-145`, `:282-292` were re-implemented in Python
  (appendix probes 1-2) and reproduce all five `static_assert`s and the `:74-83` node identity; the
  four layouts, `count = 1017`, `max_rank = 12`, `root_count = 5`, and the yields/rank tables above are
  from that model, not from the C++ binary.
- A model `FibTree` in Python ran, per shape, 400 randomised 300-operation take/release interleavings
  plus a full drain: no grant exceeded `pages`, free units were conserved, and every sequence returned
  to the initial `mask` (0 lost units). The rank-1 two-leaf split and the shape-3 sentinel case
  (`node 1013`, `sibling == 0`) were exercised directly.
- Struct sizes/offsets in sections 2, 3, 5, 7, 8, 9 come from a System-V alignment model (probe 2-3)
  and match every `__builtin_offsetof`/size that `inspect.hpp:44-95` publishes for the default config;
  they were not read out of a compiled binary. The model is what caught the `u16`-mask detail in
  `__fib_layout` and `__fib_tree`: reading the declarator lists as separate types gives `sizeof = 76`
  and `state@4128` instead of the correct 70 and 4126.
- `__fib_run::index`'s reciprocal was exhaustively checked for all 128 classes, all 1..128 slot counts,
  every exact slot start, under four `(head, rz)` combinations: 0 mismatches. Non-slot offsets are
  rejected by the exactness test as intended.
- `__fib_classes_by_size` was recomputed: 25 magazines, classes
  `1..16,18,24,32,40,48,64,80,96,128`, worst slack 47 bytes below the `:44-50` assert bound.

## Appendix: probe scripts (committed alongside this document)

Copied out of scratch so the derivation survives a scratch wipe, and re-run from this directory to
confirm each still exits 0:

- `docs/fib-probes-sam/fib-probe-sam.py` (156 lines) - topology, the four layouts, the yields table,
  the rank table, and re-checks of every `static_assert` in `fib_tree.hpp`.
- `docs/fib-probes-sam/fib-probe2-sam.py` (292 lines) - System-V alignment model for every struct,
  plus the randomised `take`/`release` conservation tests and the exhaustive `Run::index` reciprocal
  check.
- `docs/fib-probes-sam/fib-probe3-sam.py` (63 lines) - struct sizes across config variants
  (64/32-bit, redzone on/off, scrub on/off) and the run-geometry table.

Provenance note: the first pass of the alignment model treated each declarator in a shared-type
declaration as its own type, which produced `sizeof(__fib_layout) = 76`, `__fib_tree::state @ 4128` and
`sizeof(__fib_direct) = 1152`. Re-reading `fib_tree.hpp:89`, `:153-154`, `:156` and
`fib_runs.hpp:97 / :143` against the actual declarator lists, plus recomputing with the correct
40-byte `__fib_region`, gives the values in this document (70, 4126, 128). The scripts in
`docs/fib-probes-sam/` are the corrected versions.
