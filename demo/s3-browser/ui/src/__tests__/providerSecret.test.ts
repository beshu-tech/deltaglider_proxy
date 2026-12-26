import { expect, test } from 'vitest';
import { savingClearsTheSecret, splitSettings, withNetworkPolicy } from '../providerSecret';

const saved = { issuer_url: 'https://idp.acme.example', extra_config: { prompt: 'login' } };
const same = { issuerUrl: 'https://idp.acme.example', allowLocal: false, caCertPath: '' };

test('an edit that moves no destination keeps the secret', () => {
  expect(savingClearsTheSecret(saved, same, '')).toBe(false);
  expect(savingClearsTheSecret({ issuer_url: 'https://a', extra_config: null }, { ...same, issuerUrl: 'https://a' }, '')).toBe(false);
});

test('a moved issuer with a blank secret clears it', () => {
  expect(savingClearsTheSecret(saved, { ...same, issuerUrl: 'https://other.example' }, '')).toBe(true);
});

test('a blank issuer is sent as "keep", so it clears nothing', () => {
  expect(savingClearsTheSecret(saved, { ...same, issuerUrl: '' }, '')).toBe(false);
});

test('the issuer is compared as typed: the server does not trim', () => {
  expect(savingClearsTheSecret(saved, { ...same, issuerUrl: ' https://idp.acme.example' }, '')).toBe(true);
  expect(savingClearsTheSecret(saved, { ...same, issuerUrl: ' ' }, '')).toBe(true);
});

test('a typed secret is never cleared', () => {
  expect(savingClearsTheSecret(saved, { ...same, issuerUrl: 'https://other.example' }, 'new')).toBe(false);
});

test('a changed network policy with a blank secret clears it', () => {
  expect(savingClearsTheSecret(saved, { ...same, allowLocal: true }, '')).toBe(true);
  expect(savingClearsTheSecret(saved, { ...same, caCertPath: '/etc/ca.pem' }, '')).toBe(true);
});

test('the network policy keeps the other known keys and drops the keys that the server refuses', () => {
  expect(withNetworkPolicy({ prompt: 'x', allow_local: true }, false, '')).toEqual({ prompt: 'x' });
  expect(withNetworkPolicy({ hd: 'x', provision_unmapped: 'true', prompt: 'p' }, false, '')).toEqual({ prompt: 'p' });
  expect(withNetworkPolicy(null, true, ' /ca.pem ')).toEqual({ allow_local: true, ca_cert_path: '/ca.pem' });
});

test('the saved settings split into known keys of the right type and the keys that are dropped', () => {
  expect(splitSettings({ prompt: 'p', require_email_verified: false, hd: 'x', allow_local: 'yes' })).toEqual({
    kept: { prompt: 'p', require_email_verified: false },
    dropped: ['hd', 'allow_local'],
  });
  expect(splitSettings(null)).toEqual({ kept: {}, dropped: [] });
  expect(splitSettings([true, false])).toEqual({ kept: {}, dropped: ['extra_config'] });
});

test('a save that drops refused keys moves the destination, so a blank secret clears', () => {
  expect(savingClearsTheSecret({ ...saved, extra_config: { hd: 'acme.example' } }, same, '')).toBe(true);
});
