// R17-C: Esc closes the innermost popup only, in a classic drawer and a classic dialog.
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { Drawer } from 'antd';
import { type ReactNode } from 'react';
import { expect, test, vi } from 'vitest';
import SimpleAutoComplete from '../components/SimpleAutoComplete';
import { GuardedModal } from '../components/GuardedModal';

type Shell = (props: { onClose: () => void; children: ReactNode }) => ReactNode;
const inDrawer: Shell = ({ onClose, children }) => (
  <Drawer open onClose={onClose} title="Rule">
    {children}
  </Drawer>
);
const inModal: Shell = ({ onClose, children }) => (
  <GuardedModal open onCancel={onClose} title="Rule">
    {children}
  </GuardedModal>
);

// Every popup that is not AntD's own (AntD's Select and menus stop their Esc: checked in a browser).
const POPUPS: Array<{ name: string; field: ReactNode; open: (user: ReturnType<typeof userEvent.setup>) => Promise<void>; isOpen: () => boolean }> = [
  {
    name: 'a suggestion list',
    field: <SimpleAutoComplete value="re" onChange={() => {}} options={['releases', 'downloads']} aria-label="Bucket" />,
    open: async (user) => {
      await user.click(screen.getByRole('combobox', { name: 'Bucket' }));
    },
    isOpen: () => screen.getByRole('combobox', { name: 'Bucket' }).getAttribute('aria-expanded') === 'true',
  },
];

for (const [shellName, Shell] of [['drawer', inDrawer], ['dialog', inModal]] as const) {
  for (const popup of POPUPS) {
    test(`in a classic ${shellName}, Esc in ${popup.name} closes the popup only; the next Esc closes the ${shellName}`, async () => {
      const onClose = vi.fn();
      const user = userEvent.setup();
      render(<Shell onClose={onClose}>{popup.field}</Shell>);
      await popup.open(user);
      await waitFor(() => expect(popup.isOpen()).toBe(true));
      await user.keyboard('{Escape}');
      await waitFor(() => expect(popup.isOpen()).toBe(false));
      expect(onClose).not.toHaveBeenCalled();
      await user.keyboard('{Escape}');
      await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
    });
  }
}
