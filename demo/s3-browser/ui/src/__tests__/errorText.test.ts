import { expect, test } from 'vitest';
import { failureText } from '../next/errorText';

const internal = Object.assign(new Error('boom'), { name: 'InternalError', $metadata: { httpStatusCode: 500 } });

test('a failure with no known cause says what to do next', () => {
  expect(failureText(internal, 'The listing failed')).toBe('The listing failed. Try again; if it fails again, the proxy log tells why');
  expect(failureText(internal, 'the proxy did not add it', 'Add it on the user page')).toBe('the proxy did not add it. Add it on the user page');
});

test('a failure with a known cause keeps its own sentence', () => {
  const denied = Object.assign(new Error('x'), { name: 'AccessDenied', $metadata: { httpStatusCode: 403 } });
  expect(failureText(denied, 'The listing failed')).toBe('You do not have permission to do this. Ask an administrator for access.');
  expect(failureText(new TypeError('Failed to fetch'), 'The listing failed')).toBe('The proxy does not answer. Check the network connection and try again.');
});
