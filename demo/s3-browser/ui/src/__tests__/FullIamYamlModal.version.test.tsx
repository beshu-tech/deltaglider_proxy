/** The full IAM import sends the version of the IAM set that its check read; a changed set asks for a new check. */
import { fireEvent, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, expect, test, vi } from 'vitest';
import { FullIamYamlModal } from '../components/FullIamYamlModal';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

afterEach(() => vi.unstubAllGlobals());

const SUMMARY = {
  users_created: 0, users_updated: 0, users_deleted: 1, groups_created: 0, groups_updated: 0, groups_deleted: 0,
  providers_created: 0, providers_updated: 0, providers_deleted: 0, mapping_rules_replaced: 0, external_identities_applied: 0, no_changes: false,
};

test('the classic full IAM import sends the check version, and a stale set asks for a new check', async () => {
  const http = mockFetch();
  http.on('POST', '/_/api/admin/config/declarative-iam-validate', json({ ...SUMMARY, version: 'iam-set-1' }));
  http.on('POST', '/_/api/admin/config/declarative-iam-apply', json({ error: 'stale_version', message: 'the users changed after the check' }, 409));
  const user = userEvent.setup();
  renderWithQuery(<FullIamYamlModal open mode="import" onClose={() => {}} />);
  fireEvent.change(await screen.findByRole('textbox', { name: /YAML/ }), { target: { value: 'iam_mode: gui' } });
  await user.click(screen.getByRole('button', { name: /Validate/ }));
  await user.click(await screen.findByRole('button', { name: /Apply/ }));
  expect(await screen.findByText(/changed after the check, so nothing was saved/i)).toBeInTheDocument();
  expect(http.callsTo('POST', '/_/api/admin/config/declarative-iam-apply')[0].headers['if-match']).toBe('"iam-set-1"');
  expect(screen.getByRole('button', { name: /Validate/ })).toBeInTheDocument();
});
