// R46-1: a conflict line shows a nested value in plain words, as the editor shows it, never as JSON.
import { expect, test } from 'vitest';
import type { AdmissionBlock } from '../adminApi';
import { ADMISSION_MERGE } from '../components/admissionMerge';
import { rulesMerge } from '../components/jobs/rulesMerge';
import { flatSpec, threeWay } from '../draftMerge';
import { ACCESS_LABELS, LIFECYCLE_LABELS, LIFECYCLE_RULE_LABELS, REPLICATION_LABELS, REPLICATION_RULE_LABELS, SYSTEM_LABELS } from '../fieldLabels';
import { withRuleUid } from '../ruleUid';

const block = (match: AdmissionBlock['match'], action: AdmissionBlock['action'] = 'deny'): AdmissionBlock => ({ name: 'b1', match, action });
const lines = (cs: { text: string }[]) => cs.map((c) => c.text);

test('a Request rules conflict names the section as the editor does and shows the values in words', () => {
  const base = [block({ source_ip_list: ['203.0.113.5'] })];
  const out = threeWay([block({ source_ip_list: ['203.0.113.60'] })], base, [block({ source_ip_list: ['203.0.113.50'] })], ADMISSION_MERGE);
  expect(lines(out.conflicts)).toEqual(['Request rule b1 · When a request matches: on the server now Source IPs: 203.0.113.50, your value Source IPs: 203.0.113.60']);
});

test('a reject action and a signed-request flag read as words', () => {
  const base = [block({ authenticated: true }, { type: 'reject', status: 503, message: 'busy' })];
  const mine = [block({ authenticated: false, method: ['GET', 'PUT'] }, { type: 'reject', status: 429, message: 'slow down' })];
  const server = [block({ authenticated: true, bucket: 'releases' }, { type: 'reject', status: 502, message: 'later' })];
  expect(lines(threeWay(mine, base, server, ADMISSION_MERGE).conflicts)).toEqual([
    'Request rule b1 · When a request matches: on the server now Signed request: yes; Bucket: releases, your value Signed request: no; HTTP methods: GET, PUT',
    'Request rule b1 · Action: on the server now Type: reject; Status code: 502; Response message: later, your value Type: reject; Status code: 429; Response message: slow down',
  ]);
});

test('Replication, Lifecycle and System show an object value in words', () => {
  const rep = rulesMerge<{ enabled: boolean; rules: { name: string; source: { bucket: string; prefix: string } }[] }, { name: string; source: { bucket: string; prefix: string } }>('replication', { settings: REPLICATION_LABELS, rule: REPLICATION_RULE_LABELS });
  const r = (prefix: string) => ({ name: 'r1', source: { bucket: 'releases', prefix } });
  const cfg = (prefix: string) => ({ enabled: true, rules: [withRuleUid(r(prefix))] });
  const base = cfg('a/');
  const out = threeWay({ enabled: true, rules: [{ ...base.rules[0], source: { bucket: 'releases', prefix: 'mine/' } }] }, base, { enabled: true, rules: [{ ...base.rules[0], source: { bucket: 'releases', prefix: 'theirs/' } }] }, rep);
  expect(lines(out.conflicts)).toEqual(['Rule r1 · Source: on the server now Bucket: releases; Prefix: theirs/, your value Bucket: releases; Prefix: mine/']);

  const life = rulesMerge<{ rules: { name: string; action: unknown }[] }, { name: string; action: unknown }>('lifecycle', { settings: LIFECYCLE_LABELS, rule: LIFECYCLE_RULE_LABELS });
  const l = (bucket: string) => ({ name: 'l1', action: { type: 'transition', destination: { bucket, prefix: 'old/' } } });
  const lb = { rules: [withRuleUid(l('a'))] };
  const lout = threeWay({ rules: [{ ...lb.rules[0], action: l('mine').action }] }, lb, { rules: [{ ...lb.rules[0], action: l('theirs').action }] }, life);
  expect(lines(lout.conflicts)).toEqual(['Rule l1 · Action: on the server now Type: transition; Destination: (Bucket: theirs; Prefix: old/), your value Type: transition; Destination: (Bucket: mine; Prefix: old/)']);

  const sys = flatSpec<{ tls?: { enabled?: boolean; cert_path?: string } }>('System', SYSTEM_LABELS);
  const sout = threeWay({ tls: { enabled: true, cert_path: '/a' } }, { tls: { enabled: false } }, { tls: { enabled: true, cert_path: '/b' } }, sys);
  expect(lines(sout.conflicts)).toEqual(['System · TLS: on the server now Enable TLS: yes; Certificate path: /b, your value Enable TLS: yes; Certificate path: /a']);
});

test('no conflict line of an object value holds JSON', () => {
  const spec = flatSpec<Record<string, unknown>>('Credentials & mode', ACCESS_LABELS);
  const out = threeWay({ iam_mode: { x: [1, { y: 2 }] } }, { iam_mode: 'gui' }, { iam_mode: { x: [3] } }, spec);
  expect(lines(out.conflicts).join('\n')).not.toMatch(/[{}"]/);
});

test('an Event delivery header line names the headers and never their values', async () => {
  const { webhookMergeSpec } = await import('../components/webhookDeliveryPayload');
  const text = webhookMergeSpec.format!('headerRows', [{ id: 'a', name: 'Authorization', value: 'Bearer s3cret', origName: 'Authorization', masked: false }]);
  expect(text).toBe('Authorization');
});

// R47-4: a header line says what differs (a name, a changed value, a missing one) and still prints no value.
test('an Event delivery header conflict says what differs, with no value in it', async () => {
  const { webhookMergeSpec } = await import('../components/webhookDeliveryPayload');
  const row = (name: string, value: string, masked: boolean) => ({ id: name, name, value, origName: name, masked });
  const diff = webhookMergeSpec.difference!;
  const text = diff('headerRows', [row('X-Alpha', '<masked>', true), row('X-Old', '<masked>', true)], [row('X-Alpha', 'my-secret', false), row('X-New', 'other-secret', false)]);
  expect(text).toBe('value changed: X-Alpha; only on the server: X-Old; only in your draft: X-New');
  expect(text).not.toMatch(/secret|masked/);
  expect(diff('headerRows', [row('A', 'x', false), row('B', 'y', false)], [row('B', 'y', false), row('A', 'x', false)])).toBe('the order differs');
  expect(diff('url', 'a', 'b')).toBeUndefined();
});
