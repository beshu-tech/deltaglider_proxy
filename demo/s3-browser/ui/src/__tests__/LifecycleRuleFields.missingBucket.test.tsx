// R11-4: a lifecycle rule for a bucket that does not exist saves in both interfaces, with the same warning.
import { screen } from '@testing-library/react';
import { expect, test } from 'vitest';
import type { LifecycleRuleConfig } from '../adminApi';
import LifecycleRuleFields from '../components/LifecycleRuleFields';
import { missingBucketsText } from '../ruleBuckets';
import { renderWithQuery } from '../test/render';

const rule = (over: Partial<LifecycleRuleConfig> = {}): LifecycleRuleConfig =>
  ({ name: 'expire-old', enabled: true, bucket: 'nope-bucket', prefix: '', action: 'delete', expire_after: '30d', include_globs: [], exclude_globs: [], batch_size: 100, ...over }) as LifecycleRuleConfig;

const show = (r: LifecycleRuleConfig, buckets: string[]) =>
  renderWithQuery(<LifecycleRuleFields rule={r} buckets={buckets} inputRadius={{ borderRadius: 6 }} onChange={() => {}} onRename={() => {}} />);

// A warning is a status (polite), not an alert (R22-4).
const warning = () => screen.queryAllByRole('status').find((el) => /does not exist/.test(el.textContent ?? '')) ?? null;

test('the classic rule editor warns, with the words of the new interface, when the bucket does not exist', () => {
  show(rule(), ['releases']);
  expect(warning()).toHaveTextContent('The bucket nope-bucket does not exist. The rule is saved, but it does nothing until the bucket exists.');
  expect(missingBucketsText(['nope-bucket'])).toBe('The bucket nope-bucket does not exist. The rule is saved, but it does nothing until the bucket exists.');
});

test('it says nothing for a bucket that exists, and nothing while the bucket list is unknown', () => {
  show(rule({ bucket: 'releases' }), ['releases']);
  expect(warning()).toBeNull();
});

test('an empty list of buckets is "not known": no warning', () => {
  show(rule(), []);
  expect(warning()).toBeNull();
});

test('a move to a missing destination bucket is named too', () => {
  show(rule({ bucket: 'releases', action: { type: 'transition', destination: { bucket: 'gone', prefix: 'a/' }, delete_source_after_success: false } }), ['releases']);
  expect(warning()).toHaveTextContent('The bucket gone does not exist.');
});

test('two missing buckets say "buckets" and "they exist"', () => {
  expect(missingBucketsText(['alpha', 'beta'])).toBe('The buckets alpha and beta do not exist. The rule is saved, but it does nothing until they exist.');
  expect(missingBucketsText([])).toBeNull();
});

test('a name that cannot be a bucket is not called missing: its own error says what is wrong', () => {
  expect(missingBucketsText(['ab'])).toBeNull();
  expect(missingBucketsText(['-5', 'gone'])).toBe('The bucket gone does not exist. The rule is saved, but it does nothing until the bucket exists.');
});
