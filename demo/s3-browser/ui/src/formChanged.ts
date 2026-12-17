import { useLayoutEffect, useRef, useState, type RefObject, type SyntheticEvent } from 'react';

type Field = HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement;
const FIELDS = 'input:not([type="hidden"]), textarea, select';
// A picked option or a flipped switch is no native input event; a press on one counts as a change.
const TOGGLES = '.ant-select-item-option, .ant-switch, [role="switch"], [role="option"], [role="menuitemradio"]';

/** The value of a field as the user sees it: a box by its state, a file picker by its count. */
function fieldValue(f: Field): string {
  if (f instanceof HTMLInputElement) {
    if (f.type === 'checkbox' || f.type === 'radio') return String(f.checked);
    if (f.type === 'file') return String(f.files?.length ?? 0);
  }
  return f.value;
}

const asField = (t: EventTarget | null): Field | null => (t instanceof HTMLElement && t.matches(FIELDS) ? (t as Field) : null);

/**
 * THE rule for "did the user change this dialog": a field the user touched that no longer holds its
 * start value (typed and cleared again is no change), a picked option or flipped switch, or fields
 * that a pressed button added or removed (Add Header). A value that code sets before the user
 * touches the field is its start value. Both interfaces' dialogs ask before they discard on this.
 */
export function useFormChanged(box: RefObject<HTMLElement | null>) {
  const base = useRef(new WeakMap<Field, string>());
  const touched = useRef(new WeakSet<Field>());
  // A changed field that leaves the page (a step shows a review, then comes back with new elements) keeps the change.
  const touchedList = useRef<Field[]>([]);
  const carried = useRef(false);
  const lastChanged = useRef(false);
  const startCount = useRef<number | null>(null);
  const pressed = useRef(false);
  const toggled = useRef(false);
  const [changed, setChanged] = useState(false);
  const fields = () => [...(box.current?.querySelectorAll<Field>(FIELDS) ?? [])];
  const seed = (list: Field[]) => {
    for (const f of list) if (!touched.current.has(f)) base.current.set(f, fieldValue(f));
  };
  const compute = () => {
    const list = fields();
    startCount.current ??= list.length;
    const reshaped = pressed.current && list.length !== startCount.current;
    if (lastChanged.current && touchedList.current.some((f) => !f.isConnected)) carried.current = true;
    touchedList.current = touchedList.current.filter((f) => f.isConnected);
    lastChanged.current = carried.current || toggled.current || reshaped || list.some((f) => touched.current.has(f) && fieldValue(f) !== base.current.get(f));
    return lastChanged.current;
  };
  // eslint-disable-next-line react-hooks/exhaustive-deps -- reads the live DOM each render; the equality check stops the loop
  useLayoutEffect(() => {
    seed(fields());
    const next = compute();
    setChanged((cur) => (cur === next ? cur : next));
  });
  // Before a press, a key or a focus reaches a field, its value is the start value.
  const before = (e: SyntheticEvent) => {
    const f = asField(e.target);
    if (f) seed([f]);
    if (e.target instanceof HTMLElement) {
      if (e.target.closest('button')) pressed.current = true;
      if (e.type === 'click' && e.target.closest(TOGGLES)) toggled.current = true;
    }
  };
  const after = (e: SyntheticEvent) => {
    const f = asField(e.target);
    if (f) {
      touched.current.add(f);
      if (!touchedList.current.includes(f)) touchedList.current.push(f);
    }
    setChanged(compute());
  };
  // Start clean: a dialog that stays mounted while closed (count 0 until it opens), or another dialog in the same place.
  const reset = (recount = false) => {
    startCount.current = recount ? fields().length : null;
    pressed.current = false;
    toggled.current = false;
    touched.current = new WeakSet();
    touchedList.current = [];
    carried.current = false;
    lastChanged.current = false;
    setChanged(false);
  };
  return {
    changed,
    reset,
    handlers: {
      onFocusCapture: before,
      onPointerDownCapture: before,
      onKeyDownCapture: before,
      onClickCapture: before,
      onInput: after,
      onChange: after,
    },
  };
}
