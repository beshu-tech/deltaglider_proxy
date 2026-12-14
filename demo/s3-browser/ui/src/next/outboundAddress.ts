// The outbound-URL rule of the proxy (src/security.rs check_host), ported so a page can say ahead which URL needs Allow Local Receivers. Pure.

/** security.rs FORBIDDEN_HOSTNAMES and FORBIDDEN_SUFFIXES. */
const NAMES = ['localhost', 'localhost.localdomain', 'ip6-localhost', 'ip6-loopback', 'metadata.google.internal', 'metadata', 'metadata.aws'];
const SUFFIXES = ['.internal', '.local', '.localdomain'];
/** security.rs WILDCARD_IP_DNS_SUFFIXES: these services answer with the address written in the name. */
const WILDCARD_DNS = ['nip.io', 'sslip.io', 'xip.io', 'traefik.me'];

type V4 = [number, number, number, number];

/** A dotted IPv4 address as Rust parses it: four decimal octets, no leading zero. */
function v4Of(text: string): V4 | null {
  const parts = text.split('.');
  if (parts.length !== 4 || parts.some((p) => !/^(0|[1-9]\d{0,2})$/.test(p) || Number(p) > 255)) return null;
  return parts.map(Number) as V4;
}

/** An IPv6 address as its eight 16-bit groups; a dotted IPv4 tail is allowed, as in Rust. */
function v6Of(text: string): number[] | null {
  let t = text;
  let tail: number[] = [];
  const dotted = /(\d+\.\d+\.\d+\.\d+)$/.exec(t);
  if (dotted) {
    const v4 = v4Of(dotted[1]);
    if (!v4) return null;
    tail = [(v4[0] << 8) | v4[1], (v4[2] << 8) | v4[3]];
    t = t.slice(0, -dotted[1].length);
    if (t.endsWith(':') && !t.endsWith('::')) t = t.slice(0, -1);
  }
  const halves = t.split('::');
  if (halves.length > 2) return null;
  const groups = (s: string) => (s === '' ? [] : s.split(':'));
  const head = groups(halves[0]);
  const rest = halves.length === 2 ? groups(halves[1]) : [];
  if ([...head, ...rest].some((g) => !/^[0-9a-f]{1,4}$/i.test(g))) return null;
  const hex = (g: string) => parseInt(g, 16);
  const count = head.length + rest.length + tail.length;
  if (halves.length === 1) return count === 8 ? [...head.map(hex), ...tail] : null;
  if (count > 7) return null;
  return [...head.map(hex), ...new Array<number>(8 - count).fill(0), ...rest.map(hex), ...tail];
}

/** security.rs ipv4_is_private, with link-local (always refused) included. */
function v4Private([a, b, c, d]: V4): boolean {
  return (
    a === 0 ||
    a === 10 ||
    a === 127 ||
    (a === 169 && b === 254) ||
    (a === 172 && b >= 16 && b <= 31) ||
    (a === 192 && b === 168) ||
    (a === 100 && (b & 0xc0) === 64) ||
    (a === 192 && b === 0 && c === 0) ||
    (a === 192 && b === 0 && c === 2) ||
    (a === 198 && (b === 18 || b === 19)) ||
    (a === 198 && b === 51 && c === 100) ||
    (a === 203 && b === 0 && c === 113) ||
    (a >= 224 && a <= 239) ||
    (a === 255 && b === 255 && c === 255 && d === 255)
  );
}

/** security.rs embedded_ipv4: mapped, compatible, NAT64, 6to4 and Teredo forms carry an IPv4 address. */
function embeddedV4(s: number[]): V4 | null {
  const v4 = (hi: number, lo: number): V4 => [hi >> 8, hi & 0xff, lo >> 8, lo & 0xff];
  const zero = (from: number, to: number) => s.slice(from, to).every((x) => x === 0);
  if (zero(0, 5) && s[5] === 0xffff) return v4(s[6], s[7]);
  if (zero(0, 6) || (s[0] === 0x64 && s[1] === 0xff9b && zero(2, 6))) return v4(s[6], s[7]);
  if (s[0] === 0x2002) return v4(s[1], s[2]);
  if (s[0] === 0x2001 && s[1] === 0) return v4(~s[6] & 0xffff, ~s[7] & 0xffff);
  return null;
}

/** security.rs ipv6_is_private, with link-local (always refused) included. */
function v6Private(s: number[]): boolean {
  const inner = embeddedV4(s);
  return (
    (s[0] & 0xff00) === 0xff00 ||
    (s[0] & 0xfe00) === 0xfc00 ||
    (s[0] & 0xffc0) === 0xfe80 ||
    (s[0] === 0x64 && s[1] === 0xff9b && s[2] === 1) ||
    (inner !== null && v4Private(inner))
  );
}

function ipPrivate(text: string): boolean | null {
  const v4 = v4Of(text);
  if (v4) return v4Private(v4);
  const v6 = v6Of(text);
  return v6 ? v6Private(v6) : null;
}

/** security.rs ips_named_in_hostname: four decimal labels anywhere, and the dashed and hex forms under a wildcard-DNS name. */
function namedIps(host: string): boolean[] {
  const labels = host.split('.');
  const out: boolean[] = [];
  for (let i = 0; i + 4 <= labels.length; i++) {
    const v4 = v4Of(labels.slice(i, i + 4).join('.'));
    if (v4) out.push(v4Private(v4));
  }
  if (WILDCARD_DNS.some((s) => host === s || host.endsWith(`.${s}`))) {
    for (const label of labels) {
      const parts = label.split('-');
      const dashed = parts.length >= 4 ? v4Of(parts.slice(-4).join('.')) : null;
      if (dashed) out.push(v4Private(dashed));
      const v6 = v6Of(label.split('-').join(':'));
      if (v6) out.push(v6Private(v6));
      if (/^[0-9a-f]{8}$/i.test(label)) {
        const n = parseInt(label, 16);
        out.push(v4Private([n >>> 24, (n >>> 16) & 0xff, (n >>> 8) & 0xff, n & 0xff]));
      }
    }
  }
  return out;
}

/** Does the proxy refuse this webhook URL without allow_local (or at all)? An unparsable URL: false, the form says why. */
export function needsAllowLocal(raw: string): boolean {
  let u: URL;
  try {
    u = new URL(raw.trim());
  } catch {
    return false;
  }
  if (u.protocol === 'http:') return true;
  const host = u.hostname.replace(/^\[|\]$/g, '').replace(/\.$/, '').toLowerCase();
  if (NAMES.includes(host) || SUFFIXES.some((x) => host.endsWith(x))) return true;
  const literal = ipPrivate(host);
  if (literal !== null) return literal;
  return namedIps(host).some(Boolean);
}
