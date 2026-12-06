//! What to do for a chosen exercise, as types that make the wrong thing unsayable. A
//! tuple of optional fields admits dozens of shapes and a handful of legal ones; three
//! types close the gap:
//!
//! - [`Inventory`]: the weights you own here, **non-empty by construction**, so
//!   [`Inventory::snap`] always returns a weight you own. Kit with no registered
//!   weights isn't loadable, and the engine leaves it out (and says so) rather than
//!   guess.
//! - [`Dose`] / [`Measure`]: a sum type per metric, so a weighted lift *has* a load and
//!   a bodyweight lift has none.
//! - [`Known`]: an estimate the engine trusts; `prescribe` takes one by type, so "when
//!   I don't know, I measure" is enforced by the compiler.

use crate::num::whole;
use crate::prelude::*;
use alloc::collections::BTreeMap;

use super::ability::{Ability, Confidence, confidence_of};
use super::residual::Residual;
use super::types::ExerciseInfo;
use crate::domain::ExerciseId;
use crate::domain::{Mode, Pattern};

// ---- what a dose looks like ------------------------------------------------
//
// Here, beside `Dose`, because the ledger reads them too (`residual::judge`): one copy,
// so the coach and the ledger cannot disagree about what was asked.

/// Reps in reserve the working load targets at the top of the rep range. `0`
/// prescribes to demonstrated capacity, so the load steps only when logged sets
/// raise the e1RM past the next owned weight.
pub const TARGET_RIR: f64 = 0.0;
/// Extra reps-in-reserve when the coach is easing off — a low-readiness day, or
/// the miss-response holding/backing off. A lighter working load, fewer reps
/// asked at a given one.
pub const LOW_READINESS_EXTRA_RIR: f64 = 2.0;
/// Seconds added to a hold when progressing.
pub const HOLD_STEP_S: i32 = 5;
/// A loaded carry's working duration, and the ceiling it climbs to before the
/// weight steps instead. Double progression, with seconds where the reps go: a
/// carry that has reached the ceiling is asking for more weight, not more walking.
pub const CARRY_BASE_S: i32 = 30;
pub const CARRY_TOP_S: i32 = 60;
/// The timed carry's ladder in metres: climb the distance to the ceiling, then take the
/// next weight. It opens at 10 m, the distance these carries are walked; the 20 m
/// ceiling gives three sessions per rung (10 → 15 → 20), like the timed carry's 30 → 60
/// s.
pub const CARRY_BASE_M: i32 = 10;
pub const CARRY_TOP_M: i32 = 20;
pub const DISTANCE_STEP_M: i32 = 5;

/// Readiness score below this → hold progression (don't chase PRs on a bad day).
pub const READINESS_HOLD_BELOW: f64 = 0.40;

/// Was this a full-effort day, biometrically? `None` (health has no data, or the
/// day is too old to reconstruct) means "no reason to think otherwise" — the same
/// answer the engine gives when health is down, so a missing signal never invents
/// an easing that didn't happen.
pub fn readiness_advances(score: Option<f64>) -> bool {
    !matches!(score, Some(s) if s < READINESS_HOLD_BELOW)
}

/// The reserve the ask leaves. `advance` is "today is a full-effort day" — false
/// on a low-readiness day or while the miss-response is easing off.
pub fn reserve(advance: bool) -> f64 {
    if advance {
        TARGET_RIR
    } else {
        TARGET_RIR + LOW_READINESS_EXTRA_RIR
    }
}

/// Reps taken off the ask when the coach is easing — the rep-side twin of
/// [`reserve`], for an ask that climbs reps at a held rung rather than inverting
/// an e1RM at a target reserve. The same number said in the other unit: a rep left
/// in reserve is a rep not asked for.
pub fn eased_reps(advance: bool) -> i32 {
    whole(libm::round(reserve(advance) - TARGET_RIR))
}

/// The load whose top set of `reps` reps (leaving `rir` in reserve) matches an
/// estimated 1-rep-max of `e1rm` — inverse Epley.
pub fn load_for(e1rm: f64, reps: f64, rir: f64) -> f64 {
    e1rm / (1.0 + (reps + rir) / 30.0)
}

