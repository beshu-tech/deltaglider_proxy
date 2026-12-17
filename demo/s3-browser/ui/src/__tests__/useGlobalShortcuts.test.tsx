/** R1-39: Ctrl+K opens the Go To palette where the view hands a handler to the app-wide shortcuts. */
import { fireEvent, renderHook } from '@testing-library/react';
import { expect, test, vi } from 'vitest';
import { useGlobalShortcuts } from '../useGlobalShortcuts';

const base = () => ({ onSettings: vi.fn(), onDocs: vi.fn(), onHelp: vi.fn() });

test('Ctrl+K calls onGoTo and cancels the browser default', () => {
  const onGoTo = vi.fn();
  renderHook(() => useGlobalShortcuts({ ...base(), onGoTo }));
  const notCancelled = fireEvent.keyDown(document.body, { key: 'k', ctrlKey: true });
  expect(onGoTo).toHaveBeenCalledTimes(1);
  expect(notCancelled).toBe(false);
});

test('without onGoTo, Ctrl+K is left alone; Ctrl+Shift+K and typing never open it', () => {
  const onGoTo = vi.fn();
  renderHook(() => useGlobalShortcuts({ ...base() }));
  expect(fireEvent.keyDown(document.body, { key: 'k', ctrlKey: true })).toBe(true);
  renderHook(() => useGlobalShortcuts({ ...base(), onGoTo }));
  fireEvent.keyDown(document.body, { key: 'K', ctrlKey: true, shiftKey: true });
  const input = document.body.appendChild(document.createElement('input'));
  fireEvent.keyDown(input, { key: 'k', ctrlKey: true });
  expect(onGoTo).not.toHaveBeenCalled();
});
