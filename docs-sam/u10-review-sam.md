# U10 review: `Arena::resize` concurrency deviations

Reviewer: wolf. Date: 2026-12-21. Scope: the uncommitted +204-line `Arena::resize`
port in `fibmalloc-core/src/arena.rs:7142`-`:7221` (single diff hunk `@@ -7017,0 +7018,204 @@`),
judged against upstream `fibmalloc-upstream-sam/src/arena.hpp:1184`-`:1217` and this
crate's actual threading model. All line citations are the current working-tree state.

Locks held: `fibmalloc-core/src/arena.rs` (acquired with `--adopt`, dirty state recorded).
No commit was made; the file stays dirty and locked.

---

## VERDICT 1: `pub fn resize` + `#[allow(clippy::not_unsafe_ptr_arg_deref)]` (`arena.rs:7141`-`:7142`)

**ACCEPT the decision, MODIFY the hygiene. The safe signature is sound today; the
allow is load-bearing and correctly justified.**

Reasoning chain, each step measured:

1. The only pointer dereference of `p` in the body is the copy at `arena.rs:7216`
   (`copy_nonoverlapping(p, fresh.ptr, bytes)`), reached only after `p.is_null()`
   returned (`:7145`) and `old == 0` returned (`:7157`). The shrink arm (`:7172`-`:7183`)
   returns the pointer without dereferencing; the redzone arm at `:7174` is
   const-folded dead (`config.rs:140`, asserted `!REDZONE` at `config.rs:402`).
2. `old != 0` *is* the liveness proof. `size_of_alloc` (`arena.rs:6108`) resolves `p`
   through `region::lookup` + the owner check + the extent test, and reports 0 for a
   foreign, dead, or out-of-reservation pointer. So the lint fires on a formality
   ("public fn derefs a raw ptr arg without `unsafe`"), not a missing precondition:
   the function checks the precondition itself. Upstream agrees in shape —
   `malloc.hpp:499` calls resize on pointers it may not have allocated, relying on the
   `old == 0` refusal, which a safe Rust signature preserves without an `unsafe` block
   at the caller.
3. The allow was confirmed **load-bearing**, not cargo-culted: with the attribute
   deleted on a scratch copy of the repo (never the shared tree), cold clippy fails:
   `error: this public function might dereference a raw pointer but is not marked
   'unsafe'` (`clippy::not_unsafe_ptr_arg_deref`, deny-by-default, rc=101).
4. The codebase precedent is consistent: `size_of_alloc` (`:6107`), `is_valid_block`
   (`:6168`) carry the same allow with the opposite rationale (body reads nothing at
   `p`), documented at `:7133`-`:7135`. The divergence is evidence-based, not drift.

What was wrong and is fixed: the rationale's continuation line at `:7140` was written
as a second doc-paragraph item, which clippy rejected as `doc_lazy_continuation`
(pre-edit verbatim: `help: indent this line ... 7140 | ///    without an unsafe block`,
`error: could not compile fibmalloc-core (lib) due to 1 previous error`). The fix
reindents it to the list body. Note this is why the pre-edit clippy run failed —
*not* the `not_unsafe_ptr_arg_deref` lint; the allow was already correct on day one.

## VERDICT 2: `drop(_access)` before `push`/`pop`, retaking the token inside them (`arena.rs:7151`-`:7152`, `:7186`, `:7188`, `:7219`)

**ACCEPT for today's threading model, with the boundary stated in the doc comment
(deviation 5, `:7110`-`:7126`). Not unsound; unlike C++, and provably unreachable
here.**

1. Mechanical necessity, verified: `let Arena { state, gate } = self;` (`:7151`) borrows
   `self` disjointly so `state.size_of_alloc`/`state.release` run while `_access` lives;
   but `push` (`:6753`) and `pop` take `&mut self`, which requires the whole `Arena`,
   so the `Access` guard (which holds `&gate`) must drop first. Without
   `drop(_access)` the function does not borrow-check. Upstream holds
   `__fib_gate::owner` across `push` (`arena.hpp:1188`, `:1211`) and `pop`
   (`:1192`, `:1215`); it can, because C++ has no aliasing checker.
2. The exposed window is exactly one: between `push` returning `fresh` (`:7188`) and
   `self.pop(p, 0)` (`:7219`), no Exclusive is held, so the pair (grant new, free old)
   is not atomic against a concurrent `borrow()`. Each end is individually consistent:
   `push` commits its metadata mutations before its own token drops (`:6902`), and
   during the window `p` is still outstanding, which is the pre-resize state.
