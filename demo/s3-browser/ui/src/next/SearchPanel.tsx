import { useCallback, useEffect, useMemo, useReducer, useRef, useState } from 'react';
import { Link } from 'react-aria-components';
import { searchObjects, type SearchMatch } from '../adminApi';
import { isSessionExpired } from '../errorHandling';
import { Button } from '../kit/Button';
import { DataTable, type Column } from '../kit/DataTable';
import { Icon } from '../kit/Icon';
import { Placeholder } from '../kit/StatePage';
import type { TableSort } from '../kit/logic';
import { formatBytes, relativeTime } from '../utils';
import { failureText } from './errorText';
import {
  IDLE,
  clearSearchStart,
  nextAnnouncement,
  recallSearch,
  rememberSearch,
  searchCaption,
  searchPlaceholder,
  searchReducer,
  searchScope,
  sortedMatches,
  wantsSearchStart,
  type SearchStatus,
} from './searchView';
import { formatDateTime } from '../dateTime';
import TruncatedName from '../components/TruncatedName';
import { BREAKPOINT } from '../components/shared-styles';
import { useIsNarrow } from '../useIsNarrow';

export interface SearchPanelProps {
  bucket: string;
  prefix: string;
  /** The text of the URL; the view is mounted once per bucket, prefix and text. */
  q: string;
  /** Put a new text in the URL (the view then mounts again for it). */
  onSubmitText: (text: string) => void;
  /** The details of an object in its folder. */
  objectHref: (key: string) => string;
  onClose: () => void;
  onSessionExpired: () => void;
}

const NO_SORT: TableSort<'name'> = { column: 'name', order: 'ascend' };

/** Resolves after `ms`, or at once when `signal` aborts. */
function pause(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    const t = window.setTimeout(resolve, ms);
    signal.addEventListener('abort', () => { window.clearTimeout(t); resolve(); }, { once: true });
  });
}

