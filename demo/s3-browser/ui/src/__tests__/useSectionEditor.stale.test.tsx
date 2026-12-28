/**
 * useSectionEditor and a stale tab: the review reads the section first, a
 * field that this tab did not edit takes the server value, and a field that
 * both sides edited is a conflict that Apply refuses until the admin ticks it.
 */
import { act, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { useSectionEditor } from '../useSectionEditor';
import { json, mockFetch } from '../test/fetchMock';
import { renderHookWithQuery } from '../test/render';

const SECTION = '/_/api/admin/config/section/advanced';

interface Caches {
  cache_size_mb: number;
  log_level?: string;
}

// One flat record (an inline spec, so this file needs no new module to load).
const merge = {
  split: (v: Caches) => ({ top: v as unknown as Record<string, unknown> }),
  join: (_mine: Caches, parts: { top?: Record<string, unknown> }) => parts.top as unknown as Caches,
  recordLabel: () => 'Caches',
  fieldLabel: (f: string) => f,
};

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
});
afterEach(() => {
  vi.unstubAllGlobals();
});

function at(body: unknown, etag: string | null, status = 200): Response {
  const headers: Record<string, string> = { 'content-type': 'application/json' };
  if (etag) headers.etag = etag;
  return new Response(JSON.stringify(body), { status, headers });
}

async function loaded(first: Caches = { cache_size_mb: 100, log_level: 'info' }, etag: string | null = '"v1"') {
  http.on('GET', SECTION, at(first, etag));
  http.on('POST', `${SECTION}/validate`, json({ ok: true }));
  http.on('PUT', SECTION, at({ ok: true }, '"v9"'));
  const view = renderHookWithQuery(() =>
    useSectionEditor<Caches>({
      section: 'advanced',
      dirtyKey: 'advanced/caches',
      initial: { cache_size_mb: 100, log_level: 'info' },
      merge,
    } as Parameters<typeof useSectionEditor<Caches>>[0]),
  );
  await waitFor(() => expect(view.result.current.loading).toBe(false));
  return view;
}

type Editor = ReturnType<typeof useSectionEditor<Caches>> & {
  conflicts?: Array<{ text: string }>;
  overwrite?: boolean;
  setOverwrite?: (on: boolean) => void;
  takeServerValues?: () => Promise<void>;
};

describe('the review reads the section first', () => {
  test('an untouched field takes the server value, and validate and PUT send the version of that read', async () => {
    const { result } = await loaded();
    act(() => result.current.setValue((v) => ({ ...v, log_level: 'debug' })));
    http.on('GET', SECTION, at({ cache_size_mb: 300, log_level: 'info' }, '"v2"'));
    await act(() => result.current.runApply());
    const validate = http.callsTo('POST', `${SECTION}/validate`)[0];
    expect(validate.body).toEqual({ cache_size_mb: 300, log_level: 'debug' });
    expect(validate.headers['if-match']).toBe('"v2"');
    await act(async () => {
      await result.current.confirmApply();
    });
    const put = http.callsTo('PUT', SECTION)[0];
    expect(put.body).toEqual({ cache_size_mb: 300, log_level: 'debug' });
    expect(put.headers['if-match']).toBe('"v2"');
  });

  test('after a 409, the review of my edits rebases them onto the new version', async () => {
    const { result } = await loaded();
    act(() => result.current.setValue((v) => ({ ...v, log_level: 'debug' })));
    await act(() => result.current.runApply());
    http.on('PUT', SECTION, at({ ok: false, error: 'config_conflict' }, '"v2"', 409));
    await act(async () => {
      await result.current.confirmApply();
    });
    const dialog = await screen.findByRole('dialog', { name: /changed in another tab or by another admin/ });
    http.on('GET', SECTION, at({ cache_size_mb: 300, log_level: 'info' }, '"v2"'));
    http.on('PUT', SECTION, at({ ok: true }, '"v3"'));
    await userEvent.click(within(dialog).getByRole('button', { name: 'Review my edits against the new version' }));
    await waitFor(() => expect(result.current.applyOpen).toBe(true));
    expect(http.callsTo('POST', `${SECTION}/validate`).slice(-1)[0]?.body).toEqual({ cache_size_mb: 300, log_level: 'debug' });
    await act(async () => {
      await result.current.confirmApply();
    });
    const put = http.callsTo('PUT', SECTION).slice(-1)[0];
    expect(put.body).toEqual({ cache_size_mb: 300, log_level: 'debug' });
    expect(put.headers['if-match']).toBe('"v2"');
  });

  test('an edit typed while the review reads stays in the draft', async () => {
    const { result } = await loaded();
    act(() => result.current.setValue((v) => ({ ...v, log_level: 'debug' })));
    let release!: () => void;
    const gate = new Promise<void>((r) => (release = r));
    http.on('GET', SECTION, async () => {
      await gate;
      return at({ cache_size_mb: 300, log_level: 'info' }, '"v2"');
    });
    let review!: Promise<void>;
    act(() => {
      review = result.current.runApply();
    });
    act(() => result.current.setValue((v) => ({ ...v, log_level: 'warn' })));
    release();
    await act(() => review);
    expect(result.current.value).toEqual({ cache_size_mb: 300, log_level: 'warn' });
  });

  test('review N1: an edit that lands with the read is merged as typed, and its conflict is named', async () => {
    const { result } = await loaded();
    act(() => result.current.setValue((v) => ({ ...v, log_level: 'debug' })));
    let release!: () => void;
    const gate = new Promise<void>((r) => (release = r));
    http.on('GET', SECTION, async () => {
      await gate;
      return at({ cache_size_mb: 300, log_level: 'info' }, '"v2"');
    });
    // One act: the typed edit is not rendered yet when the read lands.
    await act(async () => {
      const review = result.current.runApply();
      result.current.setValue((v) => ({ ...v, cache_size_mb: 256 }));
      release();
      await review;
    });
    expect((result.current as Editor).conflicts?.map((c) => c.text)).toEqual(['Caches · cache_size_mb: on the server now 300, your value 256']);
    expect(http.callsTo('POST', `${SECTION}/validate`).slice(-1)[0]?.body).toEqual({ cache_size_mb: 256, log_level: 'debug' });
    expect(result.current.baseline).toEqual({ cache_size_mb: 100, log_level: 'info' });
  });

  test('a read with no version sends no write', async () => {
    const { result } = await loaded(undefined, null);
    act(() => result.current.setValue((v) => ({ ...v, log_level: 'debug' })));
    await act(() => result.current.runApply());
    await act(async () => {
      await result.current.confirmApply();
    });
    expect(http.callsTo('PUT', SECTION)).toHaveLength(0);
  });
});

