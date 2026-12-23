/** R19-13: a bucket field with a name that cannot be a bucket shows the name error, never "Create it first". */
import { expect, test } from 'vitest';
import type { LifecycleRuleConfig, ReplicationRuleConfig } from '../adminApi';
import { lifecycleRuleErrors, replicationRuleErrors } from '../components/jobs/ruleFieldErrors';

const repl = (src: string, dst: string): ReplicationRuleConfig => ({
  name: 'r', enabled: true, source: { bucket: src, prefix: '' }, destination: { bucket: dst, prefix: '' },
  interval: '1h', batch_size: 100, replicate_deletes: false, conflict: 'newer-wins', include_globs: [], exclude_globs: [],
});
const life = (bucket: string): LifecycleRuleConfig => ({ name: 'r', enabled: true, bucket, prefix: '', expire_after: '30d', include_globs: [], exclude_globs: [], batch_size: 100 });
const none = () => false;

test('an invalid name in a replication source or destination gets the name error before the missing-bucket text', () => {
  const e = replicationRuleErrors(repl('ab', 'Cap'), undefined, none);
  expect(e.source).toBe('A bucket name has 3 to 63 characters (this one has 2).');
  expect(e.destination).toBe('Use only lowercase letters, digits, dots and hyphens.');
  expect(JSON.stringify(e)).not.toContain('Create it first');
});

test('a valid name of a bucket that is not there still says to create it', () => {
  const e = replicationRuleErrors(repl('abc', 'def'), undefined, none);
  expect(e.source).toBe('The bucket abc does not exist. Create it first.');
  expect(e.destination).toBe('The bucket def does not exist. Create it first.');
});

test('a lifecycle bucket field refuses an invalid name with the same sentence', () => {
  expect(lifecycleRuleErrors(life('ab')).bucket).toBe('A bucket name has 3 to 63 characters (this one has 2).');
  expect(lifecycleRuleErrors(life('good-name')).bucket).toBeUndefined();
});
