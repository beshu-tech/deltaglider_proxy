import { expect, test } from 'vitest';
import { configNameError, serverConfigNameText } from '../configName';

test('a provider or backend name follows the server rule', () => {
  for (const ok of ['google', 'corp-okta', 'a', 'A.b_c-9', '..a', 'x'.repeat(64)]) expect(configNameError(ok)).toBeNull();
  expect(configNameError('')).toBe('Enter a name.');
  expect(configNameError('   ')).toBe('Enter a name.');
  expect(configNameError('x'.repeat(65))).toBe('Use 64 characters or fewer.');
  expect(configNameError('has space')).toBe('Remove the spaces. Use letters, digits, dots, dashes and underscores only.');
  for (const bad of ['a:b/c?d#e%2F', '<img>', 'é', 'a@b']) {
    expect(configNameError(bad)).toBe('Use letters, digits, dots, dashes and underscores only.');
  }
  expect(configNameError('.')).toBe('A name cannot be one dot (.) or two dots (..).');
  expect(configNameError('..')).toBe('A name cannot be one dot (.) or two dots (..).');
});

test("the server's name refusal is found in its error text; another error is not", () => {
  expect(serverConfigNameText('authentication provider', 'Name: The authentication provider name cannot be empty.')).toBe(
    'The authentication provider name cannot be empty.',
  );
  expect(serverConfigNameText('backend', 'The backend name is too long: the limit is 64 characters, and this name has 65.')).toBe(
    'The backend name is too long: the limit is 64 characters, and this name has 65.',
  );
  expect(serverConfigNameText('backend', 'The authentication provider name cannot be empty.')).toBeNull();
  expect(serverConfigNameText('backend', "Backend 'x' already exists.")).toBeNull();
  expect(serverConfigNameText('backend', null)).toBeNull();
});
