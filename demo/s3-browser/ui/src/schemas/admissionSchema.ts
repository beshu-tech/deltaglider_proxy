/**
 * Client-side Zod schema for an operator-authored `AdmissionBlock`.
 *
 * Mirrors the server's `AdmissionBlockSpec` validator (see
 * `src/admission/spec.rs`). The client catches the cheap typos
 * (format, length, charset) and the server stays the final gate —
 * the client never ships a block that would surface server-side with
 * a warning-only response.
 *
 * ## Server rules we duplicate here
 *
 *   * `name`: 1-128 chars, `[A-Za-z0-9_:.-]`, NOT starting with the
 *     reserved `public-prefix:` prefix (which is reserved for
 *     synthesised blocks).
 *   * `match.method[]`: uppercase HTTP verbs.
 *   * `match.source_ip_list` cap: SOURCE_IPS_MAX entries (spec.rs MAX_SOURCE_IP_LIST).
 *   * `match.path_glob`: must compile (server checks this with the
 *     `glob` crate; we accept any non-empty string and trust the
 *     server's compile check to catch invalid globs).
 *   * `action.reject.status`: 400-599.
 *   * `action.reject.message`: optional. The server sets no limit; the form
 *     allows MESSAGE_MAX_CHARS characters.
 *
 * The schema type is what `react-hook-form` binds to. The submit
 * path converts this back to the server's `AdmissionBlock` shape
 * (which matches exactly).
 */
import { z } from 'zod';
import { MESSAGE_MAX_CHARS, SOURCE_IPS_MAX } from '../components/admissionTexts';

export const METHODS = [
  'GET',
  'HEAD',
  'PUT',
  'POST',
  'DELETE',
  'PATCH',
  'OPTIONS',
] as const;

const RESERVED_NAME_PREFIX = 'public-prefix:';
const NAME_PATTERN = /^[A-Za-z0-9_:.-]+$/;

const admissionMatchSchema = z
  .object({
    method: z.array(z.enum(METHODS)).optional(),
    source_ip_list: z
      .array(z.string().trim().min(1, 'Remove the empty source IP entry.').max(64))
      .max(SOURCE_IPS_MAX, `Enter at most ${SOURCE_IPS_MAX} source IPs.`)
      .optional(),
    bucket: z
      .string()
      .trim()
      .min(1, 'Enter a bucket name.')
      .max(128)
      .optional(),
    path_glob: z
      .string()
      .trim()
      .min(1, 'Enter a path pattern.')
      .max(1024)
      .optional(),
    authenticated: z.boolean().optional(),
  });

const admissionRejectSchema = z.object({
  type: z.literal('reject'),
  status: z
    .number()
    .int()
    .min(400, 'Use a status code from 400 to 599.')
    .max(599, 'Use a status code from 400 to 599.'),
  message: z.string().max(MESSAGE_MAX_CHARS).optional(),
});

/**
 * Matching the server's `Action` enum. Simple-string actions
 * (`allow-anonymous`, `deny`, `continue`) stay strings; reject is
 * the only structured variant.
 */
const admissionActionSchema = z.union([
  z.literal('allow-anonymous'),
  z.literal('deny'),
  z.literal('continue'),
  admissionRejectSchema,
]);

export const admissionBlockSchema = z.object({
  name: z
    .string()
    .trim()
    .min(1, 'Enter a name.')
    .max(128, 'Use 128 characters or fewer.')
    .regex(NAME_PATTERN, 'Use letters, digits and _ : . - only.')
    .refine((n) => !n.startsWith(RESERVED_NAME_PREFIX), {
      message:
        'Names starting with "public-prefix:" are reserved for public-access rules.',
    }),
  match: admissionMatchSchema,
  action: admissionActionSchema,
}).refine((b) => !(b.action === 'allow-anonymous' && b.match.authenticated === true), {
  // spec.rs validate: admission runs before the signature check.
  message:
    'Allow without credentials cannot be for signed requests only: the proxy does not check the signature of a request that this action admits.',
  path: ['match', 'authenticated'],
});

export type AdmissionBlockForm = z.infer<typeof admissionBlockSchema>;

/**
 * Narrow an `AdmissionBlock['action']` to its discriminant kind.
 *
 * Simple-string actions (`allow-anonymous`, `deny`, `continue`)
 * stay strings; the only structured variant is Reject. Centralised
 * here (rather than in each component that renders an action badge
 * / radio) so UIs and schemas agree on the kind set. Accepts
 * `unknown` to tolerate round-tripped payloads whose shape is
 * assumed but not proved — returns the narrow kind when the input
 * matches, falls through to `reject` otherwise (the only object-
 * shaped variant).
 */
export function actionKind(
  action: unknown
): 'allow-anonymous' | 'deny' | 'reject' | 'continue' {
  if (action === 'allow-anonymous' || action === 'deny' || action === 'continue') {
    return action;
  }
  return 'reject';
}

/** The text of a deny or reject rule that has no condition. */
export const REFUSES_EVERY_REQUEST =
  'A rule that denies or rejects requests needs a condition. With none, it refuses every S3 request. To refuse every request on purpose, set the key pattern to **';

/** True for a deny or reject rule with no condition: it would refuse every S3 request. */
export function refusesWithoutCondition(
  match: { method?: unknown[]; source_ip_list?: unknown[]; bucket?: string; path_glob?: string; authenticated?: boolean },
  action: unknown,
): boolean {
  const kind = actionKind(action);
  if (kind !== 'deny' && kind !== 'reject') return false;
  return !(match.method?.length || match.source_ip_list?.length || match.bucket?.trim() || match.path_glob?.trim() || match.authenticated !== undefined);
}
