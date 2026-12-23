/** R19-4: the Settings gate of an account whose admin rule holds for other addresses says so, in both interfaces, with the sentence of the admin pages. */
import { render, screen } from '@testing-library/react';
import { expect, test } from 'vitest';
import { ADMIN_FAILURE } from '../adminFailure';
import { deniedReasonOf } from '../adminDenial';
import { AdminAccessDenied as ClassicDenied } from '../components/admin/AdminLoginGate';
import { AdminAccessDenied as NextDenied } from '../next/GateScreens';
import ThemeProvider from '../ThemeProvider';

const rule = (over: Record<string, unknown>) => ({ id: 1, effect: 'Allow', actions: ['*'], resources: ['*'], ...over });

test('an admin-shaped Allow rule with a condition means "other addresses"; any other account has no admin rights', () => {
  expect(deniedReasonOf([rule({ conditions: { IpAddress: { 'aws:SourceIp': '10.0.0.0/8' } } })])).toBe('other-address');
  expect(deniedReasonOf([rule({ actions: ['admin'], conditions: { IpAddress: { 'aws:SourceIp': ['10.0.0.0/8'] } } })])).toBe('other-address');
  expect(deniedReasonOf([rule({})])).toBe('no-admin');
  expect(deniedReasonOf([])).toBe('no-admin');
  expect(deniedReasonOf(undefined)).toBe('no-admin');
  expect(deniedReasonOf([rule({ actions: ['read', 'list'], conditions: { IpAddress: { 'aws:SourceIp': '10.0.0.0/8' } } })])).toBe('no-admin');
  expect(deniedReasonOf([rule({ effect: 'Deny', conditions: { IpAddress: { 'aws:SourceIp': '10.0.0.0/8' } } })])).toBe('no-admin');
  expect(deniedReasonOf([rule({ resources: ['releases/*'], conditions: { IpAddress: { 'aws:SourceIp': '10.0.0.0/8' } } })])).toBe('no-admin');
});

test.each([
  ['classic', ClassicDenied],
  ['next', NextDenied],
])('the %s gate shows the address sentence of the admin pages for an address-limited account', (_ui, Denied) => {
  render(
    <ThemeProvider>
      <Denied onBack={() => {}} reason="other-address" />
    </ThemeProvider>,
  );
  expect(screen.getByText(new RegExp(ADMIN_FAILURE['other-address'].text.replace(/[.]/g, '\\.')))).toBeInTheDocument();
  expect(screen.queryByText(/has no admin rights/)).toBeNull();
});

test.each([
  ['classic', ClassicDenied],
  ['next', NextDenied],
])('the %s gate keeps the no-admin sentence by default', (_ui, Denied) => {
  render(
    <ThemeProvider>
      <Denied onBack={() => {}} />
    </ThemeProvider>,
  );
  expect(screen.getByText(/Your account has no admin rights/)).toBeInTheDocument();
});