/// Reps within reach at `load` (leaving `rir` in reserve) given `e1rm` — Epley,
/// solved for reps. The dual of [`load_for`].
pub fn reps_at(e1rm: f64, load: f64, rir: f64) -> f64 {
    30.0 * (e1rm / load - 1.0) - rir
}

/// The weight the coach last sent the athlete to on a lift, and the reps shown there: a
/// fact about the **coach's** history, kept with the ledger that replays it.
///
/// Deriving the weight from `e1rm` each session is a fixed point (top-of-range reps at
/// `L` prescribe `L` again, R6-1); deriving it from the latest session follows every
/// bad patch down. So the rung moves only when the coach moves it: up when the reps top
/// the range and a probe is due, down when the ledger backs off.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rung {
    pub load: f64,
    /// Best reps demonstrated *at this weight* since the coach moved to it.
    pub reps: i32,
}

/// The weighted ask: which weight, and how many reps of it. One function, used by the
/// coach to write the card and by the ledger to judge it, so the two cannot ask
/// different numbers.
pub fn weighted_ask(
    inv: &Inventory,
    e1rm: Option<f64>,
    rung: Option<Rung>,
    scheme: Scheme,
    feedback: &Residual,
    recovered: bool,
) -> (f64, i32) {
    let range = rep_range(scheme, true);
    // A miss is not a day to add load on; low readiness says the same for its own
    // reason. `recovered` alone (without the miss-response) is what decides how
    // many reps come *off* the ask — easing twice for one event would double-count.
    let advance = recovered && !feedback.wants_hold();
    let probe = advance && feedback.probe_due();
    let back_off = feedback.wants_back_off();

    let Some(r) = rung else {
        // No rung yet — a fresh movement, or one whose only loaded set was the
        // calibration's hard single. Enter where the estimate says: the weight
        // owned nearest the one that puts the top of the range in reach.
        let Some(e) = e1rm else {
            return (inv.lightest(), range.low);
        };
        let reserve = reserve(advance);
        let load = working_load(inv, e, range, reserve);
        let low = whole(libm::floor(reps_at(e, load, reserve))).clamp(1, range.high);
        return (load, low);
    };

    if back_off {
        // Two misses running: the rung is too heavy, not the day. One off, and the
        // reps carry over — dropping the weight *is* the easing.
        let lower = inv.next_below(inv.snap(r.load));
        if lower < r.load - 1e-9 {
            return (lower, r.reps.clamp(1, range.high));
        }
        // Already on the lightest weight: the reps come down instead, past the
        // range floor, or a genuine regression is re-asked forever.
        return (lower, (r.reps - 1).clamp(1, range.high));
    }
    if r.reps >= range.high && probe {
        // Topped the range and a probe is due. The next owned weight guarantees
        // movement (no fixed point), but an estimate that justifies more is still
        // believed: stepping one plate at a time would lag a set logged with reps in
        // reserve.
        let stepped = inv.next_above(inv.snap(r.load));
        let load = match e1rm {
            Some(e) => stepped.max(working_load(inv, e, range, reserve(advance))),
            None => stepped,
        };
        return (load, range.low);
    }
    // Holding the rung: climb the reps on a probe, consolidate at what has been
    // shown between them, and ask fewer when the morning says to.
    let aim = if probe { r.reps + 1 } else { r.reps };
    (
        inv.snap(r.load),
        (aim - eased_reps(recovered)).clamp(1, range.high),
    )
}

/// The owned weight to work a rep range at, from an estimate: the one nearest the
/// load that puts the top of the range in reach, unless that rounds up past where
/// even the bottom of the range can be done. Then the heaviest weight where it can,
/// or the lightest owned. On a coarse rack the nearest weight can be the athlete's
/// max, and "40 kg × 1" is a test, not a working set.
fn working_load(inv: &Inventory, e1rm: f64, range: RepTarget, reserve: f64) -> f64 {
    let reachable = |w: f64| reps_at(e1rm, w, reserve) >= f64::from(range.low);
    let nearest = inv.snap(load_for(e1rm, f64::from(range.high), reserve));
    if reachable(nearest) {
        return nearest;
    }
    inv.rungs()
        .rev()
        .find(|w| reachable(*w))
        .unwrap_or_else(|| inv.lightest())
}

