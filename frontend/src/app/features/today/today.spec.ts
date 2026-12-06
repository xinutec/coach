import { TestBed } from '@angular/core/testing';
import { MatSnackBar } from '@angular/material/snack-bar';
import { Sheets } from '@xinutec/ui-scaffold';
import { NEVER, Subject, of } from 'rxjs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

import { CoachApi } from '../../coach-api';
import type {
  Ask,
  Exercise,
  Explanation,
  Location,
  PacingNow,
  Resting,
  Suggestion,
} from '../../models';
import type { LogSheetData } from '../log/log-sheet';
import { Today } from './today';

/** The card is where the engine's verdict becomes something a person reads
 *  standing in a gym, and nearly all of it is presentation over the wire types —
 *  pure functions of a `Suggestion`, an `Explanation`, a `PacingNow`. Where the
 *  page does arithmetic of its own (R2-2), only a component spec can catch it:
 *  the Rust suite sees the engine and the layout harness sees pixels. */

const bodyweight = (repLow: number, repHigh: number): Ask => ({
  kind: 'bodyweight',
  repLow,
  repHigh,
});

function exercise(id: number, over: Partial<Exercise> = {}): Exercise {
  return {
    id,
    slug: `ex-${id}`,
    name: `Exercise ${id}`,
    variation: null,
    pattern: 'push',
    metric: 'reps',
    unilateral: false,
    skill: false,
    warmup: false,
    power: false,
    implements: 1,
    difficulty: null,
    isActive: true,
    equipment: [],
    imageVersion: null,
    ...over,
  };
}

function suggestion(over: Partial<Suggestion> = {}): Suggestion {
  return {
    exerciseId: 1,
    exerciseName: 'Exercise 1',
    pattern: 'push',
    kind: 'work',
    sets: 3,
    logged: [],
    ask: bodyweight(8, 12),
    group: 'Chest',
    substitutedFor: null,
    explanation: null,
    newBest: null,
    ...over,
  };
}

function explanation(over: Partial<Explanation> = {}): Explanation {
  return {
    deficit: 0.5,
    recovery: 1,
    pays: 1,
    confirming: false,
    confidence: 'high',
    e1rm: null,
    estimateFrom: null,
    misses: 0,
    offCardKg: null,
    steppedFromKg: null,
    readiness: null,
    ...over,
  };
}

function pacing(over: Partial<PacingNow> = {}): PacingNow {
  return {
    state: 'active',
    deload: false,
    readiness: null,
    nudge: false,
    reason: '',
    window: 'within',
    spacingOk: true,
    minutesSinceLastSet: null,
    dayTargetSets: 10,
    dayDoneSets: 0,
    groups: [],
    suggestion: null,
    plan: [],
    notices: [],
    resting: [],
    ...over,
  };
}

/** The card with a catalog behind it and nothing else moving.
 *
 *  The stores are the real ones over a fake `CoachApi`: they are thin caches
 *  over a GET, and a synchronous `of()` fills them inside the constructor's
 *  `loadAll()`, so the component sees its catalog without a tick. The pacing
 *  verdict is set directly rather than fetched — every test below is about what
 *  the card *does* with a verdict, and routing one through the effect would only
 *  add a way for the test to be about the effect instead. */
function card(
  exercises: Exercise[] = [],
  api: Record<string, unknown> = {},
  snack: Record<string, unknown> = {},
  sheets: Record<string, unknown> = {},
): Today {
  TestBed.configureTestingModule({
    providers: [
      {
        provide: CoachApi,
        useValue: {
          exercises: () => of(exercises),
          locations: () => of([]),
          locationCurrent: () => of({ locationId: null }),
          pacingNow: () => of(pacing()),
          deleteSet: () => of(undefined),
          exerciseImageUrl: (id: number, v: string) => `/api/exercises/${id}/image?v=${v}`,
          ...api,
        },
      },
      { provide: Sheets, useValue: { open: vi.fn(), ...sheets } },
      { provide: MatSnackBar, useValue: { open: vi.fn(), ...snack } },
    ],
  });
  return TestBed.runInInjectionContext(() => new Today());
}

afterEach(() => {
  // The Angular vitest runner does not reset the TestBed between tests; without
  // this the second `configureTestingModule` in the file throws "test module has
  // already been instantiated".
  TestBed.resetTestingModule();
  localStorage.clear();
});

