//! The coaching engine: a pure function from (history, mode, instant) to a verdict; the
//! caller passes `now` in local time. It grades each muscle group's volume and recovery
//! into a **need vector**, then *covers* it with the kit present: a greedy set-cover
//! ([`super::cover`]) takes, one set at a time, whatever pays down the most remaining
//! need. No program, no stored state.
//!
//! Types carry two invariants: an exercise appears in the plan once, with the sets it
//! earned; and a load comes only from a measured ability ([`super::dose::Known`]),
//! snapped to a weight the athlete owns ([`super::dose::Inventory`]).
//!
//! The coefficients below are labelled, tunable heuristics; targets are anchored to the
//! athlete's own history.

use crate::num::{count, whole};
use crate::prelude::*;
use alloc::collections::BTreeMap;

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, NaiveTime, Timelike};

use crate::domain::Mode;
use crate::domain::{EquipmentId, ExerciseId, GroupId};
use crate::domain::{Metric, Pattern};
use crate::domain::{MuscleRole, Region};

use super::ability::{self, Ability, Confidence};
use super::cover::{self, ByGroup, Candidate, GroupIx};
use super::dose::{
    CARRY_BASE_M, CARRY_BASE_S, CARRY_TOP_M, CARRY_TOP_S, DISTANCE_STEP_M, Dose, HOLD_STEP_S,
    Inventory, Known, LOW_READINESS_EXTRA_RIR, Lift, Measure, RETURN_RESERVE_REPS, RepTarget,
    Scheme, load_for, readiness_advances, rep_range, schemes, weighted_ask,
};
use super::residual::{self, Residual};
use super::types::{
    Ask, Band, Blocker, DoneSet, EstimateSource, ExerciseInfo, Explanation, GroupBalance, Kit,
    PacingInput, PacingNow, PacingState, RestReason, Resting, SetRec, Substitution, Suggestion,
    SuggestionKind, WindowState,
};

/// Cold-start hold (seconds) when an isometric has no history yet.
const COLD_HOLD_S: i32 = 20;
/// A calibration set for a weighted lift: build up to a hard-but-clean set of this
/// many reps; the logged load and reps are the measurement.
const ASSESS_WEIGHTED_REPS: i32 = 5;
/// Sets for a warm-up item (mobility drill or ramp-in) — one is enough to prep.
const WARMUP_SETS: i32 = 1;
/// A mobility drill's dose. "Warm up" with no number is not an instruction.
/// Deliberately easy: prep, not training.
const WARMUP_REPS: i32 = 10;
const WARMUP_HOLD_S: i32 = 20;
/// Effective sets a muscle group must carry in the committed session before it
/// earns a warm-up slot. One full set's worth — a single primary set (any
/// calibration) or two sets' secondary assist. Below it, a group is touched, not
/// loaded, and prepping it would spend slots the loaded groups need (R2-3).
const WARMUP_MIN_LOAD: f64 = 1.0;
/// One mobility drill per this many committed work sets, bounded both ways (below): the
/// warm-up scales with the session, the heaviest groups get drills, and the tail warms
/// up through the ramp-ins.
const WARMUP_SETS_PER_DRILL: i32 = 3;
/// Easier sets a calibration may earn after its measurement, as a trainer's test day
/// finds the level and then works at it. Earned like any set, so a full day leaves
/// the measurement alone.
const BACK_OFF_SETS: i32 = 2;
/// Days a movement rests after the athlete says it hurt.
pub const HURT_REST_DAYS: i64 = 14;
/// Days a movement waits after the athlete says they can't do one yet: two weeks
/// on the easier rung, then it is measured again.
pub const TOO_HARD_REST_DAYS: i64 = 14;
/// A movement done within this many days is underway, and keeps its place in the
/// session over an untried one; the preference fades to nothing by the second.
const FAMILIAR_DAYS: f64 = 21.0;
const FAMILIAR_FADES_DAYS: f64 = 42.0;
const WARMUP_MIN_DRILLS: i32 = 3;
const WARMUP_MAX_DRILLS: i32 = 6;
/// A ramp-in set runs at this fraction of the first heavy lift's working load.
const RAMP_FRACTION: f64 = 0.5;

/// Fewest sets of a *work* movement once it's in the session at all — the minimum
/// effective dose. Setting up for a lift and doing one set of it wastes the setup;
/// below this the day fragments into eight movements you barely touch.
const MIN_WORK_SETS: i32 = 2;
/// Most sets of one exercise in a session: past this, the next movement buys more.
/// A calibration set is capped at 1; a second measurement adds nothing.
const MAX_SETS_PER_EXERCISE: i32 = 4;
/// Effective sets one muscle group can usefully absorb in a session: the most of
/// its weekly deficit today may chase, so the cover can't pour the day into one
/// group. Same scale as `RECOVERY_SETS`.
const MAX_GROUP_SETS_PER_DAY: f64 = 3.0;

/// Confirmation need (effective sets) per session a started movement still owes before
/// its estimate is trusted: large enough that finishing what you began outranks
/// starting something new. Zero at `High` confidence, so the "calibration phase" is
/// nothing more than an estimate not yet trusted.
const CONFIRM_UNIT: f64 = 5.0;

/// Longest gap between two sets of one session. Real in-session gaps run to ~80
/// minutes; a morning and an evening visit are two sessions. It is what lets the
/// plan be committed at the session's first set from history alone.
const SESSION_GAP_MIN: i64 = 120;

/// Most never-done movements one session introduces. On day two every untried group
/// reads as maximum deficit; a coach adds two or three new movements at a time, not a
/// scatter of one-off sets.
const NOVELTY_CAP: i32 = 3;
/// The one-time need to measure the next rung of an outgrown ladder (G7), so the
/// step-up enters a session even when the group's volume is already covered.
const LADDER_CONFIRM: f64 = 1.0;

// ---- tunable heuristics ----------------------------------------------------
const ROLLING_DAYS: i64 = 7; // rolling-volume window (a training week)
const HISTORY_WEEKS: i64 = 8; // personal-average window
const RECOVERY_SETS: f64 = 3.0; // unrecovered load (age-weighted sets) that fully gates a group

/// How far below its weekly target a group is: 0 at or past target, 1 untrained.
/// `target` is floored well above zero where it's built, so the division is safe.
fn deficit_of(target: f64, current: f64) -> f64 {
    ((target - current) / target).clamp(0.0, 1.0)
}

/// Graded recovery from the load a group still owes: 0 just hammered, 1 fully
/// recovered.
fn recovery_of(unrecovered: f64) -> f64 {
    (1.0 - unrecovered / RECOVERY_SETS).clamp(0.0, 1.0)
}
const RECOVERED_FRACTION: f64 = 0.85; // ≥ this recovery fraction → shown as recovered
/// Offers on training days before a movement never done counts as neglected. Only days
/// with a logged set count: the geofence fetches verdicts on days the app is never
/// opened, and those are not declines.
const NEGLECT_MIN_OFFERS: usize = 4;

/// Readiness at or below this is a day off, not a light day (R6-5): `recovery_scale`
/// bottoms out at 0.75, so only declining to plan can say "not today".
const READINESS_REST_BELOW: f64 = 0.15;
const DEFAULT_WEEKLY_SETS: f64 = 10.0; // literature maintenance→growth anchor
const SECONDARY_CREDIT: f64 = 0.5; // a synergist (secondary) counts half a set
const STABILIZER_CREDIT: f64 = 0.25; // an isometric stabilizer counts a quarter
const POWER_CREDIT: f64 = 0.5; // a ballistic set, far from failure, counts half
/// Power work is a small, separate dose: this many days a week, each one movement
/// for a few sets, opening the session.
const POWER_DAYS_PER_WEEK: usize = 2;
const EMPHASIS_MULT: f64 = 1.5;
const DELOAD_RATIO: f64 = 1.6; // last-7d volume this far above avg → auto-deload
const DELOAD_SCALE: f64 = 0.6;
/// The weekly-volume the session-size estimate starts from, and how many weeks of
/// evidence it is worth. A shrinkage prior: with no history the estimate *is* the
/// anchor, and real weeks pull it toward the athlete's own rate, so there is no
/// cliff between "cold start" and "personal average".
const ANCHOR_WEEKLY_SETS: f64 = 24.0; // ≈ 6 sets × 4 days
const ANCHOR_WEEKS: f64 = 2.0;

/// The one-time confirmation need for a candidate: only at `Medium` confidence (an
/// estimate exists but isn't solid), scaled by the sessions of proof still owed. A
/// never-done movement is novelty, priced by coverage; `High` is trusted and `Low` is
/// re-assessed.
fn confirm_need(confidence: Confidence, sessions_recent: i32) -> f64 {
    match confidence {
        Confidence::Medium => {
            CONFIRM_UNIT * f64::from((ability::HIGH_SESSIONS - sessions_recent).max(0))
        }
        Confidence::High | Confidence::Low | Confidence::None => 0.0,
    }
}

/// What one set of an exercise credits into a group it trains in this role: the
/// load it puts there, for recovery and the warm-up.
fn role_credit(role: MuscleRole) -> f64 {
    match role {
        MuscleRole::Primary => 1.0,
        MuscleRole::Secondary => SECONDARY_CREDIT,
        MuscleRole::Stabilizer => STABILIZER_CREDIT,
    }
}

/// The same set as volume toward a group's weekly need. A power set counts for
/// less: three to five jumps or throws are not taken near failure, so they build
/// less than a working set does, though they load the tissue as fully.
fn volume_credit(ex: &ExerciseInfo, role: MuscleRole) -> f64 {
    if ex.is_power {
        role_credit(role) * POWER_CREDIT
    } else {
        role_credit(role)
    }
}

/// How long a region takes to recover from a hard hit (hours) — bigger muscle
/// masses recover slower. Drives the graded recovery ramp (G6): a group's recent
/// load decays to "recovered" linearly over this horizon.
fn recovery_horizon(r: Region) -> f64 {
    use Region::*;
    match r {
        Legs => 72.0,
        Back | Chest => 60.0,
        Shoulders => 48.0,
        Arms | Forearms | Core => 36.0,
    }
}

