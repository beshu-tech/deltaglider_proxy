// focusWhenPresent never moves focus after the user pressed a key or the mouse: the user chose a place.
import { afterEach, expect, test } from 'vitest';
import { focusWhenPresent } from '../kit/focus';

afterEach(() => {
  document.body.innerHTML = '';
});

const frame = () => new Promise((r) => requestAnimationFrame(() => r(null)));

test('it focuses the element once it is in the page', async () => {
  document.body.innerHTML = '<button id="a">a</button>';
  focusWhenPresent(() => document.getElementById('a'));
  await frame();
  await frame();
  expect(document.activeElement?.id).toBe('a');
});

test('a press before the frame keeps focus where the user put it', async () => {
  document.body.innerHTML = '<button id="a">a</button><input id="b" />';
  focusWhenPresent(() => document.getElementById('a'));
  document.getElementById('b')!.focus();
  window.dispatchEvent(new Event('pointerdown'));
  await frame();
  await frame();
  expect(document.activeElement?.id).toBe('b');
});

// An Undo gives focus back to the restored control, unless the user pressed first: a frame already queued must not move focus.
test('focusWhenBack does not move focus in the frame after a press (a menu the user just opened keeps focus)', async () => {
  const { focusOpener, focusWhenBack } = await import('../kit/focus');
  document.body.innerHTML = '<div data-row-key="r"><button aria-label="a Menu">a</button></div><input id="b" />';
  document.querySelector<HTMLElement>('button')!.focus();
  const gone = focusOpener()!;
  document.body.innerHTML = '<div data-row-key="r"><button aria-label="a Menu">a</button></div><input id="b" />';
  focusWhenBack(gone);
  document.getElementById('b')!.focus();
  window.dispatchEvent(new Event('pointerdown'));
  await frame();
  await frame();
  expect(document.activeElement?.id).toBe('b');
});

test('focusWhenBack gives focus to the control that stands for the removed one', async () => {
  const { focusOpener, focusWhenBack } = await import('../kit/focus');
  document.body.innerHTML = '<div data-row-key="r"><button aria-label="a Menu">a</button></div>';
  document.querySelector<HTMLElement>('button')!.focus();
  const gone = focusOpener()!;
  document.body.innerHTML = '<div data-row-key="r"><button aria-label="a Menu">a</button></div>';
  focusWhenBack(gone);
  await frame();
  await frame();
  expect(document.activeElement?.getAttribute('aria-label')).toBe('a Menu');
});
