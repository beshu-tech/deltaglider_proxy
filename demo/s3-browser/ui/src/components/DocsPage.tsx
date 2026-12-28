import { useState, useCallback, useMemo, type ReactNode } from 'react';
import { Button, Drawer } from 'antd';
import { CheckOutlined, CopyOutlined, FileSearchOutlined, MenuOutlined } from '@ant-design/icons';
import type { DocEntry } from '../docsBundle';
import { useCopyToClipboard } from '../useCopyToClipboard';
import { useIsNarrow } from '../useIsNarrow';
import { useDocsViewer } from '../hooks/useDocsViewer';
import { useColors } from '../ThemeContext';
import FullScreenHeader from './FullScreenHeader';
import DocSearch from './DocSearch';
import DocsArticle from './DocsArticle';
import { InlineToc, TocLinks } from './DocsToc';
import { useNavigation } from '../NavigationContext';
import { buildViewUrl } from '../urlState';
import DocsLanding from './DocsLanding';
import { EmptyState, ErrorState, LoadingState } from './StatePlaceholders';
import { SPACE, BREAKPOINT } from './shared-styles';
import '../docs.css';
import { tint } from '../themeVars';

/** Copies the doc's markdown source, for pasting into an LLM chat. */
function CopyPageButton({ doc }: { doc: DocEntry }) {
  const { copy, copied } = useCopyToClipboard();
  return (
    <Button
      size="small"
      icon={copied ? <CheckOutlined /> : <CopyOutlined />}
      title="Copy this page as Markdown, to paste into an LLM"
      onClick={() => {
        void copy(doc.content, {
          successMessage: 'Page copied as Markdown',
          fallbackFilename: doc.filename.slice(doc.filename.lastIndexOf('/') + 1),
          fallbackMimeType: 'text/markdown',
        });
      }}
    >
      Copy page
    </Button>
  );
}

interface DocsNavProps {
  docs: readonly DocEntry[];
  grouped: Map<string, DocEntry[]>;
  selectedId: string;
  onSelect: (id: string) => void;
}

/** Search + the grouped doc list: the sidebar on desktop, the drawer on a phone. */
function DocsNav({ docs, grouped, selectedId, onSelect }: DocsNavProps) {
  const colors = useColors();
  return (
    <>
      <DocSearch docs={docs} onSelect={onSelect} />
      <div style={{ padding: '0 0 16px', flex: 1, overflowY: 'auto' }}>
        {Array.from(grouped.entries()).map(([group, groupDocs]) => (
          <div key={group} style={{ marginBottom: 16 }}>
            <div style={{
              padding: '4px 16px',
              fontSize: 12,
              fontWeight: 600,
              color: colors.TEXT_MUTED,
              fontFamily: 'var(--font-ui)',
            }}>
              {group}
            </div>
            {groupDocs.map((doc) => (
              <button
                key={doc.id}
                className={doc.id === selectedId ? 'btn-reset' : 'btn-reset dg-hover-text'}
                aria-current={doc.id === selectedId ? 'page' : undefined}
                onClick={() => onSelect(doc.id)}
                style={{
                  display: 'block',
                  width: '100%',
                  textAlign: 'left',
                  padding: `${SPACE.xxs}px ${SPACE.md}px ${SPACE.xxs}px ${SPACE.lg}px`,
                  fontSize: 13,
                  fontFamily: 'var(--font-ui)',
                  // The current page: primary text (AA in both themes; the teal
                  // text on its tint was 4.4:1, D43), bold, with the teal edge.
                  color: doc.id === selectedId ? colors.TEXT_PRIMARY : colors.TEXT_SECONDARY,
                  fontWeight: doc.id === selectedId ? 600 : 400,
                  background: doc.id === selectedId ? tint(colors.ACCENT_BLUE, 6) : 'transparent',
                  borderLeft: doc.id === selectedId ? `2px solid ${colors.ACCENT_BLUE}` : '2px solid transparent',
                  cursor: 'pointer',
                  // Colours only: an `all` transition animated the focus ring too.
                  transition: 'color 0.15s, background-color 0.15s',
                }}
              >
                {doc.title}
              </button>
            ))}
          </div>
        ))}
      </div>
    </>
  );
}

interface Props {
  /** Doc ID from URL path (e.g., 'configuration' from /_/docs/configuration) */
  docId?: string;
  onBack?: () => void;
  accountMenu?: ReactNode;
  /** Open the keyboard-shortcuts help modal (header help icon). */
  onShowShortcuts?: () => void;
}

const classicDocHref = (id: string): string => buildViewUrl('docs', id);

