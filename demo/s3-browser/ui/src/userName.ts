/**
 * THE IAM name rule for user AND group names, the same as the server's
 * (`iam_name_error` in src/api/admin/users.rs): 1 to 64 characters, each a
 * letter, a digit or one of `+ = , . @ _ -` (the AWS IAM user-name set), and
 * not `.` or `..`. The server refuses a name outside it with 400; the forms
 * check it first so the error shows on the field.
 */
const IAM_NAME_MAX_LEN = 64;

const IAM_NAME_CHARS = /^[A-Za-z0-9+=,.@_-]*$/;

export const IAM_NAME_HELP = 'Letters, digits and + = , . @ _ - only. No spaces. Up to 64 characters.';

/** The sentence that says why `name` is not a valid user or group name, or null. */
export function iamNameError(name: string): string | null {
  if (name.trim() === '') return 'Enter a name.';
  if (name.startsWith('$')) return 'A name cannot start with $.';
  if ([...name].length > IAM_NAME_MAX_LEN) return `Use ${IAM_NAME_MAX_LEN} characters or fewer.`;
  if (!IAM_NAME_CHARS.test(name)) {
    return /\s/.test(name)
      ? 'Remove the spaces. Use letters, digits and + = , . @ _ - only.'
      : 'Use letters, digits and + = , . @ _ - only.';
  }
  if (name === '.' || name === '..') return 'A name cannot be . or ..';
  return null;
}

/**
 * The first free valid `<name>-copy`, `<name>-copy2`, …: characters outside the name set become `-`,
 * and the source part is cut so the whole name fits 64 characters.
 */
export function suggestCopyName(source: string, existing: readonly string[]): string {
  const taken = new Set(existing);
  const base = [...source].map((c) => (IAM_NAME_CHARS.test(c) ? c : '-')).join('').replace(/^\$/, '-');
  const name = (suffix: string) => `${[...base].slice(0, IAM_NAME_MAX_LEN - suffix.length).join('')}${suffix}`;
  let n = name('-copy');
  for (let i = 2; taken.has(n); i += 1) n = name(`-copy${i}`);
  return n;
}

/** What Duplicate User gives the copy, in both UIs (no final stop). */
export const DUPLICATE_USER_NOTE =
  'The copy is a local user with new credentials, the same permission rules and the groups that an admin gave. Groups from a mapping rule do not copy';

/** Why a copy cannot take `name`, or null: the rule of both UIs' Duplicate dialogs. */
export function cloneNameProblem(name: string, noun: 'user' | 'group', existing: readonly string[]): string | null {
  return iamNameError(name) ?? (existing.includes(name) ? `A ${noun} named ${name} exists. Choose another name.` : null);
}

/**
 * The server's name refusal as a field sentence, or null when it is another error: a 400 ("user name …" /
 * "group name …") or a 409 that says a name of this kind exists.
 */
export function serverNameErrorText(kind: 'user' | 'group', status: number | undefined, detail: string): string | null {
  if (status === 409) {
    const sentence = detail.replace(/\.$/, '');
    return sentence === `A ${kind} with this name exists` ? sentence : null;
  }
  if (status !== 400 || !detail.toLowerCase().startsWith(`${kind} name `)) return null;
  return `${detail.charAt(0).toUpperCase()}${detail.slice(1)}.`;
}
