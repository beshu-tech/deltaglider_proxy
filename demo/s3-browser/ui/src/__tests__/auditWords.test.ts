import { describe, expect, test } from 'vitest';
import { auditUser, auditTargetWords, NOT_SIGNED_IN } from '../auditWords';

describe('audit words', () => {
  test('an entry with no user reads "Not signed in", never a bare dash', () => {
    expect(auditUser({ user: '' })).toBe(NOT_SIGNED_IN);
    expect(NOT_SIGNED_IN).toBe('Not signed in');
    expect(auditUser({ user: 'dana' })).toBe('dana');
  });

  test('the reason of a refused request gets plain words; the raw reason stays in the second field', () => {
    const w = (action: string, target: string) => auditTargetWords({ action, target });
    expect(w('login_failed', 'missing_header')).toEqual({ text: 'No credentials sent', raw: 'missing_header' });
    expect(w('login_failed', 'invalid_presigned')?.text).toBe('Invalid presigned link');
    expect(w('login_failed', 'expired_presigned')?.text).toBe('Presigned link expired');
    expect(w('login_failed', 'invalid_access_key')?.text).toBe('Unknown access key');
    expect(w('login_failed', 'user_disabled')?.text).toBe('User is disabled');
    expect(w('login_failed', 'signature_rejected')?.text).toBe('Wrong signature');
    expect(w('replay_rejected', 'replay')?.text).toBe('Request sent twice');
  });

  test('a target that is no reason, or an action that carries no reason, stays as it is', () => {
    expect(auditTargetWords({ action: 'login_failed', target: 'bootstrap' })).toBeNull();
    expect(auditTargetWords({ action: 'login_failed', target: 'unknown-key:0123456789ab' })).toBeNull();
    expect(auditTargetWords({ action: 'create_user', target: 'missing_header' })).toBeNull();
  });
});
