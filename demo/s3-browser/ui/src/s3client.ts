import { forgetIdentityCaches } from './identityCaches';
import {
  S3Client,
  ListObjectsV2Command,
  type ListObjectsV2CommandOutput,
  HeadObjectCommand,
  type HeadObjectCommandOutput,
  DeleteObjectCommand,
  PutObjectCommand,
  GetObjectCommand,
  type GetObjectCommandOutput,
  ListBucketsCommand,
  type ListBucketsCommandOutput,
  CreateBucketCommand,
  HeadBucketCommand,
  DeleteBucketCommand,
  AbortMultipartUploadCommand,
} from '@aws-sdk/client-s3';
import { encryptedAtRestText } from './bucketEncryption';
import { Upload } from '@aws-sdk/lib-storage';
import { getSignedUrl } from '@aws-sdk/s3-request-presigner';
import type { S3Object, ListResult, BucketInfo } from './types';
import { codePointCompare, detectDefaultEndpoint, numericCompare } from './utils';
import { createBucketOnBackend, getBucketOrigins, whoami } from './adminApi';
import { needsSignIn } from './plainError';
import { ApiError, noS3KeysError, normalizeS3Error, requestIdSuffix } from './errorHandling';
import { noteBackendTrouble, showsBackendTrouble } from './backendTrouble';
import { queryClient } from './queries/client';
import { qk } from './queries/keys';
import {
  appendThroughputSample,
  clampPercent,
  DEFAULT_UPLOAD_PART_SIZE,
  DEFAULT_UPLOAD_QUEUE_SIZE,
  estimateCompletedParts,
  estimateInFlightParts,
  estimateTotalParts,
  movingAverageSpeedBps,
  type ThroughputSample,
  type UploadStatus,
} from './uploadTelemetry';
import {
  fetchSessionCredentials,
  storeSessionCredentials,
} from './sessionApi';
import { readStorage, removeStorage, writeStorage } from './safeStorage';

// ── In-memory credential store (never persisted to localStorage) ──

let activeBucket = readStorage('dg-bucket') || '';
let activeRegion = 'us-east-1';
let activeEndpoint = '';
let activeAccessKeyId = '';
let activeSecretAccessKey = '';

/**
 * Initialise credentials from the server-side session.
 * Called once on app startup — if the session has stored S3 creds
 * (auto-populated after login), they're loaded into memory.
 * Returns true if credentials were restored.
 */
export async function initFromSession(): Promise<boolean> {
  const creds = await fetchSessionCredentials();
  if (!creds) return false;
  activeEndpoint = creds.endpoint || detectDefaultEndpoint();
  activeRegion = creds.region || 'us-east-1';
  activeAccessKeyId = creds.access_key_id;
  activeSecretAccessKey = creds.secret_access_key;
  if (creds.bucket) activeBucket = creds.bucket;
  dropClient();
  return Boolean(creds.access_key_id && creds.secret_access_key);
}

export function getBucket(): string {
  return activeBucket;
}

export function setBucket(name: string) {
  activeBucket = name;
  writeStorage('dg-bucket', name);
}

function getEndpoint(): string {
  return activeEndpoint || detectDefaultEndpoint();
}

export function setEndpoint(url: string) {
  activeEndpoint = url;
  dropClient();
}

export function getCredentials(): { accessKeyId: string; secretAccessKey: string } {
  return {
    accessKeyId: activeAccessKeyId,
    secretAccessKey: activeSecretAccessKey,
  };
}

/** Switch the in-memory credentials, with no request (a session restore and the tests of a signed-in browser). */
export function holdCredentials(accessKeyId: string, secretAccessKey: string): void {
  activeAccessKeyId = accessKeyId;
  activeSecretAccessKey = secretAccessKey;
  dropClient();
}

/**
 * Switch the in-memory credentials (synchronously, before the first await) and
 * persist them to the server-side session, which is what survives a reload.
 * Resolves false (and logs) when that save failed: the connection works now
 * but a reload will ask for a sign-in again. Callers that can, tell the user.
 */
export async function setCredentials(accessKeyId: string, secretAccessKey: string): Promise<boolean> {
  holdCredentials(accessKeyId, secretAccessKey);
  const saved = await storeSessionCredentials({
    endpoint: activeEndpoint,
    region: activeRegion,
    bucket: activeBucket,
    access_key_id: accessKeyId,
    secret_access_key: secretAccessKey,
  });
  if (!saved) {
    console.warn('Could not save S3 credentials to the server session; a reload will need a new sign-in.');
  }
  return saved;
}

export function hasCredentials(): boolean {
  return Boolean(activeAccessKeyId && activeSecretAccessKey);
}

/** Clear all credentials from memory and server session. */
export function disconnect() {
  activeAccessKeyId = '';
  activeSecretAccessKey = '';
  activeEndpoint = '';
  // The last bucket of one user is no start for the next one (the name can be one the next user may not see).
  activeBucket = '';
  removeStorage('dg-bucket');
  dropClient(true);
  // Remove legacy localStorage keys (migration cleanup)
  removeStorage('dg-access-key-id');
  removeStorage('dg-secret-access-key');
  removeStorage('dg-endpoint');
  // Local only: the caller clears the server-side copy BEFORE it logs out
  // (after the logout that request is a 401). See handleLogout in App.tsx.
}

let cachedClient: S3Client | null = null;
/** The client of the checks a person starts (probeBucket): one attempt each, so an answer never waits for SDK retries. */
let cachedProbeClient: S3Client | null = null;
/** The identity (access key and endpoint) the client signed as when it last dropped; null: none. */
let signedAs: string | null = null;

/**
 * THE way to forget the S3 client (F61, epic #146): whoever or wherever the
 * client signs as changed, so what it listed (the shared bucket list) goes
 * with it. A sign-out, or a change from one identity to another, also empties
 * the whole query cache (config, users, jobs, logs: what one user read is not
 * for the next). Signing in from none keeps it: nothing was read before. A
 * guard test refuses any other reset of `cachedClient`.
 */
