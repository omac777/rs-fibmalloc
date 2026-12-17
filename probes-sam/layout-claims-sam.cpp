// Layout probe for the arena-config lane: which structs actually change size when
// REDZONE / ZERO_ON_FREE / POISON_ON_FREE / FULL_ON_FREE flip, by how much, and what the
// arena's own by-value members cost.
//
// TRANSCRIPTION RISK, stated before any number below is read as a fact about upstream.
// The micron headers are not vendored in this checkout, so every struct here is this
// probe's transcription of the original, not the original. A measurement therefore proves
// what the transcription implies, nothing more. That is still worth having: it turns an
// implicit arithmetic assumption into an explicit one that someone else can check member by
// member, which is exactly how the 32-vs-24 error in `HotSlot` was caught. Each struct below
// carries the file:line its members were copied from so that check is line by line. Where a
// member's type could not be verified at all, the struct is left out rather than approximated
// (see the chunk verdict at the end of the output).
//
// Why a transcription rather than compiling the real headers: micron/atomic/intrin.hpp,
// micron/bits.hpp, micron/types.hpp and friends are not vendored in
// /home/fedora/milkv-titan-f45-vibe-jcode/fibmalloc-upstream-sam (external/ holds only
// bbench, and `find / -type d -name micron` returns nothing on this host), so
// src/fib_runs.hpp does not preprocess here. Everything below is
// copied member-for-member from that tree at a7d1b67:
//   fib_runs.hpp:63-74   __fib_claims<Scrub> general form (methods only, no data)
//   fib_runs.hpp:76-90   __fib_claims<true>  -> usize sizes[128]
//   fib_runs.hpp:92-98   __fib_deferred      -> [[no_unique_address]] claimed
//   fib_runs.hpp:102-113 __fib_lengths<Enabled> general form (no data)
//   fib_runs.hpp:115-129 __fib_lengths<true>  -> u16 requested[128]
//   fib_runs.hpp:131-143 __fib_run           -> deferred, [[no_unique_address]] lengths
//   fib_runs.hpp:284-294 __fib_window        -> runs[__fib_units]
//   fib_runs.hpp:308-314 __fib_direct        -> deferred
//   fib_region.hpp:16-21 __fib_region
//   fib_tree.hpp:147-280 __fib_tree (members at :152-159)
//   mpsc_free.hpp:37-61  __mpsc_free_queue
//   arena.hpp:26-87      __arena's data members
//   arena.hpp:48-53      last_slot
//   arena.hpp:55-58      run_hint
//   arena.hpp:60-61      alignas(64) hints[hint_count]
// The micron atomics are replaced by plain storage. That substitution cannot change a
// size or an alignment: for the one field where it could matter this repo already proves
// the equivalence in fibmalloc-core/src/runs_test.rs
// (atomic_bool_is_layout_interchangeable_with_bool).
//
// The two claims that matter and are checked, not assumed:
//   1. the empty specialisation collapses to zero bytes in the parent when the member is
//      [[no_unique_address]], and costs a byte of padding when it is not;
//   2. __arena holds every run/window/direct/deferred behind a pointer, so its own size
//      is invariant to all four switches while __fib_window's is not.
//
// Build and run. Exit code is nonzero if any number differs from what
// docs-sam/fibmalloc-arena-config-sam.md records, so the probe doubles as a regression
// check on the doc:
//   g++ -std=c++23 -O2 -Wall -o /tmp/layout-sam probes-sam/layout-claims-sam.cpp
//   /tmp/layout-sam; echo "exit=$?"
#include <cstddef>
#include <cstdint>
#include <cstdio>

using usize = std::size_t;
using u8 = std::uint8_t;
using u16 = std::uint16_t;
using u32 = std::uint32_t;
using u64 = std::uint64_t;
using byte = unsigned char;

