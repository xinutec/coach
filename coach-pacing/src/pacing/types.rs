//! The engine's input (plain data, assembled from repos) and its output (wire types).
//! [`super::engine::evaluate`] is a pure function from one to the other.

use crate::prelude::*;
use alloc::collections::BTreeMap;

use chrono::{NaiveDate, NaiveDateTime};
use serde::Serialize;

use crate::domain::Mode;
use crate::domain::{EquipmentId, ExerciseId, GroupId, SetId};
use crate::domain::{Metric, Pattern};
use crate::domain::{MuscleRole, Region};

use super::ability::Confidence;
use super::dose::{Dose, Measure};

// ---- inputs (internal; not wire types) -------------------------------------

#[derive(Clone)]
pub struct ExerciseInfo {
    pub id: ExerciseId,
    pub name: String,
    /// The movement family — the catalog's base name, shared by its variations
    /// ("Farmers walk" plain/suitcase/waiter; both "Hamstring curls"). Cousins
    /// train the same thing the same way, so a session takes at most one entry
    /// per family (R3-3).
    pub family: String,
    /// How hard this variation is (1–5) *relative to its pattern + primary
    /// group* — the rung it occupies on the variation ladder (G7).
    pub difficulty: Option<i32>,
    pub pattern: Pattern,
    pub metric: Metric,
    /// Ring/parallette or hold work — biased in Skills mode.
    pub is_skill: bool,
    /// Maximal-intent ballistic work (jumps, throws, Olympic lifts, plyo) — the
    /// session leads with it, before strength compounds, so fatigue doesn't rob
    /// the movement (or its calibration measurement) of quality.
    pub is_power: bool,
    /// A mobility/activation move: only the warm-up block picks it, and it
    /// credits no training volume.
    pub warmup: bool,
    /// Equipment ids required (empty = bodyweight).
    pub equipment: Vec<EquipmentId>,
    /// Muscle groups this exercise trains, with the strongest role for each.
    pub groups: Vec<(GroupId, MuscleRole)>,
}

/// Non-stabilizer muscle groups at which a movement counts as a compound: it runs
/// before isolations, rests longer, and is trained as a main lift.
const COMPOUND_BREADTH: usize = 3;

impl ExerciseInfo {
    /// Trains enough groups to be a compound. Breadth, not load: an isolation before
    /// its compound pre-fatigues the link the compound needs.
    pub fn is_compound(&self) -> bool {
        self.groups
            .iter()
            .filter(|(_, r)| *r != MuscleRole::Stabilizer)
            .count()
            >= COMPOUND_BREADTH
    }
}

/// A logged set in the trailing history window. `rpe`, where history has one (the
/// app never asks), makes the e1RM effort-aware.
#[derive(Clone)]
pub struct SetRec {
    /// The `workout_sets` row, so the card can name the exact set behind an
    /// estimate; a timestamp could point at the wrong row.
    pub id: SetId,
    pub exercise_id: ExerciseId,
    pub logged_at: NaiveDateTime,
    pub reps: Option<i32>,
    pub load_kg: Option<f64>,
    pub hold_s: Option<i32>,
    /// Metres, for a carry measured by distance.
    pub distance_m: Option<i32>,
    pub rpe: Option<i32>,
}

/// Muscle-group identity for output labelling + the balance view.
#[derive(Clone)]
pub struct GroupMeta {
    pub id: GroupId,
    pub name: String,
    pub region: Region,
}

#[derive(Clone, Copy)]
pub struct PacingSettings {
    pub window_start_hour: i32,
    pub window_end_hour: i32,
    pub min_rest_min: i32,
}

/// The equipment present where the athlete is training. Absent kit means absent kit;
/// not knowing the location is a different state ([`PacingInput::kit`] = `None`) that
/// plans nothing, never a wider verdict.
#[derive(Clone, Debug, Default)]
pub struct Kit(pub alloc::collections::BTreeSet<EquipmentId>);