describe('the session counter', () => {
  // R2-2. The header sums the cards' own set counts (so finishing every card
  // cannot read "14 / 13"), and leaves warm-ups out (so three checked-off arm
  // circles cannot read as "3 / 10 done" on an untrained day).
  it('counts the work, not the warm-ups', () => {
    const t = card();
    const p = pacing({
      plan: [
        suggestion({
          kind: 'warmup',
          sets: 1,
          logged: [{ reps: 10, loadKg: null, holdS: null, distanceM: null }],
        }),
        suggestion({
          exerciseId: 2,
          sets: 3,
          logged: [{ reps: 8, loadKg: null, holdS: null, distanceM: null }],
        }),
        suggestion({ exerciseId: 3, sets: 4, logged: [] }),
      ],
    });
    expect(t.planSets(p)).toBe(7);
    expect(t.planDone(p)).toBe(1);
  });

  it('reads zero done on a day whose only finished item is a warm-up', () => {
    const t = card();
    const p = pacing({
      plan: [
        suggestion({
          kind: 'warmup',
          sets: 1,
          logged: [{ reps: 10, loadKg: null, holdS: null, distanceM: null }],
        }),
        suggestion({ exerciseId: 2, sets: 3 }),
      ],
    });
    expect(t.planDone(p)).toBe(0);
  });
});

describe('what comes next', () => {
  it('points at the first item with sets still to do', () => {
    const t = card();
    t.pacing.set(
      pacing({
        plan: [
          suggestion({
            sets: 1,
            logged: [{ reps: 10, loadKg: null, holdS: null, distanceM: null }],
          }),
          suggestion({ exerciseId: 2, exerciseName: 'Second', sets: 3 }),
        ],
      }),
    );
    expect(t.nextUp()?.exerciseName).toBe('Second');
    expect(t.isNextUp(1)).toBe(true);
    expect(t.isNextUp(0)).toBe(false);
  });

  // A ramp-in warm-up carries the same exercise id as the work item after it, so
  // "is this the one to do now?" has to be asked by position or both light up.
  it('marks the ramp-in and not the work set that shares its movement', () => {
    const t = card();
    t.pacing.set(
      pacing({
        plan: [suggestion({ kind: 'warmup', sets: 1 }), suggestion({ kind: 'work', sets: 3 })],
      }),
    );
    expect(t.isNextUp(0)).toBe(true);
    expect(t.isNextUp(1)).toBe(false);
  });

  it('passes over a skipped warm-up once the work has begun', () => {
    const t = card();
    const one = [{ reps: 5, loadKg: null, holdS: null, distanceM: null }];
    t.pacing.set(
      pacing({
        plan: [
          suggestion({ kind: 'warmup', exerciseName: 'Arm circles', sets: 1 }),
          suggestion({
            kind: 'work',
            exerciseId: 2,
            exerciseName: 'Push-up',
            sets: 2,
            logged: one,
          }),
        ],
      }),
    );
    expect(t.nextUp()?.exerciseName).toBe('Push-up');
    expect(t.isNextUp(1)).toBe(true);
  });

  it('points at nothing outside the training window', () => {
    const t = card();
    t.pacing.set(pacing({ window: 'after', plan: [suggestion()] }));
    expect(t.isNextUp(0)).toBe(false);
    // The item is still *there* — the plan reads as a preview, it isn't gone.
    expect(t.nextUp()).not.toBeNull();
  });
});

describe("a plan item's shape on the page", () => {
  // A card earns its height by holding something still to decide. Rendered full,
  // three finished warm-ups filled 498px of a ~780px viewport and pushed the
  // first work card — the reason the page exists — below the fold.
  it('collapses a finished item and a warm-up, and keeps work standing', () => {
    const t = card();
    const done = [{ reps: 8, loadKg: null, holdS: null, distanceM: null }];
    expect(t.isCompact(suggestion({ sets: 1, logged: done }))).toBe(true);
    expect(t.isCompact(suggestion({ kind: 'warmup' }))).toBe(true);
    expect(t.isCompact(suggestion({ sets: 3, logged: done }))).toBe(false);
  });
});

