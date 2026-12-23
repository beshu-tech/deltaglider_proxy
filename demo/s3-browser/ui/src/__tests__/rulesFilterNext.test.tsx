// R17-F: the Replication and Lifecycle pages of the new interface filter a long rule list.
import { useState } from 'react';
import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import type { LifecycleRuleConfig, ReplicationRuleConfig } from '../adminApi';
import { ToastProvider } from '../kit/Toast';
import { LifecycleView, ReplicationView } from '../next/RulesPage';
import { visibleRules } from '../next/rulesView';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const SECTION = '/_/api/admin/config/section/storage';
const pad = (i: number) => String(i).padStart(4, '0');
const repl = (i: number): ReplicationRuleConfig => ({ name: `rep-rule-${pad(i)}`, enabled: true, source: { bucket: `bk-${pad(i)}`, prefix: '' }, destination: { bucket: 'mirror', prefix: '' }, interval: '24h', batch_size: 100, replicate_deletes: false, conflict: 'newer-wins', include_globs: [], exclude_globs: [] });
const life = (i: number): LifecycleRuleConfig => ({ name: `lc-rule-${pad(i)}`, enabled: true, bucket: `bk-${pad(i)}`, prefix: 'logs/', action: 'delete', expire_after: '30d', include_globs: [], exclude_globs: [], batch_size: 100 });
const many = <T,>(make: (i: number) => T) => Array.from({ length: 120 }, (_, i) => make(i));

beforeEach(() => {
  const http = mockFetch();
  const body = { replication: { enabled: true, tick_interval: '30s', rules: many(repl) }, lifecycle: { enabled: true, tick_interval: '1h', rules: many(life) } };
  http.on('GET', SECTION, () => new Response(JSON.stringify(body), { status: 200, headers: { 'content-type': 'application/json', etag: '"v1"' } }));
  http.on('GET', '/_/api/admin/jobs', json({ workers: {}, jobs: [] }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [{ name: 'mirror' }] }));
});

function Routed({ kind }: { kind: 'replication' | 'lifecycle' }) {
  const [search, setSearch] = useState('');
  const go = (url: string) => setSearch(new URL(url, 'http://x').search);
  const View = kind === 'replication' ? ReplicationView : LifecycleView;
  return <View search={search} navigate={go} onSessionExpired={vi.fn()} />;
}
const view = (kind: 'replication' | 'lifecycle') =>
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>
        <Routed kind={kind} />
      </ToastProvider>
    </RouterProvider>,
  );

test.each([['replication', 'rep-rule-0999', 'Filter rules'], ['lifecycle', 'lc-rule-0999', 'Filter rules']] as const)('%s: a filter narrows 120 rules and says when none match', async (kind, _unused, label) => {
  const user = userEvent.setup();
  view(kind);
  const filter = await screen.findByRole('searchbox', { name: label });
  const menus = () => screen.queryAllByRole('button', { name: / Menu$/ });
  expect(menus()).toHaveLength(120);
  await user.type(filter, 'rule-0042');
  expect(menus()).toHaveLength(1);
  expect(screen.getByRole('button', { name: `${kind === 'replication' ? 'rep' : 'lc'}-rule-0042 Menu` })).toBeInTheDocument();
  await user.clear(filter);
  await user.type(filter, 'bk-007');
  expect(menus()).toHaveLength(10);
  await user.clear(filter);
  await user.type(filter, 'zzzz');
  expect(menus()).toHaveLength(0);
  expect(screen.getByText('No rule name, bucket or prefix contains “zzzz”')).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Clear Filter' }));
  expect(menus()).toHaveLength(120);
});

test('visibleRules matches the name, the buckets and the prefixes, in any case', () => {
  const rules = [repl(1), repl(2), { ...repl(3), destination: { bucket: 'Archive', prefix: 'cold/' } }];
  expect(visibleRules(rules, '').map((r) => r.name)).toEqual(['rep-rule-0001', 'rep-rule-0002', 'rep-rule-0003']);
  expect(visibleRules(rules, ' BK-0002 ').map((r) => r.name)).toEqual(['rep-rule-0002']);
  expect(visibleRules(rules, 'archive').map((r) => r.name)).toEqual(['rep-rule-0003']);
  expect(visibleRules(rules, 'COLD/').map((r) => r.name)).toEqual(['rep-rule-0003']);
  expect(visibleRules([life(1), { ...life(2), action: { type: 'transition', destination: { bucket: 'glacier', prefix: '' }, delete_source_after_success: false } }], 'glacier').map((r) => r.name)).toEqual(['lc-rule-0002']);
});