function dropClient(signedOut = false): void {
  forgetIdentityCaches();
  cachedClient = null;
  cachedProbeClient = null;
  listBucketsShared = null;
  const before = signedAs;
  signedAs = activeAccessKeyId ? JSON.stringify([activeAccessKeyId, getEndpoint()]) : null;
  if (signedOut || (before !== null && before !== signedAs)) queryClient.clear();
  else queryClient.removeQueries({ queryKey: qk.backends.origins() });
}

/** The response headers in which the proxy tells a writer how it stored the object. */
const WRITE_FACT_HEADERS = [
  'x-amz-storage-type',
  'x-deltaglider-stored-size',
  'x-deltaglider-ref-sha256',
  'x-deltaglider-baseline',
] as const;
/** The write-fact headers of a write, by lower-case name (absent = not sent). */
export type WriteFacts = Partial<Record<(typeof WRITE_FACT_HEADERS)[number], string>>;
const WRITE_FACTS = Symbol('dgWriteFacts');
const WRITE_COMMANDS = new Set(['PutObjectCommand', 'CompleteMultipartUploadCommand']);

/**
 * Keep the write-fact response headers of PutObject and
 * CompleteMultipartUpload on the command output (under a symbol, which the
 * lib-storage `Upload` result keeps: it spreads the PutObject output). Runs
 * outside the deserializer, which leaves the raw response next to the output.
 */
function captureWriteFacts(client: S3Client) {
  client.middlewareStack.add(
    ((next: (args: unknown) => Promise<{ output: object; response: unknown }>, context: { commandName?: string }) =>
      async (args: unknown) => {
        const result = await next(args);
        if (WRITE_COMMANDS.has(context.commandName ?? '')) {
          const headers = (result.response as { headers?: Record<string, string> }).headers ?? {};
          const facts: WriteFacts = {};
          for (const name of WRITE_FACT_HEADERS) {
            const value = headers[name];
            if (value !== undefined) facts[name] = value;
          }
          (result.output as Record<symbol, WriteFacts>)[WRITE_FACTS] = facts;
        }
        return result;
      }) as never,
    { step: 'deserialize', priority: 'high', name: 'dgWriteFacts' },
  );
}

/** Uploads that wait for a signal that their backend is busy, by key. */
const busyWatchers = new Map<string, Set<() => void>>();

/** Pure: the backend refused one attempt because it is busy (a throttle answer, which the SDK retries). */
export function isBusyAnswer(e: unknown): boolean {
  const err = e as { name?: string; Code?: string; $metadata?: { httpStatusCode?: number } } | null;
  return err?.$metadata?.httpStatusCode === 503 || err?.name === 'SlowDown' || err?.Code === 'SlowDown' || err?.name === 'ServiceUnavailable';
}

/** Tell the watchers of a key that an attempt of one of its requests met a busy backend (and the SDK tries again). Runs inside the SDK retry loop. */
function watchBusyAttempts(client: S3Client) {
  client.middlewareStack.addRelativeTo(
    ((next: (args: unknown) => Promise<unknown>) => async (args: { input?: { Key?: string } }) => {
      try {
        return await next(args);
      } catch (e) {
        const key = args.input?.Key;
        if (key && isBusyAnswer(e)) busyWatchers.get(key)?.forEach((tell) => tell());
        throw e;
      }
    }) as never,
    { relation: 'after', toMiddleware: 'retryMiddleware', name: 'dgBusyAttempts' },
  );
}

/** THE choke point of every S3 request: with no keys the server can only answer 403, which the browser logs as an error, so none is sent. */
function getClient(): S3Client {
  if (!hasCredentials()) {
    throw noS3KeysError();
  }
  if (!cachedClient) cachedClient = createClient(getEndpoint(), activeRegion, getCredentials());
  return cachedClient;
}

/** THE one place an S3Client is made: `once` = no SDK retry (a 503 answers at once). */
function createClient(endpoint: string, region: string, creds: { accessKeyId: string; secretAccessKey: string }, once = false): S3Client {
  const client = new S3Client({
    endpoint,
    region,
    credentials: { accessKeyId: creds.accessKeyId, secretAccessKey: creds.secretAccessKey },
    forcePathStyle: true,
    // A HEAD has no Cache-Control, so Firefox serves it from its cache: the download pre-check would miss a new deny.
    requestHandler: { requestInit: (req: { method?: string }) => (req.method === 'HEAD' ? { cache: 'no-store' as const } : {}) },
    ...(once ? { maxAttempts: 1 } : {}),
  });
  captureWriteFacts(client);
  watchBusyAttempts(client);
  return client;
}

/** The client of a check that a person waits for: same keys, one attempt. */
function getProbeClient(): S3Client {
  getClient();
  if (!cachedProbeClient) cachedProbeClient = createClient(getEndpoint(), activeRegion, getCredentials(), true);
  return cachedProbeClient;
}

async function sendCommand<T>(command: object, context: string, abortSignal?: AbortSignal, once = false): Promise<T> {
  try {
    return await (once ? getProbeClient() : getClient()).send(command as never, abortSignal ? { abortSignal } : undefined) as T;
  } catch (err) {
    // Keys that do not sign in: ask whoami whether the account is disabled, so the text names the real reason.
    if (needsSignIn(err)) await whoami();
    throw normalizeS3Error(err, context);
  }
}

/**
 * A CommonPrefix is a real folder iff it's non-empty, not equal to the prefix
 * we listed under, and doesn't end in "//". The "//" case shows as a bogus "/"
 * folder in the UI and comes from objects with empty path segments.
 */
function isValidCommonPrefix(prefix: string | undefined, currentPrefix: string): prefix is string {
  return !!prefix && prefix !== currentPrefix && !prefix.endsWith('//');
}

export const MAX_LIST_PAGES = 10; // ~10,000 objects max

/** Pure: a value of an `encoding-type=url` answer, decoded as aws-cli does (`+` is a space); a value that does not decode stays as it is. */
export function decodeListText(s: string): string {
  try {
    return decodeURIComponent(s.replace(/\+/g, ' '));
  } catch {
    return s;
  }
}

