import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { describe, expect, test, vi } from 'vitest';
import { ActionRow, BoxedGroup, LinkRow, SwitchRow } from '../kit/BoxedList';
import { Drawer } from '../kit/Drawer';
import { RadioGroup, TextField } from '../kit/Field';
import { SidebarTree } from '../kit/SidebarTree';
import { StatusText } from '../kit/Status';

describe('boxed-list rows', () => {
  test('a press anywhere on a switch row toggles it; a disabled one does not', async () => {
    const user = userEvent.setup();
    const onChange = vi.fn();
    const { rerender } = render(<SwitchRow title="Default Backend" subtitle="New buckets are created here" isSelected={false} onChange={onChange} />);
    const sw = screen.getByRole('switch', { name: /Default Backend/ });
    expect(sw).not.toBeChecked();
    await user.click(screen.getByText('New buckets are created here'));
    expect(onChange).toHaveBeenCalledWith(true);

    rerender(<SwitchRow title="Default Backend" isSelected onChange={onChange} isDisabled status="Saved" />);
    expect(screen.getByRole('switch', { name: /Default Backend/ })).toBeChecked();
    expect(screen.getByRole('switch', { name: /Default Backend/ })).toBeDisabled();
    await user.click(screen.getByText('Default Backend'));
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(screen.getByText('Saved')).toBeInTheDocument();
  });

  test('a disabled action row is described by its visible reason', async () => {
    const user = userEvent.setup();
    const onPress = vi.fn();
    render(
      <BoxedGroup caption="2 buckets are stored here" captionId="why">
        <ActionRow label="Remove Backend…" destructive isDisabled describedBy="why" onPress={onPress} />
      </BoxedGroup>,
    );
    const row = screen.getByRole('button', { name: 'Remove Backend…' });
    expect(row).toBeDisabled();
    expect(row).toHaveAccessibleDescription('2 buckets are stored here');
    await user.click(row);
    expect(onPress).not.toHaveBeenCalled();
  });

  test('a link row is one link with its title, subtitle and value', () => {
    render(<LinkRow href="/x" title="aws-dr" subtitle="S3-compatible" value={<StatusText tone="bad">Unreachable</StatusText>} />);
    const link = screen.getByRole('link', { name: /aws-dr/ });
    expect(link).toHaveAttribute('href', '/x');
    expect(link).toHaveTextContent('S3-compatible');
    expect(link).toHaveTextContent('Unreachable');
  });

  test('a group title is a heading at the level the view asks for', () => {
    render(<BoxedGroup level={2} title="Health"><div /></BoxedGroup>);
    expect(screen.getByRole('heading', { level: 2, name: 'Health' })).toBeInTheDocument();
  });
});

describe('fields', () => {
  test('a text field with an error is invalid and says why', async () => {
    const user = userEvent.setup();
    function Field() {
      const [v, setV] = useState('');
      return <TextField label="Region" value={v} onChange={setV} description="The S3 region" errorMessage={v ? undefined : 'Enter a region'} />;
    }
    render(<Field />);
    const box = screen.getByRole('textbox', { name: 'Region' });
    expect(box).toHaveAttribute('aria-invalid', 'true');
    expect(box).toHaveAccessibleDescription(/Enter a region/);
    await user.type(box, 'fsn1');
    expect(box).not.toHaveAttribute('aria-invalid');
    expect(box).toHaveAccessibleDescription('The S3 region');
  });

  test('radio options: one selected, arrow keys move the choice', async () => {
    const user = userEvent.setup();
    function Kind() {
      const [v, setV] = useState<'fs' | 's3'>('fs');
      return <RadioGroup label="Type" value={v} onChange={setV} options={[{ value: 'fs', label: 'Local filesystem' }, { value: 's3', label: 'S3-compatible' }]} />;
    }
    render(<Kind />);
    const group = screen.getByRole('radiogroup', { name: 'Type' });
    expect(within(group).getByRole('radio', { name: 'Local filesystem' })).toBeChecked();
    within(group).getByRole('radio', { name: 'Local filesystem' }).focus();
    await user.keyboard('{ArrowDown}');
    expect(within(group).getByRole('radio', { name: 'S3-compatible' })).toBeChecked();
  });
});

describe('navigation', () => {
  test('a category heading names its list; its rows are not children of a parent', () => {
    render(<SidebarTree label="Settings sections" current="b" groups={[{ parent: null, category: 'Storage', rows: [{ id: 'b', label: 'Backends', href: '/b' }] }]} />);
    const list = screen.getByRole('list', { name: 'Storage' });
    const row = within(list).getByRole('link', { name: 'Backends' });
    expect(row).toHaveAttribute('aria-current', 'page');
    expect(row.className).not.toMatch(/child/);
  });

  test('the drawer takes focus to its current row; Esc closes it and focus returns', async () => {
    const user = userEvent.setup();
    function Shell() {
      const [open, setOpen] = useState(false);
      return (
        <>
          <button onClick={() => setOpen(true)}>Settings Sections</button>
          {open && (
            <Drawer onClose={() => setOpen(false)}>
              <SidebarTree label="Settings sections" current="b" groups={[{ parent: null, category: 'Storage', rows: [{ id: 'a', label: 'Buckets', href: '/a' }, { id: 'b', label: 'Backends', href: '/b' }] }]} />
            </Drawer>
          )}
        </>
      );
    }
    render(<Shell />);
    const trigger = screen.getByRole('button', { name: 'Settings Sections' });
    await user.click(trigger);
    expect(screen.getByRole('link', { name: 'Backends' })).toHaveFocus();
    await user.keyboard('{Escape}');
    expect(screen.queryByRole('navigation', { name: 'Settings sections' })).not.toBeInTheDocument();
    expect(trigger).toHaveFocus();
  });

  test('a status says its state in words, with an icon for every tone but neutral', () => {
    const { container } = render(
      <>
        <StatusText tone="ok">Reachable</StatusText>
        <StatusText tone="neutral">Not checked</StatusText>
      </>,
    );
    const [ok, neutral] = container.querySelectorAll('.kit-status');
    expect(ok).toHaveAttribute('data-tone', 'ok');
    expect(ok.querySelector('svg')).not.toBeNull();
    expect(neutral.querySelector('svg')).toBeNull();
    expect(screen.getByText('Not checked')).toBeInTheDocument();
  });
});
