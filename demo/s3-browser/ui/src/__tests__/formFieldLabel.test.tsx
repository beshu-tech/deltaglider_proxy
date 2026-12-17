// FormField's label names the control it wraps (review4 frontend-3): a
// screen reader announces "Listen address", not "edit text".
import { screen } from '@testing-library/react';
import { Input, Switch } from 'antd';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import FormField from '../components/FormField';
import MaskedSecretInput from '../components/MaskedSecretInput';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

beforeEach(() => {
  mockFetch().on('GET', '/_/api/admin/config', json({ env_overrides: [] }));
});
afterEach(() => vi.unstubAllGlobals());

test('an Input inside FormField is named by the label', () => {
  renderWithQuery(
    <FormField label="Listen address" yamlPath="advanced.listen_addr" helpText="host:port">
      <Input value="0.0.0.0:9000" onChange={() => {}} />
    </FormField>,
  );
  const box = screen.getByRole('textbox');
  expect(box).toHaveAccessibleName('Listen address');
});

test('a Switch inside FormField is named by the label', () => {
  renderWithQuery(
    <FormField label="Enable TLS" yamlPath="advanced.tls.enabled">
      <Switch checked={false} onChange={() => {}} />
    </FormField>,
  );
  expect(screen.getByRole('switch')).toHaveAccessibleName('Enable TLS');
});

test('a MaskedSecretInput inside FormField is named by the label', () => {
  const { container } = renderWithQuery(
    <FormField label="Secret access key" yamlPath="storage.backends[default].secret_access_key">
      <MaskedSecretInput mode="new" value="" onChange={() => {}} />
    </FormField>,
  );
  const input = container.querySelector('input[type="password"]');
  expect(input).not.toBeNull();
  expect(input).toHaveAccessibleName('Secret access key');
});

test("a child's own aria-label wins over the FormField label", () => {
  renderWithQuery(
    <FormField label="Enable TLS" yamlPath="advanced.tls.enabled">
      <Switch aria-label="Serve HTTPS" checked={false} onChange={() => {}} />
    </FormField>,
  );
  expect(screen.getByRole('switch')).toHaveAccessibleName('Serve HTTPS');
});

// The sweep behind controlsHaveLabels: spot-check that the names reach the
// rendered DOM, for a visible-label link and for a Switch next to its text.
test('a FormField with controlId names a Switch that is not its direct child', () => {
  renderWithQuery(
    <FormField label="Authenticated" controlId="sw">
      <span>
        <Switch id="sw" checked={false} onChange={() => {}} />
        <span>Anonymous</span>
      </span>
    </FormField>,
  );
  expect(screen.getByRole('switch')).toHaveAccessibleName('Authenticated');
});

test('a mapping rule row names every control', async () => {
  const { default: MappingRuleRow } = await import('../components/MappingRuleRow');
  const colors = new Proxy({}, { get: () => '#000' }) as never;
  renderWithQuery(
    <MappingRuleRow
      rule={{ id: 1, provider_id: null, priority: 0, match_type: 'claim_value', match_field: 'hd', match_value: 'acme', group_id: 2, created_at: '', version: 'v1' }}
      providers={[]}
      groups={[{ id: 2, name: 'Engineering' } as never]}
      colors={colors}
      onUpdate={() => {}}
      onDelete={() => {}}
    />,
  );
  for (const name of ['Claim field', 'Match value']) expect(screen.getByRole('textbox', { name })).toBeInTheDocument();
  for (const name of ['Match type', 'Assign to group', 'Provider']) expect(screen.getByRole('combobox', { name })).toBeInTheDocument();
});

test('an error marks the control invalid, describes it and shows under the field', () => {
  renderWithQuery(
    <FormField label="Name" helpText="Letters and digits." error="Name is required.">
      <Input value="" onChange={() => {}} />
    </FormField>,
  );
  const box = screen.getByRole('textbox');
  expect(box).toHaveAttribute('aria-invalid', 'true');
  expect(box).toHaveAccessibleDescription('Name is required. Letters and digits.');
  expect(screen.getByRole('alert')).toHaveTextContent('Name is required.');
  // AntD's status="error" draws the red border.
  expect(box.className).toContain('ant-input-status-error');
});

test('a field without an error is not invalid but keeps its help as description', () => {
  renderWithQuery(
    <FormField label="Name" helpText="Letters and digits.">
      <Input value="" onChange={() => {}} />
    </FormField>,
  );
  const box = screen.getByRole('textbox');
  expect(box).not.toHaveAttribute('aria-invalid');
  expect(box).toHaveAccessibleDescription('Letters and digits.');
  expect(screen.queryByRole('alert')).toBeNull();
});

test("a FormField error is linked to a MaskedSecretInput: aria-invalid and aria-describedby", () => {
  const { container } = renderWithQuery(
    <FormField label="Client secret" helpText="Leave empty to keep it." error="Enter a secret.">
      <MaskedSecretInput mode="new" value="" onChange={() => {}} />
    </FormField>,
  );
  const input = container.querySelector('input[type="password"]');
  expect(input).toHaveAttribute('aria-invalid', 'true');
  expect(input).toHaveAccessibleDescription('Enter a secret. Leave empty to keep it.');
});

test('the YAML path is the hover text of the label, never text beside it (R1-71)', () => {
  renderWithQuery(
    <FormField label="Listen address" yamlPath="advanced.listen_addr" helpText="host:port">
      <Input value="0.0.0.0:9000" onChange={() => {}} />
    </FormField>,
  );
  expect(screen.queryByText('advanced.listen_addr')).toBeNull();
  expect(screen.getByText('Listen address')).toHaveAttribute('title', 'YAML path: advanced.listen_addr');
});
