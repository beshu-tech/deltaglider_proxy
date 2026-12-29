/**
 * THE error-to-words rule (UX harvest C2): the backend create error read
 * "API /_/api/admin/backends failed (400): backend 'qa-fs-backend' failed
 * its connection probe — endpoint unreachable (/nonexistent/path/for/qa:
 * Permission denied (os error 13)) — The proxy cannot reach the backend. Check the endpoint URL, the network and the DNS settings.. …".
 */
import { describe, expect, test } from 'vitest';
import { backendHealthSentence, plainError } from '../adminApi';
import { ApiError } from '../errorHandling';
import { failureText } from '../next/errorText';

const probeError = (cause: string) =>
  new ApiError(
    `API /_/api/admin/backends failed (400): backend 'qa-fs-backend' failed its connection probe — ${cause}. Fix the endpoint/credentials and retry (nothing was changed)`,
    400,
    undefined,
    `backend 'qa-fs-backend' failed its connection probe — ${cause}. Fix the endpoint/credentials and retry (nothing was changed)`,
  );

describe('plainError: a failed backend probe', () => {
  test.each([
    [
      'endpoint unreachable (/nonexistent/path/for/qa: Permission denied (os error 13)) — The proxy cannot reach the backend. Check the endpoint URL, the network and the DNS settings.',
      'The proxy cannot write to /nonexistent/path/for/qa (permission denied). Nothing was changed.',
    ],
    [
      'endpoint unreachable (/data/x: Read-only file system (os error 30)) — The proxy cannot reach the backend. Check the endpoint URL, the network and the DNS settings.',
      'The proxy cannot write to /data/x: the file system is read-only. Nothing was changed.',
    ],
    [
      'endpoint unreachable (dispatch failure: dns error: failed to lookup address information) — The proxy cannot reach the backend. Check the endpoint URL, the network and the DNS settings.',
      'The proxy cannot find the endpoint host name (DNS). Nothing was changed.',
    ],
    [
      'endpoint unreachable (dispatch failure: Connection refused) — The proxy cannot reach the backend. Check the endpoint URL, the network and the DNS settings.',
      'The endpoint refuses the connection. Nothing was changed.',
    ],
    [
      "data directory not served (the data directory '/tmp/new' is empty and has no .dg-root file, on the same device as its parent: it is either new or an unmounted volume) — To use a new directory, create an empty file named .dg-root in it. If a volume belongs there, mount the volume.",
      'The directory /tmp/new has no .dg-root file. To use it as a new data directory, create an empty file with that name in it. If a volume belongs there, mount it. Nothing was changed.',
    ],
    [
      "data directory not served (the data directory '/mnt/vol' lost its .dg-root file after this process served it (an unmounted volume?)) — To use a new directory, create an empty file named .dg-root in it. If a volume belongs there, mount the volume.",
      'The directory /mnt/vol lost its .dg-root file. A volume may be unmounted: mount it again. Nothing was changed.',
    ],
    [
      "data directory not served (the data directory '/x/y' is not a directory) — To use a new directory, create an empty file named .dg-root in it. If a volume belongs there, mount the volume.",
      '/x/y is not a directory. Nothing was changed.',
    ],
    [
      'credentials rejected (InvalidAccessKeyId) — The backend refuses the access key or the secret key. Check access_key_id and secret_access_key.',
      'The backend refuses the access key or the secret key. Nothing was changed.',
    ],
  ])('%s', (cause, sentence) => {
    const out = plainError(probeError(cause), 'x');
    expect(out.text).toBe(sentence);
    // The raw text stays available, for a support request.
    expect(out.details).toContain(cause);
    expect(out.text).not.toMatch(/\(400\)|os error|\/_\/api/);
  });
});

describe('plainError: a health entry of a filesystem root that the proxy does not serve', () => {
  test('the Backends page says the missing file and what to do, not "cannot reach the endpoint"', () => {
    const detail = "the data directory '/tmp/new' is empty and has no .dg-root file, on the same device as its parent: it is either new or an unmounted volume";
    expect(backendHealthSentence('unreachable', detail)).toMatch(/^The directory \/tmp\/new has no \.dg-root file\. .*create an empty file/);
    expect(backendHealthSentence('unreachable', detail)).not.toMatch(/endpoint/);
  });
});

