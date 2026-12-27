import { afterEach, expect, test, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { RestoredDialog } from '../next/SystemYamlDialogs';

afterEach(cleanup);

const none = { users_created: 0, users_skipped: 0, groups_created: 0, groups_skipped: 0, memberships_created: 0, restored: { config: true, secrets: true, users: true } };

test('a restore that restored nothing is titled Nothing Restored, not Backup Restored', () => {
  render(<RestoredDialog result={{ ...none, restored: { config: false, secrets: false, users: false } }} mode="iam-only" onClose={() => {}} />);
  expect(screen.getByRole('dialog', { name: 'Nothing Restored' })).toHaveTextContent('Nothing was restored.');
  expect(screen.queryByRole('dialog', { name: 'Backup Restored' })).toBeNull();
});

// R39-4: nothing changed, so the button closes the dialog and the page does not reload.
test('the button of Nothing Restored says Close and only closes', () => {
  const onClose = vi.fn();
  const reload = vi.fn();
  const location = window.location;
  Object.defineProperty(window, 'location', { configurable: true, value: { ...location, reload } });
  try {
    render(<RestoredDialog result={{ ...none, restored: { config: false, secrets: false, users: false } }} mode="iam-only" onClose={onClose} />);
    const buttons = screen.getAllByRole('button').map((b) => b.textContent).filter(Boolean);
    expect(buttons).toEqual(['Close']);
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(reload).not.toHaveBeenCalled();
  } finally {
    Object.defineProperty(window, 'location', { configurable: true, value: location });
  }
});

test('the result of a restore offers one action: Reload', () => {
  render(<RestoredDialog result={none} mode="config-only" onClose={() => {}} />);
  const dialog = screen.getByRole('dialog', { name: 'Backup Restored' });
  const buttons = screen.getAllByRole('button').map((b) => b.textContent).filter(Boolean);
  expect(buttons).toEqual(['Reload']);
  expect(dialog).toHaveTextContent('the users, groups, OIDC providers and admin password stay as they were');
});
