import { useSyncExternalStore } from 'react';
import { isProxyDown, subscribeProxyDown } from './proxyReach';

/** True while the proxy does not answer: requests of this page fail and a probe fails too. */
export function useProxyDown(): boolean {
  return useSyncExternalStore(subscribeProxyDown, isProxyDown, () => false);
}
