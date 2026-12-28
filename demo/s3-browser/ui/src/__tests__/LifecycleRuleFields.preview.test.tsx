// R42-2: the draft rule preview checks the globs only; it must not call fresh objects "candidates" of a 30d rule.
import { screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import type { LifecycleRuleConfig } from '../adminApi';
import type { FilterPreview } from '../adminApi/jobs';
import LifecycleRuleFields from '../components/LifecycleRuleFields';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const PREVIEW: FilterPreview = { sampled: 7, truncated: false, included: 7, excluded: 0, not_included: 0, internal: 0, globs: [], keys: [] };

beforeEach(() => {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [] }));
  http.on('POST', '/_/api/admin/jobs/filter-preview', json(PREVIEW));
});
afterEach(() => vi.unstubAllGlobals());

test('the summary names the globs, not candidates, and says the age applies at run time', async () => {
  const rule = { name: 'expire-old', enabled: true, bucket: 'r42-c', prefix: '', action: 'delete', expire_after: '30d', include_globs: [], exclude_globs: [], batch_size: 100 } as LifecycleRuleConfig;
  renderWithQuery(<LifecycleRuleFields rule={rule} buckets={['r42-c']} inputRadius={{ borderRadius: 6 }} onChange={() => {}} onRename={() => {}} />);
  const summary = await screen.findByText(/Of the 7 objects under r42-c\//);
  expect(summary).toHaveTextContent('7 match the filters');
  expect(summary.textContent).not.toMatch(/candidate/);
  expect(screen.getByText(/checks the globs only, not the age/)).toBeInTheDocument();
});
