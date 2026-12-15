// A fact that a UI text states about the server names the Rust code that holds it: a file under
// src/ and a token that the code must contain. A cite that no longer matches fails the test.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';

export type Cite = readonly [file: string, token: string];
export interface ServerFact {
  says: string;
  cites: readonly Cite[];
}

/** A token that is a common word would match anywhere: it must be at least this long. */
const MIN_TOKEN_CHARS = 8;
/** A token that occurs more often than this does not point at one place. */
export const MAX_TOKEN_HITS = 3;

export function fact(says: string, ...cites: Cite[]): ServerFact {
  return { says, cites };
}

const RUST_SRC = new URL('../../../../../src/', import.meta.url).pathname;
const readRust = (file: string) => readFileSync(join(RUST_SRC, file), 'utf8');

/** The code of the file without its comment lines and its `#[cfg(test)] mod x { .. }` blocks (rustfmt closes a block at its own indent). */
function codeOf(source: string): string {
  const code: string[] = [];
  let close: string | null = null;
  const lines = source.split('\n');
  for (const [i, line] of lines.entries()) {
    if (close !== null) {
      if (line === close) close = null;
      continue;
    }
    const mod = /^(\s*)(pub(\([a-z]+\))? )?mod \w+\s*\{$/.exec(line);
    if (mod && /^\s*#\[cfg\(test\)\]/.test(lines[i - 1] ?? '')) close = `${mod[1]}}`;
    else if (!/^\s*\/\//.test(line)) code.push(line);
  }
  return code.join('\n');
}

/** What is wrong with the cites of `facts`; empty when every token holds. `read` is for the test of this helper. */
export function citeProblems(facts: Record<string, ServerFact>, read: (file: string) => string = readRust): string[] {
  const problems: string[] = [];
  const code = new Map<string, string>();
  for (const [name, f] of Object.entries(facts)) {
    if (!f.says.trim()) problems.push(`${name}: says nothing`);
    if (f.cites.length === 0) problems.push(`${name}: no cite`);
    for (const [file, token] of f.cites) {
      const where = `${name}: ${file} ${JSON.stringify(token)}`;
      if (file.startsWith('/') || file.includes('..')) {
        problems.push(`${where}: the file is a path under src/`);
        continue;
      }
      if (token.length < MIN_TOKEN_CHARS) {
        problems.push(`${where}: the token has at least ${MIN_TOKEN_CHARS} characters`);
        continue;
      }
      let text = code.get(file);
      if (text === undefined) {
        try {
          text = codeOf(read(file));
        } catch {
          problems.push(`${where}: the file cannot be read`);
          continue;
        }
        code.set(file, text);
      }
      const hits = text.split(token).length - 1;
      if (hits === 0) problems.push(`${where}: not in the code of the file`);
      else if (hits > MAX_TOKEN_HITS) problems.push(`${where}: ${hits} places; pick a token that is in at most ${MAX_TOKEN_HITS}`);
    }
  }
  return problems;
}
