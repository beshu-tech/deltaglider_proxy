import { afterEach, expect, test } from 'vitest';
import { cleanup, render, screen } from '@testing-library/react';
import { RestoredDialog } from '../next/SystemYamlDialogs';

afterEach(cleanup);

const none = { users_created: 0, users_skipped: 0, groups_created: 0, groups_skipped: 0, memberships_created: 0, restored: { config: true, secrets: true, users: true } };

test('the result of a restore offers one action: Reload', () => {
  render(<RestoredDialog result={none} mode="config-only" />);
  const dialog = screen.getByRole('dialog', { name: 'Backup Restored' });
  const buttons = screen.getAllByRole('button').map((b) => b.textContent).filter(Boolean);
  expect(buttons).toEqual(['Reload']);
  expect(dialog).toHaveTextContent('the users, groups, OIDC providers and admin password stay as they were');
});
