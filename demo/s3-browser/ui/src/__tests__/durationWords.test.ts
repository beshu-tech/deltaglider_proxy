import { expect, test } from 'vitest';
import { DURATION_HINT, TICK_MIN, durationError } from '../components/jobs/humanDuration';
import { citeProblems, fact } from '../test/serverFacts';

/** The minimums and the example of every duration message are the server's: a change there fails here. */
test('the duration limits and words are the ones of the server', () => {
  expect(
    citeProblems({
      replicationTick: fact(`the tick of the replication scheduler is at least ${TICK_MIN.replication.text}`, ['config_sections.rs', `const MIN_TICK_INTERVAL_SECS: u64 = ${TICK_MIN.replication.seconds};`]),
      lifecycleTick: fact(`the tick of the lifecycle scheduler is at least ${TICK_MIN.lifecycle.text}`, ['config_sections.rs', `const MIN_LIFECYCLE_TICK_INTERVAL_SECS: u64 = ${TICK_MIN.lifecycle.seconds};`]),
      example: fact('every duration message ends with the same example', ['config_sections.rs', `DURATION_EXAMPLE: &str = "${DURATION_HINT}"`]),
    }),
  ).toEqual([]);
});

test('a duration that is empty or not a duration ends with the example of the server', () => {
  expect(durationError('')).toMatch(new RegExp(`${DURATION_HINT.replace(/[.,]/g, '\\$&')}$`));
  expect(durationError('banana')).toBe(`"banana" is not a duration. ${DURATION_HINT}`);
});
