// R28-1: a classic dialog that draws its own buttons puts them in the dialog footer, which stays in view (dialogFooterPinned.test.ts).
import type { ReactElement } from 'react';
import { screen, within } from '@testing-library/react';
import { expect, test, vi, afterEach } from 'vitest';
import { FullIamYamlModal } from '../components/FullIamYamlModal';
import { YamlImportExportModal } from '../components/YamlImportExportModal';
import { mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

afterEach(() => vi.unstubAllGlobals());

const MEMBERS: [string, (mode: 'export' | 'import') => ReactElement, 'export' | 'import', RegExp[]][] = [
  ['Import settings YAML', (mode: 'export' | 'import') => <YamlImportExportModal open mode={mode} onClose={() => {}} />, 'import', [/^Close$/, /^Validate$/, /^Apply and Persist$/]],
  ['Export settings YAML', (mode: 'export' | 'import') => <YamlImportExportModal open mode={mode} onClose={() => {}} />, 'export', [/^Close$/, /Copy to clipboard$/]],
  ['Import full IAM YAML', (mode: 'export' | 'import') => <FullIamYamlModal open mode={mode} onClose={() => {}} />, 'import', [/^Close$/, /^Validate \(dry run\)$/, /^Apply IAM changes$/]],
  ['Export full IAM YAML', (mode: 'export' | 'import') => <FullIamYamlModal open mode={mode} onClose={() => {}} />, 'export', [/^Close$/, /Download \.yaml$/, /Copy to clipboard$/]],
];

test.each(MEMBERS)('%s: every button is in the dialog footer', async (_name, view, mode, names) => {
  const http = mockFetch();
  const yaml = () => new Response('a: 1\n');
  http.on('GET', '/_/api/admin/config/export', yaml);
  http.on('GET', /declarative-iam-export/, yaml);
  renderWithQuery(view(mode));
  await screen.findByRole('dialog');
  const footer = document.querySelector<HTMLElement>('.ant-modal-footer');
  expect(footer, 'the dialog has a footer').not.toBeNull();
  for (const name of names) expect(await within(footer!).findByRole('button', { name }), String(name)).toBeInTheDocument();
  // The body (everything but the title bar and the footer) draws no button of its own.
  const body = document.querySelector<HTMLElement>('.ant-modal-body')!;
  expect(within(body).queryAllByRole('button')).toEqual([]);
});
