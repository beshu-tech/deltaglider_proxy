import type { MenuEntry } from '../kit/logic';
import { rememberInterface } from '../nextUi';

/** The interface group of a main menu: the new interface is selected; Classic remembers the choice and runs `toClassic`. */
export function interfaceSection(toClassic: () => void): MenuEntry[] {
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
