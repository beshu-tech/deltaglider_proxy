// The cite check of the FACTS tables (deliveryView, jobRunsView, logsView, rulesView) must fail for a
// false cite: each case below is one way that a cite goes wrong.
import { describe, expect, test } from 'vitest';
import { citeProblems, fact, MAX_TOKEN_HITS } from '../test/serverFacts';

const SOURCE = [
  '// SPDX',
  '// the comment names OnlyInAComment here',
  'const PAGE_KEYS: usize = 1000;',
  'let a = repeated_token_here();',
  'let b = repeated_token_here();',
  'let c = repeated_token_here();',
  'let d = repeated_token_here();',
  '#[cfg(test)]',
  'fn a_test_helper_before_the_module() {}',
  'let kept_after_a_cfg_test_item = 1;',
  '#[cfg(test)]',
  'pub(crate) mod test_clock {',
  '    fn skew() { only_in_the_tests(); }',
  '}',
  'let kept_after_a_test_module = 1;',
  '#[cfg(test)]',
  'mod tests {',
  '    fn t() { only_in_the_tests(); }',
  '}',
].join('\n');
const read = (file: string) => {
  if (file === 'a.rs') return SOURCE;
  throw new Error('no such file');
};
const problems = (...cites: [string, string][]) => citeProblems({ f: fact('says', ...cites) }, read);

describe('citeProblems', () => {
  test('a token that the code holds passes', () => {
    expect(problems(['a.rs', 'PAGE_KEYS: usize = 1000'])).toEqual([]);
  });
  test('a token that the code lost fails (the value changed)', () => {
    expect(problems(['a.rs', 'PAGE_KEYS: usize = 500'])).toEqual([expect.stringContaining('not in the code')]);
  });
  test('a token in a comment only fails', () => {
    expect(problems(['a.rs', 'OnlyInAComment'])).toEqual([expect.stringContaining('not in the code')]);
  });
  test('a cfg(test) item that is not a module does not end the code', () => {
    expect(problems(['a.rs', 'kept_after_a_cfg_test_item'])).toEqual([]);
  });
  test('a test module in the middle does not end the code', () => {
    expect(problems(['a.rs', 'kept_after_a_test_module'])).toEqual([]);
  });
  test('a token in the test modules only fails', () => {
    expect(problems(['a.rs', 'only_in_the_tests'])).toEqual([expect.stringContaining('not in the code')]);
  });
  test(`a token in more than ${MAX_TOKEN_HITS} places fails`, () => {
    expect(problems(['a.rs', 'repeated_token_here'])).toEqual([expect.stringContaining('4 places')]);
  });
  test('a token over two lines passes when both lines are there', () => {
    expect(problems(['a.rs', 'let a = repeated_token_here();\nlet b = repeated_token_here();'])).toEqual([]);
  });
  test('a short token, a missing file and an escaping path fail', () => {
    expect(problems(['a.rs', 'PAGE'])).toEqual([expect.stringContaining('at least')]);
    expect(problems(['b.rs', 'PAGE_KEYS: usize'])).toEqual([expect.stringContaining('cannot be read')]);
    expect(problems(['../Cargo.toml', 'PAGE_KEYS: usize'])).toEqual([expect.stringContaining('path under src/')]);
  });
  test('a fact with no cite or no words fails', () => {
    expect(citeProblems({ f: fact('says') }, read)).toEqual(['f: no cite']);
    expect(citeProblems({ f: fact(' ', ['a.rs', 'PAGE_KEYS: usize']) }, read)).toEqual(['f: says nothing']);
  });
  test('the repository source is readable from here', () => {
    expect(citeProblems({ f: fact('the log ring has a default size', ['logs.rs', 'pub const REPLAY_MAX: usize = 2000;']) })).toEqual([]);
  });
});
