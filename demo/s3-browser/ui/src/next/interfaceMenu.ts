import type { MenuEntry } from '../kit/logic';
import { rememberInterface } from '../nextUi';
import { useTheme } from '../ThemeContext';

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

/** The look groups of every main menu of the new interface: the light or dark theme, and the interface choice. */
export function useInterfaceMenu(toClassic: () => void): MenuEntry[][] {
  const { isDark, toggleTheme } = useTheme();
  return [[{ id: 'theme', label: isDark ? 'Use Light Theme' : 'Use Dark Theme', onAction: toggleTheme }], interfaceSection(toClassic)];
}