describe('the dose on a compact row', () => {
  it('aims at a range for work and states one number for a warm-up', () => {
    const t = card();
    expect(t.compactDose(suggestion({ ask: bodyweight(8, 12) }))).toBe('aim 8');
    expect(t.compactDose(suggestion({ kind: 'warmup', ask: bodyweight(10, 12) }))).toBe('10 reps');
    // A range that isn't one is stated, not aimed at.
    expect(t.compactDose(suggestion({ ask: bodyweight(10, 10) }))).toBe('10 reps');
  });

  // A loaded warm-up is a ramp-in on the movement itself rather than a mobility
  // drill, and that changes what you do with it.
  it("names a ramp-in so it isn't read as arm circles", () => {
    const t = card();
    const ask: Ask = { kind: 'weighted', loadKg: 40, repLow: 5, repHigh: 5 };
    expect(t.compactDose(suggestion({ kind: 'warmup', ask }))).toBe('Ramp-in · 5 reps · 40 kg');
  });

  it('says the metres of a carry', () => {
    const t = card();
    const ask: Ask = { kind: 'weightedDistance', loadKg: 24, distanceM: 20 };
    expect(t.compactDose(suggestion({ ask }))).toBe('24 kg · 20 m');
  });

  it('falls back to naming the drill when there is no dose to state', () => {
    const t = card();
    expect(t.compactDose(suggestion({ kind: 'warmup', ask: { kind: 'amrap', leave: 0 } }))).toBe(
      'Mobility',
    );
  });

  it('reports the sets once the item is finished', () => {
    const t = card();
    const s = suggestion({
      sets: 1,
      logged: [{ reps: 8, loadKg: null, holdS: null, distanceM: null }],
    });
    expect(t.compactDose(s)).toBe('1 set · aim 8');
  });

  // One set of a single-arm movement is both arms, and "10 reps" means ten with
  // each. Half a session or a double one, depending on how you read it.
  it("says 'each side' for a single-arm movement", () => {
    const t = card([exercise(1, { unilateral: true })]);
    expect(t.compactDose(suggestion())).toBe('aim 8 · each side');
  });
});

describe('what you already did', () => {
  // On set two the question is what set one was. Reps alone read better with the
  // unit said once at the end.
  it('says the unit once for reps and per-set for anything carrying a load', () => {
    const t = card();
    expect(
      t.loggedSummary(
        suggestion({
          logged: [
            { reps: 9, loadKg: null, holdS: null, distanceM: null },
            { reps: 6, loadKg: null, holdS: null, distanceM: null },
          ],
        }),
      ),
    ).toBe('9 · 6 reps');
    expect(
      t.loggedSummary(
        suggestion({
          logged: [
            { reps: 7, loadKg: 22.5, holdS: null, distanceM: null },
            { reps: 6, loadKg: 24, holdS: null, distanceM: null },
          ],
        }),
      ),
    ).toBe('22.5 kg × 7 · 24 kg × 6');
  });

  it('says how far a carry went', () => {
    const t = card();
    expect(
      t.loggedSummary(
        suggestion({
          logged: [
            { reps: null, loadKg: 24, holdS: null, distanceM: 10 },
            { reps: null, loadKg: 24, holdS: null, distanceM: 15 },
          ],
        }),
      ),
    ).toBe('24 kg 10 m · 24 kg 15 m');
  });

  it('says nothing at all before the first set', () => {
    const t = card();
    expect(t.loggedSummary(suggestion())).toBe('');
  });

  it('says one rep, not "1 reps"', () => {
    const t = card();
    const one = [{ reps: 1, loadKg: null, holdS: null, distanceM: null }];
    expect(t.loggedSummary(suggestion({ sets: 1, logged: one }))).toBe('1 rep');
  });

  it('carries the per-side convention into the receipt', () => {
    const t = card([exercise(1, { unilateral: true })]);
    expect(
      t.loggedSummary(
        suggestion({ logged: [{ reps: 9, loadKg: null, holdS: null, distanceM: null }] }),
      ),
    ).toBe('9 reps each side');
  });
});

