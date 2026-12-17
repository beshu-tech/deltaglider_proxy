import type { AdminTarget } from './next/settingsNav';
import { carryQuery } from './next/settingsNav';
import { rememberInterface, withNextFlag } from './nextUi';
import { toObjectsUrl } from './objectsUrl';
import { buildBrowserUrl, type BrowserLocation, type View } from './urlState';

/** The menu entry that moves a classic screen to the new interface. */
export const NEXT_INTERFACE_LABEL = 'New interface (Adwaita)';

/** Where "New interface" goes from a classic screen: its page there, else the nearest page, else Objects. Pure. */
export function nextInterfaceUrl(place: { view: View; browser: BrowserLocation; target: AdminTarget | null; search: string; here: string }): string {
  const { view, browser, target, search, here } = place;
  const objects = toObjectsUrl(buildBrowserUrl({ bucket: browser.bucket }));
  if (view === 'browser') return toObjectsUrl(buildBrowserUrl(browser));
  if (view === 'docs') return withNextFlag(here);
  if (view === 'admin' && target?.kind === 'page') return target.canonical ? carryQuery(target.canonical, search) : withNextFlag(here);
  if (view === 'admin' && target?.kind === 'missing') return target.nearest?.href ?? objects;
  return objects;
}

/** The menu entry's action: remember the new interface, then open the place's page there. */
export function switchToNextInterface(place: Parameters<typeof nextInterfaceUrl>[0], navigate: (url: string) => void): void {
  rememberInterface('next');
  navigate(nextInterfaceUrl(place));
}
