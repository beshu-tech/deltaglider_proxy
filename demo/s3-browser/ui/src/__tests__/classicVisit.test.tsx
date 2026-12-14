import { expect, test } from 'vitest';
import { prefersNextUi, rememberInterface, visitClassic } from '../nextUi';

test('a classic link keeps this tab classic and leaves the remembered choice', () => {
  rememberInterface('next');
  expect(prefersNextUi()).toBe(true);
  visitClassic();
  expect(prefersNextUi()).toBe(false);
  expect(localStorage.getItem('dg-ui')).toBe('next');
  // Going back to the new interface ends the visit.
  rememberInterface('next');
  expect(prefersNextUi()).toBe(true);
});
