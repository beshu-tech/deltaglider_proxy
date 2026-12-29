// QA pass (bootstrap mode, QA_REGRESSION=1): two admins edit one mapping rule on the new interface.
// After A's refused save the form shows B's value, and the one tick writes B's value with A's, never the old one.
import { test, expect, request, type Page, proxy } from './fixtures';

const PASSWORD = 'testpass';
const RUN = Date.now().toString(36);
const PAGE = '/_/admin/access/external-auth?ui=next';

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ mode: 'serial', timeout: 120_000 });
test.use({ actionTimeout: 15_000 });

type Api = Awaited<ReturnType<typeof request.newContext>>;
type Rule = { id: number; version: string; match_value: string; group_id: number; provider_id: number | null };
let b: Api;
const made = { groups: [] as number[], provider: 0 };

test.beforeAll(async () => {
  b = await request.newContext({ baseURL: proxy.url, extraHTTPHeaders: { Origin: proxy.url } });
  expect((await b.post('/_/api/admin/login', { data: { password: PASSWORD } })).ok()).toBe(true);
  for (const name of [`g1-${RUN}`, `g2-${RUN}`]) {
    const g = await b.post('/_/api/admin/groups', { data: { name, description: '', permissions: [] } });
    expect(g.ok(), await g.text()).toBe(true);
    made.groups.push((await g.json()).id as number);
  }
  const idp = await b.post('/_/api/admin/ext-auth/providers', {
    data: { name: `idp-${RUN}`, provider_type: 'oidc', enabled: false, display_name: `IdP ${RUN}`, client_id: 'c', client_secret: 's', issuer_url: 'https://idp.merge.invalid', scopes: 'openid email' },
  });
  expect(idp.ok(), await idp.text()).toBe(true);
  made.provider = (await idp.json()).id as number;
});

test.afterAll(async () => {
  await b.delete(`/_/api/admin/ext-auth/providers/${made.provider}`, { headers: { 'If-Match': '*' } });
  for (const id of made.groups) await b.delete(`/_/api/admin/groups/${id}`, { headers: { 'If-Match': '*' } });
  await b.post('/_/api/admin/logout').catch(() => undefined);
  await b.dispose();
});

async function newRule(domain: string): Promise<Rule> {
  const r = await b.post('/_/api/admin/ext-auth/mappings', { data: { match_type: 'email_glob', match_field: 'email', match_value: `*@${domain}`, group_id: made.groups[0], provider_id: made.provider } });
  expect(r.ok(), await r.text()).toBe(true);
  return (await r.json()) as Rule;
}
async function stored(id: number): Promise<Rule> {
  const all = (await (await b.get('/_/api/admin/ext-auth/mappings')).json()) as Rule[];
  return all.find((r) => r.id === id)!;
}

/** A opens Edit Rule and types a Value; B changes the rule; A presses Save and gets the refusal. */
async function refused(page: Page, domain: string, change: object) {
  const rule = await newRule(domain);
  await page.goto('/_/browse');
  await page.evaluate(() => localStorage.setItem('dg-ui', 'next'));
  expect((await page.context().request.post('/_/api/admin/login', { data: { password: PASSWORD }, headers: { Origin: proxy.url } })).ok()).toBe(true);
  await page.goto(PAGE);
  await page.getByRole('button', { name: `Email pattern *@${domain} Menu` }).click();
  await page.getByRole('menuitem', { name: 'Edit Rule…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Edit Rule' });
  await dialog.getByRole('textbox', { name: 'Value' }).fill(`mine-${RUN}.org`);
  const put = await b.put(`/_/api/admin/ext-auth/mappings/${rule.id}`, { data: change, headers: { 'If-Match': `"${rule.version}"` } });
  expect(put.ok(), await put.text()).toBe(true);
  await dialog.getByRole('button', { name: 'Save Rule' }).click();
  await expect(dialog).toContainText('nothing was saved', { timeout: 15_000 });
  return { rule, dialog };
}

test('B changes the Group: A sees g2, no "You both changed", and the tick writes g2 with A\'s value', async ({ page }) => {
  const { rule, dialog } = await refused(page, `grp-${RUN}.invalid`, { group_id: made.groups[1] });
  expect((await stored(rule.id)).match_value).toBe(`*@grp-${RUN}.invalid`);
  await expect(dialog).toContainText('Their change stays: Group id');
  await expect(dialog).not.toContainText('You both changed');
  await expect(dialog.getByRole('combobox', { name: 'Group' })).toHaveValue(String(made.groups[1]));
  await expect(dialog.getByRole('checkbox', { name: 'Replace Group id' })).toHaveCount(0);
  await expect(dialog.getByRole('button', { name: 'Save Rule' })).toBeDisabled();
  await dialog.getByText('Save with their Group id').click();
  await expect(dialog.getByRole('checkbox', { name: 'Save with their Group id' })).toBeChecked();
  await dialog.getByRole('button', { name: 'Save Rule' }).click();
  await expect(dialog).toBeHidden({ timeout: 15_000 });
  expect(await stored(rule.id)).toMatchObject({ match_value: `mine-${RUN}.org`, group_id: made.groups[1], provider_id: made.provider });
});

test('B sets All providers: A sees it, and the tick never writes the old provider', async ({ page }) => {
  const { rule, dialog } = await refused(page, `idp-${RUN}.invalid`, { provider_id: null });
  await expect(dialog).toContainText('Their change stays: Provider id');
  await expect(dialog).not.toContainText('You both changed');
  await expect(dialog.getByRole('combobox', { name: 'Provider' })).toHaveValue('');
  await dialog.getByText('Save with their Provider id').click();
  await expect(dialog.getByRole('checkbox', { name: 'Save with their Provider id' })).toBeChecked();
  await dialog.getByRole('button', { name: 'Save Rule' }).click();
  await expect(dialog).toBeHidden({ timeout: 15_000 });
  expect(await stored(rule.id)).toMatchObject({ match_value: `mine-${RUN}.org`, group_id: made.groups[0], provider_id: null });
});
