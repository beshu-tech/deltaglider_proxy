/**
 * R46-3: in a classic rule drawer every field has an accessible name, and no two fields of one form share one
 * (Replication: Source and Destination both showed "Bucket" and "Prefix"; Include and Exclude had no name).
 */
import { screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { LifecycleRuleConfig, ReplicationRuleConfig } from '../adminApi';
import LifecycleRuleFields from '../components/LifecycleRuleFields';
import ReplicationRuleFields from '../components/ReplicationRuleFields';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

beforeEach(() => {
  mockFetch()
    .on('GET', '/_/api/admin/config', json({ env_overrides: [] }))
    .on('POST', '/_/api/admin/jobs/filter-preview', json({ sampled: 0, truncated: false, included: 0, excluded: 0, not_included: 0, internal: 0, globs: [], keys: [] }));
});
afterEach(() => vi.unstubAllGlobals());

const FIELDS = 'input:not([type=hidden]), textarea, select, [role=switch], [role=radiogroup], [role=combobox], [role=spinbutton]';

/** The accessible name of a control: aria-label, aria-labelledby, or its label. */
function nameOf(el: Element): string {
  const label = el.getAttribute('aria-label');
  if (label) return label.trim();
  const by = el.getAttribute('aria-labelledby');
  if (by) return by.split(/\s+/).map((id) => document.getElementById(id)?.textContent ?? '').join(' ').trim();
  const id = el.getAttribute('id');
  const forLabel = id ? document.querySelector(`label[for="${CSS.escape(id)}"]`) : null;
  return (forLabel ?? el.closest('label'))?.textContent?.trim() ?? '';
}

/** Every field of `root` with its name; a hidden helper input (an AntD switch twin) is left out. */
function names(root: HTMLElement): string[] {
  return [...root.querySelectorAll(FIELDS)].filter((el) => !el.closest('[aria-hidden=true]')).map(nameOf);
}

const common = { buckets: ['releases', 'downloads'], inputRadius: { borderRadius: 8 }, onChange: () => {}, onRename: () => {} };
const replication = { name: 'r1', enabled: true, source: { bucket: 'releases', prefix: '' }, destination: { bucket: 'downloads', prefix: 'mirror/' }, interval: '24h', batch_size: 100, conflict: 'newer-wins', replicate_deletes: false, include_globs: [], exclude_globs: [] } as unknown as ReplicationRuleConfig;
const lifecycle = (action: unknown) => ({ name: 'l1', enabled: true, bucket: 'releases', prefix: '', action, expire_after: '30d', include_globs: [], exclude_globs: [], batch_size: 100 }) as unknown as LifecycleRuleConfig;

function check(all: string[]) {
  expect(all.filter((n) => !n), `unnamed fields among ${JSON.stringify(all)}`).toEqual([]);
  const twice = all.filter((n, i) => all.indexOf(n) !== i);
  expect(twice, `names used twice in ${JSON.stringify(all)}`).toEqual([]);
}

test('the Replication rule fields have unique names, Source and Destination apart', async () => {
  const { container } = renderWithQuery(<ReplicationRuleFields rule={replication} {...common} />);
  await screen.findByText('Which objects');
  const all = names(container);
  check(all);
  for (const n of ['Include', 'Exclude', 'Source bucket', 'Source prefix', 'Destination bucket', 'Destination prefix']) expect(all).toContain(n);
});

test('the Lifecycle rule fields have unique names for a delete rule and a transition rule', async () => {
  for (const action of ['delete', { type: 'transition', destination: { bucket: 'downloads', prefix: 'old/' } }]) {
    const { container, unmount } = renderWithQuery(<LifecycleRuleFields rule={lifecycle(action)} {...common} />);
    await screen.findByText('Which objects');
    const all = names(container);
    check(all);
    for (const n of ['Include', 'Exclude', 'Scope bucket', 'Scope prefix']) expect(all).toContain(n);
    if (typeof action !== 'string') for (const n of ['Destination bucket', 'Destination prefix']) expect(all).toContain(n);
    unmount();
  }
});
