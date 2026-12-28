import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useQueryClient } from '@tanstack/react-query';
import { useState } from 'react';
import { beforeEach, expect, test, vi } from 'vitest';
import { SwitchRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { ToastProvider } from '../kit/Toast';
import { sectionListTarget } from '../next/settingWrite';
import { useInstantSetting, usePageWrites } from '../next/useSettingWrite';
import { WriteBanner } from '../next/WriteBanner';
import type { SectionRead } from '../adminApi';
import { json, mockFetch } from '../test/fetchMock';
import { sectionRead } from '../test/sectionRead';
import { renderWithQuery } from '../test/render';

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
});

const section = (tags: string[], version: string) => () =>
  new Response(JSON.stringify({ tags }), { headers: { 'content-type': 'application/json', etag: `"${version}"` } });

/** A switch that writes at once through the hook; `write` decides the outcome. */
function Instant({ write, stored = false }: { write: (on: boolean) => Promise<unknown>; stored?: boolean }) {
  const page = usePageWrites(vi.fn());
  const on = useInstantSetting(stored, page, async (v) => void (await write(v)), 'The proxy did not change the setting');
  return (
    <>
      <WriteBanner page={page} />
      <SwitchRow title="Compression" isSelected={on.value} isPending={on.isPending} status={on.status} onChange={(v) => void on.set(v)} />
    </>
  );
}

test('a failed instant write puts the control back and offers Retry; Retry writes again', async () => {
  const user = userEvent.setup();
  const write = vi.fn().mockRejectedValueOnce(new Error('disk full')).mockResolvedValueOnce(undefined);
  renderWithQuery(
    <ToastProvider>
      <Instant write={write} />
    </ToastProvider>,
  );
  const sw = screen.getByRole('switch', { name: /Compression/ });
  await user.click(sw);
  await screen.findByText('Disk full');
  // Never a value that is not stored.
  expect(sw).not.toBeChecked();
  await user.click(screen.getByRole('button', { name: 'Retry' }));
  await waitFor(() => expect(write).toHaveBeenCalledTimes(2));
  expect(write).toHaveBeenLastCalledWith(true);
  expect(await screen.findByText('Saved')).toBeInTheDocument();
});

test('an instant write shows the new value while it runs, and its server answer stays in the page banner', async () => {
  const user = userEvent.setup();
  let finish: (v: unknown) => void = () => {};
  const write = vi.fn(() => new Promise((r) => (finish = r)));
  function WithAnswer() {
    const page = usePageWrites(vi.fn());
    const on = useInstantSetting(false, page, () => write().then(() => ({ ok: true, requires_restart: true })), 'The proxy did not change the setting');
    return (
      <>
        <WriteBanner page={page} />
        <SwitchRow title="Compression" isSelected={on.value} isPending={on.isPending} status={on.status} onChange={(v) => void on.set(v)} />
      </>
    );
  }
  renderWithQuery(
    <ToastProvider>
      <WithAnswer />
    </ToastProvider>,
  );
  const sw = screen.getByRole('switch', { name: /Compression/ });
  await user.click(sw);
  expect(sw).toBeChecked();
  expect(screen.getByText('Saving…')).toBeInTheDocument();
  finish(undefined);
  expect(await screen.findByText('The change takes effect after a restart of the proxy')).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Dismiss' }));
  expect(screen.queryByText('The change takes effect after a restart of the proxy')).toBeNull();
});

/** A list in a config section, edited through the hook with the section version. */
function Tags({ read }: { read: SectionRead<unknown> }) {
  const qc = useQueryClient();
  const page = usePageWrites(vi.fn());
  const [seen] = useState({ value: ['a'], version: read as SectionRead<unknown> | null });
  const target = sectionListTarget<string[], { tags?: string[] }>(qc, 'storage', (b) => b.tags ?? [], (tags) => ({ tags }));
  return (
    <>
      <WriteBanner page={page} />
      <Button
        onPress={() =>
          void page.list(target, seen, (cur) => [...cur, 'c'], {
            failText: 'The proxy did not save the tags',
            conflictText: 'This change is not saved: the tags changed in another tab or by another admin',
          })
        }
      >
        Add Tag
      </Button>
    </>
  );
}

test('a list write sends the section version (If-Match); a 409 keeps the edit, and Reload and Apply applies it to the new list', async () => {
  const user = userEvent.setup();
  const read = await sectionRead(http, 'storage', { tags: ['a'] }, '"v1"');
  http.on('GET', '/_/api/admin/config/section/storage', section(['a', 'b'], 'v2'));
  http.on('PUT', '/_/api/admin/config/section/storage', (req) =>
    req.headers['if-match'] === '"v1"'
      ? json({ ok: false, error: 'config_conflict: the storage section changed after you loaded it' }, 409)
      : json({ ok: true }),
  );
  renderWithQuery(
    <ToastProvider>
      <Tags read={read} />
    </ToastProvider>,
  );
  await user.click(screen.getByRole('button', { name: 'Add Tag' }));
  const first = http.callsTo('PUT', '/_/api/admin/config/section/storage')[0];
  expect(first.headers['if-match']).toBe('"v1"');
  expect(first.body).toEqual({ tags: ['a', 'c'] });
  expect(await screen.findByText('This change is not saved: the tags changed in another tab or by another admin')).toBeInTheDocument();

  await user.click(screen.getByRole('button', { name: 'Reload and Apply' }));
  await waitFor(() => expect(http.callsTo('PUT', '/_/api/admin/config/section/storage')).toHaveLength(2));
  const second = http.callsTo('PUT', '/_/api/admin/config/section/storage')[1];
  expect(second.headers['if-match']).toBe('"v2"');
  expect(second.body).toEqual({ tags: ['a', 'b', 'c'] });
  await waitFor(() => expect(screen.queryByText(/This change is not saved/)).toBeNull());
});

test('Discard drops the waiting edit and sends nothing', async () => {
  const user = userEvent.setup();
  const read = await sectionRead(http, 'storage', { tags: ['a'] }, '"v1"');
  http.on('PUT', '/_/api/admin/config/section/storage', json({ ok: false, error: 'config_conflict' }, 409));
  renderWithQuery(
    <ToastProvider>
      <Tags read={read} />
    </ToastProvider>,
  );
  await user.click(screen.getByRole('button', { name: 'Add Tag' }));
  await user.click(await screen.findByRole('button', { name: 'Discard' }));
  expect(screen.queryByText(/This change is not saved/)).toBeNull();
  expect(http.callsTo('PUT', '/_/api/admin/config/section/storage')).toHaveLength(1);
});
