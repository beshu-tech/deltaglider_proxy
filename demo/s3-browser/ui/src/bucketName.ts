const RESERVED_PREFIXES = ['xn--', 'sthree-', 'amzn-s3-demo-'];
const RESERVED_SUFFIXES = ['-s3alias', '--ol-s3', '.mrap', '--x-s3', '--table-s3'];

function ipSegment(seg: string): bigint | null {
  if (seg === '') return null;
  try {
    if (/^0x[0-9a-f]+$/i.test(seg)) return BigInt(seg);
    if (/^0[0-7]+$/.test(seg)) return BigInt(`0o${seg.slice(1)}`);
    if (/^\d+$/.test(seg) && !(seg.startsWith('0') && seg.length > 1)) return BigInt(seg);
  } catch {
    return null;
  }
  return null;
}

/** Same rule as `bucket_name_is_ip_like` (src/security.rs): 2 or 4 numeric parts, hex and octal included. */
function looksLikeIp(name: string): boolean {
  const parts = name.split('.');
  if (parts.length !== 2 && parts.length !== 4) return false;
  return parts.every((p) => {
    const n = ipSegment(p);
    return n !== null && n <= 0xffffffffn;
  });
}

/**
 * Why `name` is not a valid bucket name, or null. The same rules as the
 * server's `validate_bucket_name` (src/security.rs); both read the name list
 * tests/fixtures/bucket_names.json in their tests. The server stays the
 * authority. Empty is null: the form disables its button instead.
 */
export function bucketNameError(name: string): string | null {
  if (name === '') return null;
  if (!/^[a-z0-9.-]*$/.test(name)) return 'Use only lowercase letters, digits, dots and hyphens.';
  if (name.length < 3 || name.length > 63) return `A bucket name has 3 to 63 characters (this one has ${name.length}).`;
  if (name.includes('..')) return 'A bucket name cannot have two dots in a row.';
  if (!/^[a-z0-9]/.test(name) || !/[a-z0-9]$/.test(name)) return 'A bucket name must start and end with a letter or digit.';
  if (name.includes('.-') || name.includes('-.')) return 'A bucket name cannot have a dot next to a hyphen.';
  const prefix = RESERVED_PREFIXES.find((p) => name.startsWith(p));
  if (prefix) return `A bucket name cannot start with "${prefix}": AWS keeps it for its own use.`;
  const suffix = RESERVED_SUFFIXES.find((x) => name.endsWith(x));
  if (suffix) return `A bucket name cannot end with "${suffix}": AWS keeps it for its own use.`;
  if (looksLikeIp(name)) return 'A bucket name cannot look like an IP address.';
  return null;
}

/** The example in the empty Name field: a name that no existing bucket has, so it never reads as a bucket that is there. */
export function exampleBucketName(existing: readonly string[] = []): string {
  let name = 'my-bucket';
  for (let n = 2; existing.includes(name); n++) name = `my-bucket-${n}`;
  return name;
}