/// Per-region volume weighting for a mode. Balanced = flat; the others tilt
/// toward what the mode is for.
fn region_mult(mode: Mode, r: Region) -> f64 {
    use Region::*;
    match mode {
        Mode::Balanced => 1.0,
        Mode::Strength => match r {
            Legs => 1.3,
            Back => 1.2,
            Chest => 1.2,
            Shoulders => 1.1,
            Core => 0.9,
            Arms => 0.7,
            Forearms => 0.6,
        },
        Mode::Skills => match r {
            Core => 1.4,
            Shoulders => 1.3,
            Forearms => 1.3,
            Arms => 1.1,
            Back => 1.1,
            Chest => 0.9,
            Legs => 0.8,
        },
        Mode::Conditioning => match r {
            Legs => 1.2,
            Core => 1.2,
            Chest | Back | Shoulders => 1.0,
            Arms => 0.9,
            Forearms => 0.8,
        },
    }
}

/// How well an exercise fits the mode's style (for ranking within a group).
fn mode_fit(mode: Mode, ex: &ExerciseInfo) -> f64 {
    match mode {
        Mode::Strength => {
            if ex.metric == Metric::WeightedReps {
                1.0
            } else if ex.is_skill {
                0.2
            } else {
                0.6
            }
        }
        Mode::Skills => {
            if ex.is_skill || ex.metric == Metric::Hold {
                1.0
            } else {
                0.4
            }
        }
        Mode::Conditioning => match ex.metric {
            Metric::Reps => 1.0,
            // A loaded carry is conditioning almost by definition — time under a
            // weight, with a heart rate to match. It ranks above a static hold and
            // above a heavy set of reps.
            Metric::WeightedHold | Metric::WeightedDistance => 0.9,
            Metric::WeightedReps => 0.7,
            Metric::Hold => 0.3,
        },
        // A balanced week is built on rep and weighted work, with holds as a
        // narrower accessory stimulus. A flat score would hand that decision to
        // the tie-break on exercise id.
        Mode::Balanced => match ex.metric {
            Metric::WeightedReps | Metric::Reps => 1.0,
            // Loaded and real work, but an accessory to the week rather than its
            // spine — between the two.
            Metric::WeightedHold | Metric::WeightedDistance => 0.8,
            Metric::Hold => 0.6,
        },
    }
}

/// An exercise's metric together with the weights it can be loaded with here. A
/// weighted lift with none never becomes a candidate, which is what makes [`prescribe`]
/// and [`assess`] total.
enum Loaded {
    Weighted(Inventory),
    Reps,
    Hold,
    /// A carry — loaded, like `Weighted`, and so subject to the same rule: no
    /// registered weights means no honest load, so it is never selected.
    WeightedHold(Inventory),
    WeightedDistance(Inventory),
}

impl Loaded {
    /// The weights it is built from, for the kinds that carry one.
    fn inventory(&self) -> Option<&Inventory> {
        match self {
            Loaded::Weighted(inv) | Loaded::WeightedHold(inv) | Loaded::WeightedDistance(inv) => {
                Some(inv)
            }
            Loaded::Reps | Loaded::Hold => None,
        }
    }
}

/// The weights this exercise can actually be built with here (the service worked
/// them out from the kit *and* how many implements the movement needs). `None` for
/// a weighted lift = not loadable here, so it isn't selectable and the verdict
/// says why.
fn loadable(ex: &ExerciseInfo, exercise_loads: &BTreeMap<ExerciseId, Vec<f64>>) -> Option<Loaded> {
    let inventory = || {
        let loads = exercise_loads.get(&ex.id).cloned().unwrap_or_default();
        Inventory::new(loads)
    };
    match ex.metric {
        Metric::Reps => Some(Loaded::Reps),
        Metric::Hold => Some(Loaded::Hold),
        Metric::WeightedReps => inventory().map(Loaded::Weighted),
        Metric::WeightedHold => inventory().map(Loaded::WeightedHold),
        Metric::WeightedDistance => inventory().map(Loaded::WeightedDistance),
    }
}

/// Prescribe from a **trusted** estimate; [`Known`] is the proof. The load derives from
/// the decayed e1RM and steps only when logged sets earn the next owned weight.
///
/// Low readiness (`advance = false`) leaves more in reserve. The ledger (`feedback`)
/// answers misses: ⚠ one holds the number, two in a row step down a rung. Asking for
/// more is a **probe**, earned by a beat or due after enough consolidation
/// ([`Residual::probe_due`]); otherwise a failing +1 would be re-asked every session
/// (R4-1).
fn prescribe(
    loaded: &Loaded,
    ability: &Known,
    scheme: Scheme,
    advance: bool,
    feedback: &Residual,
) -> Dose {
    // A miss is not a day to add load on. (Low readiness already said as much for a
    // different reason; either is enough.) `rested` keeps the readiness-only half:
    // `weighted_ask` narrows it the same way internally, and must be handed the
    // unnarrowed value or the two disagree about what a miss already accounted for.
    let rested = advance;
    let advance = advance && !feedback.wants_hold();
    let back_off = feedback.wants_back_off();
    let probe = advance && feedback.probe_due();
    match loaded {
        Loaded::Weighted(inv) => {
            // Double progression along the rung the ledger has been carrying: reps
            // climb where the athlete is working, and the weight steps only when
            // they top the range there. The rule lives in `dose`, shared verbatim
            // with the ledger that judges the result, so the two cannot ask for
            // different numbers (R4-1, R5-1, R6-1).
            let range = rep_range(scheme, true);
            let (load, low) =
                weighted_ask(inv, ability.e1rm, feedback.rung, scheme, feedback, rested);
            Dose::Weighted {
                load,
                reps: RepTarget { low, ..range },
            }
        }
        Loaded::Reps => {
            // Only lever is reps: climb toward the top of the range off the
            // decayed best; hold (no climb) on a low-readiness day.
            let range = rep_range(scheme, false);
            let low = match ability.best_reps {
                Some(best) => {
                    // Probe (+1), consolidate (best), or after two misses ask one fewer
                    // than what isn't happening. Capped at the range top only: the
                    // floor is a style preference, and clamping up to it would undo the
                    // miss-response.
                    let aim = match (probe, back_off) {
                        (_, true) => best - 1,
                        (true, false) => best + 1,
                        (false, false) => best,
                    };
                    aim.clamp(1, range.high)
                }
                None => range.low,
            };
            Dose::Bodyweight {
                reps: RepTarget { low, ..range },
            }
        }
        Loaded::Hold => {
            let base = ability.best_hold.unwrap_or(COLD_HOLD_S);
            let secs = match (probe, back_off) {
                (_, true) => base - HOLD_STEP_S,
                (true, false) => base + HOLD_STEP_S,
                (false, false) => base,
            };
            Dose::Hold {
                secs: secs.max(HOLD_STEP_S),
            }
        }
        // Double progression, in the carry's own units: hold the weight and climb
        // the clock; once the clock tops out, take the next weight up and start the
        // clock again. Same earned-then-stepped shape as a weighted lift, so a
        // carry progresses like everything else instead of drifting upward forever.
        Loaded::WeightedHold(inv) => match ability.carry {
            // Missed twice → a rung down, and the clock starts again there.
            Some(c) if back_off => Dose::WeightedHold {
                load: inv.next_below(inv.snap(c.load)),
                secs: CARRY_BASE_S,
            },
            Some(c) if c.secs >= CARRY_TOP_S && probe => Dose::WeightedHold {
                load: inv.next_above(c.load),
                secs: CARRY_BASE_S,
            },
            Some(c) => Dose::WeightedHold {
                load: inv.snap(c.load),
                secs: if probe {
                    (c.secs + HOLD_STEP_S).min(CARRY_TOP_S)
                } else {
                    c.secs
                },
            },
            // Trusted on this exercise, but never actually carried under load (its
            // sets were logged without one) — open at the lightest weight owned
            // rather than inventing a number.
            None => Dose::WeightedHold {
                load: inv.lightest(),
                secs: CARRY_BASE_S,
            },
        },
        // The same double progression, in metres.
        Loaded::WeightedDistance(inv) => match ability.carry_m {
            Some(c) if back_off => Dose::WeightedDistance {
                load: inv.next_below(inv.snap(c.load)),
                metres: CARRY_BASE_M,
            },
            Some(c) if c.metres >= CARRY_TOP_M && probe => Dose::WeightedDistance {
                load: inv.next_above(c.load),
                metres: CARRY_BASE_M,
            },
            Some(c) => Dose::WeightedDistance {
                load: inv.snap(c.load),
                metres: if probe {
                    (c.metres + DISTANCE_STEP_M).min(CARRY_TOP_M)
                } else {
                    c.metres
                },
            },
            None => Dose::WeightedDistance {
                load: inv.lightest(),
                metres: CARRY_BASE_M,
            },
        },
    }
}

/// A calibration set for an exercise whose ability is untrusted (never done, or
/// only stale data): the engine measures instead of prescribing a false-precision
/// number (G3). The logged result feeds the ability model, so the next verdict
/// prescribes from it. `stale` is any decayed estimate we have — good enough to
/// open a build-up safely, not good enough to prescribe from.
fn assess(loaded: &Loaded, stale: Option<&Ability>, returning: bool) -> Measure {
    // The reserve holds however small the last best: capped to nothing, it would send
    // the weakest movement to failure on the day everything else holds back. The card
    // asks for at least one rep, which is what "two left" means to someone at two.
    let (leave, leave_s, leave_m) = if returning {
        (RETURN_RESERVE_REPS, HOLD_STEP_S, DISTANCE_STEP_M)
    } else {
        (0, 0, 0)
    };
    match loaded {
        Loaded::Weighted(inv) => {
            let start = match stale.and_then(|a| a.e1rm) {
                // Open from the stale estimate, with reserve — a safe build-up.
                Some(e) => inv.snap(load_for(
                    e,
                    f64::from(ASSESS_WEIGHTED_REPS),
                    LOW_READINESS_EXTRA_RIR,
                )),
                None => inv.lightest(),
            };
            Measure::BuildUp {
                start,
                reps: ASSESS_WEIGHTED_REPS,
                leave,
            }
        }
        Loaded::Reps => Measure::Amrap { leave },
        Loaded::Hold => Measure::MaxHold { leave_s },
        // Both numbers are the measurement, so both are open: carry this, and tell
        // me how long you lasted. The opening weight comes from a stale carry when
        // there is one — never from the e1RM of some other lift.
        Loaded::WeightedDistance(inv) => Measure::LoadedDistance {
            start: stale
                .and_then(|a| a.carry_m.map(|c| inv.snap(c.load)))
                .unwrap_or_else(|| inv.lightest()),
            leave_m,
        },
        Loaded::WeightedHold(inv) => Measure::LoadedCarry {
            start: match stale.and_then(|a| a.carry) {
                Some(c) => inv.snap(c.load),
                None => inv.lightest(),
            },
            leave_s,
        },
    }
}

