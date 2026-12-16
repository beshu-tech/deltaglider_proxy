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
            onClick={() => setQuery('')}
            style={{ display: 'inline-flex', padding: 0, border: 'none', background: 'none', cursor: 'pointer' }}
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
        onFocus={() => setFocused(true)}
        onBlur={() => setTimeout(() => setFocused(false), 200)}
        size="small"
        style={{
          fontSize: 12,
          fontFamily: 'var(--font-ui)',
          background: 'var(--input-bg)',
          borderColor: isActive ? colors.ACCENT_BLUE : colors.BORDER,
        }}
      />

      {isActive && (
        <div style={{ marginTop: 8 }}>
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