/// What a lift is for, which decides how many reps it is trained at: a ballistic lift
/// only while form holds, a main lift heavy, an accessory for volume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lift {
    Power,
    Main,
    Accessory,
}

impl Lift {
    pub fn of(ex: &ExerciseInfo) -> Lift {
        if ex.is_power {
            Lift::Power
        } else if ex.pattern != Pattern::Core && ex.is_compound() {
            Lift::Main
        } else {
            Lift::Accessory
        }
    }
}

/// How a lift's reps are set: the athlete's mode, and what the lift is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scheme {
    pub mode: Mode,
    pub lift: Lift,
}

/// Each lift's scheme under `mode`, for the ledger that replays its asks.
pub fn schemes(mode: Mode, exercises: &[ExerciseInfo]) -> BTreeMap<ExerciseId, Scheme> {
    exercises
        .iter()
        .map(|e| {
            (
                e.id,
                Scheme {
                    mode,
                    lift: Lift::of(e),
                },
            )
        })
        .collect()
}

/// Rep range for a scheme + metric (holds are seconds, handled in `engine::prescribe`).
pub fn rep_range(scheme: Scheme, weighted: bool) -> RepTarget {
    // Bodyweight has no load to make a set heavy, so its range stays about volume for
    // main lifts and accessories alike.
    let (low, high) = match (scheme.mode, scheme.lift, weighted) {
        (_, Lift::Power, _) => (3, 5),
        (Mode::Strength, Lift::Main, true) => (3, 6),
        (Mode::Strength, Lift::Accessory, true) => (6, 10),
        (Mode::Strength, _, false) => (5, 8),
        (Mode::Balanced, Lift::Main, true) => (5, 8),
        (Mode::Balanced, Lift::Accessory, true) => (8, 15),
        (Mode::Balanced, _, false) => (8, 12),
        (Mode::Skills, _, _) => (3, 6),
        (Mode::Conditioning, _, true) => (12, 20),
        (Mode::Conditioning, _, false) => (15, 25),
    };
    RepTarget { low, high }
}

/// The weights one exercise can be built with here: ascending, deduped, and
/// **never empty**, by shape: the first rung is held separately, so every query
/// has a weight to return.
#[derive(Clone, Debug, PartialEq)]
pub struct Inventory {
    /// The lightest weight owned — the ladder always has this one.
    lightest: f64,
    /// The rungs above it, ascending. Empty when only one weight is owned.
    heavier: Vec<f64>,
}

impl Inventory {
    /// The weights you own, or `None` if none (the exercise is then not loadable here).
    /// Non-positive and non-finite entries are dropped: a zero load would make the rep
    /// maths divide by zero and prescribe "max reps at 0 kg". Positive-finite in the
    /// type keeps the dose maths total.
    pub fn new(mut loads: Vec<f64>) -> Option<Self> {
        loads.retain(|w| w.is_finite() && *w > 0.0);
        loads.sort_by(f64::total_cmp);
        loads.dedup();
        let mut rungs = loads.into_iter();
        let lightest = rungs.next()?;
        Some(Inventory {
            lightest,
            heavier: rungs.collect(),
        })
    }

    /// Every weight owned here, ascending. Double-ended so a step *down* can walk
    /// back from the top without collecting.
    fn rungs(&self) -> impl DoubleEndedIterator<Item = f64> + '_ {
        core::iter::once(self.lightest).chain(self.heavier.iter().copied())
    }

    /// Snap a target load to the nearest weight owned here (ties → lighter).
    pub fn snap(&self, target: f64) -> f64 {
        // Folding from the lightest rung leaves no empty case; the strict `<` keeps
        // the lighter of two equidistant rungs.
        self.rungs().fold(self.lightest, |best, w| {
            if (w - target).abs() < (best - target).abs() {
                w
            } else {
                best
            }
        })
    }

    /// The lightest weight owned here — where a build-up starts when there's no
    /// estimate to start it from.
    pub fn lightest(&self) -> f64 {
        self.lightest
    }

    /// The heaviest weight owned here. With no rung above the first, the lightest
    /// *is* the heaviest — not a fallback, the answer.
    pub fn heaviest(&self) -> f64 {
        self.heavier.last().copied().unwrap_or(self.lightest)
    }

    /// The next weight up from `load`, or the heaviest owned when there is none.
    pub fn next_above(&self, load: f64) -> f64 {
        self.rungs()
            .find(|w| *w > load + 1e-9)
            .unwrap_or_else(|| self.heaviest())
    }

    /// The next weight down from `load`, or the lightest owned when there is none.
    pub fn next_below(&self, load: f64) -> f64 {
        self.rungs()
            .rfind(|w| *w < load - 1e-9)
            .unwrap_or(self.lightest)
    }
}

