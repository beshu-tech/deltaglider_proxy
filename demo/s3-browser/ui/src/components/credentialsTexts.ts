// What the classic Credentials page says about S3 signing: the words of the new page (next/credentialsView.ts), as an Alert.
import { signingState, type S3Facts } from '../next/credentialsView';

/** Help of the bootstrap access key ID. */
export const KEY_HELP = 'S3 clients sign with this key only while no IAM user exists.';

/** The Alert above the mode: the signing rule of the server for these facts. */
export function signingAlert(s: S3Facts): { type: 'success' | 'warning' | 'error'; title: string } {
  const sign = signingState(s);
  return { type: sign.tone === 'ok' ? 'success' : sign.tone === 'warn' ? 'warning' : 'error', title: `${sign.below}.` };
}
