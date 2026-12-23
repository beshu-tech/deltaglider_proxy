import { expect, test } from 'vitest';
import { keyPathError } from '../components/destPrefix';
import { nameSegmentError } from '../nameSegment';
import { folderNameError } from '../next/objectsView';
import { renameNameError } from '../next/rename';

// R18-6: the dialogs refuse, before any request, a name that the storage refuses after it.
test('one name: a backslash and more than 255 bytes are refused with a plain sentence', () => {
  expect(nameSegmentError('plain', 'A name')).toBeNull();
  expect(nameSegmentError('a\\b', 'A folder name')).toBe('A folder name cannot hold “\\”');
  expect(nameSegmentError('x'.repeat(255), 'A name')).toBeNull();
  expect(nameSegmentError('x'.repeat(256), 'A name')).toBe('A name holds 255 bytes at most');
  // Bytes, not characters: 128 two-byte letters are 256 bytes.
  expect(nameSegmentError('é'.repeat(128), 'A name')).toBe('A name holds 255 bytes at most');
});

test('New Folder and Rename use the check', () => {
  expect(folderNameError('x'.repeat(300), '', [])).toBe('A folder name holds 255 bytes at most');
  expect(folderNameError('a\\b', '', [])).toBe('A folder name cannot hold “\\”');
  expect(folderNameError('ok', '', [])).toBeNull();
  expect(renameNameError('a\\b', 'dir/old.txt')).toBe('A name cannot hold “\\”');
  expect(renameNameError('y'.repeat(300), 'dir/old.txt')).toBe('A name holds 255 bytes at most');
});

test('the classic folder and destination path give the same refusal per folder name', () => {
  expect(keyPathError('a/b\\c/d')).toBe('A folder name cannot hold “\\”.');
  expect(keyPathError(`a/${'x'.repeat(256)}`)).toBe('A folder name holds 255 bytes at most.');
  expect(keyPathError('a/b/c')).toBeNull();
});