/// Which block of the work an exercise belongs in; lower runs earlier (the warm-up is
/// prepended by [`build_warmup`]).
///
/// Power leads: a jump or throw is only worth measuring fresh, and a tired calibration
/// feeds a low number into the ability model. It is checked first because such moves
/// are often patterned Core.
fn tier(ex: &ExerciseInfo, neglected: bool) -> Tier {
    let base = if ex.is_power {
        Tier::Power
    } else if ex.is_skill || ex.metric == Metric::Hold {
        Tier::Skill
    } else if ex.pattern == Pattern::Core {
        Tier::Finisher
    } else if ex.is_compound() {
        Tier::Compound
    } else {
        Tier::Isolation
    };
    // A movement never reached moves up one step, as a coach would move work the
    // athlete keeps walking out before; left in the tail it would stay there. Never
    // into Power or Skill, which lead for physiological reasons.
    if neglected { base.promoted() } else { base }
}

/// Movements offered on training days and never done. Only days with a logged set
/// count, on either side: a day without sets is not a day anything was declined.
fn neglected(
    offers: &BTreeMap<ExerciseId, Vec<NaiveDate>>,
    history: &[SetRec],
) -> alloc::collections::BTreeSet<ExerciseId> {
    let trained: alloc::collections::BTreeSet<NaiveDate> =
        history.iter().map(|s| s.logged_at.date()).collect();
    let mut out = alloc::collections::BTreeSet::new();
    for (ex, days) in offers {
        let offered = days.iter().filter(|d| trained.contains(d)).count();
        if offered < NEGLECT_MIN_OFFERS {
            continue;
        }
        let performed = history
            .iter()
            .any(|s| s.exercise_id == *ex && days.contains(&s.logged_at.date()));
        if !performed {
            out.insert(*ex);
        }
    }
    out
}

/// Where a movement sits in the running order. **Declaration order is training order**
/// (`Ord` is derived). It differs from [`tier`]'s test order, which checks `Core` third
/// so a patterned-Core movement isn't claimed as a compound.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Tier {
    /// Ballistic power — fresh CNS, before anything fatiguing.
    Power,
    /// Skill and hold work — also wants a fresh CNS.
    Skill,
    /// Compound — leads, whatever it's loaded with.
    Compound,
    /// Isolation and accessory work — after the compounds it would pre-fatigue.
    Isolation,
    /// Core and conditioning finisher.
    Finisher,
}

impl Tier {
    /// One step earlier in the session, bounded below by `Compound` — see the
    /// note in [`tier`] for why Power and Skill are not promotable into.
    fn promoted(self) -> Self {
        match self {
            Tier::Finisher => Tier::Isolation,
            Tier::Isolation => Tier::Compound,
            Tier::Power | Tier::Skill | Tier::Compound => self,
        }
    }
}

/// Per-group state the cover and the explanations both read.
struct Groups {
    /// Dense index per muscle-group id.
    ix: BTreeMap<GroupId, GroupIx>,
    name: ByGroup<String>,
    id: ByGroup<GroupId>,
    /// Remaining weekly deficit as a fraction (0 = at target, 1 = untrained).
    deficit: ByGroup<f64>,
    /// Graded recovery, 0 (just hammered) .. 1 (fully recovered).
    recovery: ByGroup<f64>,
    /// What today should chase: effective sets still wanted, capped at what one
    /// session can usefully deliver, discounted by how recovered the group is.
    need: ByGroup<f64>,
}

/// A selectable exercise, with everything the cover and the prescription need.
struct Cand<'a> {
    ex: &'a ExerciseInfo,
    loaded: Loaded,
    /// The group this set pays into most — the label the plan item carries.
    label: Option<GroupIx>,
    /// How the cover scores this one; held with the exercise so the two can't come apart.
    scored: Candidate,
}

impl cover::Ranked for Cand<'_> {
    fn candidate(&self) -> &Candidate {
        &self.scored
    }
}

/// The selectable candidates here: the catalog minus warm-up moves, absent kit, and
/// lifts with no buildable load (which the service names in notices). Also where the
/// variation ladder (G7) turns both ways, with notes that say so.
#[expect(
    clippy::too_many_arguments,
    reason = "each input of the candidate list, named"
)]
fn candidates<'a>(
    input: &'a PacingInput,
    kit: &Kit,
    abilities: &BTreeMap<ExerciseId, Ability>,
    residuals: &BTreeMap<ExerciseId, Residual>,
    groups: &Groups,
    history: &[SetRec],
    now: NaiveDateTime,
    hurts: &Hurts,
) -> (Vec<Cand<'a>>, Vec<String>) {
    // A movement underway scores higher, as a coach keeps the lifts an athlete is
    // building on: full credit while done within three weeks, fading to none at six,
    // and none for never-done. New movements still enter where they pay a need nothing
    // underway pays, and through the ladder.
    let familiarity = |id: ExerciseId| -> f64 {
        history
            .iter()
            .filter(|s| s.exercise_id == id)
            .map(|s| s.logged_at)
            .max()
            .map_or(0.0, |t| {
                let days = (now - t).num_hours() as f64 / 24.0;
                ((FAMILIAR_FADES_DAYS - days) / (FAMILIAR_FADES_DAYS - FAMILIAR_DAYS))
                    .clamp(0.0, 1.0)
            })
    };

    // G7, at High confidence only. Up: a movement at the rep range's ceiling, or
    // plateaued (a month with nothing beaten), steps aside for its next harder doable
    // sibling, which becomes a measurement need. Down: a bodyweight movement stuck
    // below the range floor (plateaued, or the miss-response bottomed out) steps back
    // to its hardest easier sibling, where reps can build. Down is checked first, so a
    // plateau below the floor regresses rather than climbs.
    let mut stepped_aside: alloc::collections::BTreeSet<ExerciseId> = Default::default();
    let mut ladder_targets: alloc::collections::BTreeSet<ExerciseId> = Default::default();
    let mut ladder_notes = Vec::new();
    for ex in &input.exercises {
        if ex.warmup || !kit.has_all(&ex.equipment) {
            continue;
        }
        let Some(loaded) = loadable(ex, &input.exercise_loads) else {
            continue;
        };
        if ability::confidence_of(abilities, ex.id) != Confidence::High {
            continue;
        }
        let Some(d) = ex.difficulty else {
            continue;
        };
        let range = rep_range(
            Scheme {
                mode: input.mode,
                lift: Lift::of(ex),
            },
            false,
        );
        let is_reps = matches!(loaded, Loaded::Reps);
        let best = abilities.get(&ex.id).and_then(|a| a.best_reps);
        let feedback = residuals.get(&ex.id);
        let plateaued = feedback.is_some_and(|r| r.plateaued(now));
        let topped = is_reps && best.is_some_and(|b| b >= range.high);
        let stuck_below = is_reps
            && best.is_some_and(|b| b < range.low)
            && (plateaued || feedback.is_some_and(Residual::wants_back_off));
        // The rung the movement hands its slot to — down if it's too hard to build,
        // else up if it's topped or plateaued. `None` here (no doable sibling that
        // way) leaves the movement exactly where it is.
        let (next, note) = if stuck_below {
            let Some(easier) = easier_sibling(ex, d, input, kit) else {
                continue;
            };
            (
                easier,
                format!(
                    "{} is too hard to build reps on right now — stepping back to {}.",
                    ex.name, easier.name
                ),
            )
        } else if topped || plateaued {
            let Some(harder) = harder_sibling(ex, d, input, kit) else {
                continue;
            };
            (
                harder,
                format!(
                    "{} has stopped progressing — stepping up to {}.",
                    ex.name, harder.name
                ),
            )
        } else {
            continue;
        };
        // A resting rung ("this hurts", "can't do one yet") takes no slot, so stepping
        // aside to it would leave neither on the card: stay where you are until it's back.
        if hurts.resting.contains(&next.id) {
            continue;
        }
        stepped_aside.insert(ex.id);
        if matches!(
            ability::confidence_of(abilities, next.id),
            Confidence::None | Confidence::Low
        ) {
            ladder_targets.insert(next.id);
            ladder_notes.push(note);
        }
    }

    let mut cands = Vec::new();

    for ex in &input.exercises {
        // Warm-up moves are the warm-up block's alone (and credit no volume).
        if ex.warmup || !kit.has_all(&ex.equipment) {
            continue;
        }
        // No honest load here; the service says why in the notices.
        let Some(loaded) = loadable(ex, &input.exercise_loads) else {
            continue;
        };

        // What one set pays into each group: role credit, discounted by how
        // recovered that group is (a hammered group can't bank the stimulus).
        let mut credit = ByGroup::filled(groups.name.len(), 0.0);
        for (gid, role) in &ex.groups {
            if let Some(&i) = groups.ix.get(gid) {
                credit[i] = volume_credit(ex, *role) * groups.recovery[i];
            }
        }
        // The item's label is its neediest prime mover (need × credit, primaries only):
        // a coach names what the movement is, not a synergist it brushes. Any trained
        // group when the catalog gives no primary; ties to the lower id.
        let rank = |a: &GroupIx, b: &GroupIx| {
            let (pa, pb) = (groups.need[*a] * credit[*a], groups.need[*b] * credit[*b]);
            pa.total_cmp(&pb).then(groups.id[*b].cmp(&groups.id[*a]))
        };
        let label = ex
            .groups
            .iter()
            .filter(|(_, r)| *r == MuscleRole::Primary)
            .filter_map(|(gid, _)| groups.ix.get(gid).copied())
            .max_by(rank)
            .or_else(|| {
                ex.groups
                    .iter()
                    .filter_map(|(gid, _)| groups.ix.get(gid).copied())
                    .max_by(rank)
            });

        // A calibration set is a measurement: exactly one, always. Trusted work
        // takes its minimum effective dose, and may earn up to the ceiling.
        let (min, cap) = match Known::of(abilities, residuals, ex.id) {
            Some(_) => (MIN_WORK_SETS, MAX_SETS_PER_EXERCISE),
            None => (1, 1 + BACK_OFF_SETS),
        };
        let confidence = ability::confidence_of(abilities, ex.id);
        let sessions = abilities.get(&ex.id).map_or(0, |a| a.sessions_recent);
        // An outgrown ladder rung isn't selectable — its successor is (below). Nor is
        // a movement resting because it hurt.
        if stepped_aside.contains(&ex.id) || hurts.resting.contains(&ex.id) {
            continue;
        }
        // A ladder is entered where the athlete stands: a never-done rung waits while
        // an easier one is doable and not outgrown. Harder rungs arrive by stepping up
        // (`ladder_targets`), never as novelty.
        let done_before = history.iter().any(|s| s.exercise_id == ex.id);
        if !done_before
            && !ladder_targets.contains(&ex.id)
            && let Some(d) = ex.difficulty
            && rungs(ex, input, kit).any(|(yd, y)| {
                yd < d && !stepped_aside.contains(&y.id) && !hurts.resting.contains(&y.id)
            })
        {
            continue;
        }
        // Confirmation respects recovery as coverage does: scaled by the
        // least-recovered primary group. A movement with no primary isn't gated.
        let prime_recovery = ex
            .groups
            .iter()
            .filter(|(_, r)| *r == MuscleRole::Primary)
            .filter_map(|(gid, _)| groups.ix.get(gid).copied())
            .map(|i| groups.recovery[i])
            .fold(f64::INFINITY, f64::min);
        let prime_recovery = if prime_recovery.is_finite() {
            prime_recovery
        } else {
            1.0
        };
        let confirm = confirm_need(confidence, sessions) * prime_recovery;
        // The next rung of an outgrown ladder qualifies even when its group is covered.
        let confirm = if ladder_targets.contains(&ex.id) {
            confirm.max(LADDER_CONFIRM * prime_recovery)
        } else {
            confirm
        };
        let novel = matches!(confidence, Confidence::None);
        // A movement being confirmed is meant to be repeated, however long ago it began.
        // So is one standing in for a movement that hurts.
        let familiar = if confirm > 0.0 || hurts.easier.contains(&ex.id) {
            1.0
        } else {
            familiarity(ex.id)
        };
        cands.push(Cand {
            ex,
            loaded,
            label,
            scored: Candidate {
                id: ex.id,
                family: ex.family.clone(),
                credit,
                weight: mode_fit(input.mode, ex) * 2.0 + familiar,
                confirm,
                held: false,
                novel,
                min,
                cap,
            },
        });
    }

    // Power is its own small dose, as a trainer gives it: on a power day the session
    // holds a place for the best-suited power movement (underway first); on any other
    // day none is offered, so a jump never stands in for the leg work.
    let (power, mut cands): (Vec<Cand<'a>>, Vec<Cand<'a>>) =
        cands.into_iter().partition(|c| c.ex.is_power);
    if power_due(input, history, now)
        && let Some(mut best) = power.into_iter().max_by(|a, b| {
            let pays = |c: &Cand<'_>| groups.need.dot(&c.scored.credit);
            a.scored
                .weight
                .total_cmp(&b.scored.weight)
                .then(pays(a).total_cmp(&pays(b)))
                .then(b.scored.id.cmp(&a.scored.id))
        })
    {
        best.scored.held = true;
        cands.push(best);
    }

    (cands, ladder_notes)
}

