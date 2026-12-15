import { readFileSync } from 'node:fs';
import { expect, test } from 'vitest';
import { ACTION_HELP, MESSAGE_HELP, MESSAGE_MAX_CHARS, SOURCE_IPS_HELP, SOURCE_IPS_MAX } from '../components/admissionTexts';
import { admissionBlockSchema } from '../schemas/admissionSchema';
import { citeProblems, fact } from '../test/serverFacts';

/** The server facts of the texts of the admission rule form. */
const FACTS = {
  sourceCap: fact('a rule with more than 4096 source addresses is refused', ['admission/spec.rs', 'const MAX_SOURCE_IP_LIST: usize = 4096;'], ['admission/spec.rs', 'if list.len() > MAX_SOURCE_IP_LIST {']),
  noMessageLimit: fact('the reject message is not checked: only the status is', ['admission/spec.rs', 'ActionSpec::Tagged(TaggedAction::Reject { status, message: _ }) => {']),
  grant: fact('an allow-anonymous decision grants a read of the named object or a listing of the named bucket and prefix, for GET and HEAD of a bucket; no write', ['admission/grant.rs', 'if !matches!(req.method, "GET" | "HEAD") || req.bucket.is_empty() {'], ['admission/grant.rs', 'Some(key) => AnonymousGrant::Read {']),
};

test('the facts of the texts hold', () => {
  expect(citeProblems(FACTS)).toEqual([]);
});

const read = (f: string) => readFileSync(new URL(`../components/${f}`, import.meta.url), 'utf8');

test(`the source list says the cap that the proxy sets (${FACTS.sourceCap.says})`, () => {
  expect(SOURCE_IPS_MAX).toBe(4096);
  expect(SOURCE_IPS_HELP).toContain('Up to 4096 entries');
  expect(read('AdmissionBlockEditorModal.tsx')).toContain('helpText={SOURCE_IPS_HELP}');
});

test(`the message limit is the form's, not the proxy's (${FACTS.noMessageLimit.says})`, () => {
  expect(MESSAGE_HELP).toContain('This form accepts up to 4096 characters');
  expect(MESSAGE_HELP).not.toMatch(/server|proxy sets/);
  expect(MESSAGE_MAX_CHARS).toBe(4096);
  expect(read('AdmissionBlockEditorModal.tsx')).toContain('helpText={MESSAGE_HELP}');
  const ok = (message: string) => admissionBlockSchema.safeParse({ name: 'r', match: {}, action: { type: 'reject', status: 503, message } }).success;
  expect(ok('x'.repeat(4096))).toBe(true);
  expect(ok('x'.repeat(4097))).toBe(false);
});

test(`allow-anonymous names what the anonymous user may do (${FACTS.grant.says})`, () => {
  expect(ACTION_HELP['allow-anonymous']).toContain('It grants no write');
  expect(ACTION_HELP['allow-anonymous']).toContain('a read of the object, or a listing of the bucket and prefix, that the request names');
  expect(read('AdmissionBlockEditorModal.tsx')).toContain('ACTION_HELP[kind]');
});
