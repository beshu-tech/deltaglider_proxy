// A dialog title is read in full on a phone, and a destructive dialog names its target in the body.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { render, screen } from '@testing-library/react';
import { expect, test, vi } from 'vitest';
import { ActionDialog } from '../kit/ActionDialog';
import { Dialog } from '../kit/Dialog';

const LONG = 'a-very-long-bucket-name-that-a-phone-would-cut-with-an-ellipsis-releases-eu-central-1';

test('an action dialog title is no truncated text: it wraps, and a long one gets a row of its own on a phone', () => {
  render(<ActionDialog title={`Review the Encryption of ${LONG}`} onEscape={vi.fn()}>body</ActionDialog>);
  const title = screen.getByRole('heading', { name: `Review the Encryption of ${LONG}` });
  expect(title).not.toHaveClass('kit-truncate');
  expect(title).not.toHaveAttribute('data-truncate');
  const css = readFileSync(join(__dirname, '..', 'kit', 'kit.css'), 'utf8');
  expect(screen.getByRole('heading', { name: `Review the Encryption of ${LONG}` }).parentElement).toHaveClass('kit-adialog__head--long');
  const phone = css.slice(css.indexOf('@media (max-width: 599px) {\n  /* A short title stays between'));
  expect(phone).toMatch(/\.kit-adialog__head--long \{[^}]*grid-template-areas:\s*'start end'\s*'title title'/);
  expect(css).toMatch(/\.kit-adialog__title \{[^}]*overflow-wrap: anywhere/);
});

test('a short action dialog title stays between the buttons on a phone', () => {
  render(<ActionDialog title="Upload Files" onEscape={vi.fn()}>body</ActionDialog>);
  expect(screen.getByRole('heading', { name: 'Upload Files' }).parentElement).not.toHaveClass('kit-adialog__head--long');
});

test('a destructive dialog starts its body with the kind and the name of its target', () => {
  render(
    <Dialog isOpen onCancel={vi.fn()} title={`Remove Backend ${LONG}?`} actionLabel="Remove Backend" destructive target={{ kind: 'Backend', name: LONG }} onAction={vi.fn()}>
      <p>The proxy forgets this backend</p>
    </Dialog>,
  );
  const body = screen.getByRole('alertdialog').querySelector('.kit-dialog__content')!;
  expect(body.firstElementChild).toHaveTextContent(`Backend ${LONG}`);
  expect(body.firstElementChild).toHaveClass('kit-dialog__target');
});

test('an action dialog with a target starts its body with it', () => {
  render(
    <ActionDialog title="Review" onEscape={vi.fn()} target={{ kind: 'Bucket', name: LONG }} action={{ label: 'Apply', variant: 'destructive', onPress: vi.fn() }}>
      <p>The bucket stops encrypting</p>
    </ActionDialog>,
  );
  const first = screen.getByRole('dialog').querySelector('.kit-adialog__fields')!.firstElementChild!;
  expect(first).toHaveClass('kit-dialog__target');
  expect(first).toHaveTextContent(`Bucket ${LONG}`);
});

// The compiler refuses these (a line that compiles fails `tsc` through its expect-error): no destructive dialog without a target.
test('a destructive Dialog or ActionDialog without a target does not compile', () => {
  const noop = vi.fn();
  const refused = [
    // @ts-expect-error a destructive Dialog names its target
    <Dialog isOpen onCancel={noop} title="Delete?" actionLabel="Delete" destructive onAction={noop} />,
    // @ts-expect-error a Dialog that may be destructive names its target
    <Dialog isOpen onCancel={noop} title="Delete?" actionLabel="Delete" destructive={Math.random() > 0.5} onAction={noop} />,
    // @ts-expect-error an ActionDialog whose action is destructive names its target
    <ActionDialog title="Apply" onEscape={noop} action={{ label: 'Apply', variant: 'destructive', onPress: noop }}>x</ActionDialog>,
    // @ts-expect-error an ActionDialog whose action may be destructive names its target
    <ActionDialog title="Apply" onEscape={noop} action={{ label: 'Apply', variant: Math.random() > 0.5 ? 'destructive' : 'suggested', onPress: noop }}>x</ActionDialog>,
  ];
  expect(refused).toHaveLength(4);
  // A dialog that is not destructive needs none.
  const fine = [
    <Dialog key="a" isOpen onCancel={noop} title="Shortcuts" />,
    <ActionDialog key="b" title="Apply" onEscape={noop} action={{ label: 'Apply', onPress: noop }}>x</ActionDialog>,
  ];
  expect(fine).toHaveLength(2);
});

test('R24-6: a short title with two long button labels takes a row of its own on a phone', () => {
  render(
    <ActionDialog title="Import Settings YAML" onEscape={vi.fn()} cancel={{ label: 'Cancel', onPress: vi.fn() }} action={{ label: 'Confirm and Check Again', onPress: vi.fn() }}>
      body
    </ActionDialog>,
  );
  expect(screen.getByRole('heading', { name: 'Import Settings YAML' }).parentElement).toHaveClass('kit-adialog__head--long');
});

test('R24-6: a short title with short labels stays between the buttons', () => {
  render(
    <ActionDialog title="Import Settings YAML" onEscape={vi.fn()} cancel={{ label: 'Cancel', onPress: vi.fn() }} action={{ label: 'Check YAML', onPress: vi.fn() }}>
      body
    </ActionDialog>,
  );
  expect(screen.getByRole('heading', { name: 'Import Settings YAML' }).parentElement).not.toHaveClass('kit-adialog__head--long');
});
