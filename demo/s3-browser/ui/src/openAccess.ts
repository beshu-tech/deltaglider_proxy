// A refused config change that gives S3 requests with no key more access: the server names the effect, the UI says it in plain words. No React.

/** Objects that a new public prefix lets anyone read and list; `prefix: ''` = the whole bucket. */
interface PublicScope {
  bucket: string;
  prefix: string;
}

/** What the change does to requests with no key (`Config::open_access_change`). A client echoes `token` verbatim. */
export interface OpenAccessChange {
  token: string;
  /** Set when every bucket opens (now, after the last IAM user, or unless a restore brings users). */
  level?: 'open' | 'open-without-users' | 'open-unless-restored-users';
  before: string;
  after: string;
  /** New public prefixes. */
  public?: PublicScope[];
  /** The request rules that decide anonymous access change; the server does not compute their effect. */
  admission?: boolean;
}

/** The title of the tick group. */
export const OPEN_ACCESS_TITLE = 'Access Without a Key';

const ALL = 'anyone who can reach this proxy can read, write and delete every object, and create and delete buckets. No key is needed';
const capital = (s: string) => `${s.charAt(0).toUpperCase()}${s.slice(1)}`;

function scopeText(s: PublicScope): string {
  return s.prefix === '' ? `every object in bucket ${s.bucket}` : `the objects under ${s.prefix} in bucket ${s.bucket}`;
}

function listText(items: string[]): string {
  return items.length <= 1 ? (items[0] ?? '') : `${items.slice(0, -1).join(', ')} and ${items[items.length - 1]}`;
}

/** The effects as sentences with no final period. A change with no known part gets the widest words. */
function openAccessSentences(c: OpenAccessChange): string[] {
  const out: string[] = [];
  if (c.level === 'open-without-users') out.push(`Nothing changes now: IAM users exist, so S3 requests must still be signed. When the last IAM user is deleted, ${ALL}`);
  else if (c.level === 'open-unless-restored-users') out.push(`If no IAM user exists after the restore, ${ALL}. If IAM users exist, this happens when the last one is deleted`);
  else if (c.level) out.push(capital(ALL));
  if (c.public && c.public.length > 0) out.push(`Anyone who can reach this proxy can read and list ${listText(c.public.map(scopeText))}. No key is needed`);
  if (c.admission) out.push('The request rules that decide what requests with no key may do change. The proxy cannot compute what this opens: check the rules before you apply');
  return out.length > 0 ? out : [capital(ALL)];
}

/** The effects as one text with no final period. */
export function openAccessSentence(c: OpenAccessChange): string {
  return openAccessSentences(c).join('. ');
}

/** The change that a refusal body names; null when it names none. */
export function openAccessOf(body: unknown): OpenAccessChange | null {
  const c = (body as { open_access?: OpenAccessChange } | null)?.open_access;
  return c && typeof c.token === 'string' ? c : null;
}
