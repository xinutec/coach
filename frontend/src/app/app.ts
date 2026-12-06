import { Component, inject, signal } from '@angular/core';
import { RouterLink, RouterLinkActive, RouterOutlet } from '@angular/router';
import { MatButtonModule } from '@angular/material/button';
import { MatCardModule } from '@angular/material/card';
import { MatIconModule } from '@angular/material/icon';
import { MatMenuModule } from '@angular/material/menu';
import { MatProgressBarModule } from '@angular/material/progress-bar';
import { Scaffold } from '@xinutec/ui-scaffold';

import { CoachApi } from './coach-api';
import { adoptPhoneTimezone } from './first-run';
import { Me } from './models';
import { SwUpdates } from './sw-updates';
import { Telemetry } from './telemetry';

interface NavItem {
  path: string;
  icon: string;
  label: string;
}

@Component({
  selector: 'app-root',
  templateUrl: './app.html',
  styleUrl: './app.scss',
  imports: [
    RouterOutlet,
    RouterLink,
    RouterLinkActive,
    MatButtonModule,
    MatCardModule,
    MatIconModule,
    MatMenuModule,
    MatProgressBarModule,
    Scaffold,
  ],
})
export class App {
  private api = inject(CoachApi);
  private swUpdates = inject(SwUpdates);
  // Instrumented from the shell alone: a trace each screen had to remember to
  // join would have holes in exactly the screens nobody thought about.
  private telemetry = inject(Telemetry);

  readonly me = signal<Me | null>(null);
  readonly loading = signal(true);
  readonly avatarError = signal(false);

  readonly nav: NavItem[] = [
    { path: '/today', icon: 'bolt', label: 'Today' },
    { path: '/balance', icon: 'equalizer', label: 'Balance' },
    { path: '/library', icon: 'fitness_center', label: 'Library' },
    { path: '/history', icon: 'history', label: 'History' },
    { path: '/settings', icon: 'settings', label: 'Settings' },
  ];

  constructor() {
    this.swUpdates.start();
    this.telemetry.init();
    this.api.me().subscribe({
      next: (m) => {
        this.me.set(m);
        this.loading.set(false);
        adoptPhoneTimezone(this.api);
      },
      error: () => {
        this.me.set(null);
        this.loading.set(false);
      },
    });
  }

  signOut(): void {
    this.api.logout().subscribe(() => (window.location.href = '/'));
  }
}