describe('plainError: other errors', () => {
  test('an ApiError with server text drops the path and the status', () => {
    const e = new ApiError('API /_/api/admin/backends failed (409): name already taken', 409, 'conflict', 'name already taken');
    expect(plainError(e, 'x')).toEqual({ text: 'Name already taken.', details: e.message });
  });
  test('an ApiError without server text falls back', () => {
    const e = new ApiError('API /_/api/admin/backends failed (409)', 409);
    expect(plainError(e, 'The proxy did not create the backend.').text).toBe('The proxy did not create the backend.');
  });
  test('an identifier keeps its case', () => {
    expect(plainError('cache_size_mb must be > 0', 'x').text).toBe('cache_size_mb must be > 0.');
  });
  test('a bad duration in a config error is already plain: only the sentence ends', () => {
    expect(plainError("lifecycle rule 'qa-lc-rule' expire_after is \"notaduration\". Write a number and a unit, for example 30s, 5m or 1h.", 'x').text).toBe(
      "Lifecycle rule 'qa-lc-rule' expire_after is \"notaduration\". Write a number and a unit, for example 30s, 5m or 1h.",
    );
  });
});

test('backendHealthSentence', () => {
  expect(backendHealthSentence('unreachable', '/srv/dg: No such file or directory (os error 2)')).toBe(
    'The proxy cannot use /srv/dg: no such file or directory.',
  );
  expect(backendHealthSentence('erroring', '503 SlowDown')).toBe('The backend answers, but with server errors.');
});

/** UX harvest D17, D24: S3 and HTTP failures read as one sentence; the
 *  status, the error code and the request id stay in `details`. */
