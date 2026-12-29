/**
 * THE name rule of authentication providers and backends, the same as the
 * server's (`name_error` in src/names.rs): 1 to 64 characters, each a letter,
 * a digit, `.`, `-` or `_`, and not `.` or `..`. The server refuses a name
 * outside it with 400; the forms check it first so the error shows on the field.
 */
const CONFIG_NAME_MAX_LEN = 64;

const CONFIG_NAME_CHARS = /^[A-Za-z0-9_.-]*$/;

export const CONFIG_NAME_HELP = 'Letters, digits, dots, dashes and underscores only. No spaces. Up to 64 characters.';

/** What the server's refusal sentence calls the name. */
export type ConfigNameKind = 'authentication provider' | 'backend';

/** The sentence that says why `name` is not a valid provider or backend name, or null. */
export function configNameError(name: string): string | null {
  if (name.trim() === '') return 'Enter a name.';
  if ([...name].length > CONFIG_NAME_MAX_LEN) return `Use ${CONFIG_NAME_MAX_LEN} characters or fewer.`;
  if (!CONFIG_NAME_CHARS.test(name)) {
    return /\s/.test(name)
      ? 'Remove the spaces. Use letters, digits, dots, dashes and underscores only.'
      : 'Use letters, digits, dots, dashes and underscores only.';
  }
  if (name === '.' || name === '..') return 'A name cannot be one dot (.) or two dots (..).';
  return null;
}

/** The server's refusal of a `kind` name, from the sentence on, or null when `text` is another error. */
export function serverConfigNameText(kind: ConfigNameKind, text: string | null | undefined): string | null {
  const at = text?.indexOf(`The ${kind} name `) ?? -1;
  return text && at >= 0 ? text.slice(at) : null;
}