/** Pure: a list page with every key, prefix and delimiter that the server encoded decoded. The continuation tokens are opaque and stay. */
function decodeListPage(resp: ListObjectsV2CommandOutput): ListObjectsV2CommandOutput {
  const opt = (s: string | undefined) => (s === undefined ? s : decodeListText(s));
  return {
    ...resp,
    Prefix: opt(resp.Prefix),
    Delimiter: opt(resp.Delimiter),
    StartAfter: opt(resp.StartAfter),
    Contents: resp.Contents?.map((o) => ({ ...o, Key: opt(o.Key) })),
    CommonPrefixes: resp.CommonPrefixes?.map((p) => ({ ...p, Prefix: opt(p.Prefix) })),
  };
}

/**
 * THE list request of the browser: ListObjectsV2 with `encoding-type=url` (a key with a control
 * character is not valid XML, so the server refuses a plain list of its folder), then decoded.
 * `onFacts` also asks for the storage facts of every entry (`metadata=true`).
 */
async function listPage(
  input: Omit<ConstructorParameters<typeof ListObjectsV2Command>[0], 'EncodingType'>,
  context: string,
  opts: { onFacts?: (facts: Map<string, ListFacts>) => void; once?: boolean } = {},
): Promise<ListObjectsV2CommandOutput> {
  const request = { ...input, EncodingType: 'url' as const };
  const command = opts.onFacts ? listWithFacts(request, opts.onFacts) : new ListObjectsV2Command(request);
  return decodeListPage(await sendCommand<ListObjectsV2CommandOutput>(command, context, undefined, opts.once ?? false));
}

/** The storage facts of one listed object, as HeadObject would show them. */
interface ListFacts {
  storageType?: string;
  storedSize?: number;
}

/**
 * The storage facts of each `<Contents>` of a `metadata=true` ListObjectsV2
 * body, by key. The proxy lists them in `<UserMetadata>` with the names
 * HeadObject uses: `x-amz-meta-dg-note` (the storage type) and, for a delta,
 * `x-amz-meta-dg-delta-size` (the stored size). The baseline mark of a
 * filesystem-backend LIST is not read: no surface names the baseline from a listing. An entry without them (a
 * facts miss, an anonymous reader) is absent from the map.
 */
export function parseListFacts(xml: string): Map<string, ListFacts> {
  const facts = new Map<string, ListFacts>();
  const doc = new DOMParser().parseFromString(xml, 'application/xml');
  for (const contents of Array.from(doc.getElementsByTagName('Contents'))) {
    const encoded = Array.from(contents.children).find((c) => c.tagName === 'Key')?.textContent;
    const key = encoded == null ? encoded : decodeListText(encoded);
    const userMetadata = Array.from(contents.children).find((c) => c.tagName === 'UserMetadata');
    if (key == null || !userMetadata) continue;
    const meta: Record<string, string> = {};
    for (const item of Array.from(userMetadata.getElementsByTagName('Items'))) {
      const name = item.getElementsByTagName('Key')[0]?.textContent;
      const value = item.getElementsByTagName('Value')[0]?.textContent;
      if (name && value != null) meta[name.toLowerCase()] = value;
    }
    const storageType = meta['x-amz-meta-dg-note'] || undefined;
    if (!storageType) continue;
    const size = meta['x-amz-meta-dg-delta-size'];
    const fact: ListFacts = { storageType, storedSize: size ? parseInt(size, 10) : undefined };
    facts.set(key, fact);
  }
  return facts;
}

/**
 * A ListObjectsV2 command that asks for the storage facts of every entry
 * (`metadata=true`) and hands them to `onFacts`. The query parameter is added
 * at the build step, before the signer signs the canonical query. The body
 * is read before the SDK's deserializer, which drops unknown elements such
 * as `<UserMetadata>`, and handed on as a fresh stream.
 */
// The SDK's middleware types live in @smithy/types (not a direct dependency):
// the two handlers below are typed by the shape they use, and cast at `add`.
interface HandlerArgs { input: unknown; request?: unknown }
type Next = (args: HandlerArgs) => Promise<{ output: unknown; response: unknown }>;

function listWithFacts(
  input: ConstructorParameters<typeof ListObjectsV2Command>[0],
  onFacts: (facts: Map<string, ListFacts>) => void,
): ListObjectsV2Command {
  const command = new ListObjectsV2Command(input);
  const addQuery = (next: Next) => async (args: HandlerArgs) => {
    const request = args.request as { query?: Record<string, string> };
    request.query = { ...request.query, metadata: 'true' };
    return next(args);
  };
  const readFacts = (next: Next) => async (args: HandlerArgs) => {
    const result = await next(args);
    const response = result.response as { statusCode?: number; body?: unknown };
    if (response.statusCode === 200 && response.body != null) {
      const text = await new Response(response.body as BodyInit).text();
      onFacts(parseListFacts(text));
      response.body = new Response(text).body;
    }
    return result;
  };
  command.middlewareStack.add(addQuery as never, { step: 'build', name: 'dgListMetadataQuery' });
  command.middlewareStack.addRelativeTo(readFacts as never, {
    relation: 'after',
    toMiddleware: 'deserializerMiddleware',
    name: 'dgListFacts',
  });
  return command;
}

/**
 * List the folder `prefix`: up to `maxPages` pages of 1,000 entries (files
 * and sub-folders). `isTruncated` = the 10-page cap of a full listing cut
 * it; `continuesAfter` = the listing stopped with more entries after this
 * key (the cap, or `maxPages`). The marker of `prefix` itself is left out (`folderMarked` says it was there).
 * `once`: one attempt, no SDK retry (a background refresh: the next one is the retry).
 */
