/**
 * The members of the "gone" class: every admin entity that a UI can act on, in both interfaces. Each member
 * names the test file and the title of the test that proves the three rules: the sentence, the dialog
 * closes, the dependent rows drop. A new entity (or a title that was renamed) fails here.
 */
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { expect, test } from 'vitest';
import { ADMIN_ENTITY_NOUN, type AdminEntity } from '../adminFailure';

type Proof = { file: string; title: string } | { none: string };
const at = (file: string, title: string): Proof => ({ file, title });

const MEMBERS: Record<AdminEntity, { next: Proof; classic: Proof }> = {
  user: {
    next: at('goneDialogs.test.tsx', 'R20-1 next Users: Delete User'),
    classic: at('adminFailureUi.test.tsx', 'R17-A classic: Save on a user deleted elsewhere'),
  },
  group: {
    next: at('groupsNext.test.tsx', 'Delete Group of a group that another admin deleted'),
    classic: at('GroupsPanel.edit.test.tsx', 'R18-4 classic: Save on a group deleted elsewhere'),
  },
  provider: {
    next: at('externalAuthNext.test.tsx', 'Delete of a provider that another admin deleted'),
    classic: at('goneDialogs.test.tsx', 'R20-2 classic Providers'),
  },
  mapping_rule: {
    next: at('externalAuthNext.test.tsx', 'a provider and a rule that another admin deleted'),
    classic: at('AuthenticationPanel.addRuleDraft.test.tsx', 'R18-4 classic: Save rules on a rule deleted elsewhere'),
  },
  external_identity: {
    next: { none: 'no action on an external identity: the page only lists them' },
    classic: { none: 'no action on an external identity: the panel only lists them' },
  },
  session: {
    next: at('logPagesNext.test.tsx', 'Sign Out of a session that ended elsewhere'),
    classic: at('goneDialogs.test.tsx', 'R20-7 classic Sessions'),
  },
  backend: {
    next: at('backendsPage.test.tsx', 'Remove of a backend that another admin removed'),
    classic: at('goneDialogs.test.tsx', 'R20 classic Backends'),
  },
  bucket: {
    next: at('bucketsNext.test.tsx', 'Delete Bucket of a bucket that another client deleted'),
    classic: at('Sidebar.bucketGone.test.tsx', 'Delete of a bucket that is already gone'),
  },
  job: {
    next: at('goneDialogs.test.tsx', 'R20-1 next Jobs'),
    classic: at('goneDialogs.test.tsx', 'R20-1 classic Jobs'),
  },
  rule: {
    next: at('rulesNext.test.tsx', 'Run Now of a rule that another admin deleted'),
    classic: at('RulesPanel.runNowGone.test.tsx', 'Run Now of a deleted rule'),
  },
  event: {
    next: at('logPagesNext.test.tsx', 'Requeue of an event that was deleted elsewhere'),
    classic: at('EventOutboxPanel.test.tsx', 'Requeue of an event that was deleted elsewhere'),
  },
  destination: {
    next: at('deliveryNext.test.tsx', 'Send Test Event of a destination that another admin removed'),
    classic: at('WebhookDeliveryPanel.validation.test.tsx', 'Send test event of a destination that another admin removed'),
  },
  held_row: {
    next: at('heldRows.test.tsx', 'next: Discard of a row that is gone closes the confirm'),
    classic: at('heldRows.test.tsx', 'classic: a row that is gone toasts and leaves no error'),
  },
};

function readIf(path: string): string | null {
  try {
    return readFileSync(path, 'utf8');
  } catch {
    return null;
  }
}

const here = dirname(fileURLToPath(import.meta.url));

test('every admin entity has a proof in both interfaces, or a stated reason that it has no action', () => {
  expect(Object.keys(MEMBERS).sort()).toEqual(Object.keys(ADMIN_ENTITY_NOUN).sort());
  const problems: string[] = [];
  for (const [entity, ui] of Object.entries(MEMBERS)) {
    for (const [which, proof] of Object.entries(ui)) {
      if ('none' in proof) {
        if (proof.none.length < 20) problems.push(`${entity} ${which}: the reason is too short`);
        continue;
      }
      const text = readIf(join(here, proof.file));
      if (text === null) {
        problems.push(`${entity} ${which}: ${proof.file} does not exist`);
        continue;
      }
      if (!text.includes(proof.title)) problems.push(`${entity} ${which}: no test titled "${proof.title}" in ${proof.file}`);
    }
  }
  expect(problems).toEqual([]);
});