impl Kit {
    /// Is every piece of `required` equipment present here? (Empty = bodyweight,
    /// always true.)
    pub fn has_all(&self, required: &[EquipmentId]) -> bool {
        required.iter().all(|e| self.0.contains(e))
    }
}

/// Everything the engine needs, already fetched.
pub struct PacingInput {
    pub mode: Mode,
    pub days_per_week: i32,
    pub emphasis: Option<Region>,
    pub exercises: Vec<ExerciseInfo>,
    /// Trailing history, feeding rolling volume and the ability estimate.
    pub history: Vec<SetRec>,
    pub last_set_at: Option<NaiveDateTime>,
    pub settings: PacingSettings,
    pub groups: Vec<GroupMeta>,
    /// The kit at the athlete's location. `None` (no location known) plans nothing
    /// and asks for one, rather than guessing what's doable.
    pub kit: Option<Kit>,
    /// The loads each exercise can be built with here: per *exercise*, since a pair of
    /// dumbbells splits the discs and a weight you own one of can't serve a
    /// two-dumbbell press. Absent or empty means not loadable here, so not selectable
    /// ([`super::dose::Inventory`]).
    pub exercise_loads: BTreeMap<ExerciseId, Vec<f64>>,
    /// Equipment names, so a blocked substitution names the missing piece.
    pub equipment_names: BTreeMap<EquipmentId, String>,
    /// Kit the coach had to leave out, and why.
    pub notices: Vec<String>,
    /// Biometric readiness (from health), if available. `None` → the engine falls
    /// back to the volume-spike deload heuristic.
    pub readiness: Option<Readiness>,
    /// The days each movement was *offered*, keyed by exercise. Raw, so the engine
    /// judges neglect; `history` records only what happened, and "offered twenty times,
    /// done zero" is a fact about cards (R6-4).
    pub offers: BTreeMap<ExerciseId, Vec<NaiveDate>>,
    /// When the athlete last said each movement hurt (local time). A fact, not an
    /// effort rating: the movement rests, and comes back eased.
    pub hurts: BTreeMap<ExerciseId, NaiveDateTime>,
    /// When the athlete last said each movement was beyond them for now (local
    /// time): it waits while the easier rung builds toward it.
    pub too_hard: BTreeMap<ExerciseId, NaiveDateTime>,
    /// Each movement's best set before today, from the whole log rather than the
    /// loaded window, so a return cannot claim a best it has only forgotten.
    pub bests: BTreeMap<ExerciseId, Best>,
    /// Whether there is room here to jump or throw. Where there is not (a hotel
    /// room), no power movement is offered.
    pub room_for_power: bool,
    /// Readiness on each past training day, for the ledger: an eased, under-recovered
    /// session judged as full-effort would count compliance as failure. A missing day
    /// is judged full-effort.
    pub readiness_history: BTreeMap<NaiveDate, Readiness>,
}

/// How recovered the athlete is today, from health's biometrics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum Band {
    Low,
    Normal,
    High,
}

/// The readiness verdict coach computes from health's raw recovery data.
///
/// The fields are private and there is one constructor, because `band` is a pure
/// function of `score` and a struct that stores both invites them to disagree.
/// Both still cross the wire, so the client never re-derives the thresholds.
#[derive(Clone, Copy, Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Readiness {
    /// 0 (unrecovered) .. 1 (fully recovered).
    score: f64,
    band: Band,
}

/// Below this the day is under-recovered; above [`BAND_HIGH`] it is a good one.
/// The one place these live.
pub const BAND_LOW: f64 = 0.40;
pub const BAND_HIGH: f64 = 0.65;

impl Readiness {
    /// The verdict for a 0..1 recovery score. Clamped, so a caller's arithmetic
    /// cannot produce a readiness outside the scale it is defined on.
    pub fn of(score: f64) -> Self {
        let score = score.clamp(0.0, 1.0);
        let band = if score < BAND_LOW {
            Band::Low
        } else if score > BAND_HIGH {
            Band::High
        } else {
            Band::Normal
        };
        Readiness { score, band }
    }

