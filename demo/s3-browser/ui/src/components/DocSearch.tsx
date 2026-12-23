import { useState, useRef, useEffect, useMemo, useCallback } from 'react';
import { Input } from 'antd';
import { SearchOutlined, CloseCircleFilled } from '@ant-design/icons';
import type { DocEntry } from '../docsBundle';
import { useColors } from '../ThemeContext';
import { buildDocIndex, searchDocs, type DocHit } from '../docSearchIndex';

interface Props {
  docs: readonly DocEntry[];
  onSelect: (docId: string) => void;
}

export default function DocSearch({ docs, onSelect }: Props) {
  const colors = useColors();
  const [query, setQuery] = useState('');
  const [focused, setFocused] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const blurTimer = useRef<number | null>(null);
  const clearBlurTimer = useCallback(() => {
    if (blurTimer.current !== null) window.clearTimeout(blurTimer.current);
    blurTimer.current = null;
  }, []);
  useEffect(() => clearBlurTimer, [clearBlurTimer]);

  // Build the search index lazily (once)
  const searchIndex = useMemo(() => buildDocIndex(docs), [docs]);
  const results: DocHit[] = useMemo(() => searchDocs(searchIndex, docs, query), [query, searchIndex, docs]);

  // Cmd+K / Ctrl+K shortcut
  useEffect(() => {
    const handler = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key === 'k') {
        e.preventDefault();
        inputRef.current?.focus();
      }
      if (e.key === 'Escape' && focused) {
        setQuery('');
        inputRef.current?.blur();
      }
    };
    window.addEventListener('keydown', handler);
    return () => window.removeEventListener('keydown', handler);
  }, [focused]);

  const handleSelect = useCallback((docId: string) => {
    onSelect(docId);
    setQuery('');
  }, [onSelect]);

  const isActive = query.trim().length > 0;

  return (
    <div style={{ padding: '12px 12px 8px' }}>
      <Input
        aria-label="Search the docs"
        ref={inputRef as never}
        prefix={<SearchOutlined style={{ color: colors.TEXT_FAINT, fontSize: 12 }} />}
        suffix={isActive ? (
          <button
            type="button"
            aria-label="Clear the search"
            title="Clear the search"
            className="dg-icon-target"
            onClick={() => setQuery('')}
            style={{ padding: 0, border: 'none', background: 'none', cursor: 'pointer' }}
          >
            <CloseCircleFilled aria-hidden="true" style={{ color: colors.TEXT_FAINT, fontSize: 12 }} />
          </button>
        ) : (
          <span style={{ fontSize: 11, color: colors.TEXT_SECONDARY, fontFamily: 'var(--font-mono)' }}>
            {navigator.platform?.includes('Mac') ? '⌘K' : 'Ctrl+K'}
          </span>
        )}
        placeholder="Search docs..."
        value={query}
        onChange={e => setQuery(e.target.value)}
        onKeyDown={e => {
          if (!isActive || results.length === 0) return;
          if (e.key === 'ArrowDown') {
            e.preventDefault();
            listRef.current?.querySelector<HTMLElement>('button')?.focus();
          } else if (e.key === 'Enter') {
            e.preventDefault();
            handleSelect(results[0].docId);
          }
        }}
        onFocus={() => {
          clearBlurTimer();
          setFocused(true);
        }}
        onBlur={() => {
          clearBlurTimer();
          blurTimer.current = window.setTimeout(() => {
            blurTimer.current = null;
            setFocused(false);
          }, 200);
        }}
        size="small"
        style={{
          fontSize: 12,
          fontFamily: 'var(--font-ui)',
          background: 'var(--input-bg)',
          borderColor: isActive ? colors.ACCENT_BLUE : colors.BORDER,
        }}
      />

      {isActive && (
        <div
          ref={listRef}
          style={{ marginTop: 8 }}
          onKeyDown={e => {
            if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
            const buttons = [...(listRef.current?.querySelectorAll<HTMLElement>('button') ?? [])];
            const at = buttons.indexOf(document.activeElement as HTMLElement);
            if (at < 0) return;
            e.preventDefault();
            if (e.key === 'ArrowDown') buttons[Math.min(at + 1, buttons.length - 1)]?.focus();
            else if (at === 0) inputRef.current?.focus();
            else buttons[at - 1]?.focus();
          }}
        >
          {results.length === 0 ? (
            <div style={{ padding: '8px 4px', fontSize: 11, color: colors.TEXT_FAINT, fontFamily: 'var(--font-ui)' }}>
              No results for &ldquo;{query}&rdquo;
            </div>
          ) : (
            results.map(r => (
              <button
                key={r.docId}
                className="btn-reset dg-hover-tint"
                onClick={() => handleSelect(r.docId)}
                style={{
                  display: 'block',
                  width: '100%',
                  textAlign: 'left',
                  padding: '8px 8px',
                  borderRadius: 6,
                  marginBottom: 2,
                  cursor: 'pointer',
                  transition: 'background 0.1s',
                  background: 'transparent',
                }}
              >
                <div style={{ fontSize: 13, fontWeight: 600, color: colors.TEXT_PRIMARY, fontFamily: 'var(--font-ui)' }}>
                  {r.title}
                </div>
                <div style={{ fontSize: 11, color: colors.ACCENT_BLUE, fontFamily: 'var(--font-mono)', marginTop: 2 }}>
                  {r.group}
                </div>
                <div style={{
                  fontSize: 11,
                  color: colors.TEXT_MUTED,
                  fontFamily: 'var(--font-ui)',
                  marginTop: 2,
                  lineHeight: 1.4,
                  overflow: 'hidden',
                  textOverflow: 'ellipsis',
                  display: '-webkit-box',
                  WebkitLineClamp: 2,
                  WebkitBoxOrient: 'vertical',
                }}>
                  {r.snippet}
                </div>
              </button>
            ))
          )}
        </div>
      )}
    </div>
  );
}
