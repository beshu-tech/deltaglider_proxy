// R23-2: the net marks hidden controls in any text or display attribute the page draws, whichever component draws it.
import { act, render, screen } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { useState } from 'react';
import { afterEach, beforeEach, expect, test } from 'vitest';
import { installHiddenTextNet } from '../hiddenTextNet';
import { leftoverControls } from '../test/hiddenControls';

const EVIL = 'a\u202Eb\u202C';
const MARKED = 'a⟨U+202E⟩b⟨U+202C⟩';
let stop: () => void;
beforeEach(() => {
  stop = installHiddenTextNet(document.body);
});
afterEach(() => stop());

const tick = () => act(async () => { await new Promise((r) => setTimeout(r, 0)); });

test('a component that never calls showText still shows the marks, in text and in every display attribute', async () => {
  render(
    <section>
      <p>{`Deleting ${EVIL} now`}</p>
      <span title={EVIL} aria-label={EVIL} aria-description={EVIL} aria-valuetext={EVIL}>x</span>
      <img alt={EVIL} src="data:," />
    </section>,
  );
  await tick();
  expect(screen.getByText(`Deleting ${MARKED} now`)).toBeInTheDocument();
  expect(screen.getByText('x')).toHaveAttribute('title', MARKED);
  expect(screen.getByText('x')).toHaveAttribute('aria-label', MARKED);
  expect(screen.getByText('x')).toHaveAttribute('aria-description', MARKED);
  expect(screen.getByText('x')).toHaveAttribute('aria-valuetext', MARKED);
  expect(document.querySelector('img')).toHaveAttribute('alt', MARKED);
  expect(leftoverControls()).toEqual([]);
});

test('a text that React changes later is marked again', async () => {
  function Counter() {
    const [name, setName] = useState('plain');
    return <button onClick={() => setName(EVIL)}>{name}</button>;
  }
  render(<Counter />);
  await act(async () => screen.getByRole('button').click());
  await tick();
  expect(screen.getByRole('button')).toHaveTextContent(MARKED);
});

test('an editable value is left as it is', async () => {
  render(
    <>
      <input aria-label="name" defaultValue={EVIL} title={EVIL} />
      <textarea aria-label="yaml" defaultValue={EVIL} />
      <div contentEditable suppressContentEditableWarning>{EVIL}</div>
    </>,
  );
  await tick();
  expect((screen.getByLabelText('name') as HTMLInputElement).value).toBe(EVIL);
  expect((screen.getByLabelText('yaml') as HTMLTextAreaElement).value).toBe(EVIL);
  expect(document.querySelector('[contenteditable]')?.textContent).toBe(EVIL);
});

test('a no-break space of a sentence or a date is not marked, and the mark is stable', async () => {
  render(<p>{'9:06\u202FPM and 1\u202F234'}</p>);
  await tick();
  expect(document.body.textContent).toContain('9:06\u202FPM');
  render(<p>{`x${EVIL}`}</p>);
  await tick();
  await tick();
  expect(screen.getByText(`x${MARKED}`)).toBeInTheDocument();
});

test('a stopped net marks nothing new', async () => {
  stop();
  render(<p>{`late ${EVIL}`}</p>);
  await tick();
  expect(document.body.textContent).toContain(EVIL);
});

test('the app starts the net once, at start-up', () => {
  const main = readFileSync(join(__dirname, '..', 'main.tsx'), 'utf8');
  expect(main.match(/installHiddenTextNet\(\)/g)).toHaveLength(1);
});