describe('why this?', () => {
  it('leads with the baseline when the movement is here to confirm one', () => {
    const t = card();
    const lines = t.explanationLines(explanation({ confirming: true, deficit: 0.01 }));
    expect(lines[0]).toContain('Locking in your baseline');
    // A near-zero deficit line would read as "why is this even here?".
    expect(lines.join(' ')).not.toContain('target still to go');
  });

  it('speaks plainly instead of saying a group is 100% below target', () => {
    const t = card();
    expect(t.explanationLines(explanation({ deficit: 1 }))).toContain(
      'Untrained this week — the whole target is still to come',
    );
    expect(t.explanationLines(explanation({ deficit: 0.4 }))).toContain(
      "40% of this week's target still to go",
    );
  });

  it('names every confidence the engine can report', () => {
    const t = card();
    for (const confidence of ['high', 'medium', 'low', 'none'] as const) {
      const lines = t.explanationLines(explanation({ confidence }));
      expect(lines[0]).toBeTruthy();
      expect(lines[0]).not.toContain('undefined');
    }
  });

  // "Lighter than last week" with no reason reads as the coach forgetting rather
  // than listening.
  it('says why the load eased off after a run of short sessions', () => {
    const t = card();
    expect(t.explanationLines(explanation({ misses: 1 })).join(' ')).toContain(
      'holding here rather than adding',
    );
    expect(t.explanationLines(explanation({ misses: 3 })).join(' ')).toContain(
      '3 sessions under target',
    );
    expect(t.explanationLines(explanation({ misses: 0 })).join(' ')).not.toContain('under target');
  });

  it('says an earned step up, and only then', () => {
    const t = card();
    expect(t.explanationLines(explanation({ steppedFromKg: 7.5 })).join(' ')).toContain(
      'Up from 7.5 kg',
    );
    expect(t.explanationLines(explanation()).join(' ')).not.toContain('Up from');
  });

  it('names a session done off the card weight, and only then', () => {
    const t = card();
    expect(t.explanationLines(explanation({ offCardKg: 6 })).join(' ')).toContain('6 kg');
    expect(t.explanationLines(explanation()).join(' ')).not.toContain('Last time was at');
  });

  it('states a readiness reading without ever urging intensity', () => {
    const t = card();
    for (const readiness of ['high', 'normal', 'low'] as const) {
      const line = t.explanationLines(explanation({ readiness })).join(' ');
      expect(line).not.toMatch(/push|go hard|smash/i);
    }
    expect(t.explanationLines(explanation({ readiness: 'low' }))).toContain(
      'Low readiness — easing the volume off',
    );
  });

  it('shows the estimated max only when there is one', () => {
    const t = card();
    expect(t.explanationLines(explanation({ e1rm: 82.4 })).join(' ')).toContain(
      'Estimated 1-rep max ≈ 82 kg',
    );
    expect(t.explanationLines(explanation()).join(' ')).not.toContain('1-rep max');
  });
});

describe('a calibration instruction', () => {
  const asks: Ask[] = [
    { kind: 'amrap', leave: 0 },
    { kind: 'maxHold', leaveS: 0 },
    { kind: 'loadedCarry', startKg: 24, leaveS: 0 },
    { kind: 'loadedDistance', startKg: 24, leaveM: 0 },
    { kind: 'buildUp', startKg: 40, reps: 5, leave: 0 },
  ];
  // The first day back after a long break: each leaves a reserve.
  const back: Ask[] = [
    { kind: 'amrap', leave: 2 },
    { kind: 'maxHold', leaveS: 5 },
    { kind: 'loadedCarry', startKg: 24, leaveS: 5 },
    { kind: 'loadedDistance', startKg: 24, leaveM: 5 },
    { kind: 'buildUp', startKg: 40, reps: 5, leave: 2 },
  ];

  it('asks for the load and the reps, never for a rating out of ten', () => {
    const t = card();
    for (const ask of [...asks, ...back]) {
      const line = t.assessInstruction(suggestion({ kind: 'assess', ask }));
      expect(line).not.toMatch(/rpe|how did (that|it) feel|out of ten|rate/i);
      expect(line).toMatch(/log/i);
    }
  });

  it('names the reserve on the first day back, and only then', () => {
    const t = card();
    for (const ask of back) {
      const line = t.assessInstruction(suggestion({ kind: 'assess', ask }));
      expect(line).toMatch(/2 more|2 left|5s|5 m/);
      expect(line).toContain('First day back');
    }
    for (const ask of asks) {
      expect(t.assessInstruction(suggestion({ kind: 'assess', ask }))).not.toContain(
        'First day back',
      );
    }
  });

  it('names the rep target the build-up asked for rather than inventing one', () => {
    const t = card();
    const ask: Ask = { kind: 'buildUp', startKg: 40, reps: 3, leave: 0 };
    expect(t.assessInstruction(suggestion({ kind: 'assess', ask }))).toContain('clean set of 3');
  });

  it('distinguishes the carry measured in seconds from the one measured in metres', () => {
    const t = card();
    const secs = t.assessInstruction(
      suggestion({ kind: 'assess', ask: { kind: 'loadedCarry', startKg: 24, leaveS: 0 } }),
    );
    const metres = t.assessInstruction(
      suggestion({ kind: 'assess', ask: { kind: 'loadedDistance', startKg: 24, leaveM: 0 } }),
    );
    expect(secs).toContain('seconds');
    expect(metres).toContain('distance');
  });

  it('says the numbers are per side on a single-arm movement', () => {
    const t = card([exercise(1, { unilateral: true })]);
    expect(
      t.assessInstruction(suggestion({ kind: 'assess', ask: { kind: 'amrap', leave: 0 } })),
    ).toContain('per side');
  });
});