describe('a field that both sides edited', () => {
  async function conflicted() {
    const view = await loaded();
    act(() => view.result.current.setValue((v) => ({ ...v, cache_size_mb: 256 })));
    http.on('GET', SECTION, at({ cache_size_mb: 300, log_level: 'info' }, '"v2"'));
    await act(() => view.result.current.runApply());
    return view.result as { current: Editor };
  }

  test('is a conflict that names the server value, and Apply refuses until the admin ticks it', async () => {
    const result = await conflicted();
    expect(result.current.conflicts?.map((c) => c.text)).toEqual([expect.stringContaining('300')]);
    let ok = true;
    await act(async () => {
      ok = await result.current.confirmApply();
    });
    expect(ok).toBe(false);
    expect(http.callsTo('PUT', SECTION)).toHaveLength(0);
    act(() => result.current.setOverwrite?.(true));
    await act(async () => {
      ok = await result.current.confirmApply();
    });
    expect(ok).toBe(true);
    expect(http.callsTo('PUT', SECTION)[0].body).toEqual({ cache_size_mb: 256, log_level: 'info' });
  });

  test('a cancelled review keeps the conflict for the next review', async () => {
    const result = await conflicted();
    act(() => result.current.cancelApply());
    await act(() => result.current.runApply());
    expect(result.current.conflicts).toHaveLength(1);
  });

  test('"use the server values" takes the server value and writes nothing', async () => {
    const result = await conflicted();
    await act(async () => {
      await result.current.takeServerValues?.();
    });
    expect(result.current.value.cache_size_mb).toBe(300);
    expect(result.current.isDirty).toBe(false);
    expect(http.callsTo('PUT', SECTION)).toHaveLength(0);
  });
});

