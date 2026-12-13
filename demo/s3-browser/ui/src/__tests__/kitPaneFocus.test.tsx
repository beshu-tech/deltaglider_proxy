import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test } from 'vitest';
import type { PaneMode } from '../kit/logic';
import { UtilityPane } from '../kit/UtilityPane';

function View({ mode }: { mode: PaneMode }) {
  return (
    <>
      <button type="button">Row Under The Scrim</button>
      <UtilityPane title="Details" mode={mode} onClose={() => {}} closeLabel="Close Details">
        <button type="button">Download</button>
      </UtilityPane>
      <button type="button">After The Pane</button>
    </>
  );
}

test.each<PaneMode>(['sheet', 'overlay'])('Tab stays in a %s pane, both ways', async (mode) => {
  const user = userEvent.setup();
  render(<View mode={mode} />);
  expect(screen.getByRole('heading', { name: 'Details' })).toHaveFocus();
  await user.tab();
  expect(screen.getByRole('button', { name: 'Close Details' })).toHaveFocus();
  await user.tab();
  expect(screen.getByRole('button', { name: 'Download' })).toHaveFocus();
  await user.tab();
  expect(screen.getByRole('button', { name: 'Close Details' })).toHaveFocus();
  await user.tab({ shift: true });
  expect(screen.getByRole('button', { name: 'Download' })).toHaveFocus();
});

test('Shift+Tab from the heading of a sheet goes to its last control', async () => {
  const user = userEvent.setup();
  render(<View mode="sheet" />);
  await user.tab({ shift: true });
  expect(screen.getByRole('button', { name: 'Download' })).toHaveFocus();
});

test('a pane beside the view keeps the page order', async () => {
  const user = userEvent.setup();
  render(<View mode="beside" />);
  await user.tab();
  await user.tab();
  await user.tab();
  expect(screen.getByRole('button', { name: 'After The Pane' })).toHaveFocus();
});
