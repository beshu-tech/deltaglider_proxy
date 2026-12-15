import { screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test } from 'vitest';
import type { JobRow } from '../adminApi';
import { BucketJobGroup } from '../next/BucketJobs';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const job = (over: Partial<JobRow>): JobRow => ({
  id: 'maintenance:7',
  kind: 'delete',
  name: 'releases',
  scope: { bucket: 'releases' },
  trigger: 'oneoff',
  status: 'running',
  progress: { processed: 1200, total: 5000, bytes: 0, failed: 0, skipped: 0 },
  detail: {},
  ...over,
});

async function openStop(active: JobRow, button: string) {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/jobs/bucket/releases', json({ active: null, writes_blocked: true }));
  const { unmount } = renderWithQuery(<BucketJobGroup name="releases" active={active} last={null} onSessionExpired={() => {}} />);
  await userEvent.setup().click(await screen.findByRole('button', { name: button }));
  return { dialog: await screen.findByRole('alertdialog'), unmount };
}

test('Stop on a bucket page asks with the words of the Jobs page, per kind and state', async () => {
  const del = await openStop(job({}), 'Stop Job…');
  expect(del.dialog).toHaveTextContent('Stop the Delete Job on releases?');
  expect(del.dialog).toHaveTextContent('The job stops after its current page of up to 1,000 objects. Objects it deleted stay deleted. As last read, it deleted 1,200 objects');
  expect(within(del.dialog).getByRole('button', { name: 'Stop Job' })).toBeInTheDocument();
  del.unmount();
  const mig = await openStop(job({ kind: 'migrate', phase: 'copy', scope: { bucket: 'releases', target: 'aws-dr' } }), 'Stop Migration…');
  expect(mig.dialog).toHaveTextContent('Stop the Migration of releases?');
  expect(mig.dialog).toHaveTextContent('If the stop arrives before the switch-over, the proxy deletes the copies this job made on backend aws-dr');
  mig.unmount();
});

test('no Stop text claims a safe point the proxy does not have', async () => {
  const { dialog, unmount } = await openStop(job({ kind: 'reencrypt', phase: 'objects' }), 'Stop Job…');
  expect(dialog).not.toHaveTextContent('next safe point');
  expect(dialog).toHaveTextContent('The job stops at its next check');
  unmount();
});
