import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Link, RouterProvider } from 'react-aria-components';
import '../kit/kit.css';
import './next.css';
import { BREAKPOINT } from '../components/shared-styles';
import DocsArticle from '../components/DocsArticle';
import { InlineToc, TocLinks } from '../components/DocsToc';
import { buildDocIndex, searchDocs } from '../docSearchIndex';
import { DOCS_TEXT, groupStart, hitsStatus } from '../docsView';
import { useDocsViewer } from '../hooks/useDocsViewer';
import { BoxedGroup, LinkRow } from '../kit/BoxedList';
import { Button, IconButton } from '../kit/Button';
import { Dialog } from '../kit/Dialog';
import { Drawer } from '../kit/Drawer';
import type { MenuEntry } from '../kit/logic';
import { MenuButton } from '../kit/Menu';
import { Palette } from '../kit/Palette';
import { TopBar } from '../kit/Shell';
import { LoadingState, Placeholder } from '../kit/StatePage';
import { SidebarTree } from '../kit/SidebarTree';
import { toObjectsUrl } from '../objectsUrl';
import { rememberInterface, withoutNextFlag } from '../nextUi';
import { themedShotSrc } from '../docsMarkdown';
import { useIsNarrow } from '../useIsNarrow';
import { useTheme } from '../ThemeContext';
import { buildBrowserUrl } from '../urlState';
import { SETTINGS_HOME } from './settingsNav';
import { docHref, docsPaletteSections, docsTreeGroups } from './docsView';
import { useClaimGoToKey, useOpenGoTo } from './frameContext';
import { useCopy } from './useObjectActions';

interface Props {
  /** The doc in the URL (/_/docs/<id>); none = the index. */
  docId?: string;
  /** The app router's navigate (full URLs). */
  navigate: (url: string, opts?: { replace?: boolean }) => void;
  /** Settings are in the menu for an administrator. */
  canAdmin: boolean;
  onShowShortcuts: () => void;
  /** Only a session that can end shows Sign Out. */
  onLogout?: () => void;
}

/** The search of the docs: a palette over the same index the classic search uses. */
function DocsSearch({ docs, onClose }: { docs: ReturnType<typeof useDocsViewer>['docs']; onClose: () => void }) {
  const [query, setQuery] = useState('');
  const index = useMemo(() => buildDocIndex(docs), [docs]);
  const hits = useMemo(() => searchDocs(index, docs, query), [index, docs, query]);
  return (
    <Palette
      label="Search the Docs"
      placeholder="Search the documentation…"
      query={query}
      onQueryChange={setQuery}
      sections={docsPaletteSections(hits)}
      status={hitsStatus(hits)}
      empty={query.trim() ? `No page has “${query.trim()}” in it` : 'Type to search every page'}
      onOpen={onClose}
      onClose={onClose}
    />
  );
}

/** The index of the docs: the pitch and one group of links for each part of the manual. */
function DocsIndex({ bundle }: { bundle: NonNullable<ReturnType<typeof useDocsViewer>['bundle']> }) {
  const { isDark } = useTheme();
  const faq = bundle.docs.find((d) => d.id === 'faq');
  const groups = bundle.groups.map((g) => ({ group: g, docs: bundle.docs.filter((d) => d.group === g).sort((a, b) => a.order - b.order) }));
  return (
    <div className="next-docs__index">
      <h1 className="next-title" tabIndex={-1}>DeltaGlider Proxy</h1>
      <p className="next-caption">
        {DOCS_TEXT.hero}{' '}
        {faq && <Link className="next-docs__link" href={docHref(faq.id)}>{DOCS_TEXT.faqLink}</Link>}
      </p>
      <div className="next-docs__shots">
        <img src={themedShotSrc('/_/screenshots/browser-releases.webp', isDark)} alt="The object browser lists firmware builds in the releases bucket, each stored as a delta." loading="lazy" />
        <img src={themedShotSrc('/_/screenshots/dashboard-savings.webp', isDark)} alt="The Analytics view of the dashboard shows the storage that delta compression saves, in total and for each bucket." loading="lazy" />
      </div>
      {groups.map(({ group, docs }) => {
        const start = groupStart(docs);
        return (
          <BoxedGroup key={group} title={group} caption={bundle.taglines[group]} level={2}>
            {docs.filter((d) => d.id !== 'readme' || d === start).map((d) => (
              <LinkRow key={d.id} href={docHref(d.id)} title={d.title} />
            ))}
          </BoxedGroup>
        );
      })}
      <p className="next-caption">{DOCS_TEXT.footer}</p>
    </div>
  );
}

