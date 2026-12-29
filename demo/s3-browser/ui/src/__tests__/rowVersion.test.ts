import { expect, test } from 'vitest';
import * as rowVersion from '../adminApi/rowVersion';

test('a row write always sends the version the user saw: the UI has no way to write over any version', () => {
  expect(rowVersion.ifMatch({ id: 1, version: '0123456789abcdef0123456789abcdef' })).toEqual({ 'If-Match': '"0123456789abcdef0123456789abcdef"' });
  expect(() => rowVersion.ifMatch({ id: 1, version: '' })).toThrow();
  expect('unchecked' in rowVersion).toBe(false);
});
