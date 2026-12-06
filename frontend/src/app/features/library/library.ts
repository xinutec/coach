import { Component, computed, inject, signal } from '@angular/core';
import { capitalise } from '../../shared/format';
import { FormsModule } from '@angular/forms';
import { MatButtonToggleModule } from '@angular/material/button-toggle';
import { MatFormFieldModule } from '@angular/material/form-field';
import { MatIconModule } from '@angular/material/icon';
import { MatInputModule } from '@angular/material/input';
import { scaffoldTitle, Sheets } from '@xinutec/ui-scaffold';

import { CoachApi } from '../../coach-api';
import { Exercise, displayName } from '../../models';
import { EquipmentStore, ExercisesStore } from '../../stores/catalog';
import { ExerciseSheet } from './exercise-sheet';

const PATTERNS = ['push', 'pull', 'legs', 'core'] as const;

/** Browse the exercise library: search + pattern filter, tap for full detail. */
@Component({
  selector: 'app-library',
  templateUrl: './library.html',
  styleUrl: './library.scss',
  imports: [FormsModule, MatButtonToggleModule, MatFormFieldModule, MatIconModule, MatInputModule],
})
export class LibraryPage {
  private api = inject(CoachApi);
  private sheet = inject(Sheets);
  private exercisesStore = inject(ExercisesStore);
  private equipmentStore = inject(EquipmentStore);

  readonly exercises = computed(() => this.exercisesStore.value() ?? []);
  readonly loading = computed(() => !this.exercisesStore.loaded());
  // Signals (not plain fields) because the filtered view is a computed over them.
  readonly search = signal('');
  readonly pattern = signal<string | null>(null);
  readonly patterns = PATTERNS;
  private equipmentNames = computed(
    () => new Map((this.equipmentStore.value() ?? []).map((e) => [e.slug, e.name])),
  );

  readonly filtered = computed(() => {
    // Every typed word must appear, in any order: "incline push" finds
    // "Push-up (incline)".
    const words = this.search().toLowerCase().split(/\s+/).filter(Boolean);
    const pat = this.pattern();
    return this.exercises().filter((e) => {
      if (pat && e.pattern !== pat) return false;
      // Both spellings of the same movement: the one on the card ("Pull-up
      // (L-sit)") so a name read off the screen finds itself, and the unbracketed
      // one so typing straight through — "pull-up l-sit" — works too.
      const shown = displayName(e).toLowerCase();
      const plain = (e.variation ? `${e.name} ${e.variation}` : e.name).toLowerCase();
      return words.every((w) => shown.includes(w) || plain.includes(w));
    });
  });

  constructor() {
    scaffoldTitle(() => 'Exercise library');
    this.exercisesStore.refresh();
    this.equipmentStore.refresh();
  }

  displayName(e: Exercise): string {
    return displayName(e);
  }
  equipLabel(slug: string): string {
    return this.equipmentNames().get(slug) ?? slug;
  }
  readonly capitalise = capitalise;
  imageUrl(id: number, version: string): string {
    return this.api.exerciseImageUrl(id, version);
  }
  open(e: Exercise): void {
    this.sheet.open(ExerciseSheet, { data: { exerciseId: e.id } });
  }
}