describe('a swap the athlete can act on', () => {
  it("distinguishes kit that isn't here from kit whose weights aren't registered", () => {
    const t = card();
    expect(
      t.substitutionNote({
        ideal: 'Cable row',
        blocker: { kind: 'absent', kit: ['cable machine'] },
      }),
    ).toBe('Swapped in for Cable row — no cable machine here');
    expect(
      t.substitutionNote({
        ideal: 'Cable row',
        blocker: { kind: 'unweighted', kit: ['cable machine'] },
      }),
    ).toBe('Swapped in for Cable row — no weights registered for cable machine');
  });
});

describe('the set behind an estimate', () => {
  // One mistyped set can hold the estimate up for weeks, and is usually weeks old:
  // the card names it in the terms it was logged in, so it can be found.
  it('names it in the terms it was logged in', () => {
    const t = card();
    const when = new Date('2026-07-14T16:00:00Z').toLocaleDateString(undefined, {
      day: 'numeric',
      month: 'short',
    });
    expect(
      t.describeSource({
        setId: 7,
        loggedAt: '2026-07-14T16:00:00',
        loadKg: 100,
        reps: 8,
        holdS: null,
      }),
    ).toBe(`${when} · 100 kg × 8`);
    expect(
      t.describeSource({
        setId: 8,
        loggedAt: '2026-07-14T16:00:00',
        loadKg: null,
        reps: null,
        holdS: 45,
      }),
    ).toBe(`${when} · 45s`);
  });
});

describe('the reasoning toggle', () => {
  it('opens and closes one movement at a time', () => {
    const t = card();
    expect(t.isWhyOpen(1)).toBe(false);
    t.toggleWhy(1);
    expect(t.isWhyOpen(1)).toBe(true);
    expect(t.isWhyOpen(2)).toBe(false);
    t.toggleWhy(1);
    expect(t.isWhyOpen(1)).toBe(false);
  });
});

describe('the set behind an estimate', () => {
  // The engine's times are the athlete's own local clock, not UTC: read as UTC,
  // a late set lands on the next day wherever the clock is ahead of UTC (and an
  // early one on the day before where it is behind).
  it("names the day it was logged on, in the athlete's time", () => {
    const line = card().describeSource({
      setId: 1,
      loggedAt: '2026-07-07T23:30:00',
      loadKg: 40,
      reps: 5,
      holdS: null,
    });
    expect(line).toMatch(/\b7\b/);
    expect(line).not.toMatch(/\b8\b/);
  });
});

describe('replies arriving out of order', () => {
  // Switching location re-plans; if the reply for the location just left arrives
  // after the one for the new location, the page must not show the old plan under
  // the new name. Only the latest request may set the plan.
  it('keeps the plan of the latest request', () => {
    const replies: Subject<PacingNow>[] = [];
    const t = card([], {
      pacingNow: () => {
        const r = new Subject<PacingNow>();
        replies.push(r);
        return r;
      },
    });
    const sent = replies.length;
    t.reloadPacing(); // for the location left behind
    t.reloadPacing(); // for the one chosen
    const [old, latest] = replies.slice(sent);
    latest?.next(pacing({ reason: 'new' }));
    old?.next(pacing({ reason: 'old' }));
    expect(t.pacing()?.reason).toBe('new');
  });
});

