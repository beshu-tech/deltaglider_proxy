import type { IamMode } from './adminApi';

export type IamSourceNote =
  | { kind: 'load-error'; text: string }
  | { kind: 'declarative'; text: string; chip: string }
  | { kind: 'gui'; text: string; linkLabel: string; chip: string };

const capitalise = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);

/** Where the users, groups or providers live (database or YAML). Null while the mode is still loading. */
export function iamSourceNote(iamMode: IamMode | undefined, loadError: string | undefined, resource: string): IamSourceNote | null {
  if (loadError) return { kind: 'load-error', text: `Read-only: the proxy could not load the IAM mode, so editing ${resource} is off until it loads. ${loadError}` };
  if (!iamMode) return null;
  if (iamMode === 'declarative') {
    return { kind: 'declarative', text: `Read-only: your YAML config owns ${resource}. Edit it and apply it to make changes.`, chip: 'access.iam_mode: declarative' };
  }
  return {
    kind: 'gui',
    text: `${capitalise(resource)} live in the encrypted database, not YAML. To export them, download a backup on the`,
    linkLabel: 'System page',
    chip: 'access.iam_mode: gui',
  };
}
