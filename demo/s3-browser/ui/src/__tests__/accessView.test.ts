// Effective access (#213): the UI maps an action to a request line and words the proxy's answer; it decides nothing.
import { expect, test } from 'vitest';
import { accessRequest, accessVerdict, ruleSourceText, type IamTrace } from '../next/accessView';

test('each action maps to the request line the S3 API sends', () => {
  const at = (action: 'read' | 'write' | 'delete' | 'list', key: string, ip = '') => accessRequest(12, { action, bucket: 'releases', key, ip });
  expect(at('read', 'fw/v1.zip')).toEqual({ method: 'GET', path: '/releases/fw/v1.zip', user_id: 12 });
  expect(at('write', 'fw/v1.zip')).toEqual({ method: 'PUT', path: '/releases/fw/v1.zip', user_id: 12 });
  expect(at('delete', 'fw/v1.zip', ' 10.0.0.7 ')).toEqual({ method: 'DELETE', path: '/releases/fw/v1.zip', user_id: 12, source_ip: '10.0.0.7' });
  expect(at('list', 'fw/')).toEqual({ method: 'GET', path: '/releases', query: 'list-type=2&prefix=fw%2F', user_id: 12 });
  expect(at('list', '')).toEqual({ method: 'GET', path: '/releases', query: 'list-type=2&prefix=', user_id: 12 });
  // A key is encoded per segment, so `?` and `#` stay in the key.
  expect(at('read', 'a b/c?d#e')?.path).toBe('/releases/a%20b/c%3Fd%23e');
  // An object action needs a key, and every action a bucket.
  expect(at('read', '')).toBeNull();
  expect(accessRequest(12, { action: 'list', bucket: ' ', key: '', ip: '' })).toBeNull();
});

const trace = (over: Partial<IamTrace>): IamTrace => ({ user: 'dana', allowed: true, stage: 'policy', reason: 'allow_matched', action: 'read', list_scope: null, rules: [], ...over });

test('the verdict and its sentence come from the answer as it is', () => {
  expect(accessVerdict(trace({}))).toEqual({ allowed: true, title: 'Allowed', text: 'A rule allows it, and no rule denies it' });
  expect(accessVerdict(trace({ allowed: false, reason: 'explicit_deny' })).text).toBe('A deny rule matches; a deny wins over an allow');
  expect(accessVerdict(trace({ allowed: false, reason: 'no_allow' })).text).toBe('No rule allows it');
  expect(accessVerdict(trace({ allowed: false, stage: 'identity', reason: 'user_disabled' })).text).toBe('The user is disabled: every request is denied');
  expect(accessVerdict(trace({ allowed: false, stage: 'admission', reason: 'deny-lan' })).text).toBe('The request rule deny-lan refuses it before the user’s rules are checked');
  expect(accessVerdict(trace({ action: 'list', reason: 'list_bucket_visible', list_scope: 'filtered' })).text).toBe('The list shows only the keys the user may read');
  expect(accessVerdict(trace({ action: 'list', list_scope: 'unrestricted' })).text).toBe('A rule allows it, and the list shows every key');
  expect(accessVerdict(trace({ reason: 'something_new' })).text).toBe('Reason: something_new');
});

test('a rule names its source', () => {
  expect(ruleSourceText({ kind: 'own' })).toBe('Own rule');
  expect(ruleSourceText({ kind: 'group', id: 3, name: 'Engineering' })).toBe('From the group Engineering');
});