describe('a first visit', () => {
  // "Tell me where you're training" needs a way to do it right there; the
  // dropdown above it is easy to miss on a first visit.
  it('offers to add a location when there are none', () => {
    expect(card().needsFirstLocation()).toBe(true);
  });

  it('does not once there is one', () => {
    const home = {
      id: 1,
      name: 'Home',
      isDefault: true,
      roomForPower: true,
      equipment: [],
      equipmentOptions: [],
      plates: [],
      healthPlaceId: null,
    } satisfies Location;
    expect(card([], { locations: () => of([home]) }).needsFirstLocation()).toBe(false);
  });

  // Not while still loading, or the button flashes on every visit.
  it('does not before the locations have loaded', () => {
    expect(card([], { locations: () => NEVER }).needsFirstLocation()).toBe(false);
  });
});

describe('the location the kit comes from', () => {
  it('says so plainly when there is none, rather than showing a blank', () => {
    const t = card();
    expect(t.locationName()).toBe('No location');
  });

  // A location picked by hand holds for the rest of the day: a reload must not
  // silently revert to the detected one and change the plan's loads under the
  // athlete mid-session.
  it('remembers a hand-picked location for the rest of the day', () => {
    const t = card();
    t.onLocationChange(4);
    const raw = localStorage.getItem('coach.pickedLocation');
    expect(raw).not.toBeNull();
    expect(JSON.parse(raw ?? '{}')).toEqual({ id: 4, day: new Date().toDateString() });
    expect(t.autoDetected()).toBe(false);
  });
});

describe('a pick left over from another day', () => {
  beforeEach(() => {
    localStorage.setItem(
      'coach.pickedLocation',
      JSON.stringify({ id: 9, day: new Date(Date.now() - 86_400_000).toDateString() }),
    );
  });

  it('is not applied', () => {
    const t = card();
    TestBed.tick(); // the constructor's effect waits on the locations store
    expect(t.selectedLocationId()).not.toBe(9);
  });
});

describe('a stored pick written by some other version of the app', () => {
  // The blob is checked, not asserted: it is written by whichever version of
  // this app the device last ran, and an `id` that isn't a number would be
  // handed on as a location id and silently select nothing.
  it('reads as no pick at all rather than selecting nothing', () => {
    localStorage.setItem('coach.pickedLocation', JSON.stringify({ id: 'home', day: 'whenever' }));
    const t = card();
    TestBed.tick();
    expect(t.selectedLocationId()).toBeNull();
  });

  it("survives a blob that isn't JSON", () => {
    localStorage.setItem('coach.pickedLocation', '{not json');
    const t = card();
    TestBed.tick();
    expect(t.selectedLocationId()).toBeNull();
  });
});

describe('this hurts', () => {
  // A fact about a movement, not a rating: one tap rests it, and a mis-tap is one
  // tap to undo.
  it('rests the movement, re-plans, and takes it back on undo', () => {
    const reportHurt = vi.fn(() => of(undefined));
    const takeBackHurt = vi.fn(() => of(undefined));
    const pacingNow = vi.fn(() => of(pacing()));
    const open = vi.fn(() => ({ onAction: () => of(undefined) }));
    const t = card([], { reportHurt, takeBackHurt, pacingNow }, { open });
    pacingNow.mockClear();

    t.reportHurt(suggestion({ exerciseId: 7, exerciseName: 'Push-up' }));

    expect(reportHurt).toHaveBeenCalledWith(7);
    expect(open).toHaveBeenCalledWith('Resting Push-up for two weeks', 'Undo', expect.anything());
    expect(takeBackHurt).toHaveBeenCalledWith(7);
    expect(pacingNow).toHaveBeenCalledTimes(2);
  });
});

describe("can't do one yet", () => {
  // A beginner's honest answer to a calibration they can't start: the coach steps
  // down a rung, and a mis-tap is one tap to undo.
  it('steps the movement aside, re-plans, and takes it back on undo', () => {
    const reportTooHard = vi.fn(() => of(undefined));
    const takeBackTooHard = vi.fn(() => of(undefined));
    const pacingNow = vi.fn(() => of(pacing()));
    const open = vi.fn(() => ({ onAction: () => of(undefined) }));
    const t = card([], { reportTooHard, takeBackTooHard, pacingNow }, { open });
    pacingNow.mockClear();

    t.reportTooHard(suggestion({ exerciseId: 7, exerciseName: 'Push-up' }));

    expect(reportTooHard).toHaveBeenCalledWith(7);
    expect(open).toHaveBeenCalledWith(
      'Trying Push-up again in two weeks',
      'Undo',
      expect.anything(),
    );
    expect(takeBackTooHard).toHaveBeenCalledWith(7);
    expect(pacingNow).toHaveBeenCalledTimes(2);
  });
});

