// One set of match-type names: the classic rule row, the next Add Rule dialog and the SSO how-to use the same labels.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { render, screen } from '@testing-library/react';
import { expect, test } from 'vitest';
import MappingRuleRow from '../components/MappingRuleRow';
import { MATCH_TYPES } from '../next/externalAuthView';
import { darkColors } from '../ThemeContext';

const rule = (match_type: string) => ({ id: 1, provider_id: null, priority: 0, match_type, match_field: 'email', match_value: 'x', group_id: 0, created_at: '', version: 'r1' });

test.each(MATCH_TYPES)('the classic rule row names $value "$label", as the next interface does', ({ value, label }) => {
  render(<MappingRuleRow rule={rule(value)} providers={[]} groups={[]} colors={darkColors} onUpdate={() => {}} onDelete={() => {}} />);
  expect(screen.getByTitle(label)).toBeInTheDocument();
});

test('the SSO how-to lists the match types by the names that both interfaces show', () => {
  const doc = readFileSync(join(__dirname, '../../../../../docs/product/how-to/set-up-sso.md'), 'utf8');
  const line = doc.split('\n').find((l) => l.startsWith('The match types are')) ?? '';
  const bold = [...line.matchAll(/\*\*([^*]+)\*\*/g)].map((m) => m[1]);
  expect(bold).toEqual(MATCH_TYPES.map((m) => m.label));
});
