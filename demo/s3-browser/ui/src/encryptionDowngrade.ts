// A refused change that turns encryption off: the server lists each subject, the UI says it in plain words. No React.

/** One downgrade that the server refused for lack of a confirmation. `subject` is the token that the confirm header carries. */
export interface EncryptionDowngrade {
  subject: string;
  kind: 'bucket' | 'backend' | 'default_route';
  name?: string;
  before: string;
}

/** What turns off, as one sentence with a final period. */
export function downgradeSentence(d: EncryptionDowngrade): string {
  if (d.kind === 'bucket') return `New objects in bucket ${d.name ?? d.subject} will be stored without encryption.`;
  if (d.kind === 'backend') return `New objects in every bucket on backend ${d.name ?? d.subject} that has no encryption of its own will be stored without encryption.`;
  return 'New objects in every bucket that no setting names will be stored without encryption.';
}

const KEEP = 'Objects that are stored now keep their encryption.';

/** The refusal as plain text, for a surface with no confirm control. */
export function downgradeText(list: EncryptionDowngrade[]): string {
  return `${list.map(downgradeSentence).join(' ')} ${KEEP}`;
}

/** A refusal body whose text is the plain sentences when the server listed downgrades: the raw text names a header and a CLI flag. */
export function withPlainDowngrades<T extends { error?: string; encryption_downgrades?: EncryptionDowngrade[] }>(body: T): T {
  const list = body.encryption_downgrades;
  return Array.isArray(list) && list.length > 0 ? { ...body, error: downgradeText(list) } : body;
}
