import { expect, test } from 'vitest';
import { ifMatch, unchecked } from '../adminApi/rowVersion';

test('a row write always sends If-Match: the version the user saw, or * for a deliberate overwrite', () => {
  expect(ifMatch({ id: 1, version: '0123456789abcdef0123456789abcdef' })).toEqual({ 'If-Match': '"0123456789abcdef0123456789abcdef"' });
  expect(ifMatch(unchecked(1))).toEqual({ 'If-Match': '*' });
});
