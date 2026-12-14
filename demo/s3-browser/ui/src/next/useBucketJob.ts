import { useEffect, useRef } from 'react';
import { useJobs } from '../queries/jobs';
import { bucketJobs } from './bucketJobsView';

/** The bucket's active job and its newest ended one; `onEnded` runs when the active job ends (the bucket may be elsewhere now). */
export function useBucketJob(name: string, onEnded: () => void) {
  const jobs = useJobs();
  const found = bucketJobs(jobs.data?.jobs ?? [], name);
  const activeId = found.active?.id ?? null;
  const was = useRef<string | null>(null);
  const ended = useRef(onEnded);
  ended.current = onEnded;
  useEffect(() => {
    if (was.current && was.current !== activeId) ended.current();
    was.current = activeId;
  }, [activeId]);
  return { ...found, loaded: Boolean(jobs.data) };
}
