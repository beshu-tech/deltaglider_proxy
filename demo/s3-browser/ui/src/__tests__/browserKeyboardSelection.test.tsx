/**
 * R39-5: the new object browser's keyboard checks rows: Space toggles the cursor row, Shift+Arrow extends the
 * checked range, and the arrows still walk the rows while some row is checked.
 */
import { act, fireEvent, screen, waitFor } from '@testing-library/react';
import { describe, expect, test, vi } from 'vitest';
import ObjectTable from '../components/ObjectTable';
import { extendRange } from '../browserNav';
import { type RowKey, objectRowKey } from '../rowKey';
import type { S3Object } from '../types';
import { renderWithQuery } from '../test/render';
import useSelection from '../useSelection';
import { useBrowserKeyboardNav } from '../useBrowserKeyboardNav';

const OBJECTS = ['a', 'b', 'c', 'd'].map((n) => ({ key: `${n}.zip`, size: 1, lastModified: '2026-01-01T00:00:00Z' })) as S3Object[];
const K = (n: string) => objectRowKey(`${n}.zip`);

function Harness({ withSelection = true }: { withSelection?: boolean }) {
  const sel = useSelection();
  const nav = useBrowserKeyboardNav({
    folders: [],
    objects: OBJECTS,
    prefix: '',
    navigate: vi.fn(),
    openInspector: vi.fn(),
    enabled: true,
    selection: withSelection ? { checked: sel.selectedKeys, toggle: sel.toggleKey } : undefined,
  });
  return (
    <>
      <output data-testid="checked">{[...sel.selectedKeys].map((k) => k.replace(/^.*?:/, '')).sort().join(',')}</output>
      <ObjectTable
        listing={{ objects: OBJECTS, folders: [], prefix: '', isTruncated: false, refreshing: false, headCache: {}, virtualFolders: [] }}
        selection={{ inspected: null, selectedKeys: sel.selectedKeys, onToggleKey: sel.toggleKey, onToggleAll: () => {} }}
        actions={{ onSelect: vi.fn(), onNavigate: vi.fn() }}
        folderSizes={{ sizes: {}, canScan: false, onCompute: () => {}, onCancel: () => {} }}
        cursor={{ key: nav.cursorKey, onChange: nav.setCursorKey, onRowOrderChange: nav.setRowOrder }}
        isMobile={false}
      />
    </>
  );
}

const checked = () => screen.getByTestId('checked').textContent;
const press = async (init: KeyboardEventInit) => {
  await act(async () => {});
  fireEvent.keyDown(document.activeElement ?? document.body, init);
  await act(async () => {});
};
const cursorRow = () => document.querySelector('.dg-row-cursor')?.getAttribute('data-row-key') ?? null;

async function start() {
  renderWithQuery(<Harness />);
  await screen.findByText('a.zip');
  await press({ key: 'ArrowDown' });
  await waitFor(() => expect(cursorRow()).toBe(K('a')));
  await waitFor(() => expect(document.activeElement?.getAttribute('data-row-key')).toBe(K('a')));
}

describe('extendRange', () => {
  const keys = ['a', 'b', 'c', 'd'] as unknown as RowKey[];
  test('a first step checks the anchor and the row it reaches; a step back unchecks the row it leaves', () => {
    expect(extendRange(keys, keys[1], keys[1], keys[2], true)).toEqual({ add: [keys[1], keys[2]], remove: [] });
    expect(extendRange(keys, keys[1], keys[2], keys[3], false)).toEqual({ add: [keys[3]], remove: [] });
    expect(extendRange(keys, keys[1], keys[3], keys[2], false)).toEqual({ add: [], remove: [keys[3]] });
    expect(extendRange(keys, keys[1], keys[2], keys[0], false)).toEqual({ add: [keys[0]], remove: [keys[2]] });
  });
});

describe('keys that check rows', () => {
  test('Space toggles the cursor row, and the arrows still walk the rows while a row is checked', async () => {
    await start();
    await press({ key: ' ', code: 'Space' });
    expect(checked()).toBe('a.zip');
    await press({ key: 'ArrowDown' });
    await waitFor(() => expect(cursorRow()).toBe(K('b')));
    await waitFor(() => expect(document.activeElement?.getAttribute('data-row-key')).toBe(K('b')));
    await press({ key: ' ', code: 'Space' });
    expect(checked()).toBe('a.zip,b.zip');
    await press({ key: ' ', code: 'Space' });
    expect(checked()).toBe('a.zip');
  });

  test('Shift+Arrow extends the checked rows from the cursor and shrinks them on the way back', async () => {
    await start();
    await press({ key: 'ArrowDown', shiftKey: true });
    await waitFor(() => expect(cursorRow()).toBe(K('b')));
    expect(checked()).toBe('a.zip,b.zip');
    await press({ key: 'ArrowDown', shiftKey: true });
    expect(checked()).toBe('a.zip,b.zip,c.zip');
    await press({ key: 'ArrowUp', shiftKey: true });
    await waitFor(() => expect(cursorRow()).toBe(K('b')));
    expect(checked()).toBe('a.zip,b.zip');
  });

  test('a key on a box, a button or in a toolbar is left alone', async () => {
    await start();
    const box = screen.getByRole('checkbox', { name: 'Select a.zip' });
    box.focus();
    await press({ key: ' ', code: 'Space' });
    expect(checked()).toBe('');
    const bar = document.createElement('div');
    bar.setAttribute('role', 'toolbar');
    const btn = document.createElement('button');
    bar.appendChild(btn);
    document.body.appendChild(bar);
    // Something is checked: ↓ inside a toolbar does not move the cursor.
    fireEvent.click(box);
    await act(async () => {});
    fireEvent.keyDown(btn, { key: 'ArrowDown' });
    await act(async () => {});
    expect(cursorRow()).toBe(K('a'));
    bar.remove();
  });

  test('without `selection` (the classic browser) Space and Shift+Arrow do nothing special', async () => {
    renderWithQuery(<Harness withSelection={false} />);
    await screen.findByText('a.zip');
    await press({ key: 'ArrowDown' });
    await waitFor(() => expect(cursorRow()).toBe(K('a')));
    await press({ key: ' ', code: 'Space' });
    expect(checked()).toBe('');
  });
});
