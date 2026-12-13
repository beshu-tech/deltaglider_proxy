import { useCallback, useMemo, useState } from 'react';
import { ApiError, isSessionExpired } from '../errorHandling';
import { Palette } from '../kit/Palette';
import { useBackends } from '../queries/backends';
import { useUsers } from '../queries/users';
import { parseSort, toObjectsUrl } from '../objectsUrl';
import { buildBrowserUrl } from '../urlState';
import { goToCount, goToItems, goToRecents, goToSections } from './goTo';
import { useBucketList } from './useBucketList';

// An ended session or a refused admin route: only a sign-in cures it.
const refused = (e: unknown) => isSessionExpired(e) || (e instanceof ApiError && e.status === 403);

/** Go To…: buckets, settings pages, users, backends and recent places by name. Mounted only while open. */
export default function GoToPalette({ canAdmin, adminSession, includeOrigins, onClose }: {
  canAdmin: boolean;
  /** Users and backends are asked for only with an admin session. */
  adminSession: boolean;
  includeOrigins: boolean;
  onClose: () => void;
}) {
  const [query, setQuery] = useState('');
  const [recentIds, setRecentIds] = useState(goToRecents.load);
  const { buckets, error } = useBucketList(includeOrigins);
  const objectsHref = useCallback(
    (bucket: string, prefix: string) => toObjectsUrl(buildBrowserUrl({ bucket, prefix }), parseSort(window.location.search)),
    [],
  );
  const admin = canAdmin && adminSession;
  const users = useUsers({ enabled: admin });
  const backends = useBackends({ enabled: admin });
  const adminSignIn = admin && (refused(users.error) || refused(backends.error));
  const items = useMemo(
    () => goToItems({ buckets: buckets ?? [], canAdmin, users: users.data, backends: backends.data?.backends, adminSignIn, objectsHref }),
    [buckets, canAdmin, users.data, backends.data, adminSignIn, objectsHref],
  );
  const sections = goToSections(query, items, recentIds);
  const q = query.trim();
  const empty = buckets === null && !error ? 'Loading…' : q ? `No bucket or page has “${q}” in its name` : (error ?? 'No places to go to');
  return (
    <Palette
      label="Go To"
      placeholder={admin ? 'Bucket, page, user or backend…' : 'Bucket or page…'}
      query={query}
      onQueryChange={setQuery}
      sections={sections}
      status={goToCount(sections)}
      empty={empty}
      onOpen={(item) => {
        setRecentIds(goToRecents.push(item.key.replace(/^recent:/, '')));
        onClose();
      }}
      onClose={onClose}
    />
  );
}
