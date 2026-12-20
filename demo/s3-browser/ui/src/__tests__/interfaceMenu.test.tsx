// The interface switch in both menus: the classic theme list and the main menu of the new interface.
import { fireEvent, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, expect, test, vi } from 'vitest';
import AccountMenu from '../components/AccountMenu';
import { MenuButton } from '../kit/Menu';
import { useInterfaceMenu } from '../next/interfaceMenu';
import { switchToNextInterface } from '../nextSwitch';
import { prefersNextUi, rememberInterface } from '../nextUi';
import { THEME_STYLES } from '../ThemeContext';
import ThemeProvider from '../ThemeProvider';
import { parseBrowserLocation } from '../urlState';

beforeEach(() => localStorage.clear());

test('classic: the theme list ends with the new interface; a choice runs the switch', () => {
  const onSwitchToNext = vi.fn();
  render(<AccountMenu identityLabel="admin" onSwitchToNext={onSwitchToNext} />);
  fireEvent.click(screen.getByRole('button', { name: /account menu/i }));
  const theme = screen.getByRole('group', { name: 'Theme' });
  const radios = within(theme).getAllByRole('menuitemradio');
  expect(radios.map((r) => r.textContent)).toEqual([...THEME_STYLES.map((s) => `${s.label} style`), 'New interface (Adwaita)']);
  expect(radios.filter((r) => r.getAttribute('aria-checked') === 'true').map((r) => r.textContent)).toEqual(['Instrument style']);
  fireEvent.click(within(theme).getByRole('menuitemradio', { name: 'New interface (Adwaita)' }));
  expect(onSwitchToNext).toHaveBeenCalledTimes(1);
  expect(screen.queryByRole('menu')).toBeNull();
});

test('classic: with no switch given (no page there) the menu lists only the styles', () => {
  render(<AccountMenu identityLabel="admin" />);
  fireEvent.click(screen.getByRole('button', { name: /account menu/i }));
  expect(screen.queryByRole('menuitemradio', { name: /New interface/ })).toBeNull();
});

/** A main menu of the new interface, built the way every page builds it. */
function MainMenu({ toClassic }: { toClassic: () => void }) {
  return <MenuButton label="Main Menu" icon="menu" sections={useInterfaceMenu(toClassic)} />;
}

test('new: the main menu shows the new interface as selected; Classic interface remembers the choice and goes back', async () => {
  rememberInterface('next');
  const toClassic = vi.fn();
  render(<MainMenu toClassic={toClassic} />);
  const user = userEvent.setup();
  await user.click(screen.getByRole('button', { name: 'Main Menu' }));
  const menu = await screen.findByRole('menu', { name: 'Main Menu' });
  expect(within(menu).getByRole('menuitemcheckbox', { name: 'New Interface (Adwaita)' })).toHaveAttribute('aria-checked', 'true');
  expect(within(menu).getByRole('menuitemcheckbox', { name: 'Classic Interface' })).toHaveAttribute('aria-checked', 'false');
  expect(prefersNextUi()).toBe(true);
  await user.click(within(menu).getByRole('menuitemcheckbox', { name: 'Classic Interface' }));
  expect(prefersNextUi()).toBe(false);
  expect(localStorage.getItem('dg-ui')).toBe('classic');
  expect(toClassic).toHaveBeenCalledTimes(1);
});

test('classic: the switch remembers the new interface and opens the same place there', () => {
  const navigate = vi.fn();
  expect(prefersNextUi()).toBe(false);
  const browser = parseBrowserLocation('/_/browse/releases/nightly/', '');
  switchToNextInterface({ view: 'browser', browser, target: null, search: '', here: '/_/browse/releases/nightly/' }, navigate);
  expect(prefersNextUi()).toBe(true);
  expect(navigate).toHaveBeenCalledWith('/_/browse/releases/nightly/?ui=next');
});

test('new: the main menu has a theme control next to the interface choice; it flips the theme', async () => {
  localStorage.setItem('dg-theme', 'light');
  render(
    <ThemeProvider>
      <MainMenu toClassic={vi.fn()} />
    </ThemeProvider>,
  );
  const user = userEvent.setup();
  await user.click(screen.getByRole('button', { name: 'Main Menu' }));
  const menu = await screen.findByRole('menu', { name: 'Main Menu' });
  const labels = within(menu).getAllByRole('menuitem').concat(within(menu).getAllByRole('menuitemcheckbox')).map((i) => i.textContent);
  expect(labels).toEqual(['Use Dark Theme', 'New Interface (Adwaita)', 'Classic Interface']);
  await user.click(within(menu).getByRole('menuitem', { name: 'Use Dark Theme' }));
  expect(document.documentElement.getAttribute('data-theme')).toBe('dark');
  expect(localStorage.getItem('dg-theme')).toBe('dark');
});
