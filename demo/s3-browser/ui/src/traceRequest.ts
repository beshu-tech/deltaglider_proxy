/**
 * Pure payload builder for the admission-trace diagnostic (TracePanel).
 *
 * React-free so it can be unit-tested in Node (see
 * src/__tests__/traceRequest.test.ts). The wire contract is
 * load-bearing: `query` / `source_ip` are only emitted when non-empty
 * after trimming, matching what `POST /_/api/admin/config/trace`
 * expects. A signed request goes as an `Authorization` header: the
 * server derives "signed" from it, as the live path does.
 */

export interface TraceRequestInput {
  method: string;
  path: string;
  query: string;
  sourceIp: string;
  signed: boolean;
}

export interface TraceRequestBody {
  method: string;
  path: string;
  query?: string;
  source_ip?: string;
  headers?: Record<string, string>;
}

/** A SigV4 Authorization header with no real signature: the server reads it as signed. */
const SIGNED_HEADER = 'AWS4-HMAC-SHA256 Credential=TRACE/20260101/us-east-1/s3/aws4_request, SignedHeaders=host, Signature=0';

export function buildTraceBody(input: TraceRequestInput): TraceRequestBody {
  const body: TraceRequestBody = {
    method: input.method,
    path: input.path,
  };
  if (input.query.trim()) body.query = input.query.trim();
  if (input.sourceIp.trim()) body.source_ip = input.sourceIp.trim();
  if (input.signed) body.headers = { authorization: SIGNED_HEADER };
  return body;
}

/** `anonymous_grant` of the trace response (serde tag `action`). */
export type AnonymousGrant =
  | { action: 'read'; bucket: string; key: string }
  | { action: 'list'; bucket: string; prefix: string }
  | { action: 'public-prefixes'; bucket: string };

/** One sentence on what an `allow-anonymous` decision lets the anonymous caller do. `null` grant: it grants nothing for this request. */
export function describeAnonymousGrant(grant: AnonymousGrant | null | undefined): string {
  if (!grant) {
    return 'The rule grants nothing to an anonymous caller for this request.';
  }
  switch (grant.action) {
    case 'read':
      return `An anonymous caller may read the object ${grant.bucket}/${grant.key} (GET and HEAD), and nothing else.`;
    case 'list':
      return grant.prefix
        ? `An anonymous caller may list the bucket ${grant.bucket} with the prefix ${grant.prefix}, and nothing else.`
        : `An anonymous caller may list the bucket ${grant.bucket} without a prefix, and nothing else.`;
    case 'public-prefixes':
      return `An anonymous caller gets the public prefixes of the bucket ${grant.bucket}: reads of the keys under them, and listings scoped to them.`;
  }
}
