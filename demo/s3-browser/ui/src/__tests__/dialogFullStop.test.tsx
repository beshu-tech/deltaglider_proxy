import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { render, screen } from '@testing-library/react';
import { expect, test } from 'vitest';
import { act } from 'react';
import { closeSentences, endSentence } from '../closeSentences';
import { Modal } from '../components/Modal';
import { Dialog } from '../kit/Dialog';
import { ActionDialog } from '../kit/ActionDialog';
import { Callout, Note } from '../next/DialogParts';

test('endSentence closes a sentence and leaves a name, a question and a colon alone', () => {
  expect(endSentence('Its access keys stop working at once. This cannot be undone')).toMatch(/undone\.$/);
  expect(endSentence('This cannot be undone.')).toBe('This cannot be undone.');
  expect(endSentence('Delete the bucket?')).toBe('Delete the bucket?');
  expect(endSentence('Type the name to confirm:')).toBe('Type the name to confirm:');
  expect(endSentence('releases-mirror')).toBe('releases-mirror');
  expect(endSentence('Delete (it)')).toBe('Delete (it)');
});

test('a text part that is not the end of the paragraph stays as it is', () => {
  const { container } = render(<div>{closeSentences(<p>Delete the bucket <code>releases</code></p>)}</div>);
  expect(container.querySelector('p')?.textContent).toBe('Delete the bucket releases');
});

test('a target line is a name: it keeps its end', () => {
  const { container } = render(<div>{closeSentences(<><p className="target">Object rtl/report exe.txt</p><p>This cannot be undone</p></>)}</div>);
  expect([...container.querySelectorAll('p')].map((p) => p.textContent)).toEqual(['Object rtl/report exe.txt', 'This cannot be undone.']);
});

test('a next dialog closes its paragraphs, notes and warnings', () => {
  render(
    <Dialog isOpen title="Delete Bucket x?" actionLabel="Delete Bucket" destructive target={{ kind: 'Bucket', name: 'x' }} onCancel={() => {}}>
      <p role="status">x holds 3 objects. The proxy deletes only an empty bucket: delete or move the objects first</p>
      <Note>The run counts again when it starts, so objects that become due before then are also in it</Note>
      <Callout>How many objects it deletes is not known. A deleted object cannot be restored</Callout>
    </Dialog>,
  );
  const dialog = screen.getByRole('alertdialog');
  const paragraphs = [...dialog.querySelectorAll('p')].map((p) => p.textContent ?? '').filter((t) => t.split(' ').length > 3);
  expect(paragraphs).toHaveLength(3);
  for (const t of paragraphs) expect(t).toMatch(/\.$/);
});

test('a dialog whose body is one string closes it', () => {
  render(<Dialog isOpen title="Close it" actionLabel="Close it" onCancel={() => {}}>The upload is no longer known to the proxy</Dialog>);
  expect(screen.getByRole('alertdialog').textContent).toMatch(/to the proxy\./);
});

test('an action dialog closes the paragraph of its body', () => {
  render(
    <ActionDialog title="Delete Rule" action={{ label: 'Delete', variant: 'destructive', onPress: () => {} }} target={{ kind: 'Rule', name: 'r' }} onEscape={() => {}}>
      <p>People who signed in before keep signing in and keep the group</p>
    </ActionDialog>,
  );
  expect(screen.getByRole('dialog').textContent).toMatch(/keep the group\./);
});

test('a classic confirm closes its content', async () => {
  await act(async () => {
    Modal.confirm({ title: 'Delete "a"?', content: 'The object is removed from the bucket' });
  });
  expect((await screen.findByText(/removed from the bucket/)).textContent).toMatch(/bucket\.$/);
});

test('no dialog body skips the rule: breakableTree is called only by dialogBody', () => {
  const calls: string[] = [];
  for (const dir of ['kit', 'next', 'components']) {
    for (const f of readdirSync(join(__dirname, '..', dir)).filter((n) => /\.tsx?$/.test(n))) {
      if (/\bbreakableTree\(/.test(readFileSync(join(__dirname, '..', dir, f), 'utf8')) && f !== 'Breakable.tsx') calls.push(`${dir}/${f}`);
    }
  }
  expect(calls).toEqual([]);
});