/// Whether today is a power day: there is room here, there was no power work
/// yesterday or earlier today (landings need two days), and the last week has had
/// fewer than [`POWER_DAYS_PER_WEEK`].
fn power_due(input: &PacingInput, history: &[SetRec], now: NaiveDateTime) -> bool {
    let power: alloc::collections::BTreeSet<ExerciseId> = input
        .exercises
        .iter()
        .filter(|e| e.is_power)
        .map(|e| e.id)
        .collect();
    let today = now.date();
    let days: alloc::collections::BTreeSet<NaiveDate> = history
        .iter()
        .filter(|s| power.contains(&s.exercise_id))
        .map(|s| s.logged_at.date())
        .filter(|d| *d > today - Duration::days(7))
        .collect();
    input.room_for_power
        && !days.iter().any(|d| *d >= today - Duration::days(1))
        && days.len() < POWER_DAYS_PER_WEEK
}

/// Doable variations of `ex` on its ladder: the same pattern, a shared primary
/// group, and a difficulty `d` compares against.
fn rungs<'a>(
    ex: &'a ExerciseInfo,
    input: &'a PacingInput,
    kit: &'a Kit,
) -> impl Iterator<Item = (i32, &'a ExerciseInfo)> {
    let primary = |e: &ExerciseInfo, g: &GroupId| {
        e.groups
            .iter()
            .any(|(eg, r)| *r == MuscleRole::Primary && eg == g)
    };
    input.exercises.iter().filter_map(move |y| {
        let yd = y.difficulty?;
        (y.id != ex.id
            && !y.warmup
            && y.pattern == ex.pattern
            && y.groups
                .iter()
                .any(|(g, _)| primary(y, g) && primary(ex, g))
            && kit.has_all(&y.equipment)
            && loadable(y, &input.exercise_loads).is_some())
        .then_some((yd, y))
    })
}

/// What the athlete's "this hurts" and "can't do one yet" reports mean today.
#[derive(Default)]
struct Hurts {
    /// Not offered: the movement, the harder rungs of its ladder, which load the same
    /// thing more, and for a hurt its family.
    resting: alloc::collections::BTreeSet<ExerciseId>,
    /// The next rung down from a resting movement: the same movement, less of it, so
    /// the coach's first choice in its place.
    easier: alloc::collections::BTreeSet<ExerciseId>,
    /// Back from a rest and not done since: asked as on an eased day.
    eased: alloc::collections::BTreeSet<ExerciseId>,
    /// The movements reported, for the athlete: the cousins rest with them unsaid.
    reported: Vec<Resting>,
}

/// Read the reports against `history` (the sets before this session) at `now`.
fn hurts(input: &PacingInput, kit: &Kit, history: &[SetRec], now: NaiveDateTime) -> Hurts {
    let mut out = Hurts::default();
    for (id, at) in &input.hurts {
        let Some(ex) = input.exercises.iter().find(|e| e.id == *id) else {
            continue;
        };
        let back = *at + Duration::days(HURT_REST_DAYS);
        if now < back {
            out.resting.extend(
                input
                    .exercises
                    .iter()
                    .filter(|e| e.family == ex.family)
                    .map(|e| e.id),
            );
            if let Some(d) = ex.difficulty {
                out.resting.extend(
                    rungs(ex, input, kit)
                        .filter(|(yd, _)| *yd >= d)
                        .map(|(_, y)| y.id),
                );
                out.easier
                    .extend(easier_sibling(ex, d, input, kit).map(|e| e.id));
            }
            out.reported.push(Resting {
                exercise_id: ex.id,
                exercise_name: ex.name.clone(),
                reason: RestReason::Hurts,
                until: back.date(),
            });
        } else if !history
            .iter()
            .any(|s| s.exercise_id == *id && s.logged_at >= back)
        {
            out.eased.insert(*id);
        }
    }
    // Beyond them for now: the movement and the harder rungs wait, while the easier
    // rung builds toward it. Its family is not rested, as the easier rung is in it.
    for (id, at) in &input.too_hard {
        let Some(ex) = input.exercises.iter().find(|e| e.id == *id) else {
            continue;
        };
        let back = *at + Duration::days(TOO_HARD_REST_DAYS);
        if now >= back {
            continue;
        }
        out.resting.insert(ex.id);
        if let Some(d) = ex.difficulty {
            out.resting.extend(
                rungs(ex, input, kit)
                    .filter(|(yd, _)| *yd >= d)
                    .map(|(_, y)| y.id),
            );
            out.easier
                .extend(easier_sibling(ex, d, input, kit).map(|e| e.id));
        }
        out.reported.push(Resting {
            exercise_id: ex.id,
            exercise_name: ex.name.clone(),
            reason: RestReason::TooHard,
            until: back.date(),
        });
    }
    // A rung that hurts too is no stand-in.
    let resting = out.resting.clone();
    out.easier.retain(|id| !resting.contains(id));
    out
}

/// The next rung up from `ex` (difficulty `d`): the nearest, not the top — outgrowing
/// incline push-ups earns push-ups, not planche. Ties to the lower id.
fn harder_sibling<'a>(
    ex: &'a ExerciseInfo,
    d: i32,
    input: &'a PacingInput,
    kit: &'a Kit,
) -> Option<&'a ExerciseInfo> {
    rungs(ex, input, kit)
        .filter(|(yd, _)| *yd > d)
        .min_by_key(|(yd, y)| (*yd, y.id))
        .map(|(_, y)| y)
}

/// The next rung down: the hardest easier one (dips → push-ups, not a wall push-up).
/// Ties to the lower id.
fn easier_sibling<'a>(
    ex: &'a ExerciseInfo,
    d: i32,
    input: &'a PacingInput,
    kit: &'a Kit,
) -> Option<&'a ExerciseInfo> {
    rungs(ex, input, kit)
        .filter(|(yd, _)| *yd < d)
        .max_by_key(|(yd, y)| (*yd, core::cmp::Reverse(y.id)))
        .map(|(_, y)| y)
}

