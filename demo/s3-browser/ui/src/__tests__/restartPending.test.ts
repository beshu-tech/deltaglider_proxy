import { expect, test } from 'vitest';
import { restartPendingText } from '../restartPending';

test('R25-6: the text names each pending setting; none gives no text', () => {
  expect(restartPendingText(undefined)).toBeNull();
  expect(restartPendingText([])).toBeNull();
  expect(restartPendingText(['listen_addr'])).toBe('A restart is pending. The proxy still runs with the old value of listen_addr. The saved value is live after a restart');
  expect(restartPendingText(['listen_addr', 'tls', 'config_sync_bucket'])).toContain('listen_addr, tls and config_sync_bucket');
});