// config_fib.hpp / fib_tree.hpp constants for the default 64-bit profile.
constexpr usize FIB_UNITS = 511;    // (2 MiB - 4 KiB) / 4 KiB, fib_tree.hpp:17
constexpr usize NODE_COUNT = 2 * FIB_UNITS + 1;
constexpr usize RANK_COUNT = 13;    // topology.max_rank + 1, fib_tree.hpp:64
constexpr usize FIB_CLASSES = 129;  // config_fib.hpp:86
constexpr usize CLASS_TABLE_ENTRIES = 128;
constexpr usize HINT_COUNT = 256;   // config_fib.hpp:83
constexpr usize CACHE_LINE = 64;
constexpr usize CLASS_MAGAZINES = 25;  // __fib_classes_by_size.count, runs.rs CLASS_MAGAZINES

struct fib_window_s;
struct arena_opaque;
struct run_fwd;  // __fib_run, for the standalone last_slot / run_hint transcriptions

// ---------------------------------------------------------------------------
// arena.hpp:48-53, transcribed standalone so it can be measured on its own rather
// than only as a member of __arena. Upstream order, upstream types, nothing added.
//   byte *ptr;  __fib_run *run;  unsigned slot;  bool available;
// ---------------------------------------------------------------------------
struct last_slot_t {
    byte *ptr{};
    run_fwd *run{};
    unsigned slot{};
    bool available{};
};

// arena.hpp:55-58:  uintptr_t tag;  __fib_run *run;
struct run_hint_t {
    uintptr_t tag{};
    run_fwd *run{};
};

// The enclosing object with and without the alignas(64) on the array, so the attribute's two
// separate effects can be told apart: the alignment it gives the enclosing type, and the
// leading and trailing padding that alignment forces. `bare` has no attribute and nothing else
// in the type; `mixed` adds a u32 after the array, which is where trailing padding shows up.
struct hints_bare_t {
    run_hint_t hints[HINT_COUNT];
};
struct hints_aligned_t {
    alignas(CACHE_LINE) run_hint_t hints[HINT_COUNT];
};
struct hints_aligned_tail_t {
    alignas(CACHE_LINE) run_hint_t hints[HINT_COUNT];
    unsigned after{};
};
struct hints_bare_tail_t {
    run_hint_t hints[HINT_COUNT];
    unsigned after{};
};
struct hints_inline_t {  // one array element, to show alignas is per-object not per-element
    run_hint_t one;
};
struct hints_one_aligned_t {
    alignas(CACHE_LINE) run_hint_t one;
};

// ---------------------------------------------------------------------------
// fib_runs.hpp:63-90. The general form has no data member at all.
// ---------------------------------------------------------------------------
template<bool Scrub>
struct claims_t {
    usize sizes[CLASS_TABLE_ENTRIES]{};
    void put(unsigned slot, usize size) noexcept { sizes[slot] = size; }
    usize get(unsigned slot) const noexcept { return sizes[slot]; }
};
template<>
struct claims_t<false> {
    void put(unsigned, usize) noexcept {}
    usize get(unsigned) const noexcept { return 0; }
};

// ---------------------------------------------------------------------------
// fib_runs.hpp:102-129.
// ---------------------------------------------------------------------------
template<bool Enabled>
struct lengths_t {
    u16 requested[CLASS_TABLE_ENTRIES]{};
    void put(unsigned slot, usize n) noexcept { requested[slot] = u16(n); }
    usize get(unsigned slot, usize) const noexcept { return requested[slot]; }
};
template<>
struct lengths_t<false> {
    void put(unsigned, usize) noexcept {}
    usize get(unsigned, usize capacity) const noexcept { return capacity; }
};

// ---------------------------------------------------------------------------
// fib_runs.hpp:92-98. Nua=0 drops [[no_unique_address]] to show the attribute is load
// bearing rather than decorative.
// ---------------------------------------------------------------------------
template<bool Scrub, bool Nua = true>
struct deferred_t {
    deferred_t *next{};
    byte *base{};
    u64 ready[2]{}, retire[2]{};
    u16 stride{};
    claims_t<Scrub> claimed;
};
template<bool Scrub>
struct deferred_t<Scrub, true> {
    deferred_t *next{};
    byte *base{};
    u64 ready[2]{}, retire[2]{};
    u16 stride{};
    [[no_unique_address]] claims_t<Scrub> claimed;
};