/** Search Bucket…: a budgeted server scan of the objects under the folder, started only by the user. */
export default function SearchPanel({ bucket, prefix, q, onSubmitText, objectHref, onClose, onSessionExpired }: SearchPanelProps) {
  const [text, setText] = useState(q);
  const [state, dispatch] = useReducer(searchReducer, null, () => recallSearch(bucket, prefix, q) ?? IDLE);
  const [autoStart] = useState(() => q !== '' && wantsSearchStart(bucket, prefix, q));
  const scope = searchScope(bucket, prefix);
  const ordered = useMemo(() => sortedMatches(state.matches), [state.matches]);
  const input = useRef<HTMLInputElement>(null);
  const form = useRef<HTMLFormElement>(null);
  const abort = useRef<AbortController | null>(null);

  const scan = useCallback(
    async (from: string | null) => {
      abort.current?.abort();
      const ctl = new AbortController();
      abort.current = ctl;
      let cursor = from;
      try {
        for (;;) {
          const page = await searchObjects(bucket, prefix, q, cursor, ctl.signal);
          if (ctl.signal.aborted) return;
          if ('busy' in page) {
            dispatch({ type: 'busy' });
            await pause(page.retryAfterSecs * 1000, ctl.signal);
            if (ctl.signal.aborted) return;
            continue;
          }
          dispatch({ type: 'page', page });
          if (page.complete || page.cursor === null) return;
          cursor = page.cursor;
        }
      } catch (e) {
        if (ctl.signal.aborted) return;
        if (isSessionExpired(e)) onSessionExpired();
        dispatch({ type: 'fail', error: failureText(e, 'The search failed') });
      }
    },
    [bucket, prefix, q, onSessionExpired],
  );
  const start = useCallback(() => {
    clearSearchStart();
    dispatch({ type: 'start' });
    void scan(null);
  }, [scan]);
  const resume = () => {
    dispatch({ type: 'resume' });
    void scan(state.cursor);
  };
  const stop = () => {
    abort.current?.abort();
    dispatch({ type: 'stop' });
    input.current?.focus();
  };

  // The view opens on its field.
  useEffect(() => input.current?.focus(), []);
  // The reducer stops at the match limit: no further request.
  useEffect(() => {
    if (state.status !== 'running') abort.current?.abort();
  }, [state.status]);
  // Only a user action starts a scan: Enter here, or Enter in Go To just before the view opened.
  useEffect(() => {
    if (autoStart) start();
    return () => abort.current?.abort();
  }, [autoStart, start]);
  // Back from an object shows the last scan again.
  const latest = useRef(state);
  latest.current = state;
  useEffect(() => () => rememberSearch(bucket, prefix, q, latest.current), [bucket, prefix, q]);
  // Stop leaves with the scan: focus goes to the field, never to the page.
  const wasRunning = useRef(false);
  useEffect(() => {
    const running = state.status === 'running';
    const onButton = document.activeElement !== input.current && form.current?.contains(document.activeElement);
    if (wasRunning.current && !running && onButton) input.current?.focus();
    wasRunning.current = running;
  }, [state.status]);

  // Progress for a screen reader: each new status, and the counts at most every 3 s.
  const [announced, setAnnounced] = useState('');
  const last = useRef<{ status: SearchStatus; at: number } | null>(null);
  useEffect(() => {
    const say = () => {
      const words = nextAnnouncement(state, last.current, Date.now());
      if (words === null) return;
      last.current = { status: state.status, at: Date.now() };
      setAnnounced(words);
    };
    say();
    if (state.status !== 'running') return;
    const t = window.setInterval(say, 1000);
    return () => window.clearInterval(t);
  }, [state]);

  const submit = () => {
    const t = text.trim() === '' ? '' : text;
    if (!t) return;
    if (t === q) start();
    else onSubmitText(t);
  };

  // A phone has no room for three columns: the whole path wraps and the time goes under it.
  const phone = useIsNarrow(BREAKPOINT.phone);
  const columns: Column<SearchMatch, 'name' | 'size' | 'modified'>[] = [
    {
      id: 'name',
      label: 'Path',
      grow: true,
      render: (m) => (
        <span className={phone ? 'next-marked' : undefined}>
          <Link className="next-name" href={objectHref(m.key)}>
            <Icon name="file" />
            {phone ? <span className="next-wrap">{m.key}</span> : <TruncatedName text={m.key} />}
          </Link>
          {phone && <span className="next-quiet next-caption">{relativeTime(m.last_modified)}</span>}
        </span>
      ),
    },
    { id: 'size', label: 'Stored Size', align: 'end', render: (m) => formatBytes(m.size) },
    ...(phone
      ? []
      : [
          {
            id: 'modified' as const,
            label: 'Modified',
            render: (m: SearchMatch) => <span title={formatDateTime(m.last_modified)}>{relativeTime(m.last_modified)}</span>,
          },
        ]),
  ];

  const running = state.status === 'running';
  const caption = searchCaption(state);
  const empty = searchPlaceholder(state, q, scope);
  return (
    <section className="next-search" aria-labelledby="next-search-title">
      <div className="next-search__head">
        <h2 id="next-search-title" className="next-search__title">Search Bucket</h2>
        <Button variant="flat" onPress={onClose}>Close Search</Button>
      </div>
      <form
        ref={form}
        className="next-search__form"
        role="search"
        aria-label="Search the bucket"
        onSubmit={(e) => {
          e.preventDefault();
          submit();
        }}
      >
        <div className="next-filter">
          <Icon name="search" />
          <input
            ref={input}
            type="search"
            data-focus-ring="parent"
            aria-label={`Search objects ${scope}`}
            aria-describedby="next-search-scope"
            placeholder="Part of a name…"
            value={text}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={(e) => {
              if (e.key !== 'Escape') return;
              e.preventDefault();
              e.stopPropagation();
              if (running) stop();
              else onClose();
            }}
          />
        </div>
        {/* Two elements: the click that follows Stop's press must not land on a submit button. */}
        {running ? (
          <Button key="stop" onPress={stop}>Stop</Button>
        ) : (
          <Button key="search" type="submit" variant="suggested" isDisabled={text.trim() === ''}>Search</Button>
        )}
      </form>
      <p id="next-search-scope" className="next-caption">{`Every object ${scope} whose name holds the text, case ignored`}</p>
      <p className="kit-sr-only" role="status">{announced}</p>
      {caption && state.matches.length > 0 && <p className="next-caption" aria-hidden="true">{caption}</p>}
      {state.status === 'failed' && (
        <Placeholder
          icon="warning"
          title="The Search Stopped"
          description={`${state.error ?? ''} ${caption}`.trim()}
          action={<Button variant="pill" onPress={resume}>Retry</Button>}
        />
      )}
      {state.status === 'stopped' && !state.limited && state.matches.length > 0 && (
        <div className="next-search__more">
          <Button onPress={resume}>Continue</Button>
        </div>
      )}
      {empty && (
        <Placeholder
          icon="search"
          title={empty.title}
          description={empty.text}
          action={state.status === 'stopped' && !state.limited ? <Button variant="pill" onPress={resume}>Continue</Button> : undefined}
        />
      )}
      {state.matches.length > 0 && (
        <DataTable
          label={`Objects ${scope} that hold “${q}”`}
          columns={columns}
          rows={ordered}
          rowKey={(m) => m.key}
          sort={NO_SORT}
          onSort={() => undefined}
        />
      )}
    </section>
  );
}