/// The best exercise for this group as a primary that is **actually blocked here** (kit
/// absent, or no weights registered). Only a real obstacle may be named: the cover
/// preferring another movement is the normal case.
fn blocked_ideal(
    input: &PacingInput,
    kit: &Kit,
    weight: &dyn Fn(&ExerciseInfo) -> f64,
    group_id: GroupId,
    chosen_id: ExerciseId,
) -> Option<Substitution> {
    let name_of = |ids: &[EquipmentId]| -> Vec<String> {
        ids.iter()
            .filter_map(|id| input.equipment_names.get(id).cloned())
            .collect()
    };
    // Exactly the two ways `candidates` refuses a movement — kept in the same shape
    // so "blocked" here can't drift from "not selectable" there.
    let blocker = |e: &ExerciseInfo| -> Option<Blocker> {
        let absent: Vec<EquipmentId> = e
            .equipment
            .iter()
            .copied()
            .filter(|id| !kit.0.contains(id))
            .collect();
        if !absent.is_empty() {
            return Some(Blocker::Absent(name_of(&absent)));
        }
        // Here, but nothing to load it with.
        if loadable(e, &input.exercise_loads).is_none() {
            return Some(Blocker::Unweighted(name_of(&e.equipment)));
        }
        None
    };

    // The best movement for this group, kit or no kit. If *it* is what we're doing,
    // or it's doable and the cover simply preferred another, there is no swap to
    // report — only a top choice we can't do is a substitution.
    let ideal = input
        .exercises
        .iter()
        .filter(|e| {
            !e.warmup
                && e.groups
                    .iter()
                    .any(|(g, r)| *g == group_id && *r == MuscleRole::Primary)
        })
        .max_by(|a, b| {
            weight(a).total_cmp(&weight(b)).then(b.id.cmp(&a.id)) // lower id wins ties (reverse in max)
        })?;
    if ideal.id == chosen_id {
        return None;
    }
    // A doable variation of the ideal means nothing real blocks it: picking another
    // movement over that is the cover's preference, not a substitution. The
    // variation itself, when chosen, is the stand-in the note should name (R8-8).
    let chosen_family = input
        .exercises
        .iter()
        .find(|e| e.id == chosen_id)
        .map(|e| &e.family);
    let variation_doable = input.exercises.iter().any(|e| {
        e.family == ideal.family
            && !e.warmup
            && kit.has_all(&e.equipment)
            && loadable(e, &input.exercise_loads).is_some()
    });
    if chosen_family != Some(&ideal.family) && variation_doable {
        return None;
    }
    Some(Substitution {
        ideal: ideal.name.clone(),
        blocker: blocker(ideal)?,
    })
}

/// The warm-up block, ordered first: one mobility drill per group the committed session
/// loads (primary or secondary credit, heaviest first, R2-3), plus a light ramp-in on
/// the first heavy lift. Warm-ups credit no volume. Also returns loaded groups with no
/// drill in the catalog, so the gap is named rather than reading as "no warm-up
/// needed".
fn build_warmup(
    work: &[Suggestion],
    input: &PacingInput,
    kit: &Kit,
    ex_by_id: &BTreeMap<ExerciseId, &ExerciseInfo>,
    group_name: &BTreeMap<GroupId, String>,
) -> (Vec<Suggestion>, Vec<String>) {
    if work.is_empty() {
        return (Vec::new(), Vec::new());
    }
    // Effective sets each group carries in the committed session — the same
    // credit arithmetic the volume model uses, so "loaded enough to warm up"
    // and "loaded enough to count" can't drift apart.
    let mut load: BTreeMap<GroupId, f64> = BTreeMap::new();
    for w in work {
        if let Some(ex) = ex_by_id.get(&w.exercise_id) {
            for (g, r) in &ex.groups {
                if *r != MuscleRole::Stabilizer {
                    *load.entry(*g).or_default() += f64::from(w.sets) * role_credit(*r);
                }
            }
        }
    }
    // Heaviest-loaded first; ties by group id, so the order is deterministic.
    let mut want: Vec<(GroupId, f64)> = load
        .into_iter()
        .filter(|(_, l)| *l >= WARMUP_MIN_LOAD)
        .collect();
    want.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));

    let drills: Vec<&ExerciseInfo> = input
        .exercises
        .iter()
        .filter(|e| e.warmup && kit.has_all(&e.equipment))
        .collect();
    let primaries = |e: &ExerciseInfo| -> Vec<GroupId> {
        e.groups
            .iter()
            .filter(|(_, r)| *r == MuscleRole::Primary)
            .map(|(g, _)| *g)
            .collect()
    };

    // The block is sized to the session: one drill per few committed sets,
    // bounded. Groups past the cap are triage, not gaps — the coach chose the
    // heaviest, it isn't missing a drill — so they get no "warm up your own
    // way" note either.
    let work_sets: i32 = work.iter().map(|w| w.sets).sum();
    let drill_cap = ((work_sets + WARMUP_SETS_PER_DRILL - 1) / WARMUP_SETS_PER_DRILL)
        .clamp(WARMUP_MIN_DRILLS, WARMUP_MAX_DRILLS);

    // The opening movement's group is served first: it goes in fresh, often
    // explosively, and the cap must not trade it for heavier groups later on (R8-4).
    // One slot, its label's; the drills still show heaviest group first (below).
    let opener: Option<GroupId> = work.first().and_then(|w| {
        group_name
            .iter()
            .find(|(_, name)| **name == w.group)
            .map(|(g, _)| *g)
    });
    let (first, rest): (Vec<_>, Vec<_>) = want.iter().partition(|(g, _)| Some(*g) == opener);

    let mut covered: alloc::collections::BTreeSet<GroupId> = alloc::collections::BTreeSet::new();
    let mut out: Vec<(f64, GroupId, Suggestion)> = Vec::new();
    let mut gaps: Vec<String> = Vec::new();
    for (g, l) in first.into_iter().chain(rest) {
        if count(out.len()) >= drill_cap {
            break;
        }
        if covered.contains(&g) {
            continue;
        }
        // The drill for this group: warms it as a primary, and of those, the one
        // whose primaries cover the most still-wanted groups (fewer total drills);
        // ties by exercise id.
        let pick = drills
            .iter()
            .filter(|e| primaries(e).contains(&g))
            .max_by_key(|e| {
                let cover = primaries(e)
                    .iter()
                    .filter(|p| want.iter().any(|(w, _)| w == *p) && !covered.contains(*p))
                    .count();
                (cover, core::cmp::Reverse(e.id))
            });
        let Some(e) = pick else {
            gaps.push(group_name.get(&g).cloned().unwrap_or_default());
            continue;
        };
        for p in primaries(e) {
            covered.insert(p);
        }
        // The drill's dose, in its own metric — reps to move through, or
        // seconds to hold. Always unloaded: this is prep, not training.
        let ask = match e.metric {
            Metric::Reps | Metric::WeightedReps => Ask::Bodyweight {
                rep_low: WARMUP_REPS,
                rep_high: WARMUP_REPS,
            },
            Metric::Hold | Metric::WeightedHold | Metric::WeightedDistance => Ask::Hold {
                hold_s: WARMUP_HOLD_S,
            },
        };
        out.push((
            l,
            g,
            Suggestion {
                exercise_id: e.id,
                exercise_name: e.name.clone(),
                pattern: e.pattern,
                kind: SuggestionKind::Warmup,
                sets: WARMUP_SETS,
                logged: Vec::new(),
                ask,
                // The group this slot is *for* — never a second card for one group.
                group: group_name.get(&g).cloned().unwrap_or_default(),
                substituted_for: None,
                explanation: None,
                new_best: None,
            },
        ));
    }
    out.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut out: Vec<Suggestion> = out.into_iter().map(|(_, _, s)| s).collect();

    // Ramp-in: the first weighted work item gets one light set (~half load) to
    // groove the movement before the working sets.
    if let Some(w) = work
        .iter()
        .find(|s| s.kind == SuggestionKind::Work && s.ask.load_kg().is_some())
        && let (Some(ex), Some(load)) = (ex_by_id.get(&w.exercise_id), w.ask.load_kg())
        && let Some(Loaded::Weighted(inv)) = loadable(ex, &input.exercise_loads)
        // A ramp-in is an easy set of the top of the range, so it only means
        // something for an ask that has a rep range.
        && let Some(top) = w.ask.rep_high()
    {
        out.push(Suggestion {
            exercise_id: w.exercise_id,
            exercise_name: w.exercise_name.clone(),
            pattern: w.pattern,
            kind: SuggestionKind::Warmup,
            sets: WARMUP_SETS,
            logged: Vec::new(),
            ask: Ask::Weighted {
                load_kg: inv.snap(load * RAMP_FRACTION),
                rep_low: top,
                rep_high: top,
            },
            group: w.group.clone(),
            substituted_for: None,
            explanation: None,
            new_best: None,
        });
    }

    gaps.sort();
    (out, gaps)
}