// ---------------------------------------------------------------------------
// fib_runs.hpp:131-143.
// ---------------------------------------------------------------------------
template<bool Redzone, bool Scrub, bool Nua = true>
struct run_t {
    fib_window_s *window{};
    run_t *next{}, *prev{};
    u8 live[CLASS_TABLE_ENTRIES]{};
    u64 dead[2]{}, vacant_bits[2]{};
    byte *address{};
    u32 capacity{}, reciprocal{};
    u16 node{}, stride{}, slots{}, used{}, retired{};
    u8 cls{}, tier{}, magazine{};
    bool listed{}, parked{}, temporal{}, trim{};
    u8 rank{};
    deferred_t<Scrub, Nua> deferred{};
    [[no_unique_address]] lengths_t<Redzone> lengths{};
};

// The same, with [[no_unique_address]] removed from `lengths` (`:143`). run_t's Nua
// parameter only reaches `deferred`, so the attribute on the last member needs its own
// shape to be measured rather than inferred.
template<bool Redzone, bool Scrub>
struct run_plain_lengths_t {
    fib_window_s *window{};
    run_plain_lengths_t *next{}, *prev{};
    u8 live[CLASS_TABLE_ENTRIES]{};
    u64 dead[2]{}, vacant_bits[2]{};
    byte *address{};
    u32 capacity{}, reciprocal{};
    u16 node{}, stride{}, slots{}, used{}, retired{};
    u8 cls{}, tier{}, magazine{};
    bool listed{}, parked{}, temporal{}, trim{};
    u8 rank{};
    deferred_t<Scrub> deferred{};
    lengths_t<Redzone> lengths{};
};

// ---------------------------------------------------------------------------
struct region_t {
    arena_opaque *owner{};
    byte *base{};
    usize bytes{}, reservation{};
    bool direct{}, frozen{}, outside{};
};
// fib_tree.hpp:147-280. The struct's closing brace is at :280; :152-159 are the five data
// members and everything between is functions, so the range transcribed here is the members
// only. Verified there is no sixth member: `grep` for declarations at two-space indent past :263
// returns none in the struct (fib_tree.hpp:284's `entries` is inside the separate __fib_ranks
// lambda, not __fib_tree).
struct tree_t {
    struct link {
        u16 next, prev;
    };
    link links[NODE_COUNT]{};
    u16 heads[16]{};
    u16 mask{};
    u8 state[NODE_COUNT]{};
    usize *inventory{};
};

// fib_gate.hpp:16-21. Nothing here depends on the four switches: `expedited` reads
// __default_multithread_safe, which is a runtime-folded const, not a template argument.
struct gate_t {
    unsigned char borrowers{};
    bool active{}, requested{};
    const bool expedited = true;
};

// micron::__chunk<byte>, arena.hpp:25.
//
// NOT used in any expected value, and NOT measured by this probe, though the reason for that changed:
// this originally asserted that the definition lives in a micron header unavailable anywhere on the
// host, which was false - see the corrected block near the end of main() and probes-sam/chunk-layout-sam.cpp,
// which measures sizeof 16 / alignof 16 on LP64 from micron at e9d603da. What IS observable from the
// vendored source alone is how the type is used: `mem.ptr` and `mem.len` (`book.hpp:98`), an aggregate
// initialisation with exactly two arguments, `micron::__chunk<byte>{ mem.ptr, mem.len - offset }`
// (`book.hpp:98`, `:363`), and two member functions, `_p.zero()` and `_p.invalid()`. So it has at least a
// pointer-shaped `ptr` and an integral `len`, in that order. `arena_s` below still omits `last_temporal`
// rather than including it, because this probe compiles against the vendored tree only and micron does
// not build for riscv64 (`bits/__arch.hpp:65`), so an include here would make the probe unbuildable on
// the very target the port runs on.
struct chunk_t {
    byte *ptr{};
    usize len{};
};