    /// 0 (unrecovered) .. 1 (fully recovered).
    pub fn score(self) -> f64 {
        self.score
    }

    /// The band `score` falls in — derived, never stored independently.
    pub fn band(self) -> Band {
        self.band
    }
}

// ---- output (wire types) ---------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum PacingState {
    /// A concrete thing to do now.
    Active,
    /// Everything due is recovered/at target — rest, or an optional light set.
    Rest,
    /// No history yet — a cold-start suggestion to get going.
    Fresh,
}

/// Rolling volume vs target for one muscle group — drives the balance view.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", ts(export))]
pub struct GroupBalance {
    pub group: String,
    pub region: Region,
    /// Effective sets over the trailing 7 days.
    pub current: f64,
    pub target: f64,
    /// (target − current)/target, clamped 0..1.
    pub deficit: f64,
    pub recovering: bool,
}

/// What kind of item a suggestion is. An untrusted estimate (never done, or only
/// stale data) can't be prescribed from, so the item measures instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum SuggestionKind {
    /// A mobility/activation move or a light ramp-in set — prep, not training.
    Warmup,
    /// A prescription derived from a trusted ability estimate.
    Work,
    /// A calibration set — the engine is measuring what you can do.
    Assess,
}

/// What the coach is asking for, in the terms the metric allows: the wire form of
/// [`super::dose::Dose`] and [`super::dose::Measure`], one type since a card shows one
/// or the other. It carries `dose`'s guarantee over the wire, so no consumer
/// reconstructs the shape its own way (R4-1, R5-1, R6-1). Tagged, so the frontend
/// switches over it exhaustively.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "camelCase")]
#[serde(rename_all_fields = "camelCase")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum Ask {
    /// A weighted lift: climb from `rep_low` to `rep_high` at this load, then the
    /// load steps.
    Weighted {
        load_kg: f64,
        rep_low: i32,
        rep_high: i32,
    },
    /// Bodyweight reps — the only lever is the rep count.
    Bodyweight { rep_low: i32, rep_high: i32 },
    /// An unloaded hold, in seconds.
    Hold { hold_s: i32 },
    /// A loaded carry: both, because a carry is both.
    WeightedHold { load_kg: f64, hold_s: i32 },
    /// Calibration — build up to a hard-but-clean set of `reps`, `leave` short of
    /// failure, and log what it took. `start_kg` is a safe opening weight, never a
    /// prescription.
    BuildUp {
        start_kg: f64,
        reps: i32,
        leave: i32,
    },
    /// Calibration — as many clean reps as you have, stopping `leave` short.
    Amrap { leave: i32 },
    /// Calibration — one max hold, stopping `leave_s` early.
    MaxHold { leave_s: i32 },
    /// Calibration — carry `start_kg` for as long as form holds, less `leave_s`;
    /// the weight *and* the time are the measurement.
    LoadedCarry { start_kg: f64, leave_s: i32 },
    /// A carry measured by distance: this weight, this far.
    WeightedDistance { load_kg: f64, distance_m: i32 },
    /// Calibration — carry `start_kg` as far as form holds, less `leave_m`, logging
    /// both.
    LoadedDistance { start_kg: f64, leave_m: i32 },
}

impl Ask {
    /// The weight this ask names, if it names one. Derived from the variant, so
    /// it cannot disagree with the rest of the ask.
    pub fn load_kg(self) -> Option<f64> {
        match self {
            Ask::Weighted { load_kg, .. }
            | Ask::WeightedHold { load_kg, .. }
            | Ask::WeightedDistance { load_kg, .. } => Some(load_kg),
            Ask::BuildUp { start_kg, .. }
            | Ask::LoadedCarry { start_kg, .. }
            | Ask::LoadedDistance { start_kg, .. } => Some(start_kg),
            Ask::Bodyweight { .. } | Ask::Hold { .. } | Ask::Amrap { .. } | Ask::MaxHold { .. } => {
                None
            }
        }
    }