3. Why it is not reachable today (all measured, not assumed):
   - `gate.borrow()` has **zero non-test callers** crate-wide (the only production
     `acquire`/`borrow` sites are inside `push`/`pop`/`release`-adjacent methods that
     hold `&mut self` themselves: `:6765`, `:7152`, `:7522`, `:7632`, `:7695`);
   - `Arena` is **`!Send` and `!Sync`**. A scratch-crate probe compiling
     `fn assert_send<T: Send>()...; assert_send::<Arena>()` against this source fails
     on `NonNull<Window>` (`runs.rs:604`-`:606` states the omission of Send/Sync is
     deliberate, "a wrong Sync is exactly the kind of claim that cannot be taken back").
     With `&mut Arena` pinned to one thread and no way to hand the arena to another,
     no second thread can observe the window.
   Therefore: no soundness defect in the current build. The doc comment already
   records this rather than hiding it (`:7118`-`:7126`), names the fix
   (`ArenaState::push(&mut ArenaState, &Owner<'_>)`, a U8 API change outside this
   unit), and I verified the fix target is real — `push` already forwards
   `state`-level work (`:6763`).
4. One genuine improvement over upstream sits inside the window: the
   `debug_assert!(fresh.len >= n)` at `:7201`-`:7206`. Upstream assumes
   `__push`'s grant covers `n`; the port checks the only assumption a future `push`
   change could break silently (push reports capacity, `:6815`, `:6868`). Existing
   tests already lean on the guarantee (`arena_test.rs:9362`:
   "`:834`-`:839` must never under-provision"), so the debug_assert has friends.

## VERDICT 3: ordering of the non-atomic `region.owner` read (`arena.rs:5197`, via `release`'s `lookup` at `:5178`)

**ACCEPT. The acquire/release pairing is real, already documented at the storage
site, and the one residual hazard (region reuse) is upstream's too, documented in
`region.rs`.**

