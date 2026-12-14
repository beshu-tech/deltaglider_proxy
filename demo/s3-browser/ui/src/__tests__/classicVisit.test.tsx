import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';
import { arriveOnMigratedScreen, prefersNextUi, rememberInterface, visitClassic } from '../nextUi';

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

test('a migrated screen opened with ui=classic stays classic in this tab and keeps the choice of the new interface', () => {
  rememberInterface('next');
  expect(arriveOnMigratedScreen('?ui=classic')).toBe(false);
  expect(localStorage.getItem('dg-ui')).toBe('next');
  // The next screen of this tab with no flag stays classic too.
  expect(arriveOnMigratedScreen('')).toBe(false);
  // ui=next ends the visit; a later plain URL moves to the new interface.
  expect(arriveOnMigratedScreen('?ui=next')).toBe(false);
  expect(arriveOnMigratedScreen('')).toBe(true);
});

test('App records the interface choice only through arriveOnMigratedScreen', () => {
  const app = readFileSync(join(__dirname, '..', 'App.tsx'), 'utf8');
  expect(app).toContain('arriveOnMigratedScreen(search)');
  expect(app).not.toMatch(/rememberInterface\(|visitClassic\(/);
});
