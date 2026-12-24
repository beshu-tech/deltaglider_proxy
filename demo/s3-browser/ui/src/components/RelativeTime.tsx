import type { CSSProperties } from 'react';
import { relativeTime } from '../utils';
import { formatDateTime } from '../dateTime';
import { tickPeriodMs, useNow } from '../hooks/useNow';

type When = Date | string | number | null | undefined;

/** A relative time ("3h ago") with its absolute time on hover (native title: AntD tooltips are off). `at` is a Date, an ISO string or epoch MILLISECONDS; "—" for none. The text moves between polls unless `now` is given. */
export function RelativeTime({ at, now, future, className, style }: { at: When; now?: Date | number; future?: boolean; className?: string; style?: CSSProperties }) {
  const t = at == null ? NaN : new Date(at).getTime();
  const tick = useNow(tickPeriodMs(Number.isNaN(t) ? 3600 : (Date.now() - t) / 1000));
  if (Number.isNaN(t)) return <span className={className} style={style}>—</span>;
  return <span className={className} style={style} title={formatDateTime(t)}>{relativeTime(t, { now: now ?? tick, future })}</span>;
}

/** The same for Unix SECONDS, as the job and run records carry them. */
export function RelativeSeconds({ ts, ...rest }: { ts?: number | null; now?: Date | number; future?: boolean; className?: string; style?: CSSProperties }) {
  return <RelativeTime at={ts ? ts * 1000 : null} {...rest} />;
}
