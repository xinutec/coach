import { type Observable, of } from 'rxjs';
import { describe, expect, it } from 'vitest';

import { adoptPhoneTimezone } from './first-run';
import type { Settings, SettingsPatch } from './models';

const defaults: Settings = {
  mode: 'balanced',
  daysPerWeek: 4,
  emphasis: null,
  timezone: 'Europe/London',
  windowStartHour: 8,
  windowEndHour: 21,
  minRestMin: 20,
  saved: false,
};

function api(s: Settings) {
  const patched: Partial<SettingsPatch>[] = [];
  return {
    patched,
    settings: (): Observable<Settings> => of(s),
    patchSettings: (body: Partial<SettingsPatch>): Observable<Settings> => {
      patched.push(body);
      return of({ ...s, saved: true });
    },
  };
}

describe('the first visit', () => {
  // A new user's day and training window follow their own clock, not London's.
  it("sets the phone's timezone when nothing was ever saved", () => {
    const a = api(defaults);
    adoptPhoneTimezone(a, 'America/New_York');
    expect(a.patched.map((p) => p.timezone)).toEqual(['America/New_York']);
  });

  it('leaves a saved choice alone', () => {
    const a = api({ ...defaults, saved: true });
    adoptPhoneTimezone(a, 'America/New_York');
    expect(a.patched).toEqual([]);
  });

  it('changes nothing else', () => {
    const a = api(defaults);
    adoptPhoneTimezone(a, 'Asia/Tokyo');
    expect(a.patched).toEqual([{ timezone: 'Asia/Tokyo' }]);
  });
});