/** The documentation on the new interface: a sidebar of pages, the article, and its headings. */
export default function DocsPage({ docId, navigate, canAdmin, onShowShortcuts, onLogout }: Props) {
  const narrow = useIsNarrow(BREAKPOINT.shell);
  const wide = !useIsNarrow(BREAKPOINT.tablet);
  const [drawerOpen, setDrawerOpen] = useState(false);
  const [searching, setSearching] = useState(false);
  const [about, setAbout] = useState(false);
  const openGoTo = useOpenGoTo();
  useClaimGoToKey(() => setSearching(true));
  const copy = useCopy();
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const t = setTimeout(() => setCopied(false), 1800);
    return () => clearTimeout(t);
  }, [copied]);
  // A stable function: a new one on each scroll step would render the whole article again.
  const latestCopy = useRef(copy);
  latestCopy.current = copy;
  const copyCode = useCallback((text: string) => latestCopy.current(text, 'Code copied'), []);
  const openDoc = useCallback((id: string) => {
    setDrawerOpen(false);
    navigate(docHref(id));
  }, [navigate]);
  const v = useDocsViewer({ docId, onOpenDoc: openDoc });
  const { bundle, selectedDoc, headings } = v;
  const groups = useMemo(() => docsTreeGroups(v.grouped), [v.grouped]);
  const current = v.showLanding || v.unknownDocId ? null : v.selectedId;
  const objects = toObjectsUrl(buildBrowserUrl({}));
  const sidebar = <SidebarTree label="Documentation pages" groups={groups} current={current} wrap />;
  const mainMenu: MenuEntry[][] = [
    [
      { id: 'objects', label: 'Objects', href: objects },
      ...(canAdmin ? [{ id: 'settings', label: 'Settings', href: SETTINGS_HOME }] : []),
      { id: 'search', label: 'Search the Docs…', onAction: () => setSearching(true) },
      { id: 'goto', label: 'Go To…', onAction: openGoTo },
      { id: 'shortcuts', label: 'Keyboard Shortcuts', onAction: onShowShortcuts },
      {
        id: 'classic',
        label: 'Use Classic Interface',
        onAction: () => {
          rememberInterface('classic');
          navigate(withoutNextFlag(window.location.pathname + window.location.search));
        },
      },
      { id: 'about', label: 'About DeltaGlider Proxy', onAction: () => setAbout(true) },
    ],
    onLogout ? [{ id: 'signout', label: 'Sign Out', onAction: onLogout }] : [],
  ];

  let body;
  if (!bundle) {
    body = v.docsError ? (
      <Placeholder
        icon="warning"
        title="The Documentation Did Not Load"
        description="The proxy did not send the pages. Check the connection and try again."
        action={<Button variant="pill" onPress={() => void v.refetch()}>Try Again</Button>}
      />
    ) : (
      <LoadingState label={DOCS_TEXT.loading} />
    );
  } else if (v.unknownDocId) {
    body = (
      <Placeholder
        level={1}
        icon="file"
        title="No Page at This Address"
        description={DOCS_TEXT.noPageHint(docId ?? '')}
        action={<Link className="kit-btn kit-btn--pill" href={docHref()}>Go to the Docs Index</Link>}
      />
    );
  } else if (v.showLanding) {
    body = <DocsIndex bundle={bundle} />;
  } else if (selectedDoc) {
    body = (
      <DocsArticle
        doc={selectedDoc}
        onDocLink={v.handleDocLink}
        onAnchor={v.scrollToHeading}
        copyCode={copyCode}
        inlineToc={!wide && headings.length > 2 ? <InlineToc headings={headings} onPick={v.scrollToHeading} /> : null}
        actions={
          <Button
            variant="normal"
            onPress={() => void copy(selectedDoc.content, 'Page copied as Markdown').then((ok) => ok && setCopied(true))}
          >
            {copied ? 'Copied' : 'Copy Page'}
          </Button>
        }
      />
    );
  }

  return (
    <RouterProvider navigate={(to: string) => navigate(to)}>
      <div className="next-app">
        <a href="#docs-main" className="sr-only sr-only-focusable">Skip to the documentation</a>
        <TopBar
          start={
            <>
              {narrow && <IconButton label="Documentation Pages" icon="side" onPress={() => setDrawerOpen(true)} />}
              <Link className="kit-btn kit-btn--flat" href={objects}>Objects</Link>
            </>
          }
          center={<span className="kit-topbar__title">Documentation</span>}
          end={
            <>
              <IconButton label="Search the Docs" icon="search" onPress={() => setSearching(true)} />
              <MenuButton label="Main Menu" icon="menu" sections={mainMenu} />
            </>
          }
        />
        <div className="next-body">
          {!narrow && <div className="next-side">{sidebar}</div>}
          {narrow && drawerOpen && <Drawer onClose={() => setDrawerOpen(false)}>{sidebar}</Drawer>}
          <main id="docs-main" ref={v.contentRef} tabIndex={-1} data-docs-scroll className="next-main next-docs">
            <div className="next-docs__row">
              <div className="next-docs__body">{body}</div>
              {wide && !v.showLanding && !v.unknownDocId && headings.length > 2 && (
                <nav className="docs-toc next-docs__toc" aria-label="On this page">
                  <h2 className="next-docs__toc-title">On this page</h2>
                  <TocLinks headings={headings} active={v.activeHeading} onPick={v.scrollToHeading} />
                </nav>
              )}
            </div>
          </main>
        </div>
      </div>
      {searching && bundle && <DocsSearch docs={v.docs} onClose={() => setSearching(false)} />}
      <Dialog isOpen={about} onCancel={() => setAbout(false)} title="DeltaGlider Proxy">
        <p>S3-compatible storage with delta compression</p>
      </Dialog>
    </RouterProvider>
  );
}
