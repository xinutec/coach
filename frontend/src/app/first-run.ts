import type { CoachApi } from './coach-api';

/** On a first visit, settings are the defaults, timezone London included. Set
 *  this phone's zone instead, so "today" and the training window follow the
 *  athlete's own clock. A saved choice is never touched. */
export function adoptPhoneTimezone(
  api: Pick<CoachApi, 'settings' | 'patchSettings'>,
  zone: string = Intl.DateTimeFormat().resolvedOptions().timeZone,
): void {
  api.settings().subscribe((s) => {
    if (s.saved || s.timezone === zone) return;
    // dev-lint: allow-ignored-error failedRequestInterceptor already traces the failure, and the next visit retries, since nothing was saved
    api.patchSettings({ timezone: zone }).subscribe({ error: () => undefined });
  });
}
