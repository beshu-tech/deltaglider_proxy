import { bucketNameError } from './bucketName';

/** THE warning for a rule whose bucket the proxy does not have: both interfaces say it, and the rule still saves. Pure. */

/** The named buckets that `known` lacks. An empty `known` is "not known": none is missing. */
export function missingBuckets(named: readonly (string | null | undefined)[], known: readonly string[]): string[] {
  if (known.length === 0) return [];
  return [...new Set(named.filter((b): b is string => Boolean(b) && !known.includes(b as string)))];
}

/** One sentence for the buckets that the proxy does not have; null when none is missing. */
export function missingBucketsText(named: readonly string[]): string | null {
  // A name that cannot be a bucket is not "missing": its own error says what is wrong.
  const gone = named.filter((b) => bucketNameError(b) === null);
  if (gone.length === 0) return null;
  const one = gone.length === 1;
  return `${one ? 'The bucket' : 'The buckets'} ${gone.join(' and ')} ${one ? 'does' : 'do'} not exist. The rule is saved, but it does nothing until ${one ? 'the bucket exists' : 'they exist'}.`;
}
