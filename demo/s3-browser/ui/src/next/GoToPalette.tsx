import { useCallback, useMemo, useState } from 'react';
import { Palette } from '../kit/Palette';
import { parseSort, toObjectsUrl } from '../objectsUrl';
import { buildBrowserUrl } from '../urlState';
import { goToCount, goToItems, goToRecents, goToSections } from './goTo';
import { useBucketList } from './useBucketList';

/** Go To…: buckets, settings pages and recent places by name. Mounted only while open. */
export default function GoToPalette({ canAdmin, includeOrigins, onClose }: {
  canAdmin: boolean;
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
  const items = useMemo(() => goToItems({ buckets: buckets ?? [], canAdmin, objectsHref }), [buckets, canAdmin, objectsHref]);
  const sections = goToSections(query, items, recentIds);
  const q = query.trim();
  const empty = buckets === null && !error ? 'Loading…' : q ? `No bucket or page has “${q}” in its name` : (error ?? 'No places to go to');
  return (
    <Palette
      label="Go To"
      placeholder="Go to a bucket or a page…"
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