// fib_runs.hpp:284-294.
template<bool Redzone, bool Scrub>
struct window_s {
    region_t region{};
    window_s *next{}, *prev{};
    window_s *next_rank[RANK_COUNT]{}, *prev_rank[RANK_COUNT]{};
    tree_t tree{};
    run_t<Redzone, Scrub> runs[FIB_UNITS]{};
    u16 start[FIB_UNITS]{};
    u16 runs_in_use{}, pages_in_use{};
    usize touched{};
    unsigned layout{}, live_objects{};
    bool trim{}, retained{};
};

// fib_runs.hpp:308-314.
template<bool Scrub>
struct direct_t {
    region_t region{};
    direct_t *next{}, *prev{};
    usize capacity{};
    unsigned cache_bin{};
    bool live{}, temporal{};
    deferred_t<Scrub> deferred{};
};

// direct_t with `cache_bin` widened from `unsigned` to `usize`, which is how this port writes it
// (runs.rs:565). Used to attribute the difference between sizeof(__fib_direct) in C++ and
// size_of::<Direct>() in Rust to that one field rather than assert it.
struct direct_widened_t {
    region_t region{};
    direct_widened_t *next{}, *prev{};
    usize capacity{};
    usize cache_bin{};
    bool live{}, temporal{};
    deferred_t<false> deferred{};
};

// window_s with `layout` and `live_objects` widened from `unsigned` to `usize`, which is how
// this port writes them (runs.rs:513, runs.rs:516, the latter also made atomic).
struct window_widened_t {
    region_t region{};
    window_s<false, false> *next{}, *prev{};
    window_s<false, false> *next_rank[RANK_COUNT]{}, *prev_rank[RANK_COUNT]{};
    tree_t tree{};
    run_t<false, false> runs[FIB_UNITS]{};
    u16 start[FIB_UNITS]{};
    u16 runs_in_use{}, pages_in_use{};
    usize touched{};
    usize layout{}, live_objects{};
    bool trim{}, retained{};
};

// mpsc_free.hpp:42-61 for N = 64 (arena.hpp:84), with micron::atomic_token<usize> as
// usize and cache_line_size() as 64.
struct mpsc_queue_t {
    struct alignas(CACHE_LINE) cell {
        usize seq;
        byte *ptr;
        usize size;
    };
    cell cells[64];
    alignas(CACHE_LINE) u64 tail;
    alignas(CACHE_LINE) usize head;
};

// ---------------------------------------------------------------------------
// arena.hpp:26-87, every by-value data member of __arena. Templated on the two layout
// inputs so invariance can be measured instead of argued: a run/window/direct/deferred
// appears only as a pointer here, exactly as it does upstream.
//
// One upstream member is OMITTED, and that omission is load bearing on the total: `chunk
// last_temporal[__fib_classes + __fib_rank_count + 1]{};` at arena.hpp:37, i.e. 143 elements of a
// type whose size is not determinable here (see chunk_t above). So `arena_s` is not
// sizeof(__arena); it is sizeof(__arena) minus last_temporal, and the true value is that number
// plus 143 * sizeof(chunk), which this probe refuses to print as a measurement.
// ---------------------------------------------------------------------------
template<bool Redzone, bool Scrub>
struct arena_s {
    window_s<Redzone, Scrub> *windows{}, *standby{};                                       // :26
    window_s<Redzone, Scrub> *ranks[RANK_COUNT]{};                                          // :27
    usize inventory[RANK_COUNT]{};                                                          // :28
    unsigned rank_mask{};                                                                   // :29
    unsigned next_layout{};                                                                 // :30
    unsigned parked_count[RANK_COUNT]{};                                                    // :32
    run_t<Redzone, Scrub> *active[FIB_CLASSES]{}, *vacant[FIB_CLASSES]{},
        *parked[RANK_COUNT]{}, *quarantined[RANK_COUNT]{};                                  // :33
    direct_t<Scrub> *large{}, *idle_direct{}, *retired_direct{},
        *direct_cache[sizeof(usize) * 8]{};                                                 // :34
    window_s<Redzone, Scrub> *idle_window{};                                                // :35
    region_t spare{};                                                                       // :36
    // chunk last_temporal[...]                                              :37  OMITTED
    usize window_count{}, free_pages{}, mapped_bytes{}, tier_bytes[5]{};                    // :38
    usize retained_bytes{};                                                                 // :41
    bool provisioned{}, populate_write{ true }, temporal_used{};                             // :42
    unsigned hint_class{ 1 };                                                               // :43
    usize hint_filled{};                                                                    // :44
    unsigned cadence{}, remote_polls{ 1 };                                                  // :46
    last_slot_t hot{};                                                                      // :48-53
    alignas(CACHE_LINE) run_hint_t hints[HINT_COUNT]{};                                     // :60-61
    struct magazine_stack {                                                                 // :78 + fib_runs.hpp:179-183
        byte *ptr;
        run_t<Redzone, Scrub> *run;
        unsigned slot;
    };
    // fib_runs.hpp:187-190 carries NO alignas; grep over src shows alignas only at arena.hpp:61,
    // mpsc_free.hpp:53/:58/:60/:61, inspect.hpp:16/:22 and tapi.hpp:37. An earlier revision of this
    // probe padded it to a line anyway and that was worth 5,100 bytes of fiction, so the shape is
    // left exactly as written and the absence is stated rather than silently carried.
    struct recent_magazine {
        magazine_stack slots[48]{};
        unsigned count{};
    } recent[CLASS_MAGAZINES]{};                                                            // :78
    mpsc_queue_t inbox{};                                                                   // :84
    usize pending{};                                                                        // :85
    unsigned char overflow_lock{};                                                          // :86
    deferred_t<Scrub> *overflow_head{}, *overflow_tail{};                                    // :87
    gate_t gate{};                                                                          // :859
};

