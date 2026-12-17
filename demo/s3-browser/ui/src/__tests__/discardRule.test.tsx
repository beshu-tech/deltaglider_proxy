// R3-01, R3-02, R3-04: THE discard rule. Every control type counts, Cancel asks like Esc, an untouched dialog never asks.
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { Checkbox, Radio, Switch } from 'antd';
import { useEffect, useState } from 'react';
import { expect, test, vi } from 'vitest';
import { GuardedCancel, GuardedModal } from '../components/GuardedModal';
import { ActionDialog } from '../kit/ActionDialog';

const kit = (close: () => void, children: React.ReactNode) => (
  <ActionDialog title="New Rule" onEscape={close} cancel={{ label: 'Cancel', onPress: close }} action={{ label: 'Add Rule', onPress: vi.fn() }}>
    {children}
  </ActionDialog>
);

const CONTROLS: Array<[string, React.ReactNode, string]> = [
  ['checkbox', <input key="c" type="checkbox" aria-label="Flag" />, 'Flag'],
  ['radio', <div key="r" role="radiogroup"><input type="radio" name="m" aria-label="One" defaultChecked /><input type="radio" name="m" aria-label="Two" /></div>, 'Two'],
  ['switch', <input key="s" type="checkbox" role="switch" aria-label="Enabled" />, 'Enabled'],
  ['select', <select key="sel" aria-label="Mode"><option value="a">A</option><option value="b">B</option></select>, 'Mode'],
];

for (const [name, node, label] of CONTROLS) {
  test(`kit: a changed ${name} asks on Esc and on Cancel`, async () => {
    const close = vi.fn();
    render(kit(close, node));
    const el = screen.getByLabelText(label);
    if (name === 'select') await userEvent.selectOptions(el, 'b');
    else await userEvent.click(el);
    await userEvent.keyboard('{Escape}');
    await screen.findByRole('alertdialog', { name: 'Discard Your Input?' });
    expect(close).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole('button', { name: 'Keep Editing' }));
    await userEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    await screen.findByRole('alertdialog', { name: 'Discard Your Input?' });
    expect(close).not.toHaveBeenCalled();
    await userEvent.click(screen.getByRole('button', { name: 'Discard' }));
    expect(close).toHaveBeenCalledTimes(1);
  });
}

test('kit: a control changed and changed back closes with no question', async () => {
  const close = vi.fn();
  render(kit(close, CONTROLS[0][1]));
  await userEvent.click(screen.getByLabelText('Flag'));
  await userEvent.click(screen.getByLabelText('Flag'));
  await userEvent.click(screen.getByRole('button', { name: 'Cancel' }));
  expect(close).toHaveBeenCalledTimes(1);
});

test('kit: Cancel on an untouched dialog closes at once', async () => {
  const close = vi.fn();
  render(kit(close, <input aria-label="Name" />));
  await userEvent.click(screen.getByRole('button', { name: 'Cancel' }));
  expect(close).toHaveBeenCalledTimes(1);
});

test('kit: Cancel of a step that keeps its input (escapeKeepsInput) does not ask', async () => {
  const close = vi.fn();
  render(
    <ActionDialog title="Review" onEscape={close} escapeKeepsInput cancel={{ label: 'Back', onPress: close }} action={{ label: 'Apply', onPress: vi.fn() }}>
      <input aria-label="Name" />
    </ActionDialog>,
  );
  await userEvent.type(screen.getByLabelText('Name'), 'abc');
  await userEvent.click(screen.getByRole('button', { name: 'Back' }));
  expect(close).toHaveBeenCalledTimes(1);
});

const classic = (close: () => void, children: React.ReactNode) => (
  <GuardedModal open title="Create bucket" onCancel={close} footer={<GuardedCancel />}>
    {children}
  </GuardedModal>
);

