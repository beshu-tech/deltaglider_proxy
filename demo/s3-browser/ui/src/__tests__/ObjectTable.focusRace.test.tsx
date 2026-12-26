// R30-1: Enter on a focused folder row must leave focus on <main>, whatever the frame timing.
import { act, fireEvent, screen } from '@testing-library/react';
import { afterEach, expect, test, vi } from 'vitest';
import { useRef, useState } from 'react';
import ObjectTable from '../components/ObjectTable';
import type { S3Object } from '../types';
import { useBrowserKeyboardNav } from '../useBrowserKeyboardNav';
import { useFocusMainOnPlaceChange } from '../focusOnNavigate';
import { renderWithQuery } from '../test/render';
import { folderRowKey } from '../rowKey';

const OBJECTS: S3Object[] = [{ key: 'a.zip', size: 10, lastModified: '2026-01-01T00:00:00Z' }] as S3Object[];
const FOLDERS = ['sub/'];

// The place changes at once; the old listing stays on screen until the new one arrives.
function Page() {
  const main = useRef<HTMLElement>(null);
  const [place, setPlace] = useState('');
  useFocusMainOnPlaceChange(main, place);
  const nav = useBrowserKeyboardNav({
    folders: FOLDERS, objects: OBJECTS, prefix: place, navigate: setPlace, openInspector: () => {}, enabled: true,
  });
  return (
    <main ref={main} tabIndex={-1} aria-label="Main">
      <ObjectTable
        listing={{ objects: OBJECTS, folders: FOLDERS, prefix: place, isTruncated: false, refreshing: false, headCache: {}, virtualFolders: [] }}
        selection={{ inspected: null, selectedKeys: new Set(), onToggleKey: () => {}, onToggleAll: () => {} }}
        actions={{ onSelect: () => {}, onNavigate: setPlace }}
        folderSizes={{ sizes: {}, canScan: false, onCompute: () => {}, onCancel: () => {} }}
        cursor={{ key: nav.cursorKey, onChange: nav.setCursorKey, onRowOrderChange: nav.setRowOrder }}
        isMobile={false}
      />
    </main>
  );
}

afterEach(() => vi.useRealTimers());

test('a roving-focus frame queued before Enter does not take the focus back from main', async () => {
  vi.useFakeTimers({ toFake: ['requestAnimationFrame', 'cancelAnimationFrame'] });
  renderWithQuery(<Page />);
  await act(async () => {});
  const folder = document.querySelector<HTMLElement>(`[data-row-key="${folderRowKey('sub/')}"]`)!;
  // Focus sets the cursor, which queues the roving-focus frames; Enter comes before they run.
  await act(async () => { folder.focus(); });
  await act(async () => { fireEvent.keyDown(folder, { key: 'Enter' }); });
  expect(document.activeElement).toBe(screen.getByLabelText('Main'));
  await act(async () => { vi.advanceTimersByTime(100); });
  expect(document.activeElement).toBe(screen.getByLabelText('Main'));
});
