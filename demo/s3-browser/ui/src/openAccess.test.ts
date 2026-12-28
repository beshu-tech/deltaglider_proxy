// The words of an open-access change: each part of the server's judgement, and the widest words when none is known.
import { describe, expect, test } from 'vitest';
import { openAccessOf, openAccessSentence, type OpenAccessChange } from './openAccess';

const base: OpenAccessChange = { token: 't', before: 'closed', after: 'closed' };
const ALL = 'Anyone who can reach this proxy can read, write and delete every object, and create and delete buckets. No key is needed';

describe('openAccessSentence', () => {
  test.each<[string, Partial<OpenAccessChange>, string]>([
    ['open now', { level: 'open' }, ALL],
    ['open after the last user', { level: 'open-without-users' }, 'Nothing changes now: IAM users exist, so S3 requests must still be signed. When the last IAM user is deleted, anyone who can reach this proxy can read, write and delete every object, and create and delete buckets. No key is needed'],
    ['open unless a restore brings users', { level: 'open-unless-restored-users' }, 'If no IAM user exists after the restore, anyone who can reach this proxy can read, write and delete every object, and create and delete buckets. No key is needed. If IAM users exist, this happens when the last one is deleted'],
    ['one public bucket', { public: [{ bucket: 'downloads', prefix: '' }] }, 'Anyone who can reach this proxy can read and list every object in bucket downloads. No key is needed'],
    ['two public scopes', { public: [{ bucket: 'downloads', prefix: '' }, { bucket: 'releases', prefix: 'pub/' }] }, 'Anyone who can reach this proxy can read and list every object in bucket downloads and the objects under pub/ in bucket releases. No key is needed'],
    ['request rules', { admission: true }, 'The request rules that decide what requests with no key may do change. The proxy cannot compute what this opens: check the rules before you apply'],
    ['no known part: the widest words', {}, ALL],
  ])('%s', (_name, part, words) => {
    expect(openAccessSentence({ ...base, ...part })).toBe(words);
  });

  test('every part, in one text', () => {
    const text = openAccessSentence({ ...base, level: 'open-without-users', public: [{ bucket: 'downloads', prefix: '' }], admission: true });
    expect(text).toMatch(/^Nothing changes now.*\. Anyone who can reach this proxy can read and list every object in bucket downloads\. No key is needed\. The request rules/);
  });
});

test('openAccessOf reads the refusal body', () => {
  expect(openAccessOf({ open_access: { ...base, token: 'open' } })?.token).toBe('open');
  expect(openAccessOf({ error: 'x' })).toBeNull();
  expect(openAccessOf(null)).toBeNull();
});
