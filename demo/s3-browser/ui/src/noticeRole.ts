/** The ARIA role of a notice: an error needs attention now (alert); anything else is told politely (status). */
export function alertRole(type: string | undefined): 'alert' | 'status' {
  return type === 'error' ? 'alert' : 'status';
}
