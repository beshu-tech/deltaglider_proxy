// A dialog title is read in full on a phone, and a destructive dialog names its target in the body.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { render, screen } from '@testing-library/react';
import { expect, test, vi } from 'vitest';
import { ActionDialog } from '../kit/ActionDialog';
import { Dialog } from '../kit/Dialog';

const LONG = 'a-very-long-bucket-name-that-a-phone-would-cut-with-an-ellipsis-releases-eu-central-1';

test('an action dialog title is no truncated text: it wraps, and its rule gives the title a row of its own on a phone', () => {
  render(<ActionDialog title={`Review the Encryption of ${LONG}`} onEscape={vi.fn()}>body</ActionDialog>);
  const title = screen.getByRole('heading', { name: `Review the Encryption of ${LONG}` });
  expect(title).not.toHaveClass('kit-truncate');
  expect(title).not.toHaveAttribute('data-truncate');
  const css = readFileSync(join(__dirname, '..', 'kit', 'kit.css'), 'utf8');
  const phone = css.slice(css.indexOf('@media (max-width: 599px) {\n  /* The title takes a row of its own'));
  expect(phone).toMatch(/\.kit-adialog__head \{[^}]*grid-template-areas:\s*'start end'\s*'title title'/);
  expect(css).toMatch(/\.kit-adialog__title \{[^}]*overflow-wrap: anywhere/);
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