export async function listObjects(bucket: string, prefix = '', maxPages = MAX_LIST_PAGES, once = false): Promise<ListResult> {
  const allObjects: S3Object[] = [];
  const folderSet = new Set<string>();
  let continuationToken: string | undefined;
  let isTruncated = false;
  let continuesAfter: string | undefined;
  let folderMarked = false;
  const pages = Math.min(maxPages, MAX_LIST_PAGES);
  let listed = 0;

  for (let page = 0; page < pages; page++) {
    listed++;
    let facts = new Map<string, ListFacts>();
    const resp = await listPage(
      { Bucket: bucket, Prefix: prefix || undefined, Delimiter: '/', ContinuationToken: continuationToken },
      `List objects in bucket ${bucket}`,
      { onFacts: (parsed) => { facts = parsed; }, once },
    );

    let lastListed = '';
    for (const cp of resp.CommonPrefixes || []) {
      if (cp.Prefix && codePointCompare(cp.Prefix, lastListed) > 0) lastListed = cp.Prefix;
      if (isValidCommonPrefix(cp.Prefix, prefix)) {
        folderSet.add(cp.Prefix);
      }
    }

    for (const o of resp.Contents || []) {
      const key = o.Key || '';
      if (codePointCompare(key, lastListed) > 0) lastListed = key;
      // The marker of the folder itself is not one of its entries: no row, no selection, no count.
      if (prefix !== '' && key === prefix) {
        folderMarked = true;
        continue;
      }
      const listed = facts.get(key);
      allObjects.push({
        key,
        size: o.Size || 0,
        lastModified: o.LastModified?.toISOString() || '',
        etag: o.ETag || '',
        storageType: listed?.storageType,
        storedSize: listed?.storedSize,
        headers: {},
      });
    }

    if (!resp.IsTruncated) break;
    continuationToken = resp.NextContinuationToken;
    if (!continuationToken) break;
    if (page === pages - 1) {
      continuesAfter = lastListed;
      // The 10-page cap of a full listing: say so.
      if (pages === MAX_LIST_PAGES) isTruncated = true;
    }
  }

  return { objects: allObjects, folders: Array.from(folderSet), isTruncated, continuesAfter, pages: listed, folderMarked };
}

/** Pages of 1000 entries that `listCommonPrefixes` reads at most. */
const MAX_PREFIX_PAGES = 100;

export async function listCommonPrefixes(bucket: string, prefix = ''): Promise<string[]> {
  const cleanBucket = bucket.trim();
  if (!cleanBucket) return [];

  // Every page: a folder past the first page (once 100 keys, with no
  // continuation) was missing from the folder picker.
  const folders: string[] = [];
  let continuationToken: string | undefined;
  for (let page = 0; page < MAX_PREFIX_PAGES; page++) {
    const resp = await listPage(
      { Bucket: cleanBucket, Prefix: prefix || undefined, Delimiter: '/', ContinuationToken: continuationToken },
      `List prefixes in bucket ${cleanBucket}`,
    );
    for (const cp of resp.CommonPrefixes || []) {
      if (isValidCommonPrefix(cp.Prefix, prefix)) folders.push(cp.Prefix);
    }
    continuationToken = resp.IsTruncated ? resp.NextContinuationToken : undefined;
    if (!continuationToken) break;
  }
  return folders;
}

/**
 * The first key at or under `prefix` (null when none). A key sorts before every longer key that
 * starts with it, so `firstKeyFrom(bucket, key) === key` tells that the object exists, and a
 * missing object answers 200, not the 404 of a HEAD that the browser logs as an error.
 */
export async function firstKeyFrom(bucket: string, prefix: string): Promise<string | null> {
  const resp = await listPage({ Bucket: bucket, Prefix: prefix, MaxKeys: 1 }, `Look for ${prefix}`);
  return resp.Contents?.[0]?.Key ?? null;
}

/** Entries per page of `listDirectKeys`. */
const DIRECT_KEYS_PAGE = 1000;

/**
 * One page of the objects directly inside `folder` of `bucket` (no deeper
 * keys: a delimiter folds them into sub-folders), after `startAfter`. Used to
 * find what a bulk copy would overwrite: only direct children can match a
 * destination key, so a large subtree costs nothing. Signed as the caller, so
 * it sees what the caller may list; a refusal (403) is the caller's to handle.
 */
export async function listDirectKeys(
  bucket: string,
  folder: string,
  startAfter?: string,
): Promise<{ keys: string[]; truncated: boolean; next_start_after?: string }> {
  const resp = await listPage(
    { Bucket: bucket, Prefix: folder || undefined, Delimiter: '/', StartAfter: startAfter, MaxKeys: DIRECT_KEYS_PAGE },
    `List ${bucket}/${folder}`,
  );
  const keys = (resp.Contents || []).flatMap((o) => (o.Key ? [o.Key] : []));
  const folders = (resp.CommonPrefixes || []).flatMap((p) => (p.Prefix ? [p.Prefix] : []));
  // The next page starts after the last entry of this one, a key or a sub-folder.
  const last = [...keys, ...folders].sort().pop();
  return resp.IsTruncated && last !== undefined
    ? { keys, truncated: true, next_start_after: last }
    : { keys, truncated: false };
}

interface HeadObjectShape {
  headers: Record<string, string>;
  storageType?: string;
  storedSize?: number;
}

/**
 * Pure transform from a HeadObject response into the flat header map +
 * DeltaGlider-specific storage hints the InspectorPanel consumes. The DG
 * `dg-note` / `dg-delta-size` user-metadata is surfaced as the
 * `x-amz-storage-type` / `x-deltaglider-stored-size` headers.
 */
function formatHeadObjectResponse(resp: HeadObjectCommandOutput): HeadObjectShape {
  const headers: Record<string, string> = {};

  if (resp.ContentType) headers['content-type'] = resp.ContentType;
  if (resp.ContentLength !== undefined) headers['content-length'] = String(resp.ContentLength);
  if (resp.ETag) headers['etag'] = resp.ETag;
  if (resp.LastModified) headers['last-modified'] = resp.LastModified.toUTCString();

  const meta = resp.Metadata || {};
  for (const [k, v] of Object.entries(meta)) {
    headers[`x-amz-meta-${k}`] = v;
  }
  if (resp.StorageClass) headers['x-amz-storage-class'] = resp.StorageClass;

  const storageType = meta['dg-note'] || undefined;
  if (storageType) headers['x-amz-storage-type'] = storageType;
  const storedStr = meta['dg-delta-size'];
  if (storedStr) headers['x-deltaglider-stored-size'] = storedStr;

  return {
    headers,
    storageType,
    storedSize: storedStr ? parseInt(storedStr, 10) : undefined,
  };
}

