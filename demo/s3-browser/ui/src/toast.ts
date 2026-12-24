import { message as antdMessage } from 'antd';
import { useMemo, type ReactNode } from 'react';
import { showText } from './displayText';
import { alertRole } from './noticeRole';

type Type = 'success' | 'info' | 'warning' | 'error';
type Args = { content: ReactNode; type?: Type; duration?: number; onClose?: () => void; key?: string | number };
type Api = { open: (args: Args & { role: string }) => unknown; destroy: (key?: string | number) => void };
type Content = ReactNode | Args;

const isArgs = (c: Content): c is Args => typeof c === 'object' && c !== null && !Array.isArray(c) && 'content' in c && !('$$typeof' in c);

function wrap(api: Api) {
  const open = (args: Args) => api.open({ ...args, content: typeof args.content === 'string' ? showText(args.content) : args.content, role: alertRole(args.type) });
  const typed = (type: Type) => (content: Content, duration?: number, onClose?: () => void) =>
    open({ type, ...(isArgs(content) ? content : { content, ...(duration === undefined ? {} : { duration }), ...(onClose ? { onClose } : {}) }) });
  return { open, success: typed('success'), info: typed('info'), warning: typed('warning'), error: typed('error'), destroy: (key?: string | number) => api.destroy(key) };
}

/** The same toasts bound to the component tree (its theme and its holder node). */
function useMessage() {
  const [api, holder] = antdMessage.useMessage();
  // A stable handle, as AntD's own: callers list it in effect dependencies.
  const wrapped = useMemo(() => wrap(api as unknown as Api), [api]);
  return [wrapped, holder] as const;
}

/** THE classic toast: a name in the text shows its hidden controls; only an error is an alert, the rest is a status (polite). */
export const message = { ...wrap(antdMessage as unknown as Api), useMessage };
