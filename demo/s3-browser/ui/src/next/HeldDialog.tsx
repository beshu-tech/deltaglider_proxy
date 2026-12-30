// THE confirm dialog of a row: its words come from the held row (`useHeldRow`).
import type { ReactNode } from 'react';
import { BoxedGroup, CheckRow } from '../kit/BoxedList';
import { Dialog, type DialogTarget } from '../kit/Dialog';
import type { Held, Mark } from './heldRow';
import type { HeldRow, PressOptions } from './useHeldRow';

/** The words of a confirmation, from the held row: they follow the stored row after a refusal. */
export interface HeldSpec {
  title: string;
  verb: string;
  busy: string;
  target: DialogTarget;
  destructive: boolean;
  body: ReactNode;
}

/** THE confirm dialog of a row: its words come from the held row, a linked change waits for its tick, the press goes through `press`. */
export function HeldDialog<R, K, A, M extends Mark | null = Mark | null>({ held, spec, onAction, options }: {
  held: HeldRow<R, K, A, M>;
  spec: (row: R, action: A) => HeldSpec;
  onAction: (row: Held<R, K, M>, action: A) => Promise<void>;
  options: PressOptions | ((action: A) => PressOptions);
}) {
  const s = held.state;
  const words = s ? spec(s.held.row, s.action) : null;
  const waits = s ? s.ticks.some((c) => !s.ticked.includes(c.path)) : false;
  return (
    <Dialog
      isOpen={s !== null}
      title={words?.title ?? ''}
      actionLabel={words?.verb ?? ''}
      busyLabel={words?.busy ?? ''}
      destructive={words?.destructive ?? false}
      target={words?.target ?? { kind: '', name: '' }}
      ticks={s !== null && s.ticks.length > 0}
      isActionDisabled={waits}
      onCancel={held.close}
      onAction={() => (s ? held.press(onAction, typeof options === 'function' ? options(s.action) : options) : undefined)}
    >
      {words?.body}
      {s && s.ticks.length > 0 && (
        <BoxedGroup title="Changed by Another Admin" caption="Tick each line: your change goes with their value">
          {s.ticks.map((c) => (
            <CheckRow
              key={c.path}
              title={`${words?.verb ?? ''} with their ${c.label}`}
              isSelected={s.ticked.includes(c.path)}
              onChange={(on) => held.setTicked(on ? [...s.ticked, c.path] : s.ticked.filter((p) => p !== c.path))}
            />
          ))}
        </BoxedGroup>
      )}
    </Dialog>
  );
}
