import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { ExportYamlDialog } from '../next/SystemYamlDialogs';
import { ToastContext } from '../kit/toastContext';
import { mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { downloadBlob, downloadFromUrl } from '../utils';
import { downloadText } from '../useCopyToClipboard';

let clicks: string[];
beforeEach(() => {
  clicks = [];
  vi.stubGlobal('URL', Object.assign(URL, { createObjectURL: () => 'blob:x', revokeObjectURL: () => undefined }));
  vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (this: HTMLAnchorElement) {
    clicks.push(this.download);
  });
});
afterEach(() => vi.restoreAllMocks());

describe('every download says so', () => {
  it('the three download functions call `said` after the file is handed over', () => {
    const said = vi.fn(() => expect(clicks).not.toEqual([]));
    downloadText('a: 1', 'a.yaml', said);
    downloadBlob(new Blob(['x']), 'b.zip', said);
    downloadFromUrl('http://x/y', 'c.bin', said);
    expect(clicks).toEqual(['a.yaml', 'b.zip', 'c.bin']);
    expect(said).toHaveBeenCalledTimes(3);
  });

  it.each([
    ['settings', 'deltaglider_proxy.yaml', '/_/api/admin/config/export'],
    ['iam', 'deltaglider-iam.yaml', '/_/api/admin/config/declarative-iam-export'],
  ] as const)('Save as in the %s export shows a toast', async (kind, file, path) => {
    const http = mockFetch();
    http.on('GET', path, () => new Response('a: 1\n', { headers: { etag: '"v1"' } }));
    const toasts: string[] = [];
    renderWithQuery(
      <ToastContext.Provider value={(t) => { toasts.push(t.title); }}>
        <ExportYamlDialog kind={kind} onClose={vi.fn()} onSessionExpired={vi.fn()} />
      </ToastContext.Provider>,
    );
    const user = userEvent.setup();
    await user.click(await screen.findByRole('button', { name: `Save as ${file}` }));
    expect(clicks).toEqual([file]);
    expect(toasts).toEqual([`“${file}” downloaded`]);
  });
});

/** Every `.ts` and `.tsx` file of src/ that is not a test. */
function sources(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return name === '__tests__' || name === 'test' ? [] : sources(path);
    return /\.tsx?$/.test(name) && !/\.test\.tsx?$/.test(name) ? [path] : [];
  });
}

describe('one way to save a file', () => {
  it('only utils.ts and zipDownload.ts create a download link', () => {
    const SRC = join(__dirname, '..');
    const bad = sources(SRC)
      .filter((f) => !/[\\/](utils|zipDownload)\.ts$/.test(f) && /\.download\s*=|createObjectURL/.test(readFileSync(f, 'utf8')))
      .map((f) => f.slice(SRC.length + 1));
    expect(bad, 'use downloadBlob, downloadText or downloadFromUrl from src/utils.ts: each takes the text that says so').toEqual([]);
  });
});
