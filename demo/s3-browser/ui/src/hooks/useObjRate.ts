import { useEffect, useRef, useState } from 'react';
import { computeRate } from '../jobsView';
import { displayRate } from '../components/jobs/verifyView';

/**
 * Smoothed objects/sec from the live `scanned` count. Resets when the scan
 * stops, restarts or enters a new phase (scanned drops or goes undefined).
 * A one-second clock lets the shown rate decay while the count stands still
 * (`displayRate`), so a stalled audit does not show its old speed.
 */
export function useObjRate(scanned: number | undefined): string {
  const prev = useRef<{ scanned: number; ts: number; rate: number | null }>({
    scanned: 0,
    ts: 0,
    rate: null,
  });
  const [sample, setSample] = useState<{ rate: number | null; lastForward: number | null }>({
    rate: null,
    lastForward: null,
  });
  const [now, setNow] = useState(() => Date.now());

  useEffect(() => {
    const id = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, []);

  useEffect(() => {
    if (scanned == null) {
      prev.current = { scanned: 0, ts: 0, rate: null };
      setSample({ rate: null, lastForward: null });
      return;
    }
    const t = Date.now();
    const p = prev.current;
    if (scanned < p.scanned || p.ts === 0) {
      // fresh scan, new phase, or first sample — seed, no rate yet
      prev.current = { scanned, ts: t, rate: null };
      setSample({ rate: null, lastForward: t });
      return;
    }
    if (scanned === p.scanned) return;
    const next = computeRate(p.rate, p.scanned, p.ts, scanned, t);
    prev.current = { scanned, ts: t, rate: next };
    setSample({ rate: next, lastForward: t });
  }, [scanned]);

  return displayRate(sample.rate, sample.lastForward, now);
}