    /// The bottom of the rep range — the number actually asked for — if this ask
    /// is counted in reps.
    pub fn rep_low(self) -> Option<i32> {
        match self {
            Ask::Weighted { rep_low, .. } | Ask::Bodyweight { rep_low, .. } => Some(rep_low),
            Ask::BuildUp { reps, .. } => Some(reps),
            Ask::Hold { .. }
            | Ask::WeightedHold { .. }
            | Ask::Amrap { .. }
            | Ask::MaxHold { .. }
            | Ask::LoadedCarry { .. }
            | Ask::WeightedDistance { .. }
            | Ask::LoadedDistance { .. } => None,
        }
    }

    /// The seconds this ask names, if it is timed.
    pub fn hold_s(self) -> Option<i32> {
        match self {
            Ask::Hold { hold_s } | Ask::WeightedHold { hold_s, .. } => Some(hold_s),
            Ask::Weighted { .. }
            | Ask::Bodyweight { .. }
            | Ask::BuildUp { .. }
            | Ask::Amrap { .. }
            | Ask::MaxHold { .. }
            | Ask::LoadedCarry { .. }
            | Ask::WeightedDistance { .. }
            | Ask::LoadedDistance { .. } => None,
        }
    }

    /// The metres this ask names, if it is a carry measured by distance.
    pub fn distance_m(self) -> Option<i32> {
        match self {
            Ask::WeightedDistance { distance_m, .. } => Some(distance_m),
            Ask::Weighted { .. }
            | Ask::Bodyweight { .. }
            | Ask::Hold { .. }
            | Ask::WeightedHold { .. }
            | Ask::BuildUp { .. }
            | Ask::Amrap { .. }
            | Ask::MaxHold { .. }
            | Ask::LoadedCarry { .. }
            | Ask::LoadedDistance { .. } => None,
        }
    }

    /// The top of the rep range, if this ask is counted in reps.
    pub fn rep_high(self) -> Option<i32> {
        match self {
            Ask::Weighted { rep_high, .. } | Ask::Bodyweight { rep_high, .. } => Some(rep_high),
            Ask::BuildUp { reps, .. } => Some(reps),
            Ask::Hold { .. }
            | Ask::WeightedHold { .. }
            | Ask::Amrap { .. }
            | Ask::MaxHold { .. }
            | Ask::LoadedCarry { .. }
            | Ask::WeightedDistance { .. }
            | Ask::LoadedDistance { .. } => None,
        }
    }
}

impl From<Dose> for Ask {
    fn from(d: Dose) -> Self {
        match d {
            Dose::Weighted { load, reps } => Ask::Weighted {
                load_kg: load,
                rep_low: reps.low,
                rep_high: reps.high,
            },
            Dose::Bodyweight { reps } => Ask::Bodyweight {
                rep_low: reps.low,
                rep_high: reps.high,
            },
            Dose::Hold { secs } => Ask::Hold { hold_s: secs },
            Dose::WeightedHold { load, secs } => Ask::WeightedHold {
                load_kg: load,
                hold_s: secs,
            },
            Dose::WeightedDistance { load, metres } => Ask::WeightedDistance {
                load_kg: load,
                distance_m: metres,
            },
        }
    }
}

impl From<Measure> for Ask {
    fn from(m: Measure) -> Self {
        match m {
            Measure::BuildUp { start, reps, leave } => Ask::BuildUp {
                start_kg: start,
                reps,
                leave,
            },
            Measure::Amrap { leave } => Ask::Amrap { leave },
            Measure::MaxHold { leave_s } => Ask::MaxHold { leave_s },
            Measure::LoadedCarry { start, leave_s } => Ask::LoadedCarry {
                start_kg: start,
                leave_s,
            },
            Measure::LoadedDistance { start, leave_m } => Ask::LoadedDistance {
                start_kg: start,
                leave_m,
            },
        }
    }
}

