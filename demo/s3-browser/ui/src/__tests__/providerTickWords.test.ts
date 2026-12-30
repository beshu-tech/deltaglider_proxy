import { describe, expect, test } from 'vitest';
import { PROVIDER_FORM, PROVIDER_MERGE, providerFormOf } from '../next/externalAuthView';
import { byName, judgeEdit, openEdit, rebaseOnto, RowBase, type Prints } from '../next/settingWrite';

type P = { id: number; name: string; display_name: string; scopes: string; issuer_url: string; client_id: string; client_secret: string | null; extra_config: Record<string, unknown> };
const origin: P = { id: 1, name: 'idp-one', display_name: 'IdP One', scopes: 'openid', issuer_url: 'https://idp.example.com', client_id: 'cid', client_secret: '****', extra_config: { allow_local: false } };
const theirs: P = { ...origin, display_name: 'IdP Uno', scopes: 'openid email groups', issuer_url: 'https://idp2.example.com' };

/** The words of a tick line, without "Replace " / "Save with their ". */
const words = (label: string) => label.replace(/^Replace |^Save with their /, '');
const named = (text: string) => ['Their change stays', 'You both changed', 'so the save writes them together', 'It goes with your change', 'These go with your change', 'The proxy cannot show if another admin changed'].flatMap((lead) => new RegExp(`${lead}: ([^.]*)(?:\\.|$)`).exec(text)?.[1].split(', ') ?? []);

/** A: scopes, display name, client ID and the network switch; B: scopes, display name, issuer URL (the server then clears the secret). */
async function refusedSave(printsOf?: (version: string) => Promise<Prints>) {
  const opened = openEdit(RowBase.of<P, string>({ value: [origin], version: 'v1' }, byName('idp-one'), printsOf)!);
  const form = { ...providerFormOf(origin as never), displayName: 'IdP Eins', scopes: 'openid profile', clientId: 'cid-A', allowLocal: true };
  const draft = PROVIDER_FORM.rowOf(form, opened.from as never) as unknown as P;
  const r = (await rebaseOnto(opened, { value: [theirs], version: 'v2' }, draft, 'provider', 'The list changed', { ...PROVIDER_MERGE, printsOf }))!;
  // The dialog shows the row of the rebase, with the form values that you typed kept.
  const next = PROVIDER_FORM.rowOf(PROVIDER_FORM.formOf(r.edit.shown as never, form), r.edit.from as never) as unknown as P;
  const ticks = judgeEdit(r.edit, next, [], PROVIDER_MERGE).pending.map((c) => c.label);
  return { text: r.text ?? '', ticks };
}

describe('R53-3 Edit Provider: the sentence under the ticks and the tick lines name the same fields, in plain words', () => {
  const cases: [string, ((version: string) => Promise<Prints>) | undefined][] = [
    ['with the prints of the secret', async (version) => new Map([['client_secret', version === 'v1' ? 'fp1' : 'fp2']])],
    ['without prints', undefined],
  ];
  test.each(cases)('%s', async (_name, printsOf) => {
    const { text, ticks } = await refusedSave(printsOf);
    expect(ticks.length).toBeGreaterThan(0);
    for (const label of ticks) expect(named(text), `${label}\n${text}`).toContain(words(label));
    expect(ticks.join('|') + text).not.toContain('allow_local');
  });

  test('a sub-field of the network setting has its plain label', async () => {
    const { ticks } = await refusedSave();
    expect(ticks).toContain('allow http:// and private addresses');
  });
});
