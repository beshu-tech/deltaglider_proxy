// A SectionRead made the one real way: a mocked section GET with an ETag.
import { getSectionVersioned, type SectionName, type SectionRead } from '../adminApi';
import type { mockFetch } from './fetchMock';

export async function sectionRead<T = unknown>(
  http: ReturnType<typeof mockFetch>,
  section: SectionName,
  body: T,
  etag: string | null,
): Promise<SectionRead<T>> {
  const headers: Record<string, string> = { 'content-type': 'application/json' };
  if (etag) headers.etag = etag;
  http.on('GET', `/_/api/admin/config/section/${section}`, () => new Response(JSON.stringify(body), { status: 200, headers }));
  return getSectionVersioned<T>(section);
}