/// Evaluate the coach verdict for `now` (local time).
pub fn evaluate(input: &PacingInput, now: NaiveDateTime) -> PacingNow {
    let s = &input.settings;
    let hour = i32::try_from(now.hour()).unwrap_or_default();
    let window = if hour < s.window_start_hour {
        WindowState::Before
    } else if hour < s.window_end_hour {
        WindowState::Within
    } else {
        WindowState::After
    };
    let within_window = window == WindowState::Within;

    let minutes_since_last_set = input.last_set_at.map(|t| (now - t).num_minutes());

    let ex_by_id: BTreeMap<ExerciseId, &ExerciseInfo> =
        input.exercises.iter().map(|e| (e.id, e)).collect();

    // The set just logged, for rest guidance. A mobility drill starts no rest
    // clock at all — "Rest a moment" straight after arm circles teaches the
    // athlete to ignore the banner. For anything else, the movement's breadth
    // decides how long the rest it earned is (a hard compound set needs minutes;
    // an isolation is ready again in ninety seconds).
    let last_ex = input
        .history
        .iter()
        .max_by_key(|s| s.logged_at)
        .and_then(|s| ex_by_id.get(&s.exercise_id).copied());
    let rest_hint = match last_ex {
        Some(e) if e.is_compound() => "2–3 min",
        _ => "90 s",
    };
    let spacing_ok = last_ex.is_some_and(|e| e.warmup)
        || minutes_since_last_set.is_none_or(|m| m >= i64::from(s.min_rest_min));

    // --- the session in progress, if one is ---
    //
    // A session is the run of sets separated by at most SESSION_GAP_MIN, ending at the
    // latest; we are in it if that set is within the gap. The plan is computed as of
    // the session's first set, so a mid-session re-evaluation reproduces the committed
    // plan instead of replanning on sets logged minutes ago.
    let session_start: Option<NaiveDateTime> = {
        let mut times: Vec<NaiveDateTime> = input.history.iter().map(|s| s.logged_at).collect();
        times.sort_unstable();
        match times.last() {
            Some(&last) if (now - last).num_minutes() <= SESSION_GAP_MIN => {
                let mut start = last;
                for &t in times.iter().rev().skip(1) {
                    if (start - t).num_minutes() <= SESSION_GAP_MIN {
                        start = t;
                    } else {
                        break;
                    }
                }
                Some(start)
            }
            _ => None,
        }
    };
    // The instant the plan is evaluated as of, and the history it may see: the
    // session's own sets are progress against the plan, not evidence to replan on.
    let plan_at = session_start.unwrap_or(now);
    let planning: Vec<SetRec> = match session_start {
        Some(cut) => input
            .history
            .iter()
            .filter(|s| s.logged_at < cut)
            .cloned()
            .collect(),
        None => input.history.clone(),
    };

    // Per-exercise ability, decayed for staleness: what every prescription derives from.
    let abilities = ability::abilities(&planning, plan_at);
    // How well those estimates have been describing him lately: for each session, what
    // the engine believed beforehand versus what he actually did. Recomputed from
    // history, so the engine stays stateless.
    let residuals = residual::residuals(
        &planning,
        &schemes(input.mode, &input.exercises),
        &input.readiness_history,
        &input.exercise_loads,
    );

    // --- credit volume into rolling / 8-week-avg / recovery windows ---
    //
    // The *frozen* aggregates (at `plan_at`, over `planning`) shape the plan; the
    // *live* ones (at `now`, over everything) feed the balance view and progress.
    // Outside a session they coincide.
    let roll_cut = plan_at - Duration::days(ROLLING_DAYS);
    let hist_cut = plan_at - Duration::days(HISTORY_WEEKS * 7);
    let live_roll_cut = now - Duration::days(ROLLING_DAYS);
    let today = now.date();
    // Region per group, for the graded recovery horizon.
    let region_of: BTreeMap<GroupId, Region> =
        input.groups.iter().map(|g| (g.id, g.region)).collect();

    let mut current: BTreeMap<GroupId, f64> = BTreeMap::new();
    let mut avg_sum: BTreeMap<GroupId, f64> = BTreeMap::new();
    // Age-weighted unrecovered load per group: a set counts fully when fresh and
    // ramps to zero over its region's recovery horizon (G6).
    let mut unrecovered: BTreeMap<GroupId, f64> = BTreeMap::new();
    let mut live_current: BTreeMap<GroupId, f64> = BTreeMap::new();
    let mut live_unrecovered: BTreeMap<GroupId, f64> = BTreeMap::new();
    let mut done_today = 0i32;
    // The week so far, Monday on: training days and work sets, for the close.
    let week_start = today - Duration::days(i64::from(today.weekday().num_days_from_monday()));
    let mut week_days: alloc::collections::BTreeSet<NaiveDate> = Default::default();
    let mut week_sets = 0i32;
    let mut raw_hist = 0i32;
    let mut first_hist: Option<NaiveDateTime> = None;
    // The weeks *before* the rolling window — the only thing a "this week is a
    // spike" claim can be measured against.
    let mut baseline_sum = 0.0f64;
    let mut baseline_first: Option<NaiveDateTime> = None;
    for set in &input.history {
        let Some(ex) = ex_by_id.get(&set.exercise_id) else {
            continue;
        };
        // Warm-up sets are prep, not training: they credit no volume and don't
        // count toward the day's target (so they never eat it).
        if ex.warmup {
            continue;
        }
        if set.logged_at.date() == today {
            done_today += 1;
        }
        if set.logged_at.date() >= week_start {
            week_days.insert(set.logged_at.date());
            week_sets += 1;
        }
        let live_age_h = (now - set.logged_at).num_minutes().max(0) as f64 / 60.0;
        for (g, role) in &ex.groups {
            if set.logged_at >= live_roll_cut {
                *live_current.entry(*g).or_default() += volume_credit(ex, *role);
            }
            let horizon = region_of.get(g).copied().map_or(48.0, recovery_horizon);
            if live_age_h < horizon {
                *live_unrecovered.entry(*g).or_default() +=
                    role_credit(*role) * (1.0 - live_age_h / horizon);
            }
        }
        // Everything below shapes the plan, so it sees only what was true when
        // the session was committed.
        if set.logged_at >= plan_at {
            continue;
        }
        if set.logged_at >= hist_cut {
            raw_hist += 1;
            first_hist = Some(first_hist.map_or(set.logged_at, |f| f.min(set.logged_at)));
        }
        let age_h = (plan_at - set.logged_at).num_minutes().max(0) as f64 / 60.0;
        for (g, role) in &ex.groups {
            let credit = volume_credit(ex, *role);
            if set.logged_at >= hist_cut {
                *avg_sum.entry(*g).or_default() += credit;
            }
            if set.logged_at >= roll_cut {
                *current.entry(*g).or_default() += credit;
            } else if set.logged_at >= hist_cut {
                baseline_sum += credit;
                baseline_first =
                    Some(baseline_first.map_or(set.logged_at, |f| f.min(set.logged_at)));
            }
            let horizon = region_of.get(g).copied().map_or(48.0, recovery_horizon);
            if age_h < horizon {
                *unrecovered.entry(*g).or_default() += role_credit(*role) * (1.0 - age_h / horizon);
            }
        }
    }

    // Weeks of history that actually exist, not the window's width. ⚠ Dividing by a
    // flat `HISTORY_WEEKS` would make a first logged session *lower* the day's target.
    // Not floored at a week either: one day is zero weeks of evidence, and the
    // session-size prior stops it extrapolating. So logging can only raise the rate;
    // only time passing lowers it.
    let observed_weeks = first_hist
        .map(|first| ((plan_at - first).num_days() as f64 / 7.0).clamp(0.0, HISTORY_WEEKS as f64))
        .unwrap_or(0.0);
    // The per-group averages below have their own anchor (blended 50/50 with the
    // literature default), so they need no prior of their own — only a guard against
    // dividing a week's work by a fraction of a week.
    let avg_weeks = observed_weeks.max(1.0);

    // --- one recovery factor on the per-group target ---
    //
    // Biometric readiness when health has data; otherwise a volume-spike proxy
    // comparing this week with the weeks *before* it. With no prior weeks there is no
    // spike to claim.
    let baseline_weeks = baseline_first
        .map(|first| {
            ((roll_cut - first).num_days() as f64 / 7.0)
                .clamp(1.0, (HISTORY_WEEKS - ROLLING_DAYS / 7) as f64)
        })
        .unwrap_or(0.0);
    let baseline_weekly = if baseline_weeks > 0.0 {
        baseline_sum / baseline_weeks
    } else {
        0.0
    };
    let last7_total: f64 = current.values().sum();
    let volume_deload = baseline_weekly > 0.0 && last7_total > DELOAD_RATIO * baseline_weekly;
    let recovery_scale = match input.readiness {
        Some(r) => 0.75 + 0.5 * r.score(), // 0.75 (spent) .. 1.25 (fully recovered)
        None if volume_deload => DELOAD_SCALE,
        None => 1.0,
    };
    // Only reported (and true) on the no-biometric fallback path.
    let deload = input.readiness.is_none() && volume_deload;
    let days_scale = (f64::from(input.days_per_week) / 4.0).clamp(0.5, 2.0);

    // --- per-group balance + the need vector the session covers ---
    //
    // Each formula is named once and used for both the plan and the live balance view,
    // so the two stay the same measurement.
    let n = input.groups.len();
    let mut groups = Groups {
        ix: input
            .groups
            .iter()
            .enumerate()
            .map(|(i, g)| (g.id, GroupIx(i)))
            .collect(),
        name: ByGroup::from_vec(input.groups.iter().map(|g| g.name.clone()).collect()),
        id: ByGroup::from_vec(input.groups.iter().map(|g| g.id).collect()),
        deficit: ByGroup::filled(n, 0.0),
        recovery: ByGroup::filled(n, 0.0),
        need: ByGroup::filled(n, 0.0),
    };
    let mut balances: Vec<GroupBalance> = Vec::new();
    for (i, gm) in input.groups.iter().enumerate() {
        let ix = GroupIx(i);
        let cur = *current.get(&gm.id).unwrap_or(&0.0);
        let avg = avg_sum.get(&gm.id).copied().unwrap_or(0.0) / avg_weeks;
        let emph = if input.emphasis == Some(gm.region) {
            EMPHASIS_MULT
        } else {
            1.0
        };
        let base = 0.5 * DEFAULT_WEEKLY_SETS + 0.5 * avg;
        let target =
            (base * region_mult(input.mode, gm.region) * emph * days_scale * recovery_scale)
                .max(3.0);
        let recovery = recovery_of(unrecovered.get(&gm.id).copied().unwrap_or(0.0));

        groups.deficit[ix] = deficit_of(target, cur);
        groups.recovery[ix] = recovery;
        // In effective sets, the unit an exercise's credit pays in, so the cover's
        // subtraction means something physical.
        groups.need[ix] = (target - cur).clamp(0.0, MAX_GROUP_SETS_PER_DAY) * recovery;

        // The balance view is feedback, not planning: it counts the session's
        // sets the moment they land (outside a session it equals the frozen
        // numbers exactly).
        let live_cur = *live_current.get(&gm.id).unwrap_or(&0.0);
        let live_rec = recovery_of(live_unrecovered.get(&gm.id).copied().unwrap_or(0.0));
        balances.push(GroupBalance {
            group: gm.name.clone(),
            region: gm.region,
            current: live_cur,
            target,
            deficit: deficit_of(target, live_cur),
            recovering: live_rec < RECOVERED_FRACTION,
        });
    }
    // Most-in-deficit first, then by name: equal deficits (a cold start) must not
    // echo the repo query's row order.
    balances.sort_by(|a, b| {
        b.deficit
            .total_cmp(&a.deficit)
            .then_with(|| a.group.cmp(&b.group))
    });

    // --- session-size target from personal weekly volume (see ANCHOR_WEEKLY_SETS) ---
    let avg_weekly_sets =
        (f64::from(raw_hist) + ANCHOR_WEEKLY_SETS * ANCHOR_WEEKS) / (observed_weeks + ANCHOR_WEEKS);
    // Scale the day's set count by the same recovery factor as the group targets,
    // so a low-readiness day is fewer sets, not just lighter ones.
    let day_target_sets = whole(libm::round(
        avg_weekly_sets / f64::from(input.days_per_week.max(1)) * recovery_scale,
    ))
    .clamp(3, 15);

    // Novel movements already introduced today spend their novelty slots for the
    // whole day, not just their own session — otherwise finishing a morning's
    // calibrations would simply let the evening backfill three more. Counted over
    // `planning`: within a session the committed picks *are* the introductions,
    // so only earlier sessions bind.
    let novel_introduced = {
        let mut first_seen: BTreeMap<ExerciseId, NaiveDateTime> = BTreeMap::new();
        for s in &planning {
            if ex_by_id.get(&s.exercise_id).is_none_or(|e| e.warmup) {
                continue;
            }
            first_seen
                .entry(s.exercise_id)
                .and_modify(|t| *t = (*t).min(s.logged_at))
                .or_insert(s.logged_at);
        }
        count(first_seen.values().filter(|t| t.date() == today).count())
    };
    let novelty_cap = (NOVELTY_CAP - novel_introduced).max(0);

    // --- cover the need with the kit that's actually here ---
    // No location → we don't know what's doable, and we don't guess: no plan.
    // Read at `now`, not at the session's start: a movement that hurts mid-session
    // leaves the card straight away.
    let hurts = input
        .kit
        .as_ref()
        .map_or_else(Hurts::default, |kit| hurts(input, kit, &planning, now));
    let (mut plan, warmup_gaps, ladder_notes) = match &input.kit {
        Some(kit) => plan_session(
            input,
            kit,
            &abilities,
            &residuals,
            &groups,
            day_target_sets,
            novelty_cap,
            &ex_by_id,
            &planning,
            plan_at,
            &hurts,
        ),
        None => (Vec::new(), Vec::new(), Vec::new()),
    };

    // --- the one input designed to say "not today" ---
    //
    // Rest needs a floor readiness score AND unrecovered load: a trained body that
    // hasn't come back. A floor score with nothing unrecovered is a bad night, not a
    // reason to stand down. Self-limiting: `unrecovered` decays with age, so rest
    // undoes its own cause.
    let carrying_fatigue = groups.recovery.iter().any(|(_, r)| r < RECOVERED_FRACTION);
    let resting = input
        .readiness
        .is_some_and(|r| r.score() <= READINESS_REST_BELOW)
        && carrying_fatigue;
    if resting {
        plan.clear();
    }

    // Progress: the day's sets pay the plan's items in plan order (a ramp-in shares its
    // exercise with the work item after it). Scoped to the **day**, not the session:
    // the session boundary freezes the plan, but warm-ups logged in the afternoon are
    // still done in the evening. A session past midnight counts from its start.
    let day_start = now.date().and_time(NaiveTime::MIN);
    // Back after a break long enough to start a new block: the weeks away, counted
    // from the last set before today.
    let back_after = input
        .history
        .iter()
        .map(|s| s.logged_at)
        .filter(|t| *t < day_start)
        .max()
        .map(|last| now - last)
        .filter(|gap| *gap > Duration::weeks(ability::BLOCK_GAP_WEEKS))
        .map(|gap| gap.num_weeks());
    let trained_today = input.history.iter().any(|s| s.logged_at >= day_start);
    let from = session_start.map_or(day_start, |s| s.min(day_start));
    let mut logged: BTreeMap<ExerciseId, Vec<&SetRec>> = BTreeMap::new();
    for s in &input.history {
        if s.logged_at >= from {
            logged.entry(s.exercise_id).or_default().push(s);
        }
    }
    // Oldest first, so an item's `logged` reads in the order the sets happened
    // and the ramp-in takes the earliest rather than whichever the caller
    // happened to hand us first.
    for sets in logged.values_mut() {
        sets.sort_by_key(|s| s.logged_at);
    }
    for item in &mut plan {
        let queue = logged.entry(item.exercise_id).or_default();
        let take = queue.len().min(usize::try_from(item.sets).unwrap_or(0));
        item.logged = queue
            .drain(..take)
            .map(|s| DoneSet {
                reps: s.reps,
                load_kg: s.load_kg,
                hold_s: s.hold_s,
                distance_m: s.distance_m,
            })
            .collect();
        // A calibration's sets after its measurement are work, asked below what the
        // measurement showed. Its numbers come from today's set; the card's shape was
        // fixed at the session's start.
        if item.kind == SuggestionKind::Assess
            && item.sets > 1
            && let Some(ask) = item.logged.first().and_then(|m| {
                let owned = ex_by_id
                    .get(&item.exercise_id)
                    .and_then(|ex| loadable(ex, &input.exercise_loads));
                back_off(m, owned.as_ref().and_then(Loaded::inventory))
            })
        {
            item.kind = SuggestionKind::Work;
            item.ask = ask;
        }
        // Any set of the day counts, the ones a ramp-in took and extras past the card
        // included; the one named is the furthest past the old best.
        if item.kind != SuggestionKind::Warmup
            && let Some(best) = input.bests.get(&item.exercise_id)
        {
            item.new_best = input
                .history
                .iter()
                .filter(|s| s.exercise_id == item.exercise_id && s.logged_at >= from)
                .filter_map(|s| best.margin(s).map(|m| (m, s)))
                .max_by(|(a, _), (b, _)| a.total_cmp(b))
                .map(|(_, s)| DoneSet {
                    reps: s.reps,
                    load_kg: s.load_kg,
                    hold_s: s.hold_s,
                    distance_m: s.distance_m,
                });
        }
    }
    // Kit the coach had to leave out — worked out by the service, which knows why.
    // Only worth saying when there's a session for it to be a hole in.
    let mut notices = if plan.is_empty() {
        Vec::new()
    } else {
        input.notices.clone()
    };
    if !warmup_gaps.is_empty() {
        notices.push(format!(
            "I don't know a warm-up for {} — warm those up your own way.",
            warmup_gaps.join(", ")
        ));
    }
    // The ladder's steps (G7), like every notice, only alongside a session.
    if !plan.is_empty() {
        notices.extend(ladder_notes);
    }

    // "Next up" for the nudge + Android trigger is the first *unfinished*
    // training item, not the warm-up that leads the visible plan and not
    // something already done this session.
    let suggestion = plan
        .iter()
        .find(|s| s.kind != SuggestionKind::Warmup && s.done() < s.sets)
        .cloned();
    // What the athlete should literally do next — warm-ups very much included.
    // The banner speaks from this, so it can never disagree with the plan's
    // "Next up" pill, which points at the same item.
    // A warm-up skipped stops leading once the work has begun: telling someone three
    // cards in to go and warm up is noise.
    let work_begun = plan
        .iter()
        .any(|s| s.kind != SuggestionKind::Warmup && s.done() > 0);
    let next_item = plan
        .iter()
        .find(|s| s.done() < s.sets && !(work_begun && s.kind == SuggestionKind::Warmup))
        .cloned();
    // One phrasing for "do this next", kind-aware: a warm-up is named with its
    // dose, work with its remaining sets and muscle group.
    let next_phrase = |s: &Suggestion| -> String {
        if s.kind == SuggestionKind::Warmup {
            // Total over the ask, with no catch-all: the compiler checks every
            // shape a warm-up can be built as.
            let dose = match s.ask {
                Ask::Weighted {
                    rep_low, load_kg, ..
                } => {
                    format!("{rep_low} × {load_kg} kg ramp-in")
                }
                Ask::Bodyweight { rep_low, .. } => format!("{rep_low} slow reps"),
                Ask::Hold { hold_s } => format!("{hold_s}s"),
                Ask::WeightedHold { .. }
                | Ask::BuildUp { .. }
                | Ask::Amrap { .. }
                | Ask::MaxHold { .. }
                | Ask::LoadedCarry { .. }
                | Ask::WeightedDistance { .. }
                | Ask::LoadedDistance { .. } => "easy prep".to_string(),
            };
            format!("{} — {}", s.exercise_name, dose)
        } else {
            format!("{} × {} ({})", s.sets - s.done(), s.exercise_name, s.group)
        }
    };

    let state = if input.history.is_empty() {
        PacingState::Fresh
    } else if suggestion.is_some() {
        PacingState::Active
    } else {
        PacingState::Rest
    };

    // Burn-down vs window elapsed → nudge when behind (never dump the day at night).
    let now_min = f64::from(hour * 60 + i32::try_from(now.minute()).unwrap_or_default());
    let win_start = f64::from(s.window_start_hour * 60);
    let win_end = f64::from((s.window_end_hour * 60).max(s.window_start_hour * 60 + 1));
    let elapsed = ((now_min - win_start) / (win_end - win_start)).clamp(0.0, 1.0);
    let has_work = suggestion.is_some() && done_today < day_target_sets;
    let behind = has_work && f64::from(done_today) < elapsed * f64::from(day_target_sets);
    let nudge = within_window && has_work && spacing_ok && behind;

    // One day-state clause, woven into the sentence the coach speaks rather than a
    // status widget (`deload` fires only without readiness). It affirms and invites; it
    // never urges intensity — how hard is the athlete's call.
    let day_note = match input.readiness.map(|r| r.band()) {
        Some(Band::High) => Some("Recovered — a good day to train well."),
        // "keeping it light" is a claim about a session; on a rest day there
        // isn't one, and the reason below says so in full.
        Some(Band::Low) if !resting => Some("Low readiness — keeping it light."),
        None if deload => Some("Volume's run hot lately — easing off."),
        _ => None,
    };

    let reason = if input.kit.is_none() {
        "Tell me where you're training and I'll plan the session.".to_string()
    } else if suggestion.is_none() {
        if done_today > 0 {
            // Every committed item is done: close the session rather than call it a
            // rest day, even after the session gap. `done_today` excludes warm-ups, so
            // a day of only prep closes nothing.
            close(&plan, back_after.is_some(), week_days.len(), week_sets)
        } else if resting {
            // A rest day the coach chose names its reason, or a vanished plan reads
            // as a broken app. An invitation: the log stays open.
            "Your recovery's low today — I'd take the day off. Log anything you do.".to_string()
        } else if state == PacingState::Rest {
            "You're balanced and recovered — rest up, or an easy optional set.".to_string()
        } else {
            "Nothing doable here right now.".to_string()
        }
    } else if !has_work {
        // The count is met, but only this branch has a card still open: name it,
        // or the sentence calls the day done over it (R8-5).
        match next_item.as_ref().or(suggestion.as_ref()) {
            Some(next) => format!(
                "You're on top of it today — nice work. Still open if you want it: {}.",
                next_phrase(next)
            ),
            None => "You're on top of it today — nice work.".to_string(),
        }
    } else if window == WindowState::After {
        "It's late — this rolls to tomorrow.".to_string()
    } else if window == WindowState::Before {
        format!(
            "Outside your training window ({:02}:00–{:02}:00).",
            s.window_start_hour, s.window_end_hour
        )
    } else if !spacing_ok {
        // Between sets: name the rest and what follows it.
        match next_item.as_ref().or(suggestion.as_ref()) {
            Some(next) => format!("Rest {rest_hint} — then: {}.", next_phrase(next)),
            None => String::new(),
        }
    } else if suggestion.is_some()
        && let Some(next) = &next_item
    {
        // Always an invitation to the next movement, never "you're light this week":
        // ahead or behind drives only the nudge's timing. An undone warm-up leads,
        // matching the plan's pill.
        if next.kind == SuggestionKind::Warmup {
            format!("Warm up first: {}.", next_phrase(next))
        } else {
            format!("Next up: {}.", next_phrase(next))
        }
    } else {
        String::new()
    };
    // A return is greeted until its first set.
    let reason = match back_after {
        Some(weeks) if !trained_today => {
            format!("Welcome back — {weeks} weeks since your last session. {reason}")
        }
        _ => reason,
    };
    // Weave the day-state clause in when we're actually suggesting a set to do now.
    let suggesting_now = suggestion.is_some() && has_work && within_window && spacing_ok;
    let reason = match day_note {
        Some(note) if suggesting_now => format!("{note} {reason}"),
        _ => reason,
    };

    PacingNow {
        state,
        deload,
        readiness: input.readiness,
        nudge,
        reason,
        window,
        spacing_ok,
        minutes_since_last_set,
        day_target_sets,
        day_done_sets: done_today,
        groups: balances,
        suggestion,
        plan,
        notices,
        // A rest the athlete asked for is said whether or not there is a session.
        resting: hurts.reported,
    }
}

