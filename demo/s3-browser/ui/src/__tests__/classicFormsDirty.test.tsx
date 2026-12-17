// R3-05: the classic New backend form and the admin password card ask before a page change drops typed input.
import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import BackendsPanel from '../components/BackendsPanel';
import PasswordChangeCard from '../components/PasswordChangeCard';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { getDirtySections } from '../useDirtySection';
import { NEW_BACKEND_DIRTY_KEY, PASSWORD_DIRTY_KEY } from '../useDirtyFlag';

beforeEach(() => {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [], max_delta_ratio: 0.75 }));
  http.on('GET', '/_/api/admin/config/section/advanced', json({}));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/config/section/storage', json({}));
  http.on('GET', '/_/api/admin/backends', json({ backends: [], default_backend: null }));
});
afterEach(() => vi.unstubAllGlobals());

test('the password card is dirty while a password is typed, clean when cleared', async () => {
  renderWithQuery(<PasswordChangeCard />);
  expect(getDirtySections().has(PASSWORD_DIRTY_KEY)).toBe(false);
  const field = screen.getByLabelText('Current admin password');
  await userEvent.type(field, 'x');
  await vi.waitFor(() => expect(getDirtySections().has(PASSWORD_DIRTY_KEY)).toBe(true));
  await userEvent.clear(field);
  await vi.waitFor(() => expect(getDirtySections().has(PASSWORD_DIRTY_KEY)).toBe(false));
});

test('the New backend form is dirty once a field differs, and Cancel asks', async () => {
  renderWithQuery(<BackendsPanel />);
  await userEvent.click(await screen.findByTestId('backends-add'));
  expect(getDirtySections().has(NEW_BACKEND_DIRTY_KEY)).toBe(false);
  await userEvent.type(await screen.findByLabelText('Backend name'), 'hz');
  await vi.waitFor(() => expect(getDirtySections().has(NEW_BACKEND_DIRTY_KEY)).toBe(true));
  await userEvent.click(screen.getByRole('button', { name: 'Cancel' }));
  expect((await screen.findAllByText(/Discard your unsaved changes/)).length).toBeGreaterThan(0);
  await userEvent.click(screen.getByRole('button', { name: 'Keep editing' }));
  expect(screen.getByLabelText('Backend name')).toHaveValue('hz');
  await userEvent.click(screen.getByRole('button', { name: 'Cancel' }));
  await userEvent.click(await screen.findByRole('button', { name: 'Discard changes' }));
  await vi.waitFor(() => expect(screen.queryByTestId('backend-create')).toBeNull());
  expect(getDirtySections().has(NEW_BACKEND_DIRTY_KEY)).toBe(false);
});

test('an untouched New backend form closes with Cancel and no question', async () => {
  renderWithQuery(<BackendsPanel />);
  await userEvent.click(await screen.findByTestId('backends-add'));
  await userEvent.click(screen.getByRole('button', { name: 'Cancel' }));
  expect(screen.queryByText(/Discard your unsaved changes/)).toBeNull();
  await vi.waitFor(() => expect(screen.queryByTestId('backend-create')).toBeNull());
});
