/** THE words of the question that asks before a write replaces existing objects (upload, copy, move). Pure. */
import { agree, getFileName, quantity } from './utils';

/** The names of the two answers. */
export interface OverwriteAnswers {
  skip: string;
  replace: string;
}

/** The buttons of the question in both interfaces: the question names them. Skip is the primary button, Replace the quiet red one. */
export const OVERWRITE_ANSWERS: OverwriteAnswers = { skip: 'Skip Existing', replace: 'Replace Existing' };

export interface OverwriteFacts {
  /** The objects that exist already. */
  existing: number;
  /** The other objects of the run that do not clash. */
  rest: number;
  /** What the run writes: 'object' or 'file'. */
  thing: 'object' | 'file';
  /** Past participle of the run: 'copied', 'moved' or 'uploaded'. */
  done: 'copied' | 'moved' | 'uploaded';
  /** A move deletes the sources: the answers say what happens to them. */
  moves: boolean;
  /** Names of some existing objects; empty when the title names them. */
  examples: string[];
  /** Where they are, when the dialog does not say so itself. */
  where: string | null;
  answers: OverwriteAnswers;
}

/** The three lines: the examples, what the first answer does, what the second answer does. */
export function overwriteBody(f: OverwriteFacts): string[] {
  const n = f.existing;
  const sources = f.moves ? agree(n, 'its source is', 'their sources are') : '';
  const list = f.examples.slice(0, 3).join(', ');
  const more = n > 3 && f.examples.length > 0 ? ` and ${(n - 3).toLocaleString('en-US')} more` : '';
  const lines: string[] = [];
  if (f.examples.length > 0) lines.push(`${f.where ? `In ${f.where}` : 'Already there'}: ${list}${more}.`);
  const others = f.rest > 0 ? `the other ${quantity(f.rest, f.thing)} ${agree(f.rest, 'is', 'are')} ${f.done}` : `nothing is ${f.done}`;
  lines.push(
    `${f.answers.skip}: ${agree(n, 'the existing object stays', `the ${n.toLocaleString('en-US')} existing objects stay`)} as ${agree(n, 'it is', 'they are')}${f.moves ? ` and ${sources} not deleted` : ''}; ${others}.`,
    `${f.answers.replace}: ${agree(n, 'the existing object is', `the ${n.toLocaleString('en-US')} existing objects are`)} replaced and cannot be restored${f.moves ? `; ${sources} deleted` : ''}.`,
  );
  return lines;
}

/** The question before an upload replaces `existing` keys of a batch of `total` files. `where` names the folder when the dialog does not. */
export function uploadQuestion(existing: string[], total: number, where: string | null = null): { title: string; body: string[] } {
  const n = existing.length;
  const names = existing.map(getFileName);
  return {
    title: n === 1 ? `“${names[0]}” already exists here` : `${n.toLocaleString()} objects already exist here`,
    body: overwriteBody({ existing: n, rest: total - n, thing: 'file', done: 'uploaded', moves: false, examples: n === 1 ? [] : names, where, answers: OVERWRITE_ANSWERS }),
  };
}

/** The row of a file that the user chose to leave out: an object with its name exists. */
export const SKIPPED_REASON = 'Not uploaded: an object with this name already exists';
