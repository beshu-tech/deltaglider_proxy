// Group C of the UX hunt (round 1): components of the next interface.
import { render, screen } from '@testing-library/react';
import { expect, test } from 'vitest';
import { Banner } from '../kit/Shell';
import { AdminMissing } from '../next/GateScreens';
import { settingsHref } from '../next/settingsNav';

const DASHBOARD = settingsHref({ page: 'dashboard' });

test('R1-75: a missing page whose nearest page is the dashboard offers one link, not two with one target', () => {
  render(<AdminMissing path="nonexistent/page" nearest={{ label: 'Dashboard', href: DASHBOARD }} />);
  const links = screen.getAllByRole('link');
  expect(links.map((l) => l.getAttribute('href'))).toEqual([DASHBOARD]);
});

test('R1-75: a different nearest page keeps both links', () => {
  render(<AdminMissing path="user" nearest={{ label: 'Users', href: settingsHref({ page: 'users' }) }} />);
  expect(screen.getAllByRole('link')).toHaveLength(2);
});

test('R1-59: a banner action wraps its buttons in one box; an info banner has no warning icon', () => {
  const { container } = render(<Banner info action={<><a href="/x">Open</a><button type="button">Dismiss</button></>}>A tip</Banner>);
  const banner = container.querySelector('.kit-banner') as HTMLElement;
  expect(banner.classList.contains('kit-banner--info')).toBe(true);
  expect(banner.querySelectorAll(':scope > .kit-banner__actions > *')).toHaveLength(2);
  expect(banner.querySelector('.kit-icon path')?.getAttribute('d')).not.toBe(
    render(<Banner>warn</Banner>).container.querySelector('.kit-icon path')?.getAttribute('d'),
  );
});
