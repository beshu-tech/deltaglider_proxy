import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test, vi } from 'vitest';
import type { AdmissionBlock } from '../adminApi';
import AdmissionBlockList from '../components/AdmissionBlockList';
import { renderWithQuery } from '../test/render';

const A: AdmissionBlock = { name: 'alpha', match: {}, action: 'deny' };
const B: AdmissionBlock = { name: 'beta', match: { bucket: 'x' }, action: 'continue' };

test('R18-2: a filtered list shows only the shown rules, edits by the saved index, and does not drag', async () => {
  const onEdit = vi.fn();
  renderWithQuery(<AdmissionBlockList blocks={[A, B]} shown={[B]} onReorder={vi.fn()} onEdit={onEdit} onDelete={vi.fn()} />);
  expect(screen.queryByLabelText('rule alpha')).toBeNull();
  await userEvent.setup().click(screen.getByRole('button', { name: 'edit beta' }));
  expect(onEdit).toHaveBeenCalledWith(1);
  const handle = screen.getByRole('button', { name: 'drag to reorder' });
  expect(handle).toBeDisabled();
  expect(handle).toHaveAttribute('title', 'Clear the filter to reorder the rules');
});

test('an unfiltered list drags', () => {
  renderWithQuery(<AdmissionBlockList blocks={[A, B]} onReorder={vi.fn()} onEdit={vi.fn()} onDelete={vi.fn()} />);
  expect(screen.getAllByRole('button', { name: 'drag to reorder' })[0]).toBeEnabled();
});
