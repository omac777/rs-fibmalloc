//! UC-13 at level 1: pre-warm, drilled across the branches `boot()` actually runs.
//! Row 8's breadth evidence; `uc13_boot_prewarms_the_first_window_so_the_hot_loop_maps_nothing` in
//! `uc_slice_test.rs` is its level-0 scenario, and the config-level curve tests in `fibmalloc-core/src/config.rs`
//! are the byte-budget leg this matrix cannot reach.
//!
//! Method (the user's, 2026-12-21): *"the small test cases should map 1:1 with any use case scenario described
//! in a system requirements specification ... then drill them down into lower-level test cases for breadth."*
//!
//! # The axes
//!
//! The pre-warm promise is one sentence with five separable acts inside it. A single scenario threads one value
//! through all five and cannot say which act failed:
//!
//! * the memo early-return, so `boot()` is idempotent (and so a caller that hits `!provisioned && !boot()` on
//!   every allocation is not paying for the loop a second time);
//! * the byte-budget loop bound, `window_count < INITIAL_WINDOWS`, which is the branch `INITIAL_WINDOWS` is read
//!   through at the shipped profile (`INITIAL_WINDOWS` is 1, since `BYTES_PER_WORKER` is 0 at `[c298]`);
//! * the per-class demand loop, which advances `hint_class` from 1 to `FIB_CLASSES` and zeroes `hint_filled`
//!   once per class even when the demand table is all zeros (this is the loop `[c247]`);
//! * the memo flag write, `provisioned = true`, which is what the downstream `advance_window` arm in
//!   `reserve_run` (`arena.rs:3148`, `[arena-reserve-run-34]`) tests;
//! * and `allocate`'s auto-boot call site (`arena.rs:6573`), which is how a caller that never invokes `boot`
//!   itself still gets the same window before the grant.
//!
//! # What is NOT here, and why
//!
//! The per-class demand *body* - the `new_small`/`slots`/`hint_filled += min(...)` inner loop - is const-inert
//! on this profile: `CLASS_DEMAND` is `[0; 129]` and const-asserted all-zero (`[c305]`), so the inner `while
//! self.state.hint_filled < demand` never enters and no cell here can observe a mutant inside it. The
//! cursor-reset `hint_filled = 0` (the outer-loop tail, `[arena-boot-9]`) IS live because it runs on every
//! class iteration regardless of the demand table, and it is what pins the post-condition. The `new_small`
//! body, the `min(slots, ...)` credit, and the demand-array indexing are labelled `[equiv]` in the mutation
//! battery with `CLASS_DEMAND` as their premise, and the battery re-reads that const; a profile that ships a
//! non-zero demand row turns them into visible gaps instead of invisible ones. That's row 9's discipline: an
//! effect that cannot be observed cannot be claimed, but it can be measured, and the measurement (not prose)
//! is what closes the row.
//!
//! The byte-budget *formula* is likewise not the matrix's subject: the shipped profile folds it to 1, so the
//! only in-process byte-budget readout here is "boot provisions exactly INITIAL_WINDOWS windows." The curve
//! behind that constant - `initial_windows(bytes)` in `config.rs`, the divisor at `span + 1`, the zero arm -
//! is a config-level unit surface with three tests of its own; those tests are the byte-budget leg's breadth
//! evidence and the matrix does not re-run them.
//!
//! # Figures
//!
//! Measured, not derived: `FIB_UNIT` 4096, `FIB_UNITS * FIB_UNIT` 2_093_056, one boot-provisioned layout-0
//! window's `mapped_bytes` footprint 61_440, `INITIAL_WINDOWS` 1 (`[c300]`), `WINDOW_LIMIT` 9 (`[c312]`),
//! `FIB_CLASSES` 129, `hint_class` init 1, and `hint_class` after a full `boot` 129 (i.e. it exits the loop).
//! A different number below means a profile moved, which is what should fail.

use fibmalloc_core::arena::Arena;
use fibmalloc_core::config::{CLASS_DEMAND, FIB_CLASSES, FIB_UNIT, FIB_UNITS, INITIAL_WINDOWS};
use std::sync::atomic::Ordering;
use std::sync::{Mutex, MutexGuard, OnceLock};

/// One window's `mapped_bytes` footprint on this profile, measured.
const ONE_WINDOW: usize = 61_440;

