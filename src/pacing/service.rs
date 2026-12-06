//! Assemble the engine's input from the DB and run it. All timezone handling lives
//! here: `logged_at` is stored UTC, and the engine sees the user's local time.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::{Result, anyhow};
use chrono::{Duration, NaiveDate, NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use sqlx::MySqlPool;

use crate::equipment::repo as equipment_repo;
use crate::exercise::repo as ex_repo;
use crate::exercise::types::Metric;
use crate::location::loads;
use crate::location::repo as location_repo;
use crate::muscle::repo as muscle_repo;
use crate::muscle::types::Region;
use crate::settings::repo as settings_repo;
use crate::settings::types::Mode;
use crate::workout::repo as workout_repo;

use super::engine;
use super::hurts::{self, Report};
use super::offers;
use super::types::{
    Best, ExerciseInfo, GroupMeta, Kit, PacingInput, PacingNow, PacingSettings, Readiness, SetRec,
    SuggestionKind,
};
use coach_pacing::domain::{EquipmentId, ExerciseId, GroupId, SetId};

/// How far back to load set history: about as far as the ability model's decay
/// reaches before it floors, so a returning athlete's recent-ish PRs count.
const HISTORY_WEEKS: i64 = 26;

/// The history-independent engine context for a user + location: their timezone,
/// settings, active mode, and the catalog/group/inventory metadata a verdict
/// needs. Assembled once from the DB ([`context`]), then combined with a history
/// slice + instant into a [`PacingInput`] ([`input_from`]). The live verdict
/// ([`now`]) and the back-test harness share this so both see identical assembly.
pub struct PacingContext {
    pub tz: Tz,
    pub settings: PacingSettings,
    pub mode: Mode,
    pub days_per_week: i32,
    pub emphasis: Option<Region>,
    pub exercises: Vec<ExerciseInfo>,
    pub groups: Vec<GroupMeta>,
    /// The kit where the athlete is training; `None` only with no location at all.
    pub kit: Option<Kit>,
    /// Room there to jump or throw (true with no location: nothing says otherwise).
    pub room_for_power: bool,
    /// Buildable loads per *exercise* (not per equipment — a two-dumbbell movement
    /// gets half the discs). Empty = not loadable here.
    pub exercise_loads: BTreeMap<ExerciseId, Vec<f64>>,
    /// Kit the coach had to leave out, and why.
    pub notices: Vec<String>,
    /// Equipment id → display name, so a blocked substitution can name the kit.
    pub equipment_names: BTreeMap<EquipmentId, String>,
}

/// Load the history-independent context: everything a verdict needs except the
/// set history and the instant.
pub async fn context(
    pool: &MySqlPool,
    user_id: &str,
    location_id: Option<i64>,
) -> Result<PacingContext> {
    let s = settings_repo::get(pool, user_id).await?;
    let tz: Tz = s.timezone.parse().unwrap_or(chrono_tz::Europe::London);
    let settings = PacingSettings {
        window_start_hour: s.window_start_hour,
        window_end_hour: s.window_end_hour,
        min_rest_min: s.min_rest_min,
    };
    let mode = s.mode;

    // An explicit location, else the default one.
    let location = match location_id {
        Some(id) => Some(id),
        None => location_repo::list(pool, user_id)
            .await?
            .iter()
            .find(|l| l.is_default)
            .map(|l| l.id),
    };
    let kit = match location {
        Some(id) => location_repo::equipment_ids(pool, user_id, id)
            .await?
            .map(|ids| Kit(ids.into_iter().collect::<BTreeSet<EquipmentId>>())),
        None => None,
    };
    let room_for_power = match location {
        Some(id) => location_repo::get(pool, user_id, id)
            .await?
            .is_none_or(|l| l.room_for_power),
        None => true,
    };
    // The loadable kit here: fixed weights, bars/handles, and the plates that fit
    // each. Raw facts — what's *buildable* depends on how many implements the
    // movement needs, so that's resolved per exercise below.
    let kit_loads = match location {
        Some(id) => location_repo::kit_loads(pool, id).await?,
        None => HashMap::new(),
    };
    let equipment = equipment_repo::list(pool).await?;
    let equipment_names: BTreeMap<EquipmentId, String> = equipment
        .iter()
        .map(|e| (EquipmentId(e.id), e.name.clone()))
        .collect();
    // Which kit actually *carries* the weight. A bench and a pull-up bar are needed
    // for a dumbbell bench press and a weighted chin-up, but you don't load them —
    // asking what weights are registered for a bench is a category error.
    //
    // This is the catalog's `weighted` flag, not a guess from the category:
    // `category == FreeWeight` is right about the bench and wrong about a cable
    // stack, which is a `machine` whose whole purpose is the weight on it.
    let bears_load: BTreeSet<EquipmentId> = equipment
        .iter()
        .filter(|e| e.weighted)
        .map(|e| EquipmentId(e.id))
        .collect();

    let equip_by_ex = ex_repo::equipment_by_exercise(pool).await?;
    let groups_by_ex = ex_repo::muscle_groups_by_exercise(pool).await?;
    let exercises: Vec<ExerciseInfo> = ex_repo::list(pool, false)
        .await?
        .into_iter()
        .map(|e| {
            let equipment = equip_by_ex
                .get(&ExerciseId(e.id))
                .cloned()
                .unwrap_or_default();
            // Skill = the catalog flag (gymnastic ring/parallette work) or any
            // hold (isometrics are skill-biased).
            let is_skill = e.skill || e.metric == Metric::Hold;
            // The full display name: variations are distinct movements ("Pull-up
            // (L-sit)" is a hold, not a rep-out) — a bare shared base name in a
            // suggestion would misname what the coach is actually asking for.
            let name = match &e.variation {
                Some(v) => format!("{} ({v})", e.name),
                None => e.name.clone(),
            };
            ExerciseInfo {
                id: ExerciseId(e.id),
                name,
                // The bare base name is the movement family: variations share it.
                family: e.name,
                difficulty: e.difficulty,
                pattern: e.pattern,
                metric: e.metric,
                is_skill,
                is_power: e.power,
                warmup: e.warmup,
                equipment,
                groups: groups_by_ex
                    .get(&ExerciseId(e.id))
                    .cloned()
                    .unwrap_or_default(),
            }
        })
        .collect();

    // What each exercise can be loaded with here: per exercise, since two dumbbells
    // share the discs and can't use a fixed weight you own one of.
    let implements_by_ex: HashMap<ExerciseId, i32> = ex_repo::list(pool, false)
        .await?
        .into_iter()
        .map(|e| (ExerciseId(e.id), e.implements))
        .collect();
    let mut exercise_loads: BTreeMap<ExerciseId, Vec<f64>> = BTreeMap::new();
    let mut short_kit: Vec<(EquipmentId, i32)> = Vec::new(); // (equipment, implements needed)
    let mut unweighted: Vec<EquipmentId> = Vec::new();
    for ex in &exercises {
        // Every metric that carries a weight, not just weighted *reps* — a carry is
        // loaded too, and leaving it out of this loop would give it no inventory,
        // which the engine correctly reads as "no honest load" and drops it.
        let loaded = ex.metric.takes_load();
        if !loaded || ex.equipment.is_empty() {
            continue;
        }
        // Only kit that's actually *here* can be short of weights. Without this the
        // notice indicts every barbell and kettlebell in the catalog for having no
        // registered weights at a location that doesn't own one.
        let present = kit.as_ref().is_some_and(|k: &Kit| k.has_all(&ex.equipment));
        if !present {
            continue;
        }
        let implements = implements_by_ex.get(&ex.id).copied().unwrap_or(1).max(1);
        let mut loads: Vec<f64> = Vec::new();
        let load_bearing: Vec<EquipmentId> = ex
            .equipment
            .iter()
            .copied()
            .filter(|eq| bears_load.contains(eq))
            .collect();
        if load_bearing.is_empty() {
            // A weighted lift whose kit can't hold a weight: the catalog is wrong,
            // not the gym. Say so in the log rather than nagging the athlete about
            // kit they can do nothing with.
            tracing::warn!(
                exercise = %ex.name,
                "weighted lift declares no load-bearing equipment — left out"
            );
            continue;
        }
        for eq in &load_bearing {
            let Some(kit) = kit_loads.get(eq) else {
                // Present, but nothing registered to load it with.
                if !unweighted.contains(eq) {
                    unweighted.push(*eq);
                }
                continue;
            };
            let l = loads::loads_for(kit, u32::try_from(implements).unwrap_or(1));
            // Loadable in principle, but not enough of it to go round (one handle
            // can't do a two-dumbbell press) — a different problem from no weights.
            if l.is_empty() && !short_kit.contains(&(*eq, implements)) {
                short_kit.push((*eq, implements));
            }
            loads.extend(l);
        }
        exercise_loads.insert(ex.id, loads);
    }
    let notices = kit_notices(&equipment_names, &mut unweighted, &mut short_kit);

    let groups = muscle_repo::groups(pool)
        .await?
        .into_iter()
        .map(|(id, name, region)| {
            Ok(GroupMeta {
                id: GroupId(id),
                name,
                region: Region::from_db(&region)
                    .ok_or_else(|| anyhow!("unknown region {region:?}"))?,
            })
        })
        .collect::<Result<Vec<_>>>()?;

    Ok(PacingContext {
        tz,
        settings,
        mode,
        days_per_week: s.days_per_week,
        emphasis: s.emphasis,
        exercises,
        groups,
        kit,
        room_for_power,
        exercise_loads,
        notices,
        equipment_names,
    })
}

/// Say what the coach had to leave out and why. A silent drop reads as a hole in
/// the plan; naming the kit turns it into something the athlete can fix.
fn kit_notices(
    names: &BTreeMap<EquipmentId, String>,
    unweighted: &mut [EquipmentId],
    short_kit: &mut [(EquipmentId, i32)],
) -> Vec<String> {
    let name_of = |id: &EquipmentId| names.get(id).cloned().unwrap_or_else(|| "equipment".into());
    let mut out = Vec::new();

    unweighted.sort_unstable();
    if !unweighted.is_empty() {
        let list: Vec<String> = unweighted.iter().map(name_of).collect();
        out.push(format!(
            "No weights registered here for {} — I've left its exercises out rather than guess a load.",
            list.join(", ")
        ));
    }

    short_kit.sort_unstable();
    for (eq, need) in short_kit.iter() {
        out.push(format!(
            "You'd need {need} × {} for some movements here — I've left those out.",
            name_of(eq)
        ));
    }
    out
}

/// What the athlete's record holds besides the sets: the cards offered, the
/// movements reported hurting, and each movement's best before today. The replay
/// tools have none of it, and pass the default.
#[derive(Default)]
pub struct Record {
    pub offers: BTreeMap<ExerciseId, Vec<NaiveDate>>,
    pub hurts: BTreeMap<ExerciseId, NaiveDateTime>,
    pub too_hard: BTreeMap<ExerciseId, NaiveDateTime>,
    pub bests: BTreeMap<ExerciseId, Best>,
}

/// Combine a context with a (local-tz) history slice + biometric readiness into
/// an engine input. Clones the catalog/group/inventory so the same context can
/// drive many verdicts (the back-test replays one per training day).
pub fn input_from(
    ctx: &PacingContext,
    history: Vec<SetRec>,
    last_set_at: Option<NaiveDateTime>,
    readiness: Option<Readiness>,
    readiness_history: BTreeMap<NaiveDate, Readiness>,
    record: Record,
) -> PacingInput {
    PacingInput {
        mode: ctx.mode,
        days_per_week: ctx.days_per_week,
        emphasis: ctx.emphasis,
        exercises: ctx.exercises.clone(),
        history,
        last_set_at,
        settings: ctx.settings,
        groups: ctx.groups.clone(),
        kit: ctx.kit.clone(),
        exercise_loads: ctx.exercise_loads.clone(),
        equipment_names: ctx.equipment_names.clone(),
        notices: ctx.notices.clone(),
        readiness,
        readiness_history,
        offers: record.offers,
        hurts: record.hurts,
        too_hard: record.too_hard,
        bests: record.bests,
        room_for_power: ctx.room_for_power,
    }
}

/// The coach verdict for the user right now, at `location_id` (else their default)
/// and in their saved mode. `readiness` is best-effort.
pub async fn now(
    pool: &MySqlPool,
    user_id: &str,
    location_id: Option<i64>,
    readiness: Option<Readiness>,
    readiness_history: BTreeMap<NaiveDate, Readiness>,
) -> Result<PacingNow> {
    let ctx = context(pool, user_id, location_id).await?;
    let now_local = Utc::now().with_timezone(&ctx.tz).naive_local();
    let to_local = |utc: NaiveDateTime| {
        Utc.from_utc_datetime(&utc)
            .with_timezone(&ctx.tz)
            .naive_local()
    };

    // History over the trailing window (logged_at is UTC). Convert to local for
    // the engine's date/hour math.
    let since_utc = Utc::now().naive_utc() - Duration::weeks(HISTORY_WEEKS);
    let raw = workout_repo::list_since(pool, user_id, since_utc).await?;
    let history: Vec<SetRec> = raw
        .iter()
        .map(|w| SetRec {
            id: SetId(w.id),
            exercise_id: ExerciseId(w.exercise_id),
            logged_at: to_local(w.logged_at),
            reps: w.reps,
            load_kg: w.load_kg,
            hold_s: w.hold_s,
            distance_m: w.distance_m,
            rpe: w.rpe,
        })
        .collect();
    let last_set_at = raw.iter().map(|w| w.logged_at).max().map(to_local);

    // What the coach has been putting on his card lately — the half of R6-4 the
    // set log cannot hold.
    let offers = offers::since(
        pool,
        user_id,
        now_local.date() - Duration::weeks(offers::OFFER_WEEKS),
    )
    .await?;

    let reported = |report| async move {
        let since = Utc::now().naive_utc() - Duration::weeks(hurts::HURT_WEEKS);
        anyhow::Ok(
            hurts::since(pool, user_id, report, since)
                .await?
                .into_iter()
                .map(|(ex, at)| (ex, to_local(at)))
                .collect::<BTreeMap<_, _>>(),
        )
    };
    let hurts = reported(Report::Hurts).await?;
    let too_hard = reported(Report::TooHard).await?;

    // Bests from before today, over the whole log: the day starts at local midnight.
    let day_start_utc = ctx
        .tz
        .from_local_datetime(&now_local.date().and_time(chrono::NaiveTime::MIN))
        .earliest()
        .map_or_else(|| Utc::now().naive_utc(), |t| t.naive_utc());
    let bests = workout_repo::bests_before(pool, user_id, day_start_utc).await?;

    let inp = input_from(
        &ctx,
        history,
        last_set_at,
        readiness,
        readiness_history,
        Record {
            offers,
            hurts,
            too_hard,
            bests,
        },
    );
    let verdict = engine::evaluate(&inp, now_local);

    // Record today's card. Warm-ups excluded — a mobility drill nobody does is
    // not what R6-4 is about, and the ramp-in shares its movement's id anyway.
    // Whether today counts as evidence is decided at *read* time by whether the
    // day carries a logged set, so writing this on a poll the athlete never saw
    // cannot manufacture a skip.
    let offered: Vec<ExerciseId> = verdict
        .plan
        .iter()
        .filter(|s| s.kind != SuggestionKind::Warmup)
        .map(|s| s.exercise_id)
        .collect();
    if !offered.is_empty() {
        offers::record(pool, user_id, now_local.date(), &offered).await?;
    }
    Ok(verdict)
}
