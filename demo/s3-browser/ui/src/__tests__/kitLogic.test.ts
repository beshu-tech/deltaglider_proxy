import { describe, expect, test } from 'vitest';
import { checkedKeys, collapseCrumbs, isLongChoice, nextSort, paneMode, secondsLeft, toastLift, toastTimeout } from '../kit/logic';
import { BREAKPOINT } from '../components/shared-styles';

describe('kit logic', () => {
  test('sort cycle: a new column sorts ascending, the same column toggles', () => {
    let s = nextSort({ column: 'name', order: 'ascend' }, 'size');
    expect(s).toEqual({ column: 'size', order: 'ascend' });
    s = nextSort(s, 'size');
    expect(s).toEqual({ column: 'size', order: 'descend' });
    s = nextSort(s, 'size');
    expect(s).toEqual({ column: 'size', order: 'ascend' });
  });

  test('a select on a phone stacks under its label only when the chosen value is long, whatever the longest option is', () => {
    expect(isLongChoice('Every bucket')).toBe(false);
    expect(isLongChoice('Every status')).toBe(false);
    expect(isLongChoice('r'.repeat(14))).toBe(false);
    expect(isLongChoice('r'.repeat(15))).toBe(true);
    // 17 digits are 143 px at 14 px: more than the 158 px that a select of a 390 px row may take.
    expect(isLongChoice('e2e-1797984424448')).toBe(true);
    expect(isLongChoice('releases-mirror-of-the-long-name-bucket')).toBe(true);
  });

  test('crumbs: short paths show whole; long paths keep the first and the last two', () => {
    expect(collapseCrumbs([1, 2, 3], 4)).toEqual({ head: [1, 2, 3], hidden: [], tail: [] });
    expect(collapseCrumbs([1, 2, 3, 4, 5, 6], 4)).toEqual({ head: [1], hidden: [2, 3, 4], tail: [5, 6] });
    expect(collapseCrumbs([1, 2], 1)).toEqual({ head: [1, 2], hidden: [], tail: [] });
  });

  test('pane: beside from the wide breakpoint, sheet below phone, overlay between', () => {
    const at = (w: number) => paneMode(w, BREAKPOINT.wide, BREAKPOINT.phone);
    expect(at(1280)).toBe('beside');
    expect(at(BREAKPOINT.wide)).toBe('beside');
    expect(at(BREAKPOINT.wide - 1)).toBe('overlay');
    expect(at(730)).toBe('overlay');
    expect(at(BREAKPOINT.phone)).toBe('overlay');
    expect(at(BREAKPOINT.phone - 1)).toBe('sheet');
  });

  test('menu: the checked items of a section', () => {
    expect([...checkedKeys([{ id: 'a', label: 'A', checked: true }, { id: 'b', label: 'B', checked: false }, { id: 'c', label: 'C' }])]).toEqual(['a']);
  });

  test('toast: a toast with a button stays longer', () => {
    expect(toastTimeout({ title: 'Saved' })).toBe(5000);
    expect(toastTimeout({ title: 'Deleted', action: { label: 'Undo', onAction: () => {} } })).toBe(10000);
  });

  test('toast: a failure toast has no timeout (R50-6)', () => {
    expect(toastTimeout({ title: 'Failed', stay: true })).toBeNull();
    expect(toastTimeout({ title: 'Failed', stay: true, action: { label: 'Retry', onAction: () => {} } })).toBeNull();
  });

  test('toast: a toast with a deadline stays to the deadline, never later (R41-3)', () => {
    const undo = { label: 'Undo', onAction: () => {} };
    expect(toastTimeout({ title: 'Deleted', action: undo, until: 7_000 }, 1_000)).toBe(6000);
    expect(toastTimeout({ title: 'Deleted', action: undo, until: 30_000 }, 1_000)).toBe(29000);
    expect(toastTimeout({ title: 'Deleted', action: undo, until: 500 }, 1_000)).toBe(0);
  });

  test('a toast rises above the bar at the bottom of the viewport, and ignores a bar elsewhere', () => {
    expect(toastLift([], 800)).toBe(0);
    expect(toastLift([{ top: 740, bottom: 800 }], 800)).toBe(60);
    expect(toastLift([{ top: 740, bottom: 800 }, { top: 730.4, bottom: 800 }], 800)).toBe(70);
    // The top bar, a hidden bar (no height) and a bar below the fold do not count.
    expect(toastLift([{ top: 0, bottom: 56 }, { top: 700, bottom: 700 }, { top: 900, bottom: 960 }], 800)).toBe(0);
  });

  test('toast: the seconds left round up and never go below 0', () => {
    expect(secondsLeft(10_000, 0)).toBe(10);
    expect(secondsLeft(10_000, 9_001)).toBe(1);
    expect(secondsLeft(10_000, 10_000)).toBe(0);
    expect(secondsLeft(10_000, 12_000)).toBe(0);
  });
});
