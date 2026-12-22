/**
 * R12-5: the drawer of a rule that is gone said "This rule no longer exists" while it slid shut.
 * A closed drawer (no job) shows no missing-rule state.
 */
import { screen } from '@testing-library/react';
import { expect, test, vi } from 'vitest';
import JobDrawer from '../components/jobs/JobDrawer';
import type { LifecycleConfig } from '../adminApi';
import { mockFetch, json } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const EMPTY: LifecycleConfig = { enabled: true, tick_interval: '1h', max_failures_retained: 100, rules: [] };

function drawer(jobId: string | null) {
  return (
    <JobDrawer
      jobId={jobId}
      rows={[]}
      lifecycle={{ value: EMPTY, saved: EMPTY, onChange: () => {} }}
      inputRadius={{ borderRadius: 6 }}
      onClose={() => {}}
    />
  );
}

test('a rule that is gone says so while the drawer is open, and nothing while it closes', () => {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/backends', json({ backends: [], default_backend: 'default' }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  const { rerender } = renderWithQuery(drawer('lifecycle:expire-old'));
  expect(screen.getByText('This rule no longer exists')).toBeInTheDocument();
  rerender(drawer(null));
  expect(screen.queryByText('This rule no longer exists')).toBeNull();
  vi.unstubAllGlobals();
});
