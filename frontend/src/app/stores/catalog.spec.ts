import { TestBed } from '@angular/core/testing';
import { of } from 'rxjs';
import { afterEach, describe, expect, it, vi } from 'vitest';

import { CoachApi } from '../coach-api';
import { SetsStore } from './catalog';

afterEach(() => TestBed.resetTestingModule());

describe('the set log', () => {
  // Older sets come in pages, so the whole log stays reachable from History.
  it('reaches further back each time older sets are asked for', () => {
    const sets = vi.fn(() => of([]));
    TestBed.configureTestingModule({ providers: [{ provide: CoachApi, useValue: { sets } }] });
    const store = TestBed.inject(SetsStore);
    store.refresh();
    store.showOlder();
    expect(sets.mock.calls.map((c) => (c as unknown[])[0])).toEqual([100, 300]);
    expect(store.limit()).toBe(300);
  });
});
