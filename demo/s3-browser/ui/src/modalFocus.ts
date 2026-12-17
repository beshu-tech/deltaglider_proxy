import { Modal } from 'antd';
import { focusAfterRemoval, focusOpener, installLayerFocusReturn } from './kit/focus';

interface Config {
  afterClose?: () => void;
  /** The control that stands behind the question (its dialog's opener), when the focused one is inside a layer that closes with it. */
  returnFocusTo?: HTMLElement | null;
}
type Open = (config: Config) => unknown;

const KINDS = ['confirm', 'info', 'success', 'warning', 'error'] as const;

/**
 * Every AntD modal and drawer, and every static one (Modal.confirm and its kin), gives focus back to the control that
 * opened it, or to the page when that control is gone: one rule here, so no call site has to remember it. Call once at start-up.
 */
export function installModalFocusReturn(): () => void {
  const stopLayers = installLayerFocusReturn();
  const statics = Modal as unknown as Record<string, Open & { returnsFocus?: true }>;
  for (const kind of KINDS) {
    const open = statics[kind];
    if (open.returnsFocus) continue;
    const wrapped: Open & { returnsFocus?: true } = ({ returnFocusTo, ...config }) => {
      const opener = returnFocusTo === undefined ? focusOpener() : returnFocusTo;
      return open({
        ...config,
        afterClose: () => {
          config.afterClose?.();
          focusAfterRemoval(opener);
        },
      });
    };
    wrapped.returnsFocus = true;
    statics[kind] = wrapped;
  }
  return stopLayers;
}