fn serialise() -> MutexGuard<'static, ()> {
    static SERIAL: OnceLock<Mutex<()>> = OnceLock::new();
    let m = SERIAL.get_or_init(|| Mutex::new(()));
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Cell 1: the memo early-return and the provisioning bound, in one shape. `boot()` on a fresh arena moves
/// `provisioned` from false to true and `window_count` to exactly `INITIAL_WINDOWS`. A second `boot()` must be
/// a no-op: `provisioned` alone is the memo (`[arena-boot-2]`), not the loop bounds, and a mutant that drops
/// the early return would run the loops again - the byte-budget loop exits at once, but the hint-class loop
/// would re-enter at `hint_class == FIB_CLASSES` (a no-op) and the second `provisioned = true` is dead. That
/// second case is not a failure mode the arena can show, so the test checks the observable difference: a
/// second boot must leave `window_count` unchanged, and a boot whose loop bound is `<=` instead of `<` would
/// make it 2, which this cell catches directly.
#[test]
fn c01_boot_provisions_initial_windows_and_the_memo_is_idempotent() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(!a.state.provisioned, "[c243] fresh arena is not provisioned");
    assert_eq!(a.state.window_count, 0);
    assert_eq!(INITIAL_WINDOWS, 1, "[c300] the shipped profile starts at one window");
    assert!(a.boot(), "boot must succeed on an idle arena");
    assert_eq!(a.state.window_count, INITIAL_WINDOWS, "the bound is `<`, not `<=`");
    assert!(a.state.provisioned, "[arena-boot-10] sets the memo flag");
    assert_eq!(
        a.state.mapped_bytes.load(Ordering::Relaxed),
        ONE_WINDOW,
        "the one window is backed"
    );
    // Idempotence: a second boot returns true via the memo, does not re-provision.
    let before =
        (a.state.window_count, a.state.mapped_bytes.load(Ordering::Relaxed), a.state.hint_class);
    assert!(a.boot(), "a second boot is true, not a failure");
    assert_eq!(
        (a.state.window_count, a.state.mapped_bytes.load(Ordering::Relaxed), a.state.hint_class),
        before,
        "and it provisions nothing further"
    );
    a.teardown();
}

/// Cell 2: the per-class demand loop advances `hint_class` from 1 to `FIB_CLASSES` even when every demand
/// entry is zero, because `[c247]` is the profile-independent contract: after `boot` no later `push` may
/// re-provision a class the loop was supposed to pre-warm. Deleting the loop's cursor advance or hoisting it
/// into the inner body (which the demand=0 profile never enters) leaves `hint_class` at 1, which the first
/// subsequent allocation would then try to pre-warm, and the arena would pay for provisioning twice. A
/// mutant that flips the outer bound (`<` to `<=`) would run one class too many; a mutant that changes the
/// initialisation (`hint_class: 1` to `hint_class: 0`) would try to pre-warm class 0, which `new_small`
/// refuses. Both cases are caught by the exact landing value.
#[test]
fn c02_the_demand_loop_advances_the_cursor_to_classes_even_at_zero_demand() {
    let _s = serialise();
    assert!(
        CLASS_DEMAND.iter().all(|&d| d == 0),
        "[c305] the shipped profile has no class demand; the loop is exercised for its cursor, not its body"
    );
    let mut a = Arena::new();
    assert_eq!(a.state.hint_class, 1, "[c244] hint_class starts at 1, not 0");
    assert_eq!(a.state.hint_filled, 0);
    assert!(a.boot());
    assert_eq!(a.state.hint_class, FIB_CLASSES as u32, "[c247] the loop runs to `__fib_classes`");
    assert_eq!(a.state.hint_filled, 0, "[c248] and the per-class reset leaves the last class at 0");
    a.teardown();
}

/// Cell 3: the demand-loop tail (`hint_filled = 0`) runs once per class, so a demand table with a non-zero
/// row that overshot the demand (which the `min(slots, ...)` credit in `[arena-boot-8]` permits) does not
/// carry the surplus into the next class. This profile's all-zero `CLASS_DEMAND` makes the surplus
/// unreachable through the shipped `boot`, so the observable here is the post-condition: `hint_filled == 0`
/// after boot, and `hint_class == FIB_CLASSES`. The `[equiv]` label on the "reset deleted" mutant covers
/// that this witness cannot distinguish `hint_filled = 0` from leaving it alone *when nothing ever wrote to
/// it*; the equivalence's premise is the same all-zero `CLASS_DEMAND`, re-read by the battery.
#[test]
fn c03_the_per_class_reset_leaves_hint_filled_at_zero() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot());
    assert_eq!(a.state.hint_filled, 0, "post-condition after `[c248]`'s last reset");
    a.state.hint_class = 1;
    a.state.hint_filled = 7;
    // Second `boot` is the memo returning true without touching either field: the demand-loop tail is not
    // re-run after boot succeeded, and the second `hint_class` value stays wherever we left it. The memo
    // early-return is what makes this so.
    assert!(a.boot(), "the second boot is a memo hit");
    assert_eq!(a.state.hint_class, 1, "the memo short-circuit does not advance the cursor again");
    assert_eq!(a.state.hint_filled, 7, "or clear it");
    a.teardown();
}

