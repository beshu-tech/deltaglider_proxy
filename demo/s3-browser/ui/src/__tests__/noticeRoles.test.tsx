// R22-4/R22-6: a fixed warning and a success toast are polite (status); only an error is an alert, in both interfaces.
import { act, render, screen } from '@testing-library/react';
import { expect, test } from 'vitest';
import { Alert } from '../components/Alert';
import { alertRole } from '../noticeRole';
import { message } from '../toast';

test.each([
  ['error', 'alert'],
  ['warning', 'status'],
  ['info', 'status'],
  ['success', 'status'],
  [undefined, 'status'],
] as const)('classic Alert of type %s has the role %s', (type, role) => {
  render(<Alert type={type} title="A sentence" />);
  expect(screen.getByRole(role)).toHaveTextContent('A sentence');
  expect(screen.queryByRole(role === 'alert' ? 'status' : 'alert')).toBeNull();
});

test('a role given to the Alert wins', () => {
  render(<Alert type="warning" role="note" title="A sentence" />);
  expect(screen.getByRole('note')).toHaveTextContent('A sentence');
});

test.each(['success', 'info', 'warning'] as const)('a classic %s toast is a status', async (type) => {
  await act(async () => {
    message[type](`The ${type} text`);
  });
  const toast = (await screen.findByText(`The ${type} text`)).closest('[role]');
  expect(toast).toHaveAttribute('role', 'status');
});

test('a classic error toast is an alert', async () => {
  await act(async () => {
    message.error('The error text');
  });
  expect((await screen.findByText('The error text')).closest('[role]')).toHaveAttribute('role', 'alert');
});

test('a toast opened with its arguments keeps its type for the role', async () => {
  await act(async () => {
    message.open({ type: 'info', content: 'Staged', key: 'k' });
  });
  expect((await screen.findByText('Staged')).closest('[role]')).toHaveAttribute('role', 'status');
});

test('the role of a type', () => {
  expect(alertRole('error')).toBe('alert');
  expect(alertRole('warning')).toBe('status');
  expect(alertRole(undefined)).toBe('status');
});

test('the handle of useMessage keeps its identity across renders (callers list it in effect dependencies)', () => {
  const seen: unknown[] = [];
  function Probe() {
    const [api, holder] = message.useMessage();
    seen.push(api);
    return holder;
  }
  const { rerender } = render(<Probe />);
  rerender(<Probe />);
  expect(seen.length).toBeGreaterThan(1);
  expect(new Set(seen).size).toBe(1);
});
