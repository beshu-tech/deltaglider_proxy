// R2-03, R2-02, R2-06 (classic): a dialog with changed input asks before Esc, Cancel and Back discard it.
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { Input } from 'antd';
import { expect, test, vi } from 'vitest';
import AdmissionBlockEditorModal from '../components/AdmissionBlockEditorModal';
import { GuardedCancel, GuardedModal } from '../components/GuardedModal';
import { pendingLeaveQuestion } from '../leaveGuard';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const modal = (onCancel: () => void) => (
  <GuardedModal open title="Create bucket" onCancel={onCancel} footer={<GuardedCancel />}>
    <Input aria-label="Bucket name" />
  </GuardedModal>
);

test('Esc on an untouched dialog closes it at once', async () => {
  const close = vi.fn();
  render(modal(close));
  await userEvent.keyboard('{Escape}');
  expect(close).toHaveBeenCalledTimes(1);
});

test('Esc after typing asks; Keep editing keeps the input, Discard closes', async () => {
  const close = vi.fn();
  render(modal(close));
  await userEvent.type(screen.getByLabelText('Bucket name'), 'abc');
  await userEvent.keyboard('{Escape}');
  expect((await screen.findAllByText('Discard your input?')).length).toBeGreaterThan(0);
  expect(close).not.toHaveBeenCalled();
  await userEvent.click(screen.getByRole('button', { name: 'Keep editing' }));
  expect(screen.getByLabelText('Bucket name')).toHaveValue('abc');
  await userEvent.click(screen.getByRole('button', { name: 'Cancel' }));
  await userEvent.click(await screen.findByRole('button', { name: 'Discard' }));
  await vi.waitFor(() => expect(close).toHaveBeenCalledTimes(1));
});

test('typed and cleared again is no change', async () => {
  const close = vi.fn();
  render(modal(close));
  const field = screen.getByLabelText('Bucket name');
  await userEvent.type(field, 'abc');
  await userEvent.clear(field);
  await userEvent.keyboard('{Escape}');
  expect(close).toHaveBeenCalledTimes(1);
});

test('browser Back after typing asks and arms the reload prompt', async () => {
  render(modal(vi.fn()));
  expect(pendingLeaveQuestion()).toBeNull();
  await userEvent.type(screen.getByLabelText('Bucket name'), 'a');
  const answer = pendingLeaveQuestion();
  expect(answer).not.toBeNull();
  void answer;
  expect((await screen.findAllByText('Discard your input?')).length).toBeGreaterThan(0);
  const unload = new Event('beforeunload', { cancelable: true });
  window.dispatchEvent(unload);
  expect(unload.defaultPrevented).toBe(true);
});

test('R2-03: the request rule dialog asks on Esc after the name was typed', async () => {
  mockFetch().on('GET', '/_/api/admin/config', json({ env_overrides: [] }));
  const close = vi.fn();
  renderWithQuery(<AdmissionBlockEditorModal open initial={null} otherNames={[]} onCancel={close} onSave={vi.fn()} />);
  await userEvent.type(screen.getByRole('textbox', { name: 'Name' }), 'blk');
  await userEvent.keyboard('{Escape}');
  expect((await screen.findAllByText('Discard your input?')).length).toBeGreaterThan(0);
  expect(close).not.toHaveBeenCalled();
});

test('after Discard, a close that is a route change is not asked a second time', async () => {
  const seen: Array<boolean | null> = [];
  const close = vi.fn(async () => {
    const q = pendingLeaveQuestion();
    seen.push(q === null ? null : await q);
  });
  render(modal(close));
  await userEvent.type(screen.getByLabelText('Bucket name'), 'abc');
  await userEvent.keyboard('{Escape}');
  await userEvent.click(await screen.findByRole('button', { name: 'Discard' }));
  await vi.waitFor(() => expect(seen).toHaveLength(1));
  expect(seen[0] === null || seen[0] === true).toBe(true);
});
