// R29-2: which icons the net hides from assistive tech, and that the app starts it.
import { act, render, screen } from '@testing-library/react';
import { DeleteOutlined, LockOutlined } from '@ant-design/icons';
import { Button } from 'antd';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterEach, beforeEach, expect, test } from 'vitest';
import { installDecorativeIcons } from '../decorativeIcons';

let stop: () => void;
beforeEach(() => {
  stop = installDecorativeIcons(document.body);
});
afterEach(() => stop());

const tick = () => act(async () => { await new Promise((r) => setTimeout(r, 0)); });

test('an icon beside text is hidden, so the text alone names the control', async () => {
  render(<Button icon={<LockOutlined />}>Sessions</Button>);
  await tick();
  expect(screen.getByRole('button', { name: 'Sessions' })).toBeInTheDocument();
});

test('an icon in a control with an aria-label or a title is hidden', async () => {
  render(<><Button aria-label="Remove rule" icon={<DeleteOutlined />} /><Button title="Remove user" icon={<DeleteOutlined />} /></>);
  await tick();
  expect(screen.getByRole('button', { name: 'Remove rule' })).toBeInTheDocument();
  expect(screen.getByRole('button', { name: 'Remove user' })).toBeInTheDocument();
});

test('an icon alone in a control keeps its name', async () => {
  render(<Button icon={<DeleteOutlined />} />);
  await tick();
  expect(screen.getByRole('button', { name: 'delete' })).toBeInTheDocument();
});

test('an icon with a name that a component chose is left as it is', async () => {
  render(<span>Encrypted <LockOutlined aria-label="Sealed at rest" /></span>);
  await tick();
  expect(screen.getByRole('img', { name: 'Sealed at rest' })).toBeInTheDocument();
});

test('an icon that React adds later is hidden too', async () => {
  const { rerender } = render(<div />);
  rerender(<Button icon={<LockOutlined />}>Credentials</Button>);
  await tick();
  expect(screen.getByRole('button', { name: 'Credentials' })).toBeInTheDocument();
});

test('the app starts it once', () => {
  const main = readFileSync(join(__dirname, '../main.tsx'), 'utf8');
  expect(main.match(/installDecorativeIcons\(\)/g)).toHaveLength(1);
});