/// The logged set an ability estimate came from, named on the card so it can be
/// corrected. `setId` is the `workout_sets` row, so the UI can act on exactly
/// that set rather than guessing from a timestamp.
#[derive(Clone, Copy, Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", ts(export))]
pub struct EstimateSource {
    pub set_id: SetId,
    pub logged_at: NaiveDateTime,
    pub load_kg: Option<f64>,
    pub reps: Option<i32>,
    pub hold_s: Option<i32>,
}

/// Why the engine chose this exercise + prescription — a structured trace so the
/// UI can show its reasoning and tests can assert on it (rather than string-match
/// prose). Every number here is one the verdict already computed.
#[derive(Clone, Copy, Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Explanation {
    /// How far below target this muscle group is (0 = at target, 1 = untrained).
    pub deficit: f64,
    /// Recovery fraction for the group (0 = just hammered, 1 = fully recovered).
    pub recovery: f64,
    /// Effective sets of need this exercise's first set paid down: what the cover
    /// ranked and gated it on (at least [`super::cover::MIN_PAY`]).
    pub pays: f64,
    /// In the plan to confirm an untrusted estimate, not to pay down volume its
    /// muscles already have.
    pub confirming: bool,
    /// How much the engine trusts its ability estimate for this exercise.
    pub confidence: Confidence,
    /// Estimated 1-rep-max (kg) the load was derived from, when known.
    pub e1rm: Option<f64>,
    /// The logged set the estimate comes from, shown so a wrong number is correctable:
    /// one mistyped set becomes a ceiling, usually weeks old.
    pub estimate_from: Option<EstimateSource>,
    /// Sessions in a row the athlete has come in under this estimate. Non-zero means
    /// the prescription was held or stepped down on purpose, and the card says so.
    pub misses: i32,
    /// The biometric readiness band that scaled today's volume, if health had data.
    pub readiness: Option<Band>,
    /// The weight the last session was done at, when it was not the card it was
    /// given: said, so the card holding reads as a decision rather than as not
    /// noticing.
    pub off_card_kg: Option<f64>,
    /// The weight this card stepped up from, because the reps at it earned it.
    pub stepped_from_kg: Option<f64>,
}

/// Why the coach couldn't give the movement it wanted: two problems, two fixes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase", tag = "kind", content = "kit")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum Blocker {
    /// The location doesn't have this equipment at all (named).
    Absent(Vec<String>),
    /// The equipment is here, but no weights are registered for it — so no honest
    /// load exists and the coach won't invent one.
    Unweighted(Vec<String>),
}

/// The movement the coach would have prescribed, and what stopped it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Substitution {
    pub ideal: String,
    pub blocker: Blocker,
}

/// One set already logged against a plan item, as the row holds it: on set two, the
/// question is what set one was. Deliberately not metric-shaped: history holds rows
/// that don't fit their metric (mostly the imported log), and under-reporting them is
/// worse than showing them oddly. Strictness belongs where a row is created
/// ([`crate::domain::LoggedSet`]).
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", ts(export))]
pub struct DoneSet {
    pub reps: Option<i32>,
    pub load_kg: Option<f64>,
    pub hold_s: Option<i32>,
    pub distance_m: Option<i32>,
}

#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Suggestion {
    pub exercise_id: ExerciseId,
    pub exercise_name: String,
    pub pattern: Pattern,
    /// Work (prescribe) or Assess (measure). Drives the Today card's framing.
    pub kind: SuggestionKind,
    pub sets: i32,
    /// This item's sets logged **today**, oldest first; scoped to the day, not the
    /// session, so the plan never forgets your morning.
    pub logged: Vec<DoneSet>,
    /// What to actually do: the prescription, or the calibration that stands in
    /// for one when the estimate isn't trusted.
    pub ask: Ask,
    /// The muscle group this targets (for the reason text).
    pub group: String,
    /// Set only when the group's ideal exercise is actually blocked here: its name and
    /// what would unblock it ("register your kettlebell weights"), so the swap is
    /// actionable.
    pub substituted_for: Option<Substitution>,
    /// Why this was chosen (deficit, recovery, ability, readiness). `None` for
    /// warm-up items, which are prep rather than a reasoned prescription.
    pub explanation: Option<Explanation>,
    /// Today's strongest set of this movement, when it beat every earlier one by
    /// the movement's own measure.
    pub new_best: Option<DoneSet>,
}

