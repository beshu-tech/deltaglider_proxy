import type { MenuEntry } from '../kit/logic';
import { rememberInterface } from '../nextUi';
import { useTheme } from '../ThemeContext';
import { useSignedInAs } from './frameContext';

/** The interface group of a main menu: the new interface is selected; Classic remembers the choice and runs `toClassic`. */
function interfaceSection(toClassic: () => void): MenuEntry[] {
  return [
    { id: 'interface-next', label: 'New Interface (Adwaita)', checked: true },
    {
      id: 'interface-classic',
      label: 'Classic Interface',
      checked: false,
      onAction: () => {
        rememberInterface('classic');
        toClassic();
      },
    },
  ];
}

/**
 * THE main menu of every screen of the new interface: who is signed in at its
 * head, the screen's own `items`, the light or dark theme, the interface
 * choice, and Sign Out when `onLogout` is given.
 */
export function useMainMenu({ items, toClassic, onLogout }: { items: MenuEntry[]; toClassic: () => void; onLogout?: () => void }): MenuEntry[][] {
  const { isDark, toggleTheme } = useTheme();
  const who = useSignedInAs();
  return [
    who ? [{ id: 'who', label: who.name, header: { detail: who.detail } }, ...items] : items,
    [{ id: 'theme', label: isDark ? 'Use Light Theme' : 'Use Dark Theme', onAction: toggleTheme }],
    interfaceSection(toClassic),
    onLogout ? [{ id: 'signout', label: 'Sign Out', onAction: onLogout }] : [],
  ];
}