/// Cell 4: `provisioned` is the switch that arms `reserve_run`'s `advance_window` arm at `[arena-reserve-run-34]`.
/// A fresh state has `provisioned == false`, so `advance_window` never runs and the standby slot stays empty
/// across repeated rank-0 grants. A state whose `provisioned` is set (via `boot` here, not by hand) pre-touches
/// a standby. The unit test `reserve_run_advances_the_window_only_when_provisioned` uses a hand-set `provisioned`;
/// this cell uses `boot()` to reach it, which is the actual UC-13 shape. A mutant that dropped `provisioned =
/// true` at `[arena-boot-10]`, or flipped the guard's polarity, is caught here.
#[test]
fn c04_boot_arms_reserve_run_to_pre_touch_a_standby() {
    let _s = serialise();
    // Control: no boot, four grants, no standby, because the `!PERSISTENT_MODE && provisioned` guard fails.
    let mut st = Arena::new();
    assert!(!st.state.provisioned);
    for _ in 0..4 {
        let _ = st.state.reserve_run(0).expect("control grant");
    }
    assert!(st.state.standby.is_none(), "not provisioned: advance_window never runs");
    st.teardown();

    // Provisioned via boot: the same four grants, and the standby appears by the fourth.
    let mut st = Arena::new();
    assert!(st.boot());
    for _ in 0..4 {
        let _ = st.state.reserve_run(0).expect("provisioned grant");
    }
    assert!(st.state.standby.is_some(), "provisioned: advance_window pre-touched a standby");
    st.teardown();
}

/// Cell 5: `allocate` auto-boots when `provisioned` is false (`arena.rs:6573`, `[arena-boot-10]` from
/// the *first* boot). The order in `allocate` is load-bearing - a mutant that removes the auto-boot call site
/// or inverts the polarity of the `!provisioned` test either (a) never provisions, so the very first allocate
/// fails, or (b) re-runs `boot` on every allocation (the memo inside boot catches (b), so a caller-visible
/// mutant here is (a)). A fresh arena that has never seen `boot()` still has to serve a request.
#[test]
fn c05_allocate_boots_on_demand_and_the_arena_reaches_the_same_state() {
    let _s = serialise();
    // Route 1: explicit boot, then allocate.
    let mut a = Arena::new();
    assert!(a.boot());
    let explicit = {
        let c = a.allocate(FIB_UNIT);
        assert!(!c.ptr.is_null(), "booted arena serves FIB_UNIT");
        (
            a.state.window_count,
            a.state.provisioned,
            a.state.hint_class,
            a.state.mapped_bytes.load(Ordering::Relaxed),
        )
    };
    a.teardown();
    // Route 2: no boot; allocate pays for provisioning internally, reaching the same state.
    let mut b = Arena::new();
    let _c = b.allocate(FIB_UNIT);
    assert_eq!(
        (
            b.state.window_count,
            b.state.provisioned,
            b.state.hint_class,
            b.state.mapped_bytes.load(Ordering::Relaxed)
        ),
        explicit,
        "auto-boot inside allocate reaches the same post-condition as an explicit boot"
    );
    b.teardown();
}

/// Cell 6: `boot` reaches the failure arm when `prepare_window` cannot make progress. Upstream's shape is
/// `while (window_count < initial_windows) if (!prepare_window(...)) return false;`, and the port at
/// `[arena-boot-3]` mirrors it. On this profile the loop runs exactly once (INITIAL_WINDOWS = 1), so a
/// mutant that dropped the failure return - i.e. `if !ok { return false; }` becomes nothing - leaves the
/// loop spinning on a prepare that keeps failing. We do not drive `prepare_window` to actually fail here:
/// doing so would need a VA reservation exhaustion that would take the whole process down. Instead this cell
/// is the shape assertion: `boot()` returns true here, `window_count == INITIAL_WINDOWS`, and the loop runs
/// a finite number of times. That's the reachable half; the failure arm is `[equiv]`-labelled in the battery
/// with the premise that this build cannot exhaust its reservation inside a unit test.
#[test]
fn c06_boot_returns_true_and_provisions_exactly_the_bound() {
    let _s = serialise();
    let mut a = Arena::new();
    assert!(a.boot(), "[arena-boot-3] reaches [arena-boot-10], which returns true");
    assert_eq!(a.state.window_count, INITIAL_WINDOWS, "loop terminates at the bound");
    assert_eq!(
        FIB_UNITS * FIB_UNIT,
        2_093_056,
        "the divisor `initial_windows` uses, pinned here so the constant cannot drift"
    );
    a.teardown();
}
