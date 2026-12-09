// Jobs QA lc #19: an exclude glob read like the only guard of the config-sync
// prefix. One predicate (is_user_object_key in src/storage/listing_facts.rs)
// keeps every rule off the proxy's own keys, and the help text says so.
import { readFileSync } from 'node:fs';
import { expect, test } from 'vitest';

test('the exclude-globs help says the proxy never acts on its own keys', () => {
  const src = readFileSync(new URL('../components/LifecycleRuleFields.tsx', import.meta.url), 'utf8');
  expect(src).toMatch(/never acts on its own files below \.deltaglider\/ and \.dg\/, whatever the globs say/);
  const facts = readFileSync(new URL('../../../../../src/storage/listing_facts.rs', import.meta.url), 'utf8');
  expect(facts).toMatch(/pub const CONFIG_SYNC_DIR: &str = "\.deltaglider";/);
  expect(facts).toMatch(/!segments\.any\(\|s\| s == CONFIG_SYNC_DIR\)/);
});
