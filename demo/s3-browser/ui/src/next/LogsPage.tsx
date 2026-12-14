import { memo, useMemo, useState } from 'react';
import type { LogEntry } from '../adminApi';
import { useDebounced } from '../hooks/useDebounced';
import { BoxedGroup, EntryRow, SelectRow, SwitchRow } from '../kit/BoxedList';
import { Button } from '../kit/Button';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { StatusText } from '../kit/Status';
import { ListHead, LoadFailed } from './ListParts';
import { countText, emptyText, fieldText, LEVELS, levelTone, lineKey, LOGS_CAPTION, moduleOf, shownLines, streamText, type LevelChoice } from './logsView';
import { useLogTail } from './useLogTail';

const FILTER_DEBOUNCE_MS = 300;

/** Settings › System Logs: the recent log lines of this instance, with filters and a live stream. Read-only. */
export function LogsView({ onSessionExpired }: { onSessionExpired: () => void }) {
  const [level, setLevel] = useState<LevelChoice>('all');
  const [module, setModule] = useState('');
  const [search, setSearch] = useState('');
  const [follow, setFollow] = useState(false);
  const [wrap, setWrap] = useState(false);
  const target = useDebounced(module.trim(), FILTER_DEBOUNCE_MS);
  const q = useDebounced(search.trim(), FILTER_DEBOUNCE_MS);
  const filters = useMemo(() => ({ level: level === 'all' ? undefined : level, target: target || undefined, q: q || undefined }), [level, target, q]);
  const tail = useLogTail(filters, follow, setFollow, onSessionExpired);
  const lines = shownLines(tail.state);
  const note = streamText(tail.stream);
  const clear = () => {
    setLevel('all');
    setModule('');
    setSearch('');
  };

  let content;
  if (!tail.state.loaded && tail.error) content = <LoadFailed title="The Log Cannot Be Loaded" error={tail.error} onRetry={() => void tail.refresh()} />;
  else if (!tail.state.loaded) content = <LoadingState label="Loading the log" />;
  else if (lines.length === 0) {
    const empty = emptyText(level, target, q);
    content = <Placeholder icon={level === 'all' && !target && !q ? 'empty' : 'search'} title={empty.title} description={empty.description} action={empty.title === 'No Lines Match' ? <Button onPress={clear}>Clear Filters</Button> : undefined} />;
  } else {
    content = (
      <>
        <LogList lines={lines} wrap={wrap} />
        {countText(tail.state).map((t) => (
          <p key={t} className="next-caption next-caption--list">{t}</p>
        ))}
      </>
    );
  }

  return (
    <>
      <ListHead title="System Logs" path="diagnostics/logs" refreshing={tail.loading && tail.state.loaded} onRefresh={() => void tail.refresh()} />
      <div className="next-stack">
        <BoxedGroup caption={LOGS_CAPTION}>
          <SelectRow title="Level" subtitle="The lowest level shown" value={level} onChange={setLevel} options={LEVELS} />
          <EntryRow label="Module" mono value={module} onChange={setModule} placeholder="Part of the module name, case as written" />
          <EntryRow label="Search" value={search} onChange={setSearch} placeholder="Words in the message or the fields, any case" />
          <SwitchRow title="Follow" subtitle="Add lines as the proxy writes them, while this tab is in view" isSelected={follow} onChange={tail.setFollow} />
          <SwitchRow title="Wrap Lines" subtitle="Show every line in full, with its fields" isSelected={wrap} onChange={setWrap} />
        </BoxedGroup>
        {/* Mounted while empty: a live region speaks only changes that happen after it is in the page. */}
        <p className={note ? 'next-caption next-caption--list' : 'kit-sr-only'} role="status" aria-label="Live stream">
          {note && (tail.stream === 'stopped' || tail.stream === 'broken' ? <StatusText tone="warn">{note}</StatusText> : note)}
        </p>
        {tail.state.loaded && tail.error != null && (
          <p className="next-caption next-caption--list" role="alert">
            <StatusText tone="bad">The last refresh failed: these lines can be old</StatusText>
          </p>
        )}
        {content}
      </div>
    </>
  );
}

/** The lines as text, newest first; a line opens to show its full message and fields. */
function LogList({ lines, wrap }: { lines: LogEntry[]; wrap: boolean }) {
  // Two lines can be equal in every field: the count of the earlier ones tells them apart.
  const seen = new Map<string, number>();
  return (
    <ol className={wrap ? 'next-log next-log--wrap' : 'next-log'} aria-label="Log lines">
      {lines.map((e) => {
        const k = lineKey(e);
        const n = seen.get(k) ?? 0;
        seen.set(k, n + 1);
        return <LogLine key={`${k}\u0000${n}`} e={e} open={wrap} />;
      })}
    </ol>
  );
}

// Memoized: a new line renders one row, not every row of the list.
const LogLine = memo(function LogLine({ e, open }: { e: LogEntry; open: boolean }) {
  const fields = Object.entries(e.fields ?? {});
  const when = new Date(e.ts);
  const time = Number.isNaN(when.getTime()) ? e.ts : when.toLocaleTimeString(undefined, { hour12: false });
  const summary = (
    <>
      <span className="next-log__level">
        <StatusText tone={levelTone(e.level)}>{e.level}</StatusText>
      </span>
      <span className="next-quiet kit-mono next-log__time" title={Number.isNaN(when.getTime()) ? e.ts : when.toLocaleString()}>{time}</span>
      <span className="next-quiet kit-mono next-log__module">{moduleOf(e.target)}</span>
      {/* <bdi>: a direction mark in the message or a field cannot reorder the rest of the line. */}
      <span className="kit-mono next-log__message">
        <bdi>{e.message}</bdi>
        {!open &&
          fields.map(([k, v]) => (
            <span key={k} className="next-quiet">
              {' '}
              <bdi>{`${k}=${fieldText(v)}`}</bdi>
            </span>
          ))}
      </span>
    </>
  );
  const body = (
    <div className="next-log__body kit-mono">
      {!open && (
        <span className="next-log__full">
          <bdi>{e.message}</bdi>
        </span>
      )}
      {fields.map(([k, v]) => (
        <span key={k} className="next-quiet next-log__field">
          <bdi>{`${k}=${fieldText(v)}`}</bdi>
        </span>
      ))}
    </div>
  );
  if (open) {
    return (
      <li className="next-log__line">
        <div className="next-log__summary">{summary}</div>
        {fields.length > 0 && body}
      </li>
    );
  }
  return (
    <li className="next-log__line">
      <details>
        <summary className="next-log__summary">{summary}</summary>
        {body}
      </details>
    </li>
  );
});
