import { createContext, useContext } from 'react';
import type { ToastMessage } from './logic';

export const ToastContext = createContext<(t: ToastMessage) => void>(() => {});

/** Show a toast: `useToast()({ title })`. */
export function useToast() {
  return useContext(ToastContext);
}
