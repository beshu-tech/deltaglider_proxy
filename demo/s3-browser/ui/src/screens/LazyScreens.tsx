import { lazy, Suspense, type ComponentProps } from 'react';
import { Spin } from 'antd';

// Heavy admin/docs pages are lazy-loaded so the file-browser
// shell doesn't pay for Monaco / mermaid / recharts on first paint.
const AdminPage = lazy(() => import('../components/AdminPage'));
const DocsPage = lazy(() => import('../components/DocsPage'));
// The opt-in Objects screen and its kit: a chunk of its own, off the default bundle.
const ObjectsPage = lazy(() => import('../next/ObjectsPage'));
const GatedSettingsScreen = lazy(() => import('./GatedSettingsScreen'));
const ShortcutsDialogPage = lazy(() => import('../next/ShortcutsDialog'));
const NextFrame = lazy(() => import('../next/NextFrame'));

// Shared Suspense fallback for the lazy page chunks. Module-scope so it is
// not reallocated on every render.
const LAZY_FALLBACK = (
  <div style={{ flex: 1, display: 'flex', alignItems: 'center', justifyContent: 'center', padding: 48 }}>
    <Spin size="large" />
  </div>
);

export function AdminScreen(props: ComponentProps<typeof AdminPage>) {
  return (
    <Suspense fallback={LAZY_FALLBACK}>
      <AdminPage {...props} />
    </Suspense>
  );
}

export function DocsScreen(props: ComponentProps<typeof DocsPage>) {
  return (
    <Suspense fallback={LAZY_FALLBACK}>
      <DocsPage {...props} />
    </Suspense>
  );
}

export function ObjectsScreen(props: ComponentProps<typeof ObjectsPage>) {
  return (
    <Suspense fallback={LAZY_FALLBACK}>
      <ObjectsPage {...props} />
    </Suspense>
  );
}

export function SettingsScreen(props: ComponentProps<typeof GatedSettingsScreen>) {
  return (
    <Suspense fallback={LAZY_FALLBACK}>
      <GatedSettingsScreen {...props} />
    </Suspense>
  );
}

/** What the screens of the new interface share (the toast region); one instance around both. */
export function NextFrameScreen(props: ComponentProps<typeof NextFrame>) {
  return (
    <Suspense fallback={LAZY_FALLBACK}>
      <NextFrame {...props} />
    </Suspense>
  );
}

/** The new interface's shortcuts dialog (its kit is in the lazy chunks too); no fallback, it is small. */
export function ShortcutsDialog(props: ComponentProps<typeof ShortcutsDialogPage>) {
  return (
    <Suspense fallback={null}>
      <ShortcutsDialogPage {...props} />
    </Suspense>
  );
}
