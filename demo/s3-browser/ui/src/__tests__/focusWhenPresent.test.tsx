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
