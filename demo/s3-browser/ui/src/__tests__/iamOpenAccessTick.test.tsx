/** An IAM write that removes every user of an open server asks for the tick; a closed tick dialog is no error. */
import { fireEvent, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, expect, test, vi } from 'vitest';
import { FullIamYamlModal } from '../components/FullIamYamlModal';
import { registerStorageAsker, StorageAskCancelled } from '../confirmBroker';
import { ConfirmableRefusal } from '../errorHandling';
import { useDialogFailure } from '../next/dialogFailure';
import { RowRemoved } from '../next/settingWrite';
import { json, mockFetch, type RecordedRequest } from '../test/fetchMock';
import { renderHookWithQuery, renderWithQuery } from '../test/render';

afterEach(() => vi.unstubAllGlobals());

const SUMMARY = {
  users_created: 0, users_updated: 0, users_deleted: 1, groups_created: 0, groups_updated: 0, groups_deleted: 0,
  providers_created: 0, providers_updated: 0, providers_deleted: 0, mapping_rules_replaced: 0, external_identities_applied: 0, no_changes: false,
};
const OPENS = { error: 'refused', open_access: { token: 'open', level: 'open' as const, before: 'open-without-users', after: 'open' } };
const ticked = (req: RecordedRequest) => req.headers['x-dgp-confirm-open-access'] === 'open';

async function validate() {
  const user = userEvent.setup();
  renderWithQuery(<FullIamYamlModal open mode="import" onClose={() => {}} />);
  fireEvent.change(await screen.findByRole('textbox', { name: /YAML/ }), { target: { value: 'access:\n  iam_users: []' } });
  await user.click(screen.getByRole('button', { name: /Validate/ }));
  return user;
}

test('the classic IAM import asks once at the check and the apply sends the same tick', async () => {
  const http = mockFetch();
  http.on('POST', '/_/api/admin/config/declarative-iam-validate', (req) => (ticked(req) ? json({ ...SUMMARY, version: 'v1' }) : json(OPENS, 409)));
  http.on('POST', '/_/api/admin/config/declarative-iam-apply', (req) => (ticked(req) ? json(SUMMARY) : json(OPENS, 409)));
  const asked = vi.fn(async () => ({ storageAll: undefined, downgrades: [], openAccess: 'open' }));
  const undo = registerStorageAsker(asked);
  const user = await validate();
  await user.click(await screen.findByRole('button', { name: /Apply/ }));
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/config/declarative-iam-apply')).toHaveLength(1));
  undo();
  expect(asked).toHaveBeenCalledTimes(1);
  expect(ticked(http.callsTo('POST', '/_/api/admin/config/declarative-iam-apply')[0])).toBe(true);
});

test('a closed tick dialog at the IAM import check shows no error', async () => {
  const http = mockFetch();
  http.on('POST', '/_/api/admin/config/declarative-iam-validate', json(OPENS, 409));
  const undo = registerStorageAsker(async () => null);
  await validate();
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/config/declarative-iam-validate')).toHaveLength(1));
  undo();
  expect(screen.queryByRole('alert')).toBeNull();
  expect(screen.getByRole('button', { name: /Validate/ })).toBeEnabled();
});

test('a dialog failure of a closed tick dialog keeps the dialog open with no sentence', () => {
  const { result } = renderHookWithQuery(() => useDialogFailure(() => {}));
  const close = vi.fn();
  const cancelled = new StorageAskCancelled(new ConfirmableRefusal('refused', 409, OPENS));
  expect(result.current(cancelled, 'The proxy did not delete the user', close)).toBeNull();
  expect(close).not.toHaveBeenCalled();
});

test('R56-1 a dialog failure of a removed row closes the dialog and reads the lists again; the sentence is the toast', () => {
  const { result } = renderHookWithQuery(() => useDialogFailure(() => {}));
  const close = vi.fn();
  expect(result.current(new RowRemoved('The rule was removed by another admin, so nothing was saved'), 'The proxy did not save the rule', close)).toBeNull();
  expect(close).toHaveBeenCalledTimes(1);
});