impl Suggestion {
    /// How many sets of this item are already in — the length of [`logged`], not
    /// a second copy of it.
    ///
    /// [`logged`]: Suggestion::logged
    pub fn done(&self) -> i32 {
        crate::num::count(self.logged.len())
    }
}

/// A movement's best set, by each measure it can be beaten on: the Epley estimate
/// for loaded reps (no effort rating), reps for bodyweight, seconds for a hold.
/// `None` where nothing of that shape was ever logged.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Best {
    pub e1rm: Option<f64>,
    pub reps: Option<i32>,
    pub hold_s: Option<i32>,
}

impl Best {
    /// How far `set` goes past this best, in the measure they share; `None` when it
    /// doesn't, or when there is nothing of its shape to beat.
    pub fn margin(&self, set: &SetRec) -> Option<f64> {
        let (now, before) = match (set.load_kg, set.reps, set.hold_s) {
            (Some(load), Some(reps), _) => (load * (1.0 + f64::from(reps) / 30.0), self.e1rm?),
            (None, Some(reps), None) => (f64::from(reps), f64::from(self.reps?)),
            (None, None, Some(hold)) => (f64::from(hold), f64::from(self.hold_s?)),
            _ => return None,
        };
        (now > before + 1e-9).then_some(now - before)
    }
}

/// Where the moment sits relative to the athlete's training window.
///
/// One value, not two booleans: a clock is somewhere on a line, and two flags
/// would give four states for three real ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum WindowState {
    /// Before it opens — the coach has nothing to say yet.
    Before,
    /// Inside it. The only state that nudges.
    Within,
    /// Past its end; the coach defers to tomorrow.
    After,
}

/// The full coach verdict for an instant. Drives the Today UI and the Android
/// nudge (fired only when `nudge` AND the phone's geofence says you're home).
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", ts(export))]
pub struct PacingNow {
    pub state: PacingState,
    /// Auto-deload active — volume's been high (only the no-biometric fallback;
    /// suppressed when `readiness` is present, which supersedes it).
    pub deload: bool,
    /// Biometric readiness driving today's volume/progression, when health had data.
    pub readiness: Option<Readiness>,
    pub nudge: bool,
    pub reason: String,
    /// Where now sits relative to the training window.
    pub window: WindowState,
    pub spacing_ok: bool,
    #[cfg_attr(feature = "ts", ts(type = "number | null"))]
    pub minutes_since_last_set: Option<i64>,
    /// The computed session-size target + what's been done today (drive the nudge).
    pub day_target_sets: i32,
    pub day_done_sets: i32,
    pub groups: Vec<GroupBalance>,
    /// The first unfinished work item (not a warm-up), for the nudge.
    pub suggestion: Option<Suggestion>,
    /// Today's session in training order: the warm-up, then the cover's picks (see
    /// [`super::cover`]), each once with the sets it earned.
    pub plan: Vec<Suggestion>,
    /// What the athlete should know that isn't a set: kit left out for want of
    /// registered weights, warm-up gaps, ladder steps.
    pub notices: Vec<String>,
    /// Movements resting because the athlete said they hurt: typed, so the app can
    /// offer to end a rest early.
    pub resting: Vec<Resting>,
}

/// A movement set aside on the athlete's word, why, and the day it comes back.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", ts(export))]
pub struct Resting {
    pub exercise_id: ExerciseId,
    pub exercise_name: String,
    pub reason: RestReason,
    pub until: NaiveDate,
}

/// What the athlete said about a movement that is set aside.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "ts", ts(export))]
pub enum RestReason {
    /// "This hurts": it rests, and comes back eased.
    Hurts,
    /// "Can't do one yet": the easier rung builds toward it.
    TooHard,
}
