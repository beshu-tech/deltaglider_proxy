/**
 * A docs table with 20 or more body rows gets a filter box; the rows without
 * every word of the filter are hidden.
 */
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import ReactMarkdown from 'react-markdown';
import { expect, test } from 'vitest';
import DocTable from '../components/DocTable';
import { DOC_REHYPE_PLUGINS, DOC_REMARK_PLUGINS } from '../docsMarkdown';
import { SEARCHABLE_TABLE_MIN_ROWS } from '../docTables';

function markdownTable(rows: number): string {
  const industry = (i: number) => (i % 4 === 0 ? 'Games, Mobile' : i % 2 === 0 ? 'Games' : 'Office');
  const body = Array.from({ length: rows }, (_, i) => `| \`.e${i}\` | Format ${i} | ${industry(i)} |`).join('\n');
  return `| Extension | Format | Industry |\n|---|---|---|\n${body}\n`;
}

function renderTable(rows: number) {
  render(
    <ReactMarkdown
      remarkPlugins={DOC_REMARK_PLUGINS}
      rehypePlugins={DOC_REHYPE_PLUGINS}
      components={{
        table: ({ node: _node, ...props }) =>
          props.className?.includes('docs-table-filterable') ? <DocTable {...props} /> : <table {...props} />,
      }}
    >
      {markdownTable(rows)}
    </ReactMarkdown>,
  );
}

test('a short table has no filter box', () => {
  renderTable(SEARCHABLE_TABLE_MIN_ROWS - 1);
  expect(screen.queryByRole('searchbox')).toBeNull();
});

test('a long table filters its rows', async () => {
  renderTable(SEARCHABLE_TABLE_MIN_ROWS);
  const visible = () => screen.getAllByRole('row').filter((r) => !r.hidden && r.closest('tbody'));
  expect(visible()).toHaveLength(SEARCHABLE_TABLE_MIN_ROWS);
  expect(screen.getByText(`${SEARCHABLE_TABLE_MIN_ROWS} rows`)).toBeTruthy();
  await userEvent.type(screen.getByRole('searchbox', { name: 'Filter the table below' }), '.e1');
  // .e1 and .e10 … .e19
  expect(visible()).toHaveLength(11);
  await userEvent.type(screen.getByRole('searchbox'), '2 format');
  expect(visible().map((r) => r.textContent)).toEqual(['.e12Format 12Games Mobile']);
  await userEvent.type(screen.getByRole('searchbox'), 'x');
  expect(screen.getByText('No row matches')).toBeTruthy();
});

test('the Industry dropdown keeps the rows that name the industry', async () => {
  renderTable(SEARCHABLE_TABLE_MIN_ROWS);
  const visible = () => screen.getAllByRole('row').filter((r) => !r.hidden && r.closest('tbody'));
  await userEvent.click(screen.getByRole('combobox', { name: 'Filter by industry' }));
  await userEvent.click(await screen.findByTitle('Mobile'));
  // Rows 0, 4, 8, 12, 16 say "Games, Mobile".
  expect(visible()).toHaveLength(5);
  expect(screen.getByText(`5 of ${SEARCHABLE_TABLE_MIN_ROWS} rows`)).toBeTruthy();
});
