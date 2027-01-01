// Sign-in links belong to the issuer that made them (the server's `IssuerId`).
import type { AuthProvider } from './adminApi/authProviders';
import type { ExternalIdentity } from './adminApi/externalIdentities';

/** An issuer as the proxy compares it: the URL without a trailing `/`. */
export function issuerId(url: string | null | undefined): string {
  return (url ?? '').replace(/\/+$/, '');
}

function issuerHost(issuer: string): string {
  try {
    return new URL(issuer).host || issuer;
  } catch {
    return issuer;
  }
}

/** The tag of a link that another issuer made: it signs nobody in. */
export function inactiveLinkTag(link: ExternalIdentity, provider: AuthProvider | undefined): string | null {
  if (!provider || issuerId(link.issuer) === issuerId(provider.issuer_url)) return null;
  return `Inactive: made by ${issuerHost(link.issuer)}`;
}

/** The links of `provider` that its current issuer made. */
export function activeLinkCount(links: ExternalIdentity[], provider: AuthProvider): number {
  return links.filter((l) => l.provider_id === provider.id && inactiveLinkTag(l, provider) === null).length;
}

/** The note when a saved issuer change stops `n` (> 0) links. */
export function issuerChangeNote(n: number): string {
  const people = n === 1 ? '1 person' : `${n} people`;
  return `${people} signed in through the old issuer. After this change their sign-in links stop working, because the new issuer's users are not the same people.`;
}

export const KEEP_LINKS_LABEL = 'Keep the links: both issuers are the same identity provider (for example a new domain).';

/** Does saving `typed` over the saved issuer stop links? */
export function issuerChangeStopsLinks(saved: AuthProvider, typed: string, links: number): boolean {
  return links > 0 && issuerId(saved.issuer_url) !== issuerId(typed);
}

/** SSO users with no sign-in link: another user holds the person's link, or its provider is gone. */
export function linklessUserIds(users: { id: number; auth_source?: string }[], links: ExternalIdentity[]): Set<number> {
  const linked = new Set(links.map((l) => l.user_id));
  return new Set(users.filter((u) => u.auth_source === 'external' && !linked.has(u.id)).map((u) => u.id));
}

export const NO_LINK_TITLE = 'This SSO user has no sign-in link, so nobody signs in as it. Another user can hold the same person\'s link (after a sync conflict), or its provider was removed. Delete this user if the person has another one.';