export default function DocsPage({ docId, onBack, accountMenu, onShowShortcuts }: Props) {
  const colors = useColors();
  const { navigate } = useNavigation();
  // Same breakpoint as the landing and `hide-mobile`: below it the sidebar
  // and the right-rail TOC give way to a drawer and an in-flow TOC.
  const narrow = useIsNarrow(BREAKPOINT.tablet);
  const [navOpen, setNavOpen] = useState(false);
  const openDoc = useCallback((id: string) => {
    setNavOpen(false);
    navigate(`docs/${id}`);
  }, [navigate]);
  const {
    bundle, docsError, refetch: refetchDocs, docs: DOCS, grouped, selectedId, selectedDoc, unknownDocId, showLanding,
    headings, activeHeading, contentRef, selectDoc: setSelectedId, scrollToHeading, handleDocLink, docLinkHref,
  } = useDocsViewer({ docId, onOpenDoc: openDoc, hrefOf: classicDocHref });

  const inlineToc = useMemo(
    () => (narrow && headings.length > 2 ? <InlineToc headings={headings} onPick={scrollToHeading} /> : null),
    [narrow, headings, scrollToHeading],
  );

  return (
    // .docs-page pins the page to the viewport height, so the sidebar, header
    // and TOC stay put and only the content pane scrolls (height: 100% had
    // no bounded parent, so the whole document scrolled and the TOC left).
    <div className="docs-page" style={{ display: 'flex', flexDirection: 'column', overflow: 'hidden' }}>
      {onBack && <FullScreenHeader title="Documentation" onBack={onBack} onShowShortcuts={onShowShortcuts} accountMenu={accountMenu} />}

      <div style={{ display: 'flex', flex: 1, overflow: 'hidden' }}>
      {/* Left sidebar: search + doc navigation. On a phone it moves into a drawer. */}
      {narrow ? (
        <Drawer
          title={null}
          aria-label="Documentation navigation"
          placement="left"
          open={navOpen}
          onClose={() => setNavOpen(false)}
          closable={false}
          size={280}
          styles={{ body: { padding: 0, background: colors.BG_SIDEBAR, display: 'flex', flexDirection: 'column' }, header: { display: 'none' } }}
        >
          <nav aria-label="Documentation" style={{ display: 'flex', flexDirection: 'column', minHeight: '100%' }}>
            <DocsNav docs={DOCS} grouped={grouped} selectedId={selectedId} onSelect={setSelectedId} />
          </nav>
        </Drawer>
      ) : (
        <nav aria-label="Documentation" style={{
          width: 220,
          flexShrink: 0,
          borderRight: `1px solid ${colors.BORDER}`,
          overflowY: 'auto',
          background: colors.BG_SIDEBAR,
          display: 'flex',
          flexDirection: 'column',
        }}>
          <DocsNav docs={DOCS} grouped={grouped} selectedId={selectedId} onSelect={setSelectedId} />
        </nav>
      )}

      {/* Center: markdown content + sticky ToC */}
      <div
        ref={contentRef}
        data-docs-scroll
        style={{
          flex: 1,
          overflowY: 'auto',
          padding: narrow ? '0 16px 32px' : 'clamp(20px, 4vw, 40px)',
        }}
      >
        {narrow && bundle && (
          <div className="docs-mobile-bar" style={{ background: colors.BG_BASE, borderBottom: `1px solid ${colors.BORDER}` }}>
            <Button size="small" icon={<MenuOutlined />} onClick={() => setNavOpen(true)}>
              All docs
            </Button>
            {selectedDoc && !showLanding && !unknownDocId && <CopyPageButton doc={selectedDoc} />}
          </div>
        )}
        <div style={{ display: 'flex', gap: SPACE.xl, maxWidth: 1200, margin: '0 auto', paddingTop: narrow ? SPACE.lg : 0 }}>
          {/* Landing page for overview, markdown for everything else */}
          {!bundle ? (
            <div style={{ flex: 1, minWidth: 0, display: 'flex', justifyContent: 'center', padding: SPACE.xl }}>
              {docsError ? (
                <ErrorState error={docsError} what="the documentation" onRetry={() => refetchDocs()} />
              ) : (
                <LoadingState variant="inline" label="Loading the documentation" />
              )}
            </div>
          ) : unknownDocId ? (
            <div style={{ flex: 1, minWidth: 0 }}>
              <EmptyState
                icon={<FileSearchOutlined />}
                title="No page at this address"
                hint={<>There is no document at <code>/_/docs/{docId}</code>. The link can be old or mistyped. Search the docs or open the index.</>}
                action={<Button type="primary" onClick={() => navigate(buildViewUrl('docs'))}>Go to the docs index</Button>}
              />
            </div>
          ) : showLanding ? (
            <div style={{ flex: 1, minWidth: 0 }}>
              <DocsLanding bundle={bundle} onSelectDoc={setSelectedId} />
            </div>
          ) : selectedDoc && (
            <DocsArticle
              doc={selectedDoc}
              onDocLink={handleDocLink}
              docLinkHref={docLinkHref}
              onAnchor={scrollToHeading}
              inlineToc={inlineToc}
              actions={narrow ? undefined : <CopyPageButton doc={selectedDoc} />}
            />
          )}

          {/* ToC — sticky inside the scroll container (hidden on landing page) */}
          {!narrow && !showLanding && !unknownDocId && headings.length > 2 && (
            <nav className="docs-toc" aria-label="On this page" style={{
              width: 180,
              flexShrink: 0,
              position: 'sticky',
              top: 0,
              alignSelf: 'flex-start',
              maxHeight: 'calc(100vh - 80px)',
              overflowY: 'auto',
              paddingTop: 8,
            }}>
              <div style={{
                fontSize: 12,
                fontWeight: 600,
                color: colors.TEXT_MUTED,
                fontFamily: 'var(--font-ui)',
                marginBottom: 8,
              }}>
                On this page
              </div>
              <TocLinks headings={headings} active={activeHeading} onPick={scrollToHeading} />
            </nav>
          )}
          </div>
        </div>
      </div>
    </div>
  );
}