describe('a new best', () => {
  // The pill names the set, which need not be the one on the row's receipt: an
  // extra set past the card's count can be the best of the day.
  it('names the set that beat every earlier one, in its own measure', () => {
    const t = card();
    const set = { reps: null, loadKg: null, holdS: null, distanceM: null };
    expect(t.bestSummary(suggestion({ newBest: { ...set, reps: 9 } }))).toBe('New best: 9 reps');
    expect(t.bestSummary(suggestion({ newBest: { ...set, reps: 1 } }))).toBe('New best: 1 rep');
    expect(t.bestSummary(suggestion({ newBest: { ...set, reps: 8, loadKg: 42.5 } }))).toBe(
      'New best: 42.5 kg × 8',
    );
    expect(t.bestSummary(suggestion({ newBest: { ...set, holdS: 45 } }))).toBe('New best: 45s');
    expect(t.bestSummary(suggestion())).toBe('');
  });
});

describe('opening the log on a plan item', () => {
  // The sheet moves on by itself once an item is done, so it is handed the plan's
  // unfinished items with the sets each has left, and starts on the one tapped.
  it('hands the sheet the unfinished items, each with its sets left', () => {
    const open = vi.fn<(sheet: unknown, config: { data: LogSheetData }) => void>();
    const t = card([], {}, {}, { open });
    const warm = suggestion({ exerciseId: 9, kind: 'warmup', sets: 1, ask: bodyweight(10, 10) });
    const done = suggestion({
      exerciseId: 4,
      sets: 1,
      logged: [{ reps: 8, loadKg: null, holdS: null, distanceM: null }],
    });
    const work = suggestion({
      exerciseId: 5,
      sets: 3,
      logged: [{ reps: 8, loadKg: null, holdS: null, distanceM: null }],
    });
    t.pacing.set(pacing({ plan: [warm, done, work] }));

    t.openLog(warm);

    const data = open.mock.calls[0]?.[1].data;
    expect(data?.planPrefills?.map((p) => [p.exerciseId, p.sets])).toEqual([
      [9, 1],
      [5, 2],
    ]);
    expect(data?.prefill).toBe(data?.planPrefills?.[0]);
  });
});

describe('the rep range on a card', () => {
  it('says the aim, and the count the climb builds to', () => {
    const t = card();
    expect(t.aimLine(1, 12)).toBe('aim 1 rep, building to 12');
    expect(t.aimLine(6, 8)).toBe('aim 6 reps, building to 8');
  });
});

describe('a rest the athlete asked for', () => {
  const resting = {
    exerciseId: 7,
    exerciseName: 'Push-up',
    reason: 'hurts',
    until: '2026-10-15',
  } satisfies Resting;
  const waiting = { ...resting, reason: 'tooHard' } satisfies Resting;

  it('says a movement beyond them is being built toward, not rested', () => {
    const t = card();
    expect(t.restingLine(waiting)).toMatch(/^Building up to Push-up: trying it again on .*15.*\.$/);
    expect(t.endRestLabel(waiting)).toBe('Try it now');
    expect(t.endRestLabel(resting)).toBe("It's fine now");
  });

  it('takes back the report it is showing', () => {
    const takeBackHurt = vi.fn(() => of(undefined));
    const takeBackTooHard = vi.fn(() => of(undefined));
    const t = card([], { takeBackHurt, takeBackTooHard, pacingNow: () => of(pacing()) });
    t.endRest(waiting);
    expect(takeBackTooHard).toHaveBeenCalledWith(7);
    expect(takeBackHurt).not.toHaveBeenCalled();
  });

  it('says what is resting and until when', () => {
    expect(card().restingLine(resting)).toMatch(/^Resting Push-up until .*15.*, since it hurt\.$/);
  });

  it('ends early on one tap, and re-plans', () => {
    const takeBackHurt = vi.fn(() => of(undefined));
    const pacingNow = vi.fn(() => of(pacing()));
    const t = card([], { takeBackHurt, pacingNow });
    pacingNow.mockClear();
    t.endRest(resting);
    expect(takeBackHurt).toHaveBeenCalledWith(7);
    expect(pacingNow).toHaveBeenCalledOnce();
  });
});