/** Fetch HEAD metadata for a single object (called lazily by InspectorPanel). */
/** `signal` aborts the request (the browser's table drops a folder's HEADs when the user leaves it). */
export async function headObject(key: string, bucket: string, signal?: AbortSignal, once = false): Promise<HeadObjectShape> {
  const headResp = await sendCommand<HeadObjectCommandOutput>(
    new HeadObjectCommand({ Bucket: bucket, Key: key }),
    `Read object metadata for ${key}`,
    signal,
    once,
  );
  return formatHeadObjectResponse(headResp);
}

export interface UploadTelemetry {
  key: string;
  status: UploadStatus;
  loadedBytes: number;
  totalBytes: number;
  percent: number;
  speedBytesPerSec: number;
  partSize: number;
  queueSize: number;
  totalParts: number;
  completedParts: number;
  inFlightParts: number;
  activeConnections: number;
  currentPart: number | null;
  elapsedMs: number;
  updatedAtMs: number;
  /** A cancel whose abort the server refused: the parts sent so far stay on the server. */
  partsKept?: boolean;
  /** The backend answered busy and the upload tries again; the next byte sent clears it. */
  busy?: boolean;
}

/**
 * After a cancel: abort the started multipart upload and read the answer.
 * True when the parts stay on the server.
 */
async function partsStayAfterCancel(bucket: string, key: string, uploadId: string | undefined): Promise<boolean> {
  if (!uploadId) return false;
  try {
    await sendCommand(new AbortMultipartUploadCommand({ Bucket: bucket, Key: key, UploadId: uploadId }), `Cancel the upload of ${key}`);
    return false;
  } catch (err) {
    // NoSuchUpload: another abort removed it. InvalidRequest: it is being completed, no parts stay.
    const code = err instanceof ApiError ? err.code : undefined;
    return code !== 'NoSuchUpload' && code !== 'InvalidRequest';
  }
}

interface UploadProgressEvent {
  loaded?: number;
  total?: number;
  part?: number;
}

interface UploadObjectOptions {
  /** Target bucket. The upload queue captures it at enqueue time. */
  bucket: string;
  onTelemetry?: (telemetry: UploadTelemetry) => void;
  signal?: AbortSignal;
  partSize?: number;
  queueSize?: number;
  /** Refuse to replace an object that exists (`If-None-Match: *` on the write). */
  ifNoneMatch?: boolean;
}

function emitTelemetry(
  cb: ((telemetry: UploadTelemetry) => void) | undefined,
  telemetry: UploadTelemetry,
): UploadTelemetry {
  if (cb) cb(telemetry);
  return telemetry;
}

function nowMs(): number {
  // Keep telemetry on wall clock so UI elapsed-time math remains stable
  // across refreshes and browser timing-source differences.
  return Date.now();
}

/**
 * Upload one object (multipart when large). Resolves with the storage facts
 * the proxy sent on the PutObject or CompleteMultipartUpload response, or
 * undefined when the upload was cancelled.
 */
