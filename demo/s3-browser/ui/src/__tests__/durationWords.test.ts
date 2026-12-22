import { expect, test } from 'vitest';
import { DURATION_HINT, LIMITS, durationError, limitText, type DurationLimit } from '../components/jobs/humanDuration';
import { citeProblems, fact } from '../test/serverFacts';

/** The Rust line of one row of the range table (`config_sections.rs`, `mod ranges`). */
const row = (name: string, l: DurationLimit): readonly [string, string] => [
  'config_sections.rs',
  Number.isInteger(l.min) ? `${name}: DurationRange = DurationRange::secs(${l.min}, ${l.max});` : `${name}: DurationRange = DurationRange::millis(${l.min * 1000}, ${l.max * 1000});`,
];

/** The ranges and the example of every duration message are the server's: a change there fails here. */
test('the duration limits and words are the ones of the server', () => {
  expect(
    citeProblems({
      replicationTick: fact('the tick of the replication scheduler', row('REPLICATION_TICK', LIMITS.replicationTick)),
      lifecycleTick: fact('the tick of the lifecycle scheduler', row('LIFECYCLE_TICK', LIMITS.lifecycleTick)),
      ruleInterval: fact('the interval of a replication rule', row('RULE_INTERVAL', LIMITS.ruleInterval)),
      eventTick: fact('the tick of the event dispatcher', row('EVENT_TICK', LIMITS.eventTick)),
      eventRequestTimeout: fact('the request timeout of the event dispatcher', row('EVENT_REQUEST_TIMEOUT', LIMITS.eventRequestTimeout)),
      eventRetry: fact('the retry delays of the event dispatcher', row('EVENT_RETRY', LIMITS.eventRetry)),
      eventStaleClaim: fact('the stale claim of the event dispatcher', row('EVENT_STALE_CLAIM', LIMITS.eventStaleClaim)),
      eventRetention: fact('the retention of delivered events', row('EVENT_RETENTION', LIMITS.eventRetention)),
      age: fact('the age of a lifecycle rule', row('AGE', LIMITS.age)),
      example: fact('every duration message ends with the same example', ['config_sections.rs', `DURATION_EXAMPLE: &str = "${DURATION_HINT}"`]),
    }),
  ).toEqual([]);
});

test('a duration that is empty or not a duration ends with the example of the server', () => {
  expect(durationError('')).toMatch(new RegExp(`${DURATION_HINT.replace(/[.,]/g, '\\$&')}$`));
  expect(durationError('banana')).toBe(`"banana" is not a duration. ${DURATION_HINT}`);
});

test('a duration outside its range names the end that it breaks', () => {
  const limit = LIMITS.eventRequestTimeout;
  expect(durationError('0s', { limit })).toBe('Enter 500ms or more.');
  expect(durationError('500ms', { limit })).toBeNull();
  expect(durationError('11m', { limit })).toBe('Enter 10m or less.');
  expect(durationError('99999999999y', { limit: LIMITS.eventRetention })).toBe('Enter 3650d or less.');
  expect(durationError('0s', { limit: LIMITS.eventRetention })).toBeNull();
});

test('limitText writes the shortest whole unit', () => {
  expect([0.5, 5, 60, 3600, 86400, 7 * 86400, 90].map(limitText)).toEqual(['500ms', '5s', '1m', '1h', '1d', '7d', '90s']);
});
