// The merge lines and the pages read one label map; no code derives a label from a key name.
import { readFileSync } from 'node:fs';
import { expect, test } from 'vitest';
import { webhookMergeSpec } from '../components/webhookDeliveryPayload';
import * as labels from '../fieldLabels';

test('every label map has a plain label per field, none made from a key name', () => {
  for (const [name, map] of Object.entries(labels)) {
    if (typeof map !== 'object') continue;
    for (const [field, text] of Object.entries(map as Record<string, string>)) {
      expect(text, `${name}.${field}`).not.toMatch(/_|^[a-z]/);
    }
  }
});

test('the Event delivery spec names a field as its page does, a Slack URL as an Incoming Webhook URL', () => {
  expect(webhookMergeSpec.fieldLabel('allow_local', null, undefined)).toBe('Allow local receivers');
  expect(webhookMergeSpec.fieldLabel('url', 'd1', { type: 'webhook' })).toBe('URL');
  expect(webhookMergeSpec.fieldLabel('url', 'd1', { type: 'slack' })).toBe('Incoming Webhook URL');
});

test('no merge code turns a key name into words', () => {
  expect(readFileSync(new URL('../draftMerge.ts', import.meta.url), 'utf8')).not.toMatch(/replace\(\/_\/g/);
});
