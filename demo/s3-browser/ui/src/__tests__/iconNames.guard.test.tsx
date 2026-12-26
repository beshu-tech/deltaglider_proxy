/** R29-2: an icon inside a labelled control never leaks its library name ("lock Credentials & mode") into the control's accessible name. */
import { screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import AdminSidebar from '../components/AdminSidebar';
import ObjectTable from '../components/ObjectTable';
import type { S3Object } from '../types';
import { installDecorativeIcons } from '../decorativeIcons';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

vi.mock('../s3client', () => ({
  getBucket: () => 'releases',
  deleteObject: vi.fn(),
  headObject: async () => ({ headers: {}, storageType: 'passthrough', storedSize: 5 }),
  downloadObject: async () => new Blob(['x']),
  getPresignedUrl: async () => 'http://example/presigned',
  getObjectUrl: () => 'http://example/object',
}));

import InspectorPanel from '../components/InspectorPanel';

let stop: () => void;
beforeEach(() => {
  stop = installDecorativeIcons(document.body);
});
afterEach(() => stop());

const tick = () => new Promise((r) => setTimeout(r, 0));
const ROLES = ['button', 'link', 'menuitem', 'tab'] as const;

/** Every control whose accessible name starts with the name of an icon that it holds. */
function leaks(): string[] {
  const icons = new Set([...document.querySelectorAll('.anticon[role="img"]')].map((i) => i.getAttribute('aria-label') ?? '').filter(Boolean));
  const bad: string[] = [];
  for (const role of ROLES) {
    for (const el of screen.queryAllByRole(role, { name: (name) => [...icons].some((i) => name.startsWith(`${i} `)) })) {
      bad.push(`${role}: ${el.textContent}`);
    }
  }
  return bad;
}

test('the admin navigation is named by its text', async () => {
  renderWithQuery(<AdminSidebar activePath="access/users" onNavigate={() => {}} />);
  await tick();
  expect(document.querySelectorAll('.anticon[role="img"]').length).toBeGreaterThan(0);
  expect(leaks()).toEqual([]);
});

test('the Inspector buttons are named by their text', async () => {
  mockFetch().on('GET', '/_/api/admin/config', json({ delta_extensions_default: ['zip'], bucket_policies: {} }));
  const obj = { key: 'docs/README.txt', size: 5, lastModified: '2026-01-01T00:00:00Z' } as S3Object;
  renderWithQuery(<InspectorPanel canList={false} bucket="releases" object={obj} onClose={() => {}} onDeleted={() => {}} hasAdminSession />);
  await screen.findByRole('button', { name: /Download/ });
  expect(leaks()).toEqual([]);
});

test('the Size buttons of four folder rows have four different names', async () => {
  renderWithQuery(
    <ObjectTable
      listing={{ objects: [], folders: ['builds/a/', 'builds/b/', 'builds/c/', 'builds/d/'], prefix: 'builds/', isTruncated: false, refreshing: false, headCache: {}, virtualFolders: [] }}
      selection={{ inspected: null, selectedKeys: new Set(), onToggleKey: () => {}, onToggleAll: () => {} }}
      actions={{ onSelect: () => {}, onNavigate: () => {} }}
      folderSizes={{ sizes: {}, canScan: true, onCompute: () => {}, onCancel: () => {} }}
      isMobile={false}
    />,
  );
  await tick();
  const sizes = screen.getAllByRole('button', { name: /Size/ });
  expect(sizes).toHaveLength(4);
  expect(new Set(sizes.map((b) => b.getAttribute('aria-label') ?? b.textContent)).size).toBe(4);
  expect(leaks()).toEqual([]);
});