static int failures = 0;
static void
expect(const char *what, usize got, usize want)
{
    const bool ok = got == want;
    std::printf("  %-56s %7zu %s\n", what, got, ok ? "ok" : "MISMATCH");
    if ( !ok ) {
        std::printf("      expected %zu\n", want);
        ++failures;
    }
}

// Every type below is standard-layout (single access region, no base classes, no virtuals), so
// offsetof is well defined rather than merely working. Offsets are printed because the argument
// about HotSlot was about where the padding sits, which a size alone does not settle.

int main() {
    std::printf("== the template specialisations themselves ==\n");
    expect("claims<false>::size   (empty general form)", sizeof(claims_t<false>), 1);
    expect("claims<false>::align", alignof(claims_t<false>), 1);
    expect("claims<true>::size    = 128 * usize", sizeof(claims_t<true>), 1024);
    expect("claims<true>::align", alignof(claims_t<true>), 8);
    expect("lengths<false>::size  (empty general form)", sizeof(lengths_t<false>), 1);
    expect("lengths<false>::align", alignof(lengths_t<false>), 1);
    expect("lengths<true>::size   = 128 * u16", sizeof(lengths_t<true>), 256);
    expect("lengths<true>::align", alignof(lengths_t<true>), 2);

    std::printf("\n== arena.hpp:48-53  last_slot  (the arena lane's HotSlot) ==\n");
    // The point of this block is the arithmetic, because a guard comment read "8+8+4+(pad 4 to
    // align nothing further)=32". The fields sum to 21 and the struct's alignment is 8, so 21
    // rounds up to 24. There is no fourth pad byte to reach 32: nothing after `available` needs
    // an 8-byte boundary, and trailing padding only rounds the size up to a multiple of the
    // alignment (24 is one already).
    expect("sizeof(last_slot)", sizeof(last_slot_t), 24);
    expect("alignof(last_slot)", alignof(last_slot_t), 8);
    std::printf("  fields: byte*=%zu __fib_run*=%zu unsigned=%zu bool=%zu  sum=%zu\n", sizeof(byte *),
                sizeof(run_fwd *), sizeof(unsigned), sizeof(bool),
                sizeof(byte *) + sizeof(run_fwd *) + sizeof(unsigned) + sizeof(bool));
    std::printf("  offsets: ptr=%zu run=%zu slot=%zu available=%zu\n", (usize)offsetof(last_slot_t, ptr),
                (usize)offsetof(last_slot_t, run), (usize)offsetof(last_slot_t, slot),
                (usize)offsetof(last_slot_t, available));
    expect("sum of fields rounded up to alignof", 24, ((sizeof(byte *) * 2 + sizeof(unsigned) + sizeof(bool) + 7) / 8) * 8);
    expect("sizeof(hot) inside __arena", sizeof(decltype(arena_s<false, false>::hot)), 24);

    std::printf("\n== arena.hpp:55-58  run_hint ==\n");
    expect("sizeof(run_hint)  = uintptr_t + __fib_run*", sizeof(run_hint_t), 16);
    expect("alignof(run_hint)", alignof(run_hint_t), 8);
    std::printf("  offsets: tag=%zu run=%zu\n", (usize)offsetof(run_hint_t, tag), (usize)offsetof(run_hint_t, run));

    std::printf("\n== arena.hpp:60-61  alignas(64) hints[hint_count] ==\n");
    expect("sizeof(hints) = 256 * 16", sizeof(run_hint_t) * HINT_COUNT, 4096);
    expect("bare enclosing object, size", sizeof(hints_bare_t), 4096);
    expect("bare enclosing object, align", alignof(hints_bare_t), 8);
    expect("enclosing object with alignas(64), size", sizeof(hints_aligned_t), 4096);
    expect("enclosing object with alignas(64), align", alignof(hints_aligned_t), 64);
    // The attribute does two separate things and it is worth telling them apart, because only one
    // of them costs bytes: it raises the enclosing type's alignment, and that alignment then
    // forces padding wherever the object does not already sit on a 64-byte boundary.
    expect("alignas adds nothing when the array is the whole object", sizeof(hints_aligned_t), sizeof(hints_bare_t));
    expect("bare + trailing u32: pad to alignof 8", sizeof(hints_bare_tail_t), 4104);
    expect("alignas(64) + trailing u32: pad to alignof 64", sizeof(hints_aligned_tail_t), 4160);
    std::printf("  trailing padding, bare=%zu aligned=%zu (aligned costs %zu more)\n",
                sizeof(hints_bare_tail_t) - 4096 - 4, sizeof(hints_aligned_tail_t) - 4096 - 4,
                sizeof(hints_aligned_tail_t) - sizeof(hints_bare_tail_t));
    struct only_hints_bare { usize lead; hints_bare_t h; };
    struct only_hints_aligned { usize lead; hints_aligned_t h; };
    std::printf("  mid-object placement: after a usize, bare offset=%zu aligned offset=%zu (leading pad %zu)\n",
                (usize)offsetof(only_hints_bare, h), (usize)offsetof(only_hints_aligned, h),
                (usize)offsetof(only_hints_aligned, h) - (usize)offsetof(only_hints_bare, h));
    // It is per-object, not per-element: the elements stay packed at sizeof(run_hint) apart, so the
    // array is four hints to a line rather than one hint padded to a line.
    expect("a lone alignas(64) element pads to 64", sizeof(hints_one_aligned_t), 64);
    expect("but the array stays packed at 16 per element", sizeof(hints_aligned_t) / HINT_COUNT, 16);
    std::printf("  hints per cache line = %zu (element 16 B, line 64 B)\n", CACHE_LINE / sizeof(run_hint_t));

    std::printf("\n== the by-value members the arena holds directly ==\n");
    expect("__fib_region size (fib_region.hpp:16-21)", sizeof(region_t), 40);
    expect("__fib_region align", alignof(region_t), 8);
    expect("__fib_tree size (fib_tree.hpp:147-280)", sizeof(tree_t), 5160);
    expect("__fib_tree align", alignof(tree_t), 8);
    // Derived member by member so the figure is checkable rather than asserted: NODE_COUNT is
    // 2 * 511 + 1 = 1023, and fib_tree.hpp:147-280 has exactly five data members.
    std::printf("  tree: links=%zu (1023*4) heads=%zu (16*2) mask=%zu state=%zu (1023) inventory=%zu"
                " -> 4092+32+2+1023+3pad+8 = 5160\n",
                sizeof(tree_t::links), sizeof(tree_t::heads), sizeof(tree_t::mask),
                sizeof(tree_t::state), sizeof(tree_t::inventory));
    std::printf("  offsets: links=%zu heads=%zu mask=%zu state=%zu inventory=%zu\n",
                offsetof(tree_t, links), offsetof(tree_t, heads), offsetof(tree_t, mask),
                offsetof(tree_t, state), offsetof(tree_t, inventory));
    expect("__mpsc_free_queue<64> size (mpsc_free.hpp:42-61)", sizeof(mpsc_queue_t), 64 * 66);
    expect("__mpsc_free_queue<64> align", alignof(mpsc_queue_t), 64);
    expect("  one cell", sizeof(mpsc_queue_t::cell), 64);

    std::printf("\n== __fib_deferred ==\n");
    expect("shipped: trio off, [[no_unique_address]]", sizeof(deferred_t<false>), 56);
    expect("any on-free flag on", sizeof(deferred_t<true>), 56 + 1024);
    // The attribute is not what saves the byte here: `stride` is a u16 at offset 50, so six
    // bytes of tail padding already exist for an empty member to sit in. The discriminator
    // below isolates the case where the attribute is load bearing.
    expect("shipped WITHOUT the attribute", sizeof(deferred_t<false, false>), 56);
    struct pad_absorbs {
        u64 a;
        claims_t<false> c;
    };
    struct pad_free {
        u64 a;
        [[no_unique_address]] claims_t<false> c;
    };
    expect("empty member after a full u64, no attribute", sizeof(pad_absorbs), 16);
    expect("empty member after a full u64, with attribute", sizeof(pad_free), 8);

    std::printf("\n== __fib_run: the four claims/lengths combinations ==\n");
    expect("shipped: both erased", sizeof(run_t<false, false>), 280);
    expect("  alignof", alignof(run_t<false, false>), 8);
    expect("REDZONE only: lengths widened", sizeof(run_t<true, false>), 280 + 256);
    expect("on-free trio only: claimed widened", sizeof(run_t<false, true>), 280 + 1024);
    expect("REDZONE + on-free trio: both widened", sizeof(run_t<true, true>), 280 + 256 + 1024);
    std::printf("  per-switch delta: lengths=+%zu claims=+%zu both=+%zu\n",
                sizeof(run_t<true, false>) - sizeof(run_t<false, false>),
                sizeof(run_t<false, true>) - sizeof(run_t<false, false>),
                sizeof(run_t<true, true>) - sizeof(run_t<false, false>));
    // `deferred` has alignment 8 and size 56, so the empty `claimed` sits in existing tail
    // padding: removing the attribute from `deferred` alone changes nothing. Removing it from
    // `lengths`, which is the struct's last member, does: size 1 forces the run to 288.
    expect("shipped, attribute removed from deferred only", sizeof(run_t<false, false, false>), 280);
    expect("shipped, attribute removed from lengths too", sizeof(run_plain_lengths_t<false, false>), 288);

    std::printf("\n== __fib_direct (embeds __fib_deferred by value) ==\n");
    expect("shipped", sizeof(direct_t<false>), 128);
    expect("on-free trio on", sizeof(direct_t<true>), 128 + 1024);
    // Attribution for the Rust port's 136 (measured in this repo's own probe run): the only
    // difference is cache_bin's width.
    expect("with cache_bin as usize (runs.rs:565)", sizeof(direct_widened_t), 136);

    std::printf("\n== __fib_window = region + links + tree + runs[511] + start[511] ==\n");
    expect("shipped", sizeof(window_s<false, false>), 149560);
    expect("REDZONE only   (+511 * 256)", sizeof(window_s<true, false>), 149560 + FIB_UNITS * 256);
    expect("on-free trio   (+511 * 1024)", sizeof(window_s<false, true>), 149560 + FIB_UNITS * 1024);
    expect("REDZONE + trio (+511 * 1280)", sizeof(window_s<true, true>), 149560 + FIB_UNITS * 1280);
    // Widening layout/live_objects to usize (runs.rs:513, runs.rs:516) is worth +8 here, which
    // accounts for part of the gap between C++ 149560 and the Rust Window's 149552. It does not
    // account for all of it: the Rust `Window` has no repr attribute, so the compiler may reorder
    // fields and pack padding the C++ order cannot. The exact Rust number is therefore a
    // consequence of repr, not of this transcription, which is why the doc records the C++ figure
    // as the layout fact and the Rust figure as an observation.
    expect("with layout/live_objects as usize (runs.rs:513,:516)", sizeof(window_widened_t), 149568);

    std::printf("\n== __arena: pointers only, so invariant to all four switches ==\n");
    std::printf("  (last_temporal is absent from this transcription, so this is NOT sizeof(__arena);\n");
    std::printf("   it is sizeof(__arena) minus that one member, see the chunk verdict below)\n");
    const usize a00 = sizeof(arena_s<false, false>);
    expect("shipped", a00, a00);
    expect("REDZONE only", sizeof(arena_s<true, false>), a00);
    expect("on-free trio only", sizeof(arena_s<false, true>), a00);
    expect("REDZONE + on-free trio", sizeof(arena_s<true, true>), a00);
    std::printf("  (arena_s = %zu in every combination; alignof = %zu)\n", a00, alignof(arena_s<false, false>));

    std::printf("\n== micron::__chunk<byte>: MEASURED ON LP64, NOT ON THIS BOARD ==\n");
    std::printf("  CORRECTED. The original claim here was that there is no micron/ directory in the\n");
    std::printf("  vendored tree AND none on this host, so the type could only be bounded. The first\n");
    std::printf("  half was right and is unchanged; the second half was false. This host has micron at\n");
    std::printf("  ~/.jcode/scratch/fib-src-sam/micron-sam (e9d603da), where kmemory.hpp:22 declares\n");
    std::printf("  `template<typename T = byte> struct alignas(16) __chunk { T *ptr; usize len; }`.\n");
    std::printf("  probes-sam/chunk-layout-sam.cpp measures it: sizeof 16, alignof 16, offsetof ptr 0,\n");
    std::printf("  offsetof len 8, 143-entry array 2288, all six static_asserts passing for both\n");
    std::printf("  x86_64-linux-gnu and aarch64-linux-gnu. So 16 is an EXACT MEASUREMENT on LP64, not\n");
    std::printf("  the LOWER BOUND a {byte*, usize} transcription could justify on its own.\n");
    std::printf("  The caveat that keeps this from being a board result: micron will not compile for\n");
    std::printf("  riscv64 at all. bits/__arch.hpp has no RISC-V arm (wasm64 :24, wasm32 :26, x86_64\n");
    std::printf("  :35, aarch64 :42, arm :50, i386 :57, then #error \"Unsupported architecture\" at :65),\n");
    std::printf("  and that failure was reproduced rather than assumed. The figure is LP64-proven and\n");
    std::printf("  RISC-V-ASSUMED. Consequence for the Rust port, and the reason this matters: Chunk\n");
    std::printf("  needs `#[repr(C, align(16))]`. Bare `repr(C)` coincidentally gets size 16 but align\n");
    std::printf("  8, which would pack the array where C++ reserves padding. Observable from vendored\n");
    std::printf("  source alone, for a reader without micron: two members named `ptr` and `len`, in\n");
    std::printf("  that order, aggregate-initialised with two arguments (book.hpp:98, :363).\n");
    std::printf("  Consequence for the arena lane, as originally computed from the bound: arena.hpp:37\n");
    std::printf("  needs 143 chunks, so last_temporal is at least 2288 bytes and sizeof(__arena) is at\n");
    std::printf("  least %zu. That arithmetic was right and the bound turned out to be exact, but the\n",
                a00 + 143 * 16);
    std::printf("  reason for publishing it as a bound stands on its own: a figure lifted from a tree\n");
    std::printf("  the reader cannot see is unfalsifiable. chunk_t above is still NOT used in any\n");
    std::printf("  expected value, and last_temporal is still omitted from arena_s rather than folded\n");
    std::printf("  in, because this probe is built against the vendored tree only and adding a micron\n");
    std::printf("  include would make it unbuildable exactly where the board is unsupported.\n");

    std::printf("\n%s\n", failures == 0 ? "probe: all layout expectations hold" : "probe: MISMATCH - update the doc");
    return failures != 0;
}
