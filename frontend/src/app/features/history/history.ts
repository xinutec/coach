import { Component, computed, effect, inject, signal } from '@angular/core';
import { MatButtonModule } from '@angular/material/button';
import { MatIconModule } from '@angular/material/icon';
import { scaffoldTitle } from '@xinutec/ui-scaffold';

import { CoachApi } from '../../coach-api';
import { WorkoutSet, displayName } from '../../models';
import { NonEmpty } from '../../shared/non-empty';
import { AllExercisesStore, SetsStore } from '../../stores/catalog';
import { repUnit } from '../../shared/format';
import { MovementGroup, byMovement } from './group';

interface DayGroup {
  key: string;
  label: string;
  setCount: number;
  movements: MovementGroup[];
}

@Component({
  selector: 'app-history',
  templateUrl: './history.html',
  styleUrl: './history.scss',
  imports: [MatButtonModule, MatIconModule],
})
export class HistoryPage {
  private api = inject(CoachApi);
  private setsStore = inject(SetsStore);
  private allExercisesStore = inject(AllExercisesStore);

  readonly sets = computed(() => this.setsStore.value() ?? []);
  readonly exMap = computed(
    () => new Map((this.allExercisesStore.value() ?? []).map((e) => [e.id, e])),
  );
  readonly loading = computed(() => !this.setsStore.loaded() || !this.allExercisesStore.loaded());
  /** The page came back full, so older sets may exist beyond it. */
  readonly canShowOlder = computed(() => this.sets().length >= this.setsStore.limit());
  // Which day groups are expanded (terse by default; newest opens on load).
  readonly expanded = signal<Set<string>>(new Set());
  /** Which movements are opened down to their individual sets. The grouped line
   *  answers "what did I do today"; the sets answer "what exactly happened", and
   *  un-logging a mistake needs the second one — so they're a tap away, not gone. */
  readonly openSets = signal<Set<string>>(new Set());
  private didInitExpanded = false;

  private local(loggedAt: string): Date {
    // dev-lint: allow-zone-guessed /api/sets stores and sends logged_at as UTC; 'Z' renders it local
    return new Date(loggedAt + 'Z');
  }

  /** Weekday + day + month, plus the year only when it isn't the current one. */
  private dayLabel(d: Date): string {
    const opts: Intl.DateTimeFormatOptions = { weekday: 'short', day: 'numeric', month: 'short' };
    if (d.getFullYear() !== new Date().getFullYear()) opts.year = 'numeric';
    return d.toLocaleDateString([], opts);
  }

  readonly groups = computed<DayGroup[]>(() => {
    const byDay = new Map<string, NonEmpty<WorkoutSet>>();
    for (const s of this.sets()) {
      const d = this.local(s.loggedAt);
      const key = `${d.getFullYear()}-${d.getMonth()}-${d.getDate()}`;
      const list = byDay.get(key);
      if (list) list.push(s);
      else byDay.set(key, [s]);
    }
    return [...byDay.entries()].map(([key, sets]) => ({
      key,
      label: this.dayLabel(this.local(sets[0].loggedAt)),
      setCount: sets.length,
      movements: byMovement(
        key,
        sets,
        (id) => this.exMap().get(id)?.unilateral ?? false,
        (s) => this.local(s.loggedAt).getTime(),
      ),
    }));
  });

  constructor() {
    scaffoldTitle(() => 'History');
    this.reload();
    // Open the most recent day once its data arrives (per visit — a fresh
    // component starts collapsed, then this opens the newest group one time).
    effect(() => {
      const [newest] = this.groups();
      if (!this.didInitExpanded && newest) {
        this.didInitExpanded = true;
        this.expanded.set(new Set([newest.key]));
      }
    });
  }

  reload(): void {
    this.setsStore.refresh();
    this.allExercisesStore.refresh();
  }

  showOlder(): void {
    this.setsStore.showOlder();
  }

  isOpen(key: string): boolean {
    return this.expanded().has(key);
  }

  toggle(key: string): void {
    this.expanded.set(toggled(this.expanded(), key));
  }

  areSetsOpen(key: string): boolean {
    return this.openSets().has(key);
  }

  toggleSets(key: string): void {
    this.openSets.set(toggled(this.openSets(), key));
  }

  name(id: number): string {
    const e = this.exMap().get(id);
    return e ? displayName(e) : 'Exercise';
  }

  detail(s: WorkoutSet): string {
    const parts: string[] = [];
    if (s.reps != null) parts.push(`${s.reps} ${repUnit(s.reps)}`);
    if (s.loadKg != null) parts.push(`${s.loadKg} kg`);
    if (s.holdS != null) parts.push(`${s.holdS}s`);
    // See `summarise` — a carry is measured in metres, and dropping them here
    // would render every farmer's walk as its weight alone.
    if (s.distanceM != null) parts.push(`${s.distanceM} m`);
    if (s.rpe != null) parts.push(`RPE ${s.rpe}`);
    return parts.join(' · ');
  }

  time(s: WorkoutSet): string {
    return this.local(s.loggedAt).toLocaleTimeString([], {
      hour: '2-digit',
      minute: '2-digit',
    });
  }

  del(s: WorkoutSet): void {
    this.api
      .deleteSet(s.id)
      .subscribe(() => this.setsStore.patch((list) => (list ?? []).filter((x) => x.id !== s.id)));
  }
}

function toggled(cur: ReadonlySet<string>, key: string): Set<string> {
  const next = new Set(cur);
  if (next.has(key)) next.delete(key);
  else next.add(key);
  return next;
}