describe('an ordered list: "use the server values" names my list changes that it drops', () => {
  type Item = { name: string; v: number };
  const ordered = {
    split: (l: Item[]) => ({ list: l as unknown as Record<string, unknown>[] }),
    join: (_m: Item[], p: { list?: Record<string, unknown>[] }) => (p.list ?? []) as unknown as Item[],
    orderIsLeaf: true,
    recordLabel: (k: string | null) => `Item ${k}`,
    fieldLabel: (f: string) => f,
  };
  async function listEditor() {
    http.on('GET', SECTION, at([{ name: 'deny', v: 1 }, { name: 'b', v: 1 }], '"v1"'));
    http.on('POST', `${SECTION}/validate`, json({ ok: true }));
    const view = renderHookWithQuery(() =>
      useSectionEditor<Item[]>({ section: 'advanced', dirtyKey: 'advanced/list', initial: [], merge: ordered, pick: (w: Item[]) => w, toPayload: (l: Item[]) => l } as unknown as Parameters<typeof useSectionEditor<Item[]>>[0]),
    );
    await waitFor(() => expect(view.result.current.loading).toBe(false));
    return view.result as { current: ReturnType<typeof useSectionEditor<Item[]>> & { takeServerValues: () => Promise<void>; conflictProps: { notApplied?: string[] } } };
  }

  test('nothing left to apply: a notice lists the dropped block', async () => {
    const result = await listEditor();
    act(() => result.current.setValue((l) => [...l, { name: 'n', v: 1 }]));
    http.on('GET', SECTION, at([{ name: 'deny', v: 1 }], '"v2"'));
    await act(() => result.current.runApply());
    expect(result.current.conflictProps.conflicts.map((c) => c.text)).toEqual(['Item b: removed on the server (or renamed), and your apply puts it back']);
    await act(() => result.current.takeServerValues());
    expect(result.current.value).toEqual([{ name: 'deny', v: 1 }]);
    expect(await screen.findByText(/^Not applied: Item n \(you added it\)/)).toBeInTheDocument();
  });

  test('other edits left: the review lists the dropped block', async () => {
    const result = await listEditor();
    act(() => result.current.setValue((l) => [{ name: 'deny', v: 2 }, l[1], { name: 'n', v: 1 }]));
    http.on('GET', SECTION, at([{ name: 'deny', v: 1 }], '"v2"'));
    await act(() => result.current.runApply());
    await act(() => result.current.takeServerValues());
    expect(result.current.applyOpen).toBe(true);
    expect(result.current.value).toEqual([{ name: 'deny', v: 2 }]);
    expect(result.current.conflictProps.conflicts).toEqual([]);
    expect(result.current.conflictProps.notApplied).toEqual(['Not applied: Item n (you added it)']);
  });

  test('review N8: a review run again while it is open (the apply shortcut) keeps the lines', async () => {
    const result = await listEditor();
    act(() => result.current.setValue((l) => [{ name: 'deny', v: 2 }, l[1], { name: 'n', v: 1 }]));
    http.on('GET', SECTION, at([{ name: 'deny', v: 1 }], '"v2"'));
    await act(() => result.current.runApply());
    await act(() => result.current.takeServerValues());
    expect(result.current.conflictProps.notApplied).toEqual(['Not applied: Item n (you added it)']);
    await act(() => result.current.runApply());
    expect(result.current.applyOpen).toBe(true);
    expect(result.current.conflictProps.notApplied).toEqual(['Not applied: Item n (you added it)']);
    // Only an explicit end of the review clears them.
    act(() => result.current.cancelApply());
    await act(() => result.current.runApply());
    expect(result.current.conflictProps.notApplied).toEqual([]);
  });

  async function staleLinesAfterFailedPut() {
    const result = await listEditor();
    act(() => result.current.setValue((l) => [{ name: 'deny', v: 2 }, l[1], { name: 'n', v: 1 }]));
    http.on('GET', SECTION, at([{ name: 'deny', v: 1 }], '"v2"'));
    await act(() => result.current.runApply());
    await act(() => result.current.takeServerValues());
    http.on('PUT', SECTION, at({ error: 'boom' }, null, 500));
    await act(async () => {
      await result.current.confirmApply();
    });
    expect(result.current.applyOpen).toBe(false);
    return result;
  }

  test('review N11: Discard clears the not-applied lines of the draft it throws away', async () => {
    const result = await staleLinesAfterFailedPut();
    act(() => result.current.discard());
    act(() => result.current.setValue(() => [{ name: 'deny', v: 7 }]));
    await act(() => result.current.runApply());
    expect(result.current.applyOpen).toBe(true);
    expect(result.current.conflictProps.notApplied).toEqual([]);
  });

  test('review N11: Reload after a 409 clears the not-applied lines', async () => {
    const result = await staleLinesAfterFailedPut();
    http.on('PUT', SECTION, at({ ok: false, error: 'config_conflict' }, '"v3"', 409));
    await act(() => result.current.runApply());
    await act(async () => {
      await result.current.confirmApply();
    });
    const dialog = await screen.findByRole('dialog', { name: /changed in another tab or by another admin/ });
    await userEvent.click(within(dialog).getByRole('button', { name: 'Reload (discard my edits)' }));
    await waitFor(() => expect(result.current.isDirty).toBe(false));
    act(() => result.current.setValue(() => [{ name: 'deny', v: 7 }]));
    await act(() => result.current.runApply());
    expect(result.current.applyOpen).toBe(true);
    expect(result.current.conflictProps.notApplied).toEqual([]);
  });

  test('review N6: a second "use the server values" keeps the lines of the first', async () => {
    const result = await listEditor();
    act(() => result.current.setValue((l) => [{ name: 'deny', v: 2 }, l[1], { name: 'n', v: 1 }]));
    http.on('GET', SECTION, at([{ name: 'deny', v: 1 }], '"v2"'));
    await act(() => result.current.runApply());
    // The server changes again while the first answer runs: the next review has a field conflict.
    http.on('GET', SECTION, at([{ name: 'deny', v: 3 }], '"v3"'));
    await act(() => result.current.takeServerValues());
    expect(result.current.conflictProps.conflicts.map((c) => c.text)).toEqual(['Item deny · v: on the server now 3, your value 2']);
    expect(result.current.conflictProps.notApplied).toEqual(['Not applied: Item n (you added it)']);
    await act(() => result.current.takeServerValues());
    expect(result.current.value).toEqual([{ name: 'deny', v: 3 }]);
    expect(await screen.findByText(/^Not applied: Item n \(you added it\)/)).toBeInTheDocument();
  });
});