/// The work after a measurement: the same weight with the reserve an eased day leaves
/// (two reps, one step of a hold or carry), never below one and never above what was
/// shown — a maximum is not a floor to climb from (R8-1). `None` for a set that
/// carries nothing to work from.
pub fn back_off(measured: &DoneSet, owned: Option<&Inventory>) -> Option<Ask> {
    let reserve = whole(LOW_READINESS_EXTRA_RIR);
    let fewer = |reps: i32| (reps - reserve).max(1);
    // A weight you own, at or below the one measured with; the lightest if none is.
    let weight = |load: f64| match owned {
        Some(inv) => {
            let near = inv.snap(load);
            if near > load + 1e-9 {
                inv.next_below(near)
            } else {
                near
            }
        }
        None => load,
    };
    let hold = |secs: i32| (secs - HOLD_STEP_S).max(HOLD_STEP_S);
    Some(
        match (
            measured.load_kg,
            measured.reps,
            measured.hold_s,
            measured.distance_m,
        ) {
            (Some(load), Some(reps), _, _) => Ask::Weighted {
                load_kg: weight(load),
                rep_low: fewer(reps),
                rep_high: fewer(reps),
            },
            (None, Some(reps), _, _) => Ask::Bodyweight {
                rep_low: fewer(reps),
                rep_high: fewer(reps),
            },
            (Some(load), None, Some(secs), _) => Ask::WeightedHold {
                load_kg: weight(load),
                hold_s: hold(secs),
            },
            (Some(load), None, None, Some(metres)) => Ask::WeightedDistance {
                load_kg: weight(load),
                distance_m: (metres - DISTANCE_STEP_M).max(DISTANCE_STEP_M),
            },
            (None, None, Some(secs), _) => Ask::Hold { hold_s: hold(secs) },
            _ => return None,
        },
    )
}