describe('plainError: S3 requests', () => {
  const s3 = (status: number, code: string, message: string) =>
    Object.assign(new Error(message), { name: code, $metadata: { httpStatusCode: status, requestId: 'req-1' } });

  test('a full bucket, from the operator-facing string of describeS3Error', () => {
    const raw =
      'Upload object qa-60k-b.bin failed (403) [AccessDenied]: Bucket quota exceeded: 59 KiB used + 59 KiB upload > 100 KiB limit (request-id: 49e72a4e)';
    const out = plainError(raw, 'x');
    expect(out.text).toBe(
      'This bucket is full: 59 KiB is used of 100 KiB, and this file needs 59 KiB. Delete objects or ask an administrator to raise the quota.',
    );
    expect(out.details).toBe(raw);
  });
  test('a full bucket, from an ApiError of normalizeS3Error', () => {
    const e = new ApiError('Upload failed (403) [AccessDenied]: x (request-id: r)', 403, 'AccessDenied', 'Bucket quota exceeded: 1 KiB used + 2 KiB upload > 2 KiB limit');
    expect(plainError(e, 'x').text).toMatch(/^This bucket is full: 1 KiB is used of 2 KiB/);
  });
  test.each([
    [s3(403, 'AccessDenied', 'Access Denied.'), 'You do not have permission to do this. Ask an administrator for access.'],
    [s3(403, 'SignatureDoesNotMatch', 'sig'), 'The access key or the secret key is wrong. Sign in again with valid credentials.'],
    [s3(413, 'EntityTooLarge', 'too big'), 'This file is too large.'],
    [s3(503, 'SlowDown', 'Please reduce your request rate.'), 'The proxy is busy. Wait a moment and try again.'],
    [s3(404, 'NoSuchBucket', 'The specified bucket does not exist'), 'This bucket no longer exists.'],
  ])('%s', (err, sentence) => {
    const out = plainError(err, 'x');
    expect(out.text).toBe(sentence);
    expect(out.details).toMatch(/req-1/);
  });
  test("the proxy's own SlowDown reason is kept", () => {
    const out = plainError(s3(503, 'SlowDown', 'bucket releases is busy: a migrate job runs'), 'x');
    expect(out.text).toBe('Bucket releases is busy: a migrate job runs.');
  });
  test('no network', () => {
    expect(plainError(new TypeError('Failed to fetch'), 'x').text).toBe(
      'The proxy does not answer. Check the network connection and try again.',
    );
  });
  // The server sends a 5xx text only when it wrote it for the client (error.rs: unavailable, internal_explained); the rest is the generic one.
  test('a server error with its own message shows that message (UX r5 #10)', () => {
    const e = new ApiError('API /_/api/admin/users failed (500) [internal]: db locked', 500, 'internal', 'db locked');
    const out = plainError(e, 'The proxy did not answer');
    expect(out.text).toBe('Db locked.');
    expect(out.text).not.toMatch(/did not answer/);
    expect(out.details).toContain('(500)');
  });
  test('the generic server error says the proxy answered, and where the cause is', () => {
    const generic = 'internal server error; the server log has the details';
    const e = new ApiError(`API /_/api/admin/users failed (500) [internal]: ${generic}`, 500, 'internal', generic);
    expect(plainError(e, 'The proxy did not answer').text).toBe('The proxy hit an internal error. The proxy log has the details.');
    expect(failureText(e, 'The proxy did not answer')).toBe('The proxy hit an internal error. The proxy log has the details.');
  });
  test('a lifecycle preview on a backend that does not answer shows the reason (R13-1)', () => {
    const why = "backend 'minio' is unavailable: connection refused — run the rule again when the backend recovers";
    const e = new ApiError(`API /_/api/admin/jobs/lifecycle:r/preview failed (503) [unavailable]: ${why}`, 503, 'unavailable', why);
    expect(plainError(e, 'The preview failed').text).toBe(`${why[0].toUpperCase()}${why.slice(1)}.`);
  });
  test("an S3 InternalError keeps its text out of the sentence: that text is for the log", () => {
    const e = Object.assign(new Error('disk I/O at /var/x'), { name: 'InternalError', $metadata: { httpStatusCode: 500 } });
    expect(plainError(e, 'The listing failed').text).toBe('The listing failed.');
  });
  test('a wrapped string with a status and code never shows them in the sentence', () => {
    const out = plainError('Failed to load: Runs failed (500) [internal]: boom', 'The proxy could not load the runs.');
    expect(out.text).toBe('Boom.');
    expect(out.text).not.toMatch(/500|internal/);
  });
});

test('a bare "HTTP 500" shows the fallback', () => {
  expect(plainError(new Error('HTTP 500'), 'The proxy could not load the metrics.')).toEqual({
    text: 'The proxy could not load the metrics.',
    details: 'HTTP 500',
  });
});

describe('plainError: a bad replication rule (R2-11)', () => {
  const wire = (msg: string) => new ApiError(`API /_/api/admin/config/section/storage failed (400): ${msg}`, 400, undefined, msg);
  test('a self-copy rule names its rule and bucket once', () => {
    const msg =
      "replication rule 'rule-2': the destination also-none/backup/ contains the source also-none/ (both are the storage default). The rule would find its own source objects in the destination, and a mirror run would delete them. Use a destination prefix outside the source, or another bucket.";
    const { text } = plainError(wire(msg), 'The change was not saved.');
    expect(text).toBe('The destination of rule rule-2 contains its own source (also-none/). Use a destination prefix outside the source, or another bucket.');
    expect(text.match(/also-none/g)).toHaveLength(1);
  });
  test('another rule error starts with a capital and names the rule', () => {
    const { text } = plainError(wire("replication rule 'r1': bad glob '[a'"), 'The change was not saved.');
    expect(text).toBe("Rule r1 is not valid: bad glob '[a'.");
  });
});

describe('plainError: a mapping rule expression that does not compile (R48-2)', () => {
  test('the sentence names neither the field identifier nor the pattern', () => {
    const msg = 'invalid email_regex pattern: ([unclosed';
    const { text } = plainError(new ApiError(`API /_/api/admin/ext-auth/mappings failed (400): ${msg}`, 400, undefined, msg), 'The proxy could not save the rules.');
    expect(text).toBe('This is not a valid regular expression.');
  });
});
