/** R19-8: both read-only strips are whole sentences with a final period, and the load-error one does not repeat the page body. */
import { render, screen } from '@testing-library/react';
import { expect, test } from 'vitest';
import { IamReadOnlyBanner } from '../next/IamReadOnlyBanner';

test('the load-error strip is one sentence with a period and no copy of the server text', () => {
  render(<IamReadOnlyBanner subject="users" iamMode={undefined} loadError="The proxy hit an internal error. The proxy log has the details." />);
  const strip = screen.getByRole('status');
  expect(strip.textContent).toBe('Read-only: the IAM mode did not load, so nothing can be changed here.');
});

test('the declarative strip ends with a period', () => {
  render(<IamReadOnlyBanner subject="groups" iamMode="declarative" loadError="" />);
  expect(screen.getByRole('status').textContent).toBe('Read-only: the YAML configuration owns groups.');
});
