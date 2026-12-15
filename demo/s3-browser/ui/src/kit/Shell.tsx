import type { ReactNode } from 'react';
import { Link, Toolbar } from 'react-aria-components';
import { Icon, LeaveMark, type IconName } from './Icon';

/** The app top bar: start = the view's main actions, center = title or switcher, end = search and menus. */
export function TopBar({ start, center, end, mode = 'normal' }: { start?: ReactNode; center?: ReactNode; end?: ReactNode; mode?: 'normal' | 'selection' }) {
  return (
    <header className="kit-topbar" data-mode={mode}>
      <div className="kit-topbar__start">{start}</div>
      <div className="kit-topbar__center">{center}</div>
      <div className="kit-topbar__end">{end}</div>
    </header>
  );
}

export interface SwitcherView {
  id: string;
  label: string;
  icon: IconName;
  href: string;
  /** The view leaves this interface: a trailing mark, and this note for assistive technology. */
  leaves?: string;
}

/** 3–5 equal views as links; `placement="bottom"` is the narrow-viewport bar. */
export function ViewSwitcher({ views, current, placement = 'top' }: { views: SwitcherView[]; current: string; placement?: 'top' | 'bottom' }) {
  return (
    <nav aria-label="Views" className={placement === 'bottom' ? 'kit-switcher kit-switcher--bottom' : 'kit-switcher'}>
      {views.map((v) => (
        <Link key={v.id} href={v.href} className="kit-switcher__link" aria-current={v.id === current ? 'page' : undefined}>
          <Icon name={v.icon} />
          <span>{v.label}</span>
          {v.leaves !== undefined && (
            <span className="kit-leave">
              <LeaveMark note={v.leaves} />
            </span>
          )}
        </Link>
      ))}
    </nav>
  );
}

/** A strip at the top of the view for a state that lasts (not for events). An urgent one (work is stopped) is an alert in red. */
export function Banner({ children, action, urgent = false }: { children: ReactNode; action?: ReactNode; urgent?: boolean }) {
  return (
    <div className={urgent ? 'kit-banner kit-banner--urgent' : 'kit-banner'} role={urgent ? 'alert' : 'status'}>
      <Icon name="warning" />
      <span className="kit-banner__text">{children}</span>
      {action}
    </div>
  );
}

/** The bottom toolbar of selection mode; it stays on one line and its buttons share the width. */
export function ActionBar({ label, children }: { label: string; children: ReactNode }) {
  return (
    <Toolbar aria-label={label} className="kit-actionbar">
      {children}
    </Toolbar>
  );
}
