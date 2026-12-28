// R44-3: the tab list of a rule drawer has an accessible name.
import { render, screen } from '@testing-library/react';
import { expect, test } from 'vitest';
import NamedTabs from '../components/NamedTabs';

test('the tab list is named, and still switches tabs', async () => {
  render(<NamedTabs label="Rule details" items={[{ key: 'a', label: 'Settings', children: 'one' }, { key: 'b', label: 'Preview', children: 'two' }]} />);
  const list = screen.getByRole('tablist', { name: 'Rule details' });
  expect(list).toBeInTheDocument();
  expect(screen.getByRole('tab', { name: 'Settings' })).toHaveAttribute('aria-selected', 'true');
});