export async function uploadObject(
  key: string,
  data: Blob | ArrayBuffer,
  options: UploadObjectOptions,
): Promise<WriteFacts | undefined> {
  const body = data instanceof Blob ? data : new Uint8Array(data);
  const contentType = data instanceof Blob && data.type ? data.type : 'application/octet-stream';
  const totalBytes = data instanceof Blob ? data.size : data.byteLength;
  const partSize = options.partSize ?? DEFAULT_UPLOAD_PART_SIZE;
  const queueSize = options.queueSize ?? DEFAULT_UPLOAD_QUEUE_SIZE;
  const totalParts = estimateTotalParts(totalBytes, partSize);
  const startedAtMs = nowMs();
  let lastCurrentPart: number | null = null;
  let samples: ThroughputSample[] = [{ atMs: startedAtMs, loadedBytes: 0 }];
  let lastTelemetry: UploadTelemetry = {
    key,
    // The queue starts an upload only when it runs: from this first event it is not waiting.
    status: 'uploading',
    loadedBytes: 0,
    totalBytes,
    percent: 0,
    speedBytesPerSec: 0,
    partSize,
    queueSize,
    totalParts,
    completedParts: 0,
    inFlightParts: 0,
    activeConnections: 0,
    currentPart: null,
    elapsedMs: 0,
    updatedAtMs: startedAtMs,
  };

  // An abort before this point has no listener to fire: honour it now.
  options.signal?.throwIfAborted();
  let upload: Upload | undefined;
  let stopWatching = () => {};
  try {
    emitTelemetry(options.onTelemetry, lastTelemetry);
    const tellBusy = () => {
      lastTelemetry = emitTelemetry(options.onTelemetry, { ...lastTelemetry, busy: true, updatedAtMs: nowMs() });
    };
    const watchers = busyWatchers.get(key) ?? new Set<() => void>();
    watchers.add(tellBusy);
    busyWatchers.set(key, watchers);
    stopWatching = () => {
      watchers.delete(tellBusy);
      if (watchers.size === 0) busyWatchers.delete(key);
    };
    // Managed upload uses multipart automatically for large payloads and
    // retries failed parts individually (critical for long uploads through
    // flaky gateways/proxies).
    upload = new Upload({
      client: getClient(),
      params: {
        Bucket: options.bucket,
        Key: key,
        Body: body,
        ContentType: contentType,
        ...(options.ifNoneMatch ? { IfNoneMatch: '*' } : {}),
      },
      partSize,
      queueSize,
      leavePartsOnError: false,
    });
    if (options.signal) {
      const started = upload;
      options.signal.addEventListener('abort', () => {
        void started.abort();
      }, { once: true });
    }
    upload.on('httpUploadProgress', (progress: UploadProgressEvent) => {
      const atMs = nowMs();
      const loadedBytes = Math.max(0, progress.loaded ?? 0);
      const resolvedTotalBytes = Math.max(totalBytes, progress.total ?? 0);
      if (typeof progress.part === 'number') {
        lastCurrentPart = progress.part;
      }
      samples = appendThroughputSample(samples, { atMs, loadedBytes });
      const speedBytesPerSec = movingAverageSpeedBps(samples);
      const completedParts = estimateCompletedParts(loadedBytes, resolvedTotalBytes, partSize);
      const status: UploadStatus = loadedBytes >= resolvedTotalBytes && resolvedTotalBytes > 0
        ? 'completing'
        : 'uploading';
      const inFlightParts = estimateInFlightParts(status, totalParts, completedParts, queueSize);
      lastTelemetry = emitTelemetry(options.onTelemetry, {
        key,
        status,
        loadedBytes,
        totalBytes: resolvedTotalBytes,
        percent: clampPercent(
          resolvedTotalBytes > 0 ? (loadedBytes / resolvedTotalBytes) * 100 : 0,
        ),
        speedBytesPerSec,
        partSize,
        queueSize,
        totalParts,
        completedParts,
        inFlightParts,
        activeConnections: inFlightParts,
        currentPart: lastCurrentPart,
        elapsedMs: Math.max(0, atMs - startedAtMs),
        updatedAtMs: atMs,
      });
    });

    const output = await upload.done();
    const atMs = nowMs();
    lastTelemetry = emitTelemetry(options.onTelemetry, {
      ...lastTelemetry,
      busy: false,
      status: 'success',
      loadedBytes: totalBytes,
      totalBytes,
      percent: 100,
      completedParts: totalParts,
      inFlightParts: 0,
      activeConnections: 0,
      speedBytesPerSec: Math.max(
        lastTelemetry.speedBytesPerSec,
        movingAverageSpeedBps(appendThroughputSample(samples, { atMs, loadedBytes: totalBytes })),
      ),
      elapsedMs: Math.max(0, atMs - startedAtMs),
      updatedAtMs: atMs,
    });
    return (output as unknown as Record<symbol, WriteFacts | undefined>)[WRITE_FACTS] ?? {};
  } catch (err) {
    if (options.signal?.aborted) {
      // lib-storage aborts in the background and drops the answer: send our own and read it.
      const partsKept = await partsStayAfterCancel(options.bucket, key, upload?.uploadId);
      const atMs = nowMs();
      emitTelemetry(options.onTelemetry, {
        ...lastTelemetry,
        ...(partsKept ? { partsKept } : {}),
        busy: false,
        status: 'cancelled',
        inFlightParts: 0,
        activeConnections: 0,
        elapsedMs: Math.max(0, atMs - startedAtMs),
        updatedAtMs: atMs,
      });
      return;
    }
    const atMs = nowMs();
    emitTelemetry(options.onTelemetry, {
      ...lastTelemetry,
      busy: false,
      status: 'error',
      inFlightParts: 0,
      activeConnections: 0,
      elapsedMs: Math.max(0, atMs - startedAtMs),
      updatedAtMs: atMs,
    });
    throw normalizeS3Error(err, `Upload object ${key}`);
  } finally {
    stopWatching();
  }
}

export async function deleteObject(key: string, bucket: string): Promise<void> {
  await sendCommand(
    new DeleteObjectCommand({ Bucket: bucket, Key: key }),
    `Delete object ${key}`,
  );
}

/**
 * Create a folder: an empty marker object `key` (ends with `/`), only when
 * none is there (`If-None-Match: *`). The proxy stores it as a real marker.
 */
export async function createFolderMarker(key: string, bucket: string): Promise<void> {
  await sendCommand(
    new PutObjectCommand({ Bucket: bucket, Key: key, Body: '', ContentLength: 0, IfNoneMatch: '*' }),
    `Create folder ${key}`,
  );
}

/** Drain a browser ReadableStream into a single Blob. */
async function readStreamToBlob(stream: ReadableStream<Uint8Array>): Promise<Blob> {
  const reader = stream.getReader();
  const chunks: BlobPart[] = [];
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    if (value) chunks.push(value as unknown as BlobPart);
  }
  return new Blob(chunks);
}

export async function downloadObject(key: string, bucket: string, signal?: AbortSignal): Promise<Blob> {
  const resp = await sendCommand<GetObjectCommandOutput>(
    new GetObjectCommand({ Bucket: bucket, Key: key }),
    `Download object ${key}`,
    signal,
  );
  if (!resp.Body) throw new Error('Empty response body');
  // resp.Body is a ReadableStream in the browser
  return readStreamToBlob(resp.Body as ReadableStream<Uint8Array>);
}

export async function getPresignedUrl(key: string, bucket: string, expiresInSeconds = 7 * 24 * 3600 - 1): Promise<string> {
  try {
    const client = getClient();
    const command = new GetObjectCommand({ Bucket: bucket, Key: key });
    return await getSignedUrl(client, command, { expiresIn: expiresInSeconds });
  } catch (err) {
    throw normalizeS3Error(err, `Create presigned URL for ${key}`);
  }
}

/**
 * The refusal of a download, or null when the proxy serves the object. The browser's own
 * downloader hides a refused link (a cancelled download, nothing on the page), so the page asks first:
 * a HEAD, then (only after a refusal) a one-byte GET that carries the reason in its body.
 */
async function downloadRefusal(key: string, bucket: string, filename: string): Promise<ApiError | null> {
  try {
    await sendCommand(new HeadObjectCommand({ Bucket: bucket, Key: key }), `Check the download of ${key}`);
    return null;
  } catch (headErr) {
    const status = headErr instanceof ApiError ? headErr.status : 0;
    if (status < 400) return null;
    try {
      const probe = await sendCommand<GetObjectCommandOutput>(
        new GetObjectCommand({ Bucket: bucket, Key: key, Range: 'bytes=0-0' }),
        `Check the download of ${key}`,
      );
      // A rule that names HEAD only: the GET is served, so the download is too.
      void (probe.Body as { cancel?: () => Promise<void> } | undefined)?.cancel?.();
      return null;
    } catch (getErr) {
      const err = getErr instanceof ApiError ? getErr : (headErr as ApiError);
      if (err.status === 404) return new ApiError(`“${filename}” no longer exists.`, 404, err.code, `“${filename}” no longer exists.`);
      if (err.status >= 500 || err.status < 400) return err;
      const reason = err.detail && !/^(UnknownError|Unknown|HTTP \d+)$/i.test(err.detail) ? `: ${err.detail.replace(/\.$/, '')}` : '';
      const text = `The proxy refused the download of “${filename}” (${err.status})${reason}`;
      return new ApiError(text, err.status, err.code, text, err.reason);
    }
  }
}