1. Publication chain, field-by-field:
   - `Region` (`region.rs:66`-`:84`): `owner: Option<Owner>` (`:71`) is a plain field;
     only `frozen` is atomic (`:83`).
   - Writer: `region::back` (`region.rs:420`) fills `owner` before the region is
     published; `publish` (`region.rs:309`) makes it reachable only through
     `Release` stores — sheet entry `region.rs:333`, flat-table paths `:263`, `:274`.
   - Reader: `lookup` (`region.rs:395`) loads the sheet entry with `Ordering::Acquire`
     (same at `:363` for the flat table). Acquire-load-after-Release-store is the
     textbook pairing: a reader that observes the region pointer also observes the
     pre-publication `owner` write. `release()` at `:5178` resolves through
     `lookup` before reading `region.owner` at `:5197`, so the ownership check reads
     published, non-stale memory.
   - The discipline is codified in the module note `region.rs:24`-`:28` ("fields are
     written once by `back` before `publish`, and the publish store is a Release, so
     an Acquire load that finds the pointer also sees every field"), with `frozen`
     named as the deliberate exception — matching upstream keeping `frozen` a plain
     bool under the owning gate (`arena.hpp:1275`).
2. Residual hazard, correctly scoped: a reader can hold a `Region` pointer while the
   owner recycles its storage (`unback`/`unpublish`, `region.rs:519`, call sites
   e.g. `arena.rs:4414`, `:6042`). `region.rs:30`-`:41` states this head-on ("the
   bounds test at the end of `lookup` reads `base` and `bytes` from memory the owner
   may already have recycled... Upstream lives with this because regions are embedded
   in the very allocations they describe"). The port inherits rather than solves it,
   which is faithful to the C++ (`fib_region.hpp:39`).
3. Boundary where it *does* bite resize, and why not yet: the hazard becomes live
   exactly when 2's preconditions die — multi-threaded arenas via Send/Sync markers,
   or an owner token that lets a `borrow()` thread call `release` on a region another
   thread is retiring. The same phase-4 work that adds Send/Sync must add region
   lifetime protection (hazard pointers or retire-only-when-unmapped, as
   `region.rs:37`-`:38` hints); a bare `unsafe impl Send/Sync` on `Arena` without it
   would make this read racy. Today's redzone-false + single-thread profile keeps the
   comparison monotonic (`:5196`-`:5197`), which is all resize's trust in `owner`
   rests on.

## MEASURED OUTPUTS

Toolchain for all runs: `rustc 1.102.0-nightly (fb83c26bd 2026-12-12)`,
`miri 0.1.0 (fb83c26bd6)`, riscv64gc-unknown-linux-gnu.

Pre-edit (first actions on acquisition, shared target dir):

- `cargo +nightly fmt -p fibmalloc-core -- --check` → **rc=1**, drift reported at
  `arena.rs:7171` (the `unreachable!` call site).
- `cargo +nightly clippy --release -p fibmalloc-core --all-targets -- -D warnings` →
  **rc=101**, verbatim: `error: this public function might dereference a raw pointer`
  was *absent*; the failure was `doc_lazy_continuation` at `:7140` with
  `help: indent this line` and `-D clippy::doc-lazy-continuation implied by -D
  warnings`; `error: could not compile fibmalloc-core (lib) due to 1 previous error`.
- `cargo +nightly check --release -p fibmalloc-core` → rc=0, but in 0.13s, i.e. a
  warm/replayed fingerprint; not counted as a real measurement.

Post-edit, cold (fresh `CARGO_TARGET_DIR` under `$JCODE_SCRATCH_DIR`, shared target
untouched, `-j 4`; log: `$JCODE_SCRATCH_DIR/u10-wolf-cold-sam.log`):

- `cargo +nightly check --release -p fibmalloc-core` → **rc=0**
  (`Compiling libc v0.2.191; Checking fibmalloc-core v0.1.0; Finished ... 6.04s`)
- `cargo +nightly fmt -p fibmalloc-core -- --check` → **rc=0**
- `cargo +nightly clippy --release -p fibmalloc-core --all-targets -- -D warnings` →
  **rc=0** (`Checking fibmalloc-core v0.1.0; Finished ... 7.81s`)

Negative control (scratch copy at `$JCODE_SCRATCH_DIR/u10-nolallow-sam-repo`, allow
line removed, cold clippy `--lib`): **rc=101**,
`error: this public function might dereference a raw pointer but is not marked
'unsafe'` — proves the allow at `:7141` is required, not decorative.

Const-fold proof for VERDICT 1 step 1 (`$JCODE_SCRATCH_DIR/u10-wolf-asm-sam.log`):
`cargo +nightly rustc --release -p fibmalloc-core --lib -- --emit=asm` (rc=0, isolated
target dir) → in the 36,587-line emitted `.s`, `grep -c 'resize: redzone rewrite'` =
**0**, i.e. the `:7174`-`:7178` arm and its `unreachable!` payload are absent from the
release codegen, as `if const { REDZONE }` with const-false `REDZONE` requires.
Sensitivity controls in the same file: the sibling const-false arm message
(`check_oom is dead`, `:6571`) is likewise 0, while three definitely-live release-path
panic strings from the same module (`release: direct_of on a non-null region cannot be
null` etc.) appear with count 1 — the method distinguishes eliminated code from
present code, so 0 is evidence of folding, not of a broken grep.

Miri feasibility probe (`$JCODE_SCRATCH_DIR/u10-wolf-miri-sam.log`): existing U9 test
`size_of_alloc_reports_the_grant_this_arena_made` under
`MIRIFLAGS=-Zmiri-disable-isolation -Zmiri-strict-provenance cargo +nightly miri test`
→ hard stop at `va.rs:115`: `error: unsupported operation: Miri does not support calls
to mmap/mprotect with protections other than PROT_READ and PROT_READ|PROT_WRITE`
(PROT_NONE reservation; backtrace `map_reserved`→`region::back`→`prepare_window`→
`boot`). Verdict: **do not add a miri gate to `scripts/run-gates-sam.sh`.** Any
resize test must boot the arena through the real mapping path, so no current or
foreseeable resize test can run under Miri. The crate already knows: the U8-narrowing
lane documents the same refusal and keeps real-mapping tests on the native runner
(`arena_test.rs:6938`-`:6945`). Recommendation: keep the filtered Box/Vec-fixture
Miri runs as the pointer-arithmetic tool, and cover resize on the native runner plus
the `debug_assert` at `:7201`; if Miri ever gates arena code it needs a va.rs mock
seam first, which is a separate lane's decision.

## CHANGES MADE

Two edits, both inside the resize block, both hygiene only (no semantics changed):

1. `arena.rs:7140` — reindented the doc-comment continuation line that tripped
   `clippy::doc_lazy_continuation` (`///` paragraph broken mid-list-item).
2. `arena.rs:7174`-`:7178` — applied rustfmt's form for
   `if const { crate::config::REDZONE } { unreachable!(...) }` (line wrapping),
   clearing the `cargo fmt --check` drift at `:7171`.

`git diff --numstat`: +204/-0 against HEAD — the original resize port plus these two,
one hunk; nothing else in the file was touched. No commit. Lock on `arena.rs` retained.

## OPEN QUESTIONS

1. Should the deviation-5 note (`:7118`-`:7126`) also cite the two reachability facts
   I verified (no non-test `gate.borrow` callers; `Arena: !Send + !Sync`)? They
   strengthen "not a hole today" from argument to measurement, but adding them is a
   doc change on coordinator-owned narrative (plan §4(iv)), so I left them out of the
   code pending the coordinator's call.
2. `push_reenters_the_gate_it_narrowed` (`arena_test.rs:10111`) shows gate nesting is
   a tested shape upstream-side; resize's window has **no test** (none exists, and one
   can't run under Miri). When U10's test lane lands, a native test that borrows →
   resizes mid-window → observes `p` still live would pin the documented behavior.
   Whose lane?
3. The `redzone_rewrite` arm is `unreachable!` while `LAUNDER`-style arms elsewhere
   (`:6570`) abort. `:7097`-`:7099` justifies the choice (fall-through and abort both
   reach `return p`). I accept it; flagging only that a release-profile
   `unreachable!` is UB-if-taken, so any future `REDZONE=true` flip must land with
   that arm's body, not without it — already gated by the `config.rs:402` assert.
