import { expect, test } from 'vitest';
import { heldRowsBannerText } from './heldRowsView';

test('the banner counts the kept-aside changes, and is absent at zero', () => {
  expect(heldRowsBannerText(0)).toBeNull();
  expect(heldRowsBannerText(1)).toBe('1 change from another node was kept aside because a delete reached it first.');
  expect(heldRowsBannerText(2)).toBe('2 changes from another node were kept aside because a delete reached them first.');
});
