// R11-6: a destructive dialog with a safe answer makes the safe answer the primary button.
import { render, screen } from '@testing-library/react';
import { expect, test } from 'vitest';
import { Dialog } from '../kit/Dialog';

test('the safe answer is the suggested button and the destructive action is quiet red, not filled', () => {
  render(
    <Dialog isOpen title="Objects exist" actionLabel="Replace Existing" destructive target={{ kind: 'Destination', name: 'archive' }} safe={{ label: 'Skip Existing', onAction: () => {} }} onCancel={() => {}} onAction={() => {}}>
      <p>Body</p>
    </Dialog>,
  );
  expect(screen.getByRole('button', { name: 'Skip Existing' })).toHaveClass('kit-btn--suggested');
  const replace = screen.getByRole('button', { name: 'Replace Existing' });
  expect(replace).toHaveClass('kit-btn--danger-quiet');
  expect(replace).not.toHaveClass('kit-btn--destructive');
  const labels = screen.getAllByRole('button').map((b) => b.textContent).filter(Boolean);
  expect(labels).toEqual(['Cancel', 'Replace Existing', 'Skip Existing']);
});

test('without a safe answer the destructive action stays the filled red button', () => {
  render(
    <Dialog isOpen title="Delete" actionLabel="Delete" destructive target={{ kind: 'Bucket', name: 'b' }} onCancel={() => {}} onAction={() => {}}>
      <p>Body</p>
    </Dialog>,
  );
  expect(screen.getByRole('button', { name: 'Delete' })).toHaveClass('kit-btn--destructive');
});