/**
 * A short-lived presigned GET that makes the browser SAVE the object under
 * `filename` (response-content-disposition). The browser's own downloader
 * streams it to disk: no Blob in page memory, whatever the object size.
 * It throws when the proxy refuses the object (a reject or deny rule), so
 * the page can say so instead of a download that is cancelled in silence.
 */
export async function getDownloadUrl(key: string, bucket: string, filename: string, expiresInSeconds = 300): Promise<string> {
  const refusal = await downloadRefusal(key, bucket, filename);
  if (refusal) throw refusal;
  const ascii = filename.replace(/[^\x20-\x7e]|["\\]/g, '_');
  const disposition = `attachment; filename="${ascii}"; filename*=UTF-8''${encodeURIComponent(filename)}`;
  try {
    const command = new GetObjectCommand({ Bucket: bucket, Key: key, ResponseContentDisposition: disposition });
    return await getSignedUrl(getClient(), command, { expiresIn: expiresInSeconds });
  } catch (err) {
    throw normalizeS3Error(err, `Create download URL for ${key}`);
  }
}

// ── Connection testing ──

interface TestConnectionResult {
  ok: boolean;
  buckets?: string[];
  /** Plain words for the sign-in card (see `connectionFailure`). */
  error?: string;
  /** The server's request id, for support; kept out of the message. */
  requestId?: string;
}

/** S3 error codes that mean "these credentials do not sign in". */
const WRONG_CREDENTIAL_CODES = new Set(['InvalidAccessKeyId', 'SignatureDoesNotMatch', 'AccessDenied']);

/**
 * The sign-in card's words for a failed test request: the reason a person
 * can act on, without the HTTP status, the S3 code or the request id (the
 * caller keeps the id apart). Other failures keep the normalised message.
 */
export function connectionFailure(err: unknown): { error: string; requestId?: string } {
  const e = err as { name?: string; Code?: string; code?: string; message?: string; $metadata?: { httpStatusCode?: number; requestId?: string } };
  const status = e?.$metadata?.httpStatusCode;
  const requestId = e?.$metadata?.requestId || undefined;
  const code = e?.Code || e?.code || e?.name || '';
  if (WRONG_CREDENTIAL_CODES.has(code) || (status === 403 && /SignatureDoesNotMatch|AccessDenied|InvalidAccessKeyId/i.test(String(e?.message ?? '')))) {
    return { error: 'The access key ID or the secret access key is wrong.', requestId };
  }
  if (status === 403) {
    return { error: 'The server refused these credentials.', requestId };
  }
  // `iam_unconfirmed` in api/auth.rs: the users are still loading; the words of the SSO sign-in.
  if (status === 503 && /credential store is not ready/i.test(String(e?.message ?? ''))) {
    return { error: 'The proxy is not ready to sign you in yet. Try again in a few seconds.', requestId };
  }
  if (!status && (err instanceof TypeError || /Failed to fetch|NetworkError|Load failed/i.test(String(e?.message ?? '')))) {
    return { error: 'Could not reach the server. Check the network connection, then try again.', requestId };
  }
  const message = normalizeS3Error(err, 'Sign-in test').message;
  return { error: message.replace(requestIdSuffix(requestId), ''), requestId };
}

/** Test connectivity with arbitrary settings without affecting the active client. */
export async function testConnection(
  endpoint: string,
  accessKeyId: string,
  secretAccessKey: string,
  region = 'us-east-1',
): Promise<TestConnectionResult> {
  const client = createClient(endpoint, region, { accessKeyId, secretAccessKey }, true);
  try {
    const resp = await client.send(new ListBucketsCommand({}));
    const buckets = (resp.Buckets || []).map((b) => b.Name || '').filter(Boolean);
    return { ok: true, buckets };
  } catch (e) {
    return { ok: false, ...connectionFailure(e) };
  }
}

// ── Bucket operations ──

type ListBucketsOptions = {
  /**
   * When false, skips loading extra bucket details from Settings (403 without administrator sign-in).
   * @default true
   */
  includeOrigins?: boolean;
};

// Five independent callers (Sidebar, DestinationPickerModal, AnalyticsSection,
// BucketScanCard, PermissionEditor) each fire listBuckets on mount/open. Share
// one in-flight promise + a short-lived result so near-simultaneous callers
// cost ONE ListBuckets + origins pair instead of five.
const LIST_BUCKETS_TTL_MS = 5_000;
let listBucketsShared: { at: number; key: string; promise: Promise<BucketInfo[]> } | null = null;

/** Drop the shared listBuckets result and the bucket origins (call after
 *  create/delete bucket). */
export function invalidateListBucketsCache(): void {
  listBucketsShared = null;
  void queryClient.invalidateQueries({ queryKey: qk.backends.origins() });
}

export async function listBuckets(opts?: ListBucketsOptions): Promise<BucketInfo[]> {
  // Who lists, where, and what: a listing of another user or endpoint is never reused.
  const key = JSON.stringify([activeAccessKeyId, getEndpoint(), opts?.includeOrigins === false ? 'no-origins' : 'origins']);
  const now = Date.now();
  if (
    listBucketsShared &&
    listBucketsShared.key === key &&
    now - listBucketsShared.at < LIST_BUCKETS_TTL_MS
  ) {
    return listBucketsShared.promise;
  }
  const promise = listBucketsUncached(opts);
  listBucketsShared = { at: now, key, promise };
  // A failed listing must not poison the window — let the next caller retry.
  promise.catch(() => {
    if (listBucketsShared?.promise === promise) listBucketsShared = null;
  });
  return promise;
}

async function listBucketsUncached(opts?: ListBucketsOptions): Promise<BucketInfo[]> {
  const includeOrigins = opts?.includeOrigins !== false;
  // The bucket origins through the shared react-query entry: the Sidebar,
  // the usage chip and the backends panel read the same one.
  const originsPromise = includeOrigins
    ? queryClient
        // No retry: a session without admin rights gets a 403 at once.
        .fetchQuery({ queryKey: qk.backends.origins(), queryFn: getBucketOrigins, staleTime: 5_000, retry: false })
        .catch(() => null)
    : Promise.resolve(null);
  // allSettled, NOT all: on a TOTAL backend failure the S3 list rejects, but
  // the admin origins endpoint still returns the config-declared roster as
  // unavailable placeholders — we must render those, not throw them away.
  const [respSettled, origins] = await Promise.all([
    sendCommand<ListBucketsCommandOutput>(new ListBucketsCommand({}), 'List buckets').then(
      (v) => ({ ok: true as const, v }),
      (e) => ({ ok: false as const, e }),
    ),
    originsPromise,
  ]);
  const toBackend = (o: NonNullable<typeof origins>['buckets'][number]) => ({
    backendName: o.backend_name || undefined,
    backendType: o.backend_type || undefined,
    backendEndpoint: o.backend_endpoint || undefined,
    backendRegion: o.backend_region || undefined,
    backendPath: o.backend_path || undefined,
    realBucket: o.real_bucket || undefined,
    encryptedAtRest: encryptedAtRestText(o.effective_encryption) ?? undefined,
  });
  if (!respSettled.ok) {
    const flagged = (origins?.buckets || []).filter((b) => b.unavailable);
    // A listing that fails for want of an answer shows a backend that fails: the health of the backends is read again at once.
    if (flagged.length > 0 || showsBackendTrouble(respSettled.e)) noteBackendTrouble();
    if (flagged.length === 0) throw respSettled.e;
    return flagged
      .map((o) => ({
        name: o.name,
        creationDate: o.creation_date || '',
        backend: toBackend(o),
        unavailable: o.unavailable || undefined,
      }))
      .sort((a, b) => numericCompare(a.name, b.name));
  }
  const resp = respSettled.v;
  const originByName = new Map((origins?.buckets || []).map((b) => [b.name, b]));
  const s3Names = new Set((resp.Buckets || []).map((b) => b.Name || ''));
  const merged: BucketInfo[] = (resp.Buckets || []).map((b) => {
    const name = b.Name || '';
    const origin = originByName.get(name);
    return {
      name,
      creationDate: b.CreationDate?.toISOString() || origin?.creation_date || '',
      backend: origin ? toBackend(origin) : undefined,
      unavailable: origin?.unavailable || undefined,
    };
  });
  // Union in buckets that the admin origins endpoint reports but S3 ListBuckets
  // did NOT return — these are config-declared buckets whose backend is
  // unreachable (503/throttle). We must SHOW them (flagged unavailable), never
  // drop them, so the operator sees the full roster + why one is dark.
  for (const o of origins?.buckets || []) {
    if (s3Names.has(o.name)) continue;
    if (!o.unavailable) continue; // only surface origin-only rows when they're flagged unavailable
    merged.push({
      name: o.name,
      creationDate: o.creation_date || '',
      backend: toBackend(o),
      unavailable: o.unavailable,
    });
  }
  merged.sort((a, b) => numericCompare(a.name, b.name));
  if (merged.some((b) => b.unavailable)) noteBackendTrouble();
  return merged;
}

/** One HeadBucket request by name: resolves when the server serves it, rejects with its failure. */
export async function probeBucket(name: string, signal?: AbortSignal): Promise<void> {
  await sendCommand(new HeadBucketCommand({ Bucket: name }), `Probe bucket ${name}`, signal, true);
}

export async function createBucket(
  name: string,
  backendName?: string,
  /** The bucket's own encryption block (and its confirmation), created in
   *  the same server write as the bucket. Needs `backendName`. */
  opts?: Parameters<typeof createBucketOnBackend>[2],
): Promise<void> {
  if (backendName) {
    // The admin route refuses an existing name itself (409).
    await createBucketOnBackend(name, backendName, opts);
    invalidateListBucketsCache();
    return;
  }
  // S3 CreateBucket answers 200 for a bucket the caller already owns (the
  // us-east-1 rule, and what the proxy does): the UI then said "created"
  // for a typo of an existing name (UX harvest C54). Ask first.
  const listed = await sendCommand<ListBucketsCommandOutput>(new ListBucketsCommand({}), 'List buckets');
  if ((listed.Buckets ?? []).some((b) => b.Name === name)) {
    throw new ApiError(`A bucket named ${name} already exists.`, 409, 'BucketAlreadyOwnedByYou', `A bucket named ${name} already exists.`);
  }
  await sendCommand(new CreateBucketCommand({ Bucket: name }), `Create bucket ${name}`);
  invalidateListBucketsCache();
}

/**
 * How many objects the bucket holds, counted up to `cap` in one
 * ListObjectsV2 page. `truncated` means "at least `cap`". Keep `cap` small:
 * the caller asks "is it empty" or "how many, roughly".
 */
export async function countBucketObjects(
  name: string,
  cap: number,
): Promise<{ count: number; truncated: boolean }> {
  const resp = await listPage({ Bucket: name, MaxKeys: cap }, `Count objects in bucket ${name}`);
  return { count: resp.KeyCount ?? resp.Contents?.length ?? 0, truncated: Boolean(resp.IsTruncated) };
}

export async function deleteBucket(name: string): Promise<void> {
  try {
    await sendCommand(
      new DeleteBucketCommand({ Bucket: name }),
      `Delete bucket ${name}`,
    );
  } finally {
    // Also after a refusal: a bucket that is gone must leave the list.
    invalidateListBucketsCache();
  }
}

