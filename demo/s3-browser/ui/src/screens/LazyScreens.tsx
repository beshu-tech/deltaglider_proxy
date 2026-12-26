import { Suspense, type ComponentProps } from 'react';
import { Spin } from 'antd';
import { lazyChunk } from '../chunkRecovery';

// Heavy admin/docs pages are lazy-loaded so the file-browser
// shell doesn't pay for Monaco / mermaid / recharts on first paint.
const AdminPage = lazyChunk(() => import('../components/AdminPage'));
const DocsPage = lazyChunk(() => import('../components/DocsPage'));
const CommandPalette = lazyChunk(() => import('../components/CommandPalette'));
// The opt-in Objects screen and its kit: a chunk of its own, off the default bundle.
const ObjectsPage = lazyChunk(() => import('../next/ObjectsPage'));
const GatedSettingsScreen = lazyChunk(() => import('./GatedSettingsScreen'));
const ShortcutsDialogPage = lazyChunk(() => import('../next/ShortcutsDialog'));
const NextFrame = lazyChunk(() => import('../next/NextFrame'));
const SignInPage = lazyChunk(() => import('../next/SignInPage'));
const ReloginDialogPage = lazyChunk(() => import('../next/ReloginDialog'));
const NextDocsPage = lazyChunk(() => import('../next/DocsPage'));
const GateLoadingPage = lazyChunk(() => import('../next/GateScreens').then((m) => ({ default: m.GateLoading })));

// Shared Suspense fallback for the lazy page chunks. Module-scope so it is
// not reallocated on every render.
const LAZY_FALLBACK = (
  <div role="status" aria-busy="true" style={{ flex: 1, display: 'flex', alignItems: 'center', justifyContent: 'center', padding: 48 }}>
    <Spin size="large" description="Loading…" />
  </div>
);

export function AdminScreen(props: ComponentProps<typeof AdminPage>) {
  return (
    <Suspense fallback={LAZY_FALLBACK}>
      <AdminPage {...props} />
    </Suspense>
  );
}

export function PaletteScreen(props: ComponentProps<typeof CommandPalette>) {
  return (
    <Suspense fallback={null}>
      <CommandPalette {...props} />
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

// The new interface's screens wait on a blank region: the kit's own loading state shows after 3 s.
const NEXT_FALLBACK = <div style={{ flex: 1 }} role="status" aria-label="Loading" />;

/** The restoring-session screen of the new interface. */
export function NextGateLoading(props: ComponentProps<typeof GateLoadingPage>) {
  return (
    <Suspense fallback={NEXT_FALLBACK}>
      <GateLoadingPage {...props} />
    </Suspense>
  );
}

/** The sign-in screen of the new interface. */
export function NextSignIn(props: ComponentProps<typeof SignInPage>) {
  return (
    <Suspense fallback={NEXT_FALLBACK}>
      <SignInPage {...props} />
    </Suspense>
  );
}

/** The "session expired" dialog of the new interface; no fallback, it opens on a 401. */
export function NextRelogin() {
  return (
    <Suspense fallback={null}>
      <ReloginDialogPage />
    </Suspense>
  );
}

/** The documentation viewer of the new interface. */
export function NextDocsScreen(props: ComponentProps<typeof NextDocsPage>) {
  return (
    <Suspense fallback={NEXT_FALLBACK}>
      <NextDocsPage {...props} />
    </Suspense>
  );
}