/// The session's closing line: the bests it set, what the next one builds on after a
/// return, and the week so far.
fn close(plan: &[Suggestion], returned: bool, week_days: usize, week_sets: i32) -> String {
    let mut out = String::from("That's the session — nice work.");
    let bests = plan.iter().filter(|s| s.new_best.is_some()).count();
    if bests > 0 {
        out.push_str(&format!(
            " {bests} new best{} today.",
            if bests == 1 { "" } else { "s" }
        ));
    }
    if returned {
        out.push_str(" Next time builds from today's numbers.");
    }
    out.push_str(&format!(
        " This week: {week_days} session{}, {week_sets} set{}.",
        if week_days == 1 { "" } else { "s" },
        if week_sets == 1 { "" } else { "s" }
    ));
    out
}

/// The heaviest weight of the exercise's last session, when the card it was given
/// (`asked`, the ledger's rung) named a different one.
fn off_card(history: &[SetRec], id: ExerciseId, asked: Option<f64>) -> Option<f64> {
    let asked = asked?;
    let last = history
        .iter()
        .filter(|s| s.exercise_id == id)
        .map(|s| s.logged_at)
        .max()?;
    let used = history
        .iter()
        .filter(|s| s.exercise_id == id && s.logged_at.date() == last.date())
        .filter_map(|s| s.load_kg)
        .fold(None, |m: Option<f64>, l| Some(m.map_or(l, |m| m.max(l))))?;
    ((used - asked).abs() > 1e-9).then_some(used)
}

/// Cover today's need with the kit present: greedy set-cover over the doable
/// catalog, each chosen exercise prescribed (trusted ability) or assessed
/// (untrusted), then ordered into a session and led by a warm-up block.
#[expect(
    clippy::too_many_arguments,
    reason = "each input of the set-cover, named"
)]
fn plan_session(
    input: &PacingInput,
    kit: &Kit,
    abilities: &BTreeMap<ExerciseId, Ability>,
    residuals: &BTreeMap<ExerciseId, Residual>,
    groups: &Groups,
    budget: i32,
    novelty_cap: i32,
    ex_by_id: &BTreeMap<ExerciseId, &ExerciseInfo>,
    history: &[SetRec],
    now: NaiveDateTime,
    hurts: &Hurts,
) -> (Vec<Suggestion>, Vec<String>, Vec<String>) {
    let skipped = neglected(&input.offers, history);
    let (cands, ladder_notes) = candidates(
        input, kit, abilities, residuals, groups, history, now, hurts,
    );
    // The first day back after a long break — the same break that starts a new block
    // — measures short of the limit: after months away, a first day of near-maximal
    // tests is a lot.
    let returning = history
        .iter()
        .map(|s| s.logged_at)
        .max()
        .is_some_and(|last| now - last > Duration::weeks(ability::BLOCK_GAP_WEEKS));
    let chosen = cover::select(&cands, &groups.need, budget, novelty_cap);

    // Hold progression on a low-readiness day.
    let advance = readiness_advances(input.readiness.map(|r| r.score()));
    let weight = |e: &ExerciseInfo| mode_fit(input.mode, e) * 2.0;

    // Only the *first* exercise the cover picks for a group is a stand-in for that
    // group's blocked ideal; anything it picks afterwards is simply more work, not
    // a second substitute for the same thing.
    let mut stood_in: alloc::collections::BTreeSet<GroupIx> = alloc::collections::BTreeSet::new();

    let mut work: Vec<(Suggestion, (Tier, bool))> = Vec::new();
    for pick in chosen {
        let c = pick.item;
        let sets = pick.sets;
        let ability = abilities.get(&c.ex.id);
        let feedback = residuals.get(&c.ex.id).cloned().unwrap_or_default();
        // Trusted estimate → prescribe; untrusted → measure. Exactly one of the
        // two, hence a single `Ask`.
        let (kind, ask) = match Known::of(abilities, residuals, c.ex.id) {
            Some(known) => (
                SuggestionKind::Work,
                Ask::from(prescribe(
                    &c.loaded,
                    &known,
                    Scheme {
                        mode: input.mode,
                        lift: Lift::of(c.ex),
                    },
                    advance && !hurts.eased.contains(&c.ex.id),
                    &feedback,
                )),
            ),
            None => (
                SuggestionKind::Assess,
                Ask::from(assess(&c.loaded, ability, returning)),
            ),
        };

        let (group, explanation, substituted_for) = match c.label {
            Some(ix) => {
                // A swap note only when this pick trains the label group as a prime
                // mover; a label that fell to a secondary group would claim a
                // nonsensical substitution.
                let label_is_primary =
                    c.ex.groups
                        .iter()
                        .any(|(g, r)| *r == MuscleRole::Primary && *g == groups.id[ix]);
                (
                    groups.name[ix].clone(),
                    Some(Explanation {
                        deficit: groups.deficit[ix],
                        recovery: groups.recovery[ix],
                        pays: pick.pays,
                        confirming: pick.confirming,
                        confidence: ability::confidence_of(abilities, c.ex.id),
                        e1rm: ability.and_then(|a| a.e1rm),
                        estimate_from: ability.and_then(|a| a.source).map(|s| EstimateSource {
                            set_id: s.set_id,
                            logged_at: s.logged_at,
                            load_kg: s.load_kg,
                            reps: s.reps,
                            hold_s: s.hold_s,
                        }),
                        misses: feedback.consecutive_misses,
                        readiness: input.readiness.map(|r| r.band()),
                        // Against the card last time (the rung), not today's, which may
                        // have moved because it was earned. A build-up's weight is where
                        // it starts, not a card, so only work cards compare.
                        off_card_kg: (kind == SuggestionKind::Work)
                            .then(|| off_card(history, c.ex.id, feedback.rung.map(|r| r.load)))
                            .flatten(),
                        stepped_from_kg: match (kind, ask.load_kg(), feedback.rung) {
                            (SuggestionKind::Work, Some(load), Some(r)) if load > r.load + 1e-9 => {
                                Some(r.load)
                            }
                            _ => None,
                        },
                    }),
                    (label_is_primary && stood_in.insert(ix))
                        .then(|| blocked_ideal(input, kit, &weight, groups.id[ix], c.ex.id))
                        .flatten(),
                )
            }
            None => (String::new(), None, None),
        };

        work.push((
            Suggestion {
                exercise_id: c.ex.id,
                exercise_name: c.ex.name.clone(),
                pattern: c.ex.pattern,
                kind,
                sets,
                logged: Vec::new(),
                ask,
                group,
                substituted_for,
                explanation,
                new_best: None,
            },
            {
                let n = skipped.contains(&c.ex.id);
                (tier(c.ex, n), !n)
            },
        ));
    }

    // Present in training order: tier, then a neglected movement ahead of its new
    // tier-mates rather than merely joining them (promoting it into a tier and
    // leaving it at the back of that tier moves it barely at all), then the order
    // the cover picked them — biggest marginal gain first — which the stable sort
    // preserves.
    work.sort_by_key(|(_, k)| *k);
    let work: Vec<Suggestion> = work.into_iter().map(|(s, _)| s).collect();

    let group_name: BTreeMap<GroupId, String> = input
        .groups
        .iter()
        .map(|g| (g.id, g.name.clone()))
        .collect();
    let (warmup, gaps) = build_warmup(&work, input, kit, ex_by_id, &group_name);
    (warmup.into_iter().chain(work).collect(), gaps, ladder_notes)
}
