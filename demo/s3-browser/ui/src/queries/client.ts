import { QueryClient } from '@tanstack/react-query';
import { ApiError } from '../errorHandling';
import { linkHeldRowsToIamLists } from './heldRows';

/** One more try for a failed read, except for a config database that is busy or locked: the proxy already waited for the lock. */
export function shouldRetryQuery(failures: number, error: unknown): boolean {
  if (error instanceof ApiError && (error.code === 'config_db_busy' || error.code === 'config_db_locked')) return false;
  return failures < 1;
}

// Single process-wide query client. Defaults are tuned for an internal
// admin tool: no refetch on window focus and no polling in a background
// tab (the explicit pollers resume when the tab shows again), and stale
// time is short so mutations consistently invalidate within the session.
//
// Per-query overrides (longer staleTime, polling intervals) live on
// the query definitions in src/queries/. Code outside React (s3client's
// listBuckets) reads shared queries through it too.
export const queryClient = new QueryClient({
  defaultOptions: {
    queries: {
      staleTime: 5_000, // 5s: deduplicate concurrent reads from sibling panels
      // No focus-refetch burst: every alt-tab back used to re-fire ALL active
      // queries (origins, usage, jobs, mounted panel reads). Live data is
      // covered by explicit pollers; static admin reads refresh on navigation.
      refetchOnWindowFocus: false,
      // A backgrounded tab does NOT keep firing refetchInterval pollers (jobs,
      // parity, maintenance) — they resume on return. Explicit so it can't
      // silently flip; a hidden tab shouldn't hammer the admin API every 2s.
      refetchIntervalInBackground: false,
      retry: shouldRetryQuery, // one retry; bigger N hides real backend issues
    },
    mutations: {
      retry: 0, // mutations are not idempotent in general
    },
  },
});

// Every IAM list write also refreshes the kept-aside list.
linkHeldRowsToIamLists(queryClient);
