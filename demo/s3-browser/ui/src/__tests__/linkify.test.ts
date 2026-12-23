/** src/linkifyDocUrl.ts */
import assert from 'node:assert/strict';
import { test } from 'vitest';
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { DOC_LABELS, docsUrlToInAppHref, splitLinkSegments } from '../linkifyDocUrl';

test('docsUrlToInAppHref', () => {
  // The doc-link rewrite mirrors docsBundle.ts pathToId flattening (slash → dash).
  assert.equal(
    docsUrlToInAppHref('https://deltaglider.com/docs/how-to/backend-capability-validation'),
    '/_/docs/how-to-backend-capability-validation',
  );
  assert.equal(
    docsUrlToInAppHref('https://www.deltaglider.com/docs/reference/configuration'),
    '/_/docs/reference-configuration',
  );
  // Non-docs URLs are left alone.
  assert.equal(docsUrlToInAppHref('https://deltaglider.com/pricing'), null);
  assert.equal(docsUrlToInAppHref('https://example.com/docs/how-to/x'), null);
  assert.equal(docsUrlToInAppHref('http://deltaglider.com/docs/how-to/x'), null); // https only
});

test('splitLinkSegments', () => {
  // The exact 403 message shape guard A emits.
  const msg403 =
    "Bucket 'mirror' is replication_target_only: client writes are disabled so " +
    'replication remains the single writer — see ' +
    'https://deltaglider.com/docs/how-to/backend-capability-validation';
  const segs = splitLinkSegments(msg403);
  assert.equal(segs.length, 2);
  assert.equal(segs[0].kind, 'text');
  assert.equal(segs[1].kind, 'link');
  assert.equal(segs[1].href, '/_/docs/how-to-backend-capability-validation');
  // Review finding 12: a docs link reads as a label, never as a raw URL.
  assert.equal(segs[1].text, 'the backend check guide');

  // Trailing prose punctuation stays out of the link.
  const withDot = splitLinkSegments('see https://deltaglider.com/docs/faq.');
  assert.equal(withDot[1].text, 'the docs');
  assert.equal(withDot[1].href, '/_/docs/faq');
  assert.equal(withDot[2].text, '.');


  // Multiple links + non-docs link opens as-is.
  const multi = splitLinkSegments(
    'a https://example.com/x b https://deltaglider.com/docs/how-to/upgrade c',
  );
  assert.deepEqual(
    multi.map((s) => s.kind),
    ['text', 'link', 'text', 'link', 'text'],
  );
  assert.equal(multi[1].href, 'https://example.com/x');
  assert.equal(multi[3].href, '/_/docs/how-to-upgrade');

  // No links → one text segment; empty string → no segments.
  assert.deepEqual(splitLinkSegments('plain warning'), [{ kind: 'text', text: 'plain warning' }]);
  assert.deepEqual(splitLinkSegments(''), []);

  // A URL inside quotes/parens doesn't swallow the closer.
  const quoted = splitLinkSegments('(see "https://deltaglider.com/docs/faq")');
  assert.equal(quoted.find((s) => s.kind === 'link')?.href, '/_/docs/faq');
  // A link that is not ours keeps its URL as its text.
  assert.equal(multi[1].text, 'https://example.com/x');
});

// R18-11: the Add backend refusal names an in-app doc path; it is a link, with the anchor kept.
test('splitLinkSegments links an in-app docs path and keeps the prose full stop out of it', () => {
  const segs = splitLinkSegments('An operator can allow it in the server configuration. See /_/docs/reference/configuration#s3-backend.');
  assert.deepEqual(
    segs.map((s) => [s.kind, s.text, s.href]),
    [
      ['text', 'An operator can allow it in the server configuration. See ', undefined],
      ['link', 'the S3 backend docs', '/_/docs/reference-configuration#s3-backend'],
      ['text', '.', undefined],
    ],
  );
});

// R19-6: the label reads after "See"; every docs URL the server writes has a label of its own.
test('a docs link label completes the sentence "See …."', () => {
  const rustRoot = fileURLToPath(new URL('../../../../../src', import.meta.url));
  const rustFiles = (dir: string): string[] =>
    readdirSync(dir).flatMap((n) => {
      const f = join(dir, n);
      return statSync(f).isDirectory() ? rustFiles(f) : f.endsWith('.rs') ? [f] : [];
    });
  const urls = new Set<string>();
  for (const f of rustFiles(rustRoot)) {
    const text = readFileSync(f, 'utf8');
    for (const m of text.matchAll(/https:\/\/deltaglider\.com\/docs\/[A-Za-z0-9/_.#-]*[A-Za-z0-9_]|\/_\/docs\/[A-Za-z0-9/_.#-]*[A-Za-z0-9_]/g)) {
      urls.add(m[0].startsWith('/_/docs/') ? `https://deltaglider.com/docs/${m[0].slice('/_/docs/'.length)}` : m[0]);
    }
  }
  assert.ok(urls.size >= 4, `found ${urls.size} docs urls in the server source`);
  for (const url of urls) {
    assert.ok(DOC_LABELS[url], `no link label for ${url}`);
    const segs = splitLinkSegments(`See ${url}.`);
    assert.deepEqual(
      segs.map((x) => x.text).join(''),
      `See ${DOC_LABELS[url]}.`,
    );
    assert.match(DOC_LABELS[url], /^the /, `${url} label does not read after "See"`);
  }
  // A page with no label reads "See the docs."
  assert.equal(splitLinkSegments('See https://deltaglider.com/docs/faq.').map((x) => x.text).join(''), 'See the docs.');
  assert.equal(splitLinkSegments('See /_/docs/faq.').map((x) => x.text).join(''), 'See the docs.');
});
