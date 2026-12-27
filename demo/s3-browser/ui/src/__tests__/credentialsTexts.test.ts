import { expect, test } from 'vitest';
import { KEY_HELP, signingAlert } from '../components/credentialsTexts';
import { signingState } from '../next/credentialsView';
import { citeProblems, fact } from '../test/serverFacts';

/** The server facts of the signing texts of the classic Credentials page. */
const FACTS = {
  pairOnlyWhenEmpty: fact('while no IAM user exists the bootstrap pair signs, else open access if asked, else every request is refused; with IAM users only they sign', ['iam/mod.rs', 'None if open_access_requested => Self::Disabled,'], ['iam/mod.rs', 'Some(pair) => Self::Legacy(pair),'], ['config/mod.rs', 'pub fn empty_iam_outcome(&self) -> crate::iam::EmptyIamOutcome {']),
};

test('the facts of the texts hold', () => {
  expect(citeProblems(FACTS)).toEqual([]);
});

test(`the key help and the Alert follow the rule (${FACTS.pairOnlyWhenEmpty.says})`, () => {
  expect(KEY_HELP).toBe('While no IAM user exists, S3 clients sign with this key. After that, only an IAM user that carries this key ID signs with it.');
  const none = signingAlert({ pair: null, authMode: 'auto', iamUsers: [] });
  expect(none.type).toBe('error');
  expect(none.title).toContain('refuses every S3 request');
  const open = signingAlert({ pair: null, authMode: 'none', iamUsers: [] });
  expect(open).toEqual({ type: 'warning', title: `${signingState({ pair: null, authMode: 'none', iamUsers: [] }).below}.` });
  expect(open.title).toContain('read, write and delete');
  const users = signingAlert({ pair: 'K', authMode: 'none', iamUsers: [{ name: 'dana', access_key_id: 'A' }] });
  expect(users.type).toBe('success');
  expect(users.title).toContain('the bootstrap credentials sign nothing'.replace('the', 'The'));
});
