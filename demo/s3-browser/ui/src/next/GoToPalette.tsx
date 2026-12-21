import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import type { WhoamiResponse } from '../adminApi';
import { searchBlock } from '../browserCapabilities';
import { ApiError, isSessionExpired } from '../errorHandling';
import { Palette } from '../kit/Palette';
import { useBackends } from '../queries/backends';
import { useGroups } from '../queries/groups';
import { useUsers } from '../queries/users';
import { parseSort, toObjectsUrl } from '../objectsUrl';
import { listCommonPrefixes } from '../s3client';
import { isNextSearch } from '../nextUi';
import { buildBrowserUrl, parseBrowserLocation, parseViewLocation } from '../urlState';
import { failureText } from './errorText';
import { goToCount, goToItems, goToRecents, goToSections, parsePathQuery, pathFolders, pathItem, searchItem } from './goTo';
import { requestSearchStart, withSearchView } from './searchView';
import { useBucketList } from './useBucketList';

// An ended session or a refused admin route: only a sign-in cures it.
const refused = (e: unknown) => isSessionExpired(e) || (e instanceof ApiError && e.status === 403);

/** The child folders of `bucket/prefix`, listed once per path; a late answer for an older path is dropped. */
function useChildFolders(bucket: string | null, prefix: string) {
  const [listed, setListed] = useState<{ where: string; children?: string[]; error?: string } | null>(null);
  const latest = useRef(0);
  const where = bucket === null ? null : `${bucket}/${prefix}`;
  useEffect(() => {
    if (bucket === null) return;
    const run = ++latest.current;
    const at = `${bucket}/${prefix}`;
    listCommonPrefixes(bucket, prefix).then(
      (children) => run === latest.current && setListed({ where: at, children }),
      (e: unknown) => run === latest.current && setListed({ where: at, error: failureText(e, 'The folders cannot be listed.') }),
    );
  }, [bucket, prefix]);
  return listed && listed.where === where ? listed : null;
}

/** The bucket and folder of the Objects screen on screen; null on any other screen. */
function folderOnScreen(): { bucket: string; prefix: string } | null {
  const { pathname, search } = window.location;
  if (!isNextSearch(search) || parseViewLocation(pathname).view !== 'browser') return null;
  const { bucket, prefix } = parseBrowserLocation(pathname, search);
  return bucket ? { bucket, prefix } : null;
}

/** Go To…: buckets, folder paths, settings pages, users, backends and recent places by name. Mounted only while open. */
export default function GoToPalette({ canAdmin, adminSession, includeOrigins, identity = null, onClose }: {
  canAdmin: boolean;
  /** Users and backends are asked for only with an admin session. */
  adminSession: boolean;
  includeOrigins: boolean;
  /** Who asks: Search Bucket… needs the right to list the folder on screen. */
  identity?: WhoamiResponse | null;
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
  const groups = useGroups({ enabled: admin });
  const backends = useBackends({ enabled: admin });
  const adminSignIn = admin && (refused(users.error) || refused(groups.error) || refused(backends.error));
  const items = useMemo(
    () => goToItems({ buckets: buckets ?? [], canAdmin, users: users.data, groups: groups.data, backends: backends.data?.backends, adminSignIn, objectsHref }),
    [buckets, canAdmin, users.data, groups.data, backends.data, adminSignIn, objectsHref],
  );
  const names = useMemo(() => (buckets ?? []).map((b) => b.name), [buckets]);
  const path = parsePathQuery(query, names);
  const listed = useChildFolders(path?.bucket ?? null, path?.prefix ?? '');
  const folders = path ? pathFolders(path, listed?.children ?? [], objectsHref) : [];
  const recentPaths = recentIds.flatMap((id) => pathItem(id, objectsHref) ?? []);
  const [onScreen] = useState(folderOnScreen);
  const searchHref = useCallback(
    (bucket: string, prefix: string, text: string) => withSearchView(objectsHref(bucket, prefix), text),
    [objectsHref],
  );
  // A bucket the account cannot see, or cannot list, has no search.
  const searchable = onScreen && (buckets ?? []).some((b) => b.name === onScreen.bucket) && searchBlock(identity, onScreen.bucket, onScreen.prefix) === null;
  const search = searchItem(searchable ? onScreen : null, query, searchHref);
  const sections = goToSections(query, [...items, ...recentPaths], recentIds, folders, search);
  const q = query.trim();
  const where = path && `${path.bucket}/${path.prefix}`;
  const empty = path
    ? (listed?.error ?? (listed ? `No folder in “${where}” has a name that starts with “${path.partial}”` : `Listing “${where}”…`))
    : buckets === null && !error
      ? 'Loading…'
      : q
        ? `No bucket or page has “${q}” in its name`
        : (error ?? 'No places to go to');
  return (
    <Palette
      label="Go To"
      placeholder={admin ? 'Bucket, path, page, user, group, backend…' : 'Bucket, folder path or page…'}
      query={query}
      onQueryChange={setQuery}
      sections={sections}
      status={goToCount(sections)}
      empty={empty}
      onOpen={(item) => {
        // Enter on a search is the user's start; a search is not a place to remember.
        if (item.key.startsWith('search:') && onScreen && q) requestSearchStart(onScreen.bucket, onScreen.prefix, q);
        else setRecentIds(goToRecents.push(item.key.replace(/^recent:/, '')));
        onClose();
      }}
      onClose={onClose}
    />
  );
}
