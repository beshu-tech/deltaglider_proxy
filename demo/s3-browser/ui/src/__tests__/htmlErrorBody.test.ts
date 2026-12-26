import { describe, expect, test, vi } from 'vitest';
import { importBackup } from '../adminApi/backup';
import { throwApiError } from '../errorHandling';
import { plainError } from '../plainError';

const PAGE = '<html><head><title>502 Bad Gateway</title></head><body><center><h1>502 Bad Gateway</h1></center><hr><center>nginx/1.24.0</center></body></html>';

async function failure(status: number, contentType: string | null, body: string): Promise<unknown> {
  const headers: Record<string, string> = contentType ? { 'content-type': contentType } : {};
  return throwApiError(new Response(body, { status, headers }), 'Load users').catch((e: unknown) => e);
}

describe('an HTML error body from a reverse proxy', () => {
  test.each([400, 403, 404, 500, 503])('%i: one plain sentence, no markup', async (status) => {
    const err = await failure(status, 'text/html', PAGE);
    const { text } = plainError(err, 'Users cannot be loaded');
    expect(text).not.toMatch(/[<>]|nginx|Bad Gateway/);
    expect(text).toMatch(/^[A-Z][^.]*\.( [A-Z][^.]*\.)*$/);
    expect((err as Error).message).not.toMatch(/[<>]/);
  });

  test('every status gets the same sentence', async () => {
    const texts = new Set<string>();
    for (const status of [400, 403, 404, 500, 503]) texts.add(plainError(await failure(status, 'text/html; charset=utf-8', PAGE), 'x').text);
    expect(texts.size).toBe(1);
  });

  test('a page with no content type is found by its markup', async () => {
    expect(plainError(await failure(503, null, `<!DOCTYPE html>${PAGE}`), 'x').text).not.toMatch(/[<>]/);
  });

  test('a JSON body keeps its own text', async () => {
    const err = await failure(500, 'application/json', JSON.stringify({ error: 'internal', message: 'The disk is full' }));
    expect(plainError(err, 'x').text).toBe('The disk is full.');
  });

  test('a refused backup import shows no markup either', async () => {
    vi.stubGlobal('fetch', async () => new Response(PAGE, { status: 503, headers: { 'content-type': 'text/html' } }));
    vi.spyOn(console, 'error').mockImplementation(() => {});
    const err = await importBackup(new Blob(['x']), 'full').catch((e: unknown) => e);
    expect(plainError(err, 'The restore failed').text).not.toMatch(/[<>]/);
    expect((err as Error).message).not.toMatch(/[<>]/);
    vi.unstubAllGlobals();
  });
});