/// A rep target: climb from `low` to `high` before the load is allowed to step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RepTarget {
    pub low: i32,
    pub high: i32,
}

/// A prescription — what a trusted estimate says you can do today. One variant
/// per metric, so the fields that exist are exactly the fields that mean
/// something.
#[derive(Clone, Debug, PartialEq)]
pub enum Dose {
    /// A weighted lift *has* a load: a weighted set with none is nonsense, not light.
    Weighted {
        load: f64,
        reps: RepTarget,
    },
    Bodyweight {
        reps: RepTarget,
    },
    Hold {
        secs: i32,
    },
    /// A loaded carry: a weight and a duration, neither optional.
    WeightedHold {
        load: f64,
        secs: i32,
    },
    /// A carry measured by distance: a weight and metres.
    WeightedDistance {
        load: f64,
        metres: i32,
    },
}

/// A calibration set — what the engine asks for when it *doesn't* trust its
/// estimate. The logged result is the measurement; the next verdict prescribes
/// from it (G3). Never a guessed number dressed up as a prescription.
///
/// Each carries what to leave in reserve: nothing, except on the first day back
/// after a long break, when the logged set is then read as it stands.
#[derive(Clone, Debug, PartialEq)]
pub enum Measure {
    /// Build up to a hard-but-clean set of `reps`, `leave` short of failure, and
    /// log it. `start` is a safe opening weight: from a stale estimate when there is
    /// one, else the lightest.
    BuildUp { start: f64, reps: i32, leave: i32 },
    /// As many clean reps as you have, stopping `leave` short of form breakdown.
    Amrap { leave: i32 },
    /// One max hold, stopping `leave_s` early.
    MaxHold { leave_s: i32 },
    /// Carry `start` for as long as form holds, less `leave_s`, and log the weight
    /// *and* the time — both are the measurement. `start` is a safe opening weight,
    /// from a stale carry when there is one, else the lightest owned.
    LoadedCarry { start: f64, leave_s: i32 },
    /// The same, measured in metres.
    LoadedDistance { start: f64, leave_m: i32 },
}

/// Reps a measurement leaves in reserve on the first day back after a long break.
/// Holds and carries leave one progression step (`HOLD_STEP_S`, `DISTANCE_STEP_M`).
pub const RETURN_RESERVE_REPS: i32 = 2;

/// An ability estimate the engine **trusts enough to prescribe from**. The only
/// constructor is [`Known::of`], and prescription takes a `Known` by type, so no edit
/// can derive a load for an exercise the engine doesn't know.
///
/// Trust needs both halves: **recent** (`High`/`Medium` confidence; stale sets describe
/// someone else) and **not repeatedly wrong** ([`Residual::wants_remeasure`]; an
/// estimate the sets keep contradicting goes back to being measured).
#[derive(Clone, Copy, Debug)]
pub struct Known<'a>(&'a Ability);

impl<'a> Known<'a> {
    /// The trusted estimate for `exercise_id`, or `None` — in which case the caller
    /// must assess instead.
    pub fn of(
        abilities: &'a BTreeMap<ExerciseId, Ability>,
        residuals: &BTreeMap<ExerciseId, Residual>,
        exercise_id: ExerciseId,
    ) -> Option<Self> {
        if residuals
            .get(&exercise_id)
            .is_some_and(Residual::wants_remeasure)
        {
            return None;
        }
        match confidence_of(abilities, exercise_id) {
            Confidence::High | Confidence::Medium => abilities.get(&exercise_id).map(Known),
            Confidence::Low | Confidence::None => None,
        }
    }
}

impl core::ops::Deref for Known<'_> {
    type Target = Ability;
    fn deref(&self) -> &Ability {
        self.0
    }
}
