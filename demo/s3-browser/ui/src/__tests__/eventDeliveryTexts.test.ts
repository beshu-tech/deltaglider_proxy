import { readFileSync } from 'node:fs';
import { expect, test } from 'vitest';
import { DESTINATIONS_HELP, ENABLE_HELP, FAILED_STEP, FAILED_WHY, RECORDS_HINT, RETENTION_HELP } from '../components/eventDeliveryTexts';
import { DESTINATIONS_CAPTION } from '../next/deliveryView';
import { citeProblems, fact } from '../test/serverFacts';

/** The server facts of the texts of the classic Event Delivery and Event Log pages. */
const FACTS = {
  active: fact('delivery is active when it is on with one valid destination that is not enabled: false', ['config_sections.rs', 'self.enabled && self.enabled_destinations().any(|d| d.target().is_ok())']),
  readers: fact('an event is appended only while a reader exists: delivery active, replication on with a rule on, or a listener cursor active in the last hour', ['event_outbox.rs', 'if !readers.any(current_unix_seconds())'], ['event_outbox.rs', '(config.replication.enabled && config.replication.rules.iter().any(|r| r.enabled))'], ['event_delivery.rs', 'pub(crate) const LISTENER_CURSOR_STALE_SECS: i64 = 60 * 60;']),
  inactive: fact('while delivery is off a check deletes the events that nothing reads, up to the floor of replication: with replication on, up to its active cursor, else nothing', ['event_delivery.rs', 'pub(crate) fn inactive_prune_floor('], ['event_delivery.rs', 'active_cursor.or(max_id)']),
  retention: fact('retention 0 runs no age prune of delivered rows; the count prune of delivered_max_rows still runs; no prune passes the cursor of an active listener', ['event_delivery.rs', 'db.event_outbox_prune_delivered_before(before, batch, min_keep_id)'], ['event_delivery.rs', 'if retention > 0 {'], ['event_delivery.rs', 'let max_rows = config.delivered_max_rows;']),
  failedForGood: fact('an event fails after max_attempts tries, or at once with a permanent error that no retry fixes', ['event_delivery.rs', 'if attempts_after_claim >= config.max_attempts.max(1) as i64'], ['event_delivery.rs', 'const PERMANENT: &str = "[permanent] ";']),
};

test('the facts of the texts hold', () => {
  expect(citeProblems(FACTS)).toEqual([]);
});

const read = (f: string) => readFileSync(new URL(`../components/${f}`, import.meta.url), 'utf8');

test(`Enable delivery names when delivery is active and what happens while it is not (${FACTS.active.says}; ${FACTS.inactive.says})`, () => {
  expect(ENABLE_HELP).toContain('only while it is on and at least one destination with a receiver is on');
  expect(ENABLE_HELP).toContain('keeps the events that event-driven replication has not read yet');
  expect(read('WebhookDeliveryPanel.tsx')).toContain('helpText={ENABLE_HELP}');
});

test(`the empty Event Log says when events are recorded (${FACTS.readers.says})`, () => {
  expect(RECORDS_HINT).toContain('delivery with a destination that is on, or a replication rule that is on while Replication is on');
  expect(RECORDS_HINT).toContain('less than an hour ago');
  expect(read('EventOutboxPanel.tsx')).toContain('hint={RECORDS_HINT}');
});

test(`Delivered retention 0s is no age limit, not "kept until pruned" (${FACTS.retention.says})`, () => {
  expect(RETENTION_HELP).toContain('once event-driven replication has read them');
  expect(RETENTION_HELP).toContain('0s there is no age limit');
  expect(RETENTION_HELP).toContain('Delivered max rows still limits them');
  expect(read('WebhookDeliveryPanel.tsx')).toContain('help={RETENTION_HELP}');
});

test('the Destinations card has the text of the new page, with the 2xx and ok:true rule', () => {
  expect(DESTINATIONS_HELP).toBe(DESTINATIONS_CAPTION);
  expect(DESTINATIONS_HELP).toContain('"ok": true');
  expect(read('WebhookDeliveryPanel.tsx')).toContain('description={DESTINATIONS_HELP}');
});

test(`a failed event used its attempts or met an error that no retry fixes (${FACTS.failedForGood.says})`, () => {
  expect(FAILED_WHY).toContain('used all its attempts, or failed with an error that no retry can fix');
  expect(FAILED_STEP).toBe('failed for good');
  const panel = read('EventOutboxPanel.tsx');
  expect(panel).toContain('content: FAILED_WHY');
  expect(panel).toContain('return FAILED_STEP');
  expect(panel).not.toMatch(/retries (used up|exhausted)|exhausted their retries/);
});
