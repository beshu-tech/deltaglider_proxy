import assert from 'node:assert/strict';
import { test } from 'vitest';
import { nextUniqueRuleName } from '../components/ruleNames';

// R11-7: the plain name first; a number only when the name is taken.
test('nextUniqueRuleName: the plain base when it is free', () => {
  assert.equal(nextUniqueRuleName([], 'rule'), 'rule');
  assert.equal(nextUniqueRuleName([], 'expire-old'), 'expire-old');
  assert.equal(nextUniqueRuleName([{ name: 'other' }], 'expire-old'), 'expire-old');
  assert.equal(nextUniqueRuleName([{ name: 'expire-old-1' }, { name: 'expire-old-2' }], 'expire-old'), 'expire-old');
});

test('nextUniqueRuleName: the first free <base>-<n> from 2 when the base is taken', () => {
  assert.equal(nextUniqueRuleName([{ name: 'expire-old' }], 'expire-old'), 'expire-old-2');
  assert.equal(nextUniqueRuleName([{ name: 'rule' }, { name: 'rule-2' }], 'rule'), 'rule-3');
  assert.equal(nextUniqueRuleName([{ name: 'rule' }, { name: 'rule-3' }], 'rule'), 'rule-2');
});
