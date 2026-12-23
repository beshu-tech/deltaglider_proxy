/** src/linkifyDocUrl.ts */
import assert from 'node:assert/strict';
import { test } from 'vitest';
import { docsUrlToInAppHref, splitLinkSegments } from '../linkifyDocUrl';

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
  assert.equal(segs[1].text, 'How to check a backend');

  // Trailing prose punctuation stays out of the link.
  const withDot = splitLinkSegments('see https://deltaglider.com/docs/faq.');
  assert.equal(withDot[1].text, 'Open the docs page');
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
      ['link', 'Open the docs page', '/_/docs/reference-configuration#s3-backend'],
      ['text', '.', undefined],
    ],
  );
});
