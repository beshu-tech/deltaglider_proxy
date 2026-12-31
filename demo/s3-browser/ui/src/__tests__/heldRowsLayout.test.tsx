/** R60-5: in the classic list a long label keeps a basis, so Restore and Discard wrap under it on a phone. */
import { screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test } from 'vitest';
import HeldRowsNote from '../components/HeldRowsNote';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const GROUP = {
  key: 'groups:aa',
  kind: 'group',
  label: 'Group gH_h6. Restore grants again: (1) Allow read, write, list on r59-data2/*',
  blocked_by: null,
  held_at: '2026-12-31 10:00:00',
};

test('classic: the label has a basis and the two buttons sit in one wrapping unit', async () => {
  mockFetch().on('GET', '/_/api/admin/iam/held', json({ rows: [GROUP] }));
  renderWithQuery(<HeldRowsNote />);
  await userEvent.click(await screen.findByRole('button', { name: 'Review' }));
  const dialog = await screen.findByRole('dialog');
  const label = within(dialog).getByText(GROUP.label);
  expect(label.style.flexBasis).toBe('16em');
  const restore = within(dialog).getByRole('button', { name: 'Restore' });
  const discard = within(dialog).getByRole('button', { name: 'Discard' });
  expect(restore.parentElement).toBe(discard.parentElement);
  expect(restore.parentElement).not.toBe(label.parentElement);
});
