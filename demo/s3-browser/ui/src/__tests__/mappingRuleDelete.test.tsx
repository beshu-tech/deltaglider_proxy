// R32-3: the classic and the new Delete-rule dialogs say the same thing, and it is what the sign-in code does.
import { screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test } from 'vitest';
import type { AuthProvider, IamGroup, MappingRule } from '../adminApi';
import MappingRuleRow from '../components/MappingRuleRow';
import { sentenceText } from '../next/errorText';
import { deleteRuleText } from '../next/externalAuthView';
import { renderWithQuery } from '../test/render';

/** The facts of the dialogs; their cites are checked in externalAuthView.test.ts (the unit project reads src/). */
const SAYS = 'a person with a linked identity signs in with no rule check, and rules only add groups, so a deleted rule removes no one and no group';

const RULE = { id: 1, provider_id: null, priority: 0, match_type: 'email_domain', match_field: 'email', match_value: 'x.io', group_id: 2, created_at: '', version: 'v1' } as unknown as MappingRule;
const GROUPS = [{ id: 2, name: 'Engineering' } as IamGroup];
const PROVIDERS = [{ id: 1, name: 'google', display_name: 'Google', provider_type: 'oidc', enabled: true, extra_config: {} } as unknown as AuthProvider];

test(`the classic dialog says what the new one says (${SAYS})`, async () => {
  const colors = new Proxy({}, { get: () => '#000' }) as never;
  renderWithQuery(<MappingRuleRow rule={RULE} providers={PROVIDERS} groups={GROUPS} colors={colors} onUpdate={() => {}} onDelete={() => {}} />);
  const user = userEvent.setup();
  await user.click(screen.getByRole('button', { name: /More actions for mapping rule/ }));
  await user.click(await screen.findByText('Delete rule…'));
  const dialog = await screen.findByRole('dialog');
  const text = dialog.textContent ?? '';
  expect(text).toContain(sentenceText(deleteRuleText(RULE, GROUPS, PROVIDERS)));
  expect(text).toContain('People who signed in before keep signing in and keep the group Engineering');
  expect(text).not.toContain('can no longer sign in or get this group');
  within(dialog).getByRole('button', { name: 'Delete rule' });
});