const CLASSIC: Array<[string, React.ReactNode, string]> = [
  ['checkbox', <Checkbox key="c">Flag</Checkbox>, 'Flag'],
  ['radio', <Radio.Group key="r" defaultValue="a"><Radio value="a">One</Radio><Radio value="b">Two</Radio></Radio.Group>, 'Two'],
  ['switch', <Switch key="s" aria-label="Enabled" />, 'Enabled'],
];

for (const [name, node, label] of CLASSIC) {
  test(`classic: a changed ${name} asks on Esc`, async () => {
    const close = vi.fn();
    render(classic(close, node));
    await userEvent.click(name === 'switch' ? screen.getByRole('switch') : screen.getByLabelText(label));
    await userEvent.keyboard('{Escape}');
    expect((await screen.findAllByText('Discard your input?')).length).toBeGreaterThan(0);
    expect(close).not.toHaveBeenCalled();
  });
}

test('classic: a dialog whose field count changes after the first render, untouched, closes with no question', async () => {
  const close = vi.fn();
  function Late() {
    const [on, setOn] = useState(false);
    useEffect(() => setOn(true), []);
    return classic(close, <>{on && <input aria-label="Late" />}<input aria-label="Name" /></>);
  }
  render(<Late />);
  await userEvent.keyboard('{Escape}');
  expect(close).toHaveBeenCalledTimes(1);
});

// R3-04: a dialog that opens after the first render holds no fields at the first count; pressing Cancel is no change.
test('classic: opening later, then pressing Cancel with nothing changed closes with no question', async () => {
  const close = vi.fn();
  const { rerender } = render(<GuardedModal open={false} title="Create bucket" onCancel={close} footer={<GuardedCancel />}><input aria-label="Name" /></GuardedModal>);
  rerender(<GuardedModal open title="Create bucket" onCancel={close} footer={<GuardedCancel />}><input aria-label="Name" /></GuardedModal>);
  await userEvent.click(await screen.findByRole('button', { name: 'Cancel' }));
  expect(screen.queryByText('Discard your input?')).toBeNull();
  expect(close).toHaveBeenCalledTimes(1);
});

test('kit: fields that load after the first render, then Cancel with nothing changed, closes with no question', async () => {
  const close = vi.fn();
  function Loading() {
    const [more, setMore] = useState(false);
    useEffect(() => {
      const id = window.setTimeout(() => setMore(true), 20);
      return () => window.clearTimeout(id);
    }, []);
    return kit(close, <><input aria-label="Name" />{more && <><input aria-label="Extra" /><input type="radio" name="x" aria-label="Choice" /></>}</>);
  }
  render(<Loading />);
  await screen.findByLabelText('Extra');
  await userEvent.click(screen.getByRole('button', { name: 'Cancel' }));
  expect(screen.queryByRole('alertdialog')).toBeNull();
  expect(close).toHaveBeenCalledTimes(1);
});

// R3-04: a button that only took focus, with fields loaded late, is no change.
test('classic: Esc with a button focused after late fields, nothing changed, closes with no question', async () => {
  const close = vi.fn();
  function Late() {
    const [on, setOn] = useState(false);
    const [, tick] = useState(0);
    useEffect(() => {
      const id = window.setTimeout(() => setOn(true), 20);
      // A later render of the dialog's owner, as any poll or query result causes.
      const id2 = window.setInterval(() => tick((n) => n + 1), 30);
      return () => {
        window.clearTimeout(id);
        window.clearInterval(id2);
      };
    }, []);
    return classic(close, <><button type="button">Download</button><input aria-label="Name" />{on && <input aria-label="Late" />}</>);
  }
  render(<Late />);
  await screen.findByLabelText('Late');
  screen.getByRole('button', { name: 'Download' }).focus();
  await new Promise((r) => setTimeout(r, 100));
  await userEvent.keyboard('{Escape}');
  expect(screen.queryByText('Discard your input?')).toBeNull();
  expect(close).toHaveBeenCalledTimes(1);
});
