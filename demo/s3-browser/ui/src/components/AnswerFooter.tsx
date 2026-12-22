import type { ReactNode } from 'react';

/** The footer of a classic dialog with two or three answers: one row, equal share, a button that does not fit goes to the next row (as the kit dialog). */
export function AnswerFooter({ children }: { children: ReactNode }) {
  return <div className="dg-answers">{children}</div>;
}
