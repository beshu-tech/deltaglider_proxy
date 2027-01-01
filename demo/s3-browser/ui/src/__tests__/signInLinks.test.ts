import { describe, expect, test } from 'vitest';
import type { AuthProvider, ExternalIdentity } from '../adminApi';
import { activeLinkCount, inactiveLinkTag, issuerChangeNote, issuerChangeStopsLinks, issuerId, linklessUserIds } from '../signInLinks';

const okta = { id: 1, name: 'okta', issuer_url: 'https://idp-b.example.com/' } as AuthProvider;
const link = (id: number, issuer: string, provider_id = 1): ExternalIdentity => ({ id, user_id: id, provider_id, issuer, external_sub: `s${id}`, created_at: '' });

describe('sign-in links', () => {
  test('an issuer is compared without its trailing slashes', () => {
    expect(issuerId('https://idp.example.com//')).toBe('https://idp.example.com');
    expect(issuerId(undefined)).toBe('');
  });

  test('a link that another issuer made is inactive and names that host', () => {
    expect(inactiveLinkTag(link(1, 'https://idp-b.example.com'), okta)).toBeNull();
    expect(inactiveLinkTag(link(2, 'https://idp-a.example.com'), okta)).toBe('Inactive: made by idp-a.example.com');
    expect(inactiveLinkTag(link(3, 'https://idp-a.example.com'), undefined)).toBeNull();
  });

  test('only the active links of the provider count', () => {
    const links = [link(1, 'https://idp-b.example.com'), link(2, 'https://idp-a.example.com'), link(3, 'https://idp-b.example.com', 2)];
    expect(activeLinkCount(links, okta)).toBe(1);
  });

  test('an issuer change stops links only when it changes the issuer and links exist', () => {
    expect(issuerChangeStopsLinks(okta, 'https://idp-b.example.com', 3)).toBe(false);
    expect(issuerChangeStopsLinks(okta, 'https://idp-c.example.com', 0)).toBe(false);
    expect(issuerChangeStopsLinks(okta, 'https://idp-c.example.com', 3)).toBe(true);
    expect(issuerChangeNote(1)).toMatch(/^1 person signed in/);
    expect(issuerChangeNote(3)).toMatch(/^3 people signed in/);
  });

  test('an SSO user with no sign-in link is marked; a local user never is', () => {
    const users = [
      { id: 1, auth_source: 'external' },
      { id: 2, auth_source: 'external' },
      { id: 3, auth_source: 'local' },
    ];
    expect([...linklessUserIds(users, [link(1, 'https://idp-b.example.com')])]).toEqual([2]);
  });
});
