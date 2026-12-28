// Replication and lifecycle drafts merge onto a new read: rules match the base by uid and the server by name.
import { expect, test } from 'vitest';
import { rulesMerge } from '../components/jobs/rulesMerge';
import { threeWay } from '../draftMerge';
import { withRuleUid } from '../ruleUid';

interface Rule { name: string; prefix: string; enabled: boolean }
interface Cfg { enabled: boolean; tick_interval: string; rules: Rule[] }
const SPEC = rulesMerge<Cfg, Rule>('lifecycle', { settings: { enabled: 'Run it', tick_interval: 'Tick' }, rule: { prefix: 'Scope prefix', enabled: 'Enabled' } });
const rule = (name: string, prefix = 'a/'): Rule => ({ name, prefix, enabled: true });
const cfg = (rules: Rule[], over: Partial<Cfg> = {}): Cfg => ({ enabled: true, tick_interval: '1h', rules, ...over });
const json = (v: unknown) => JSON.parse(JSON.stringify(v));

const base = cfg([withRuleUid(rule('nightly'))]);

test('a rule only the server added is kept, after my rules', () => {
  const mine = cfg([...base.rules, rule('weekly')]);
  const server = cfg([...base.rules, rule('from-b', 'b/')]);
  const out = threeWay(mine, base, server, SPEC);
  expect(out.merged.rules.map((r) => r.name)).toEqual(['nightly', 'weekly', 'from-b']);
  expect(out.conflicts).toEqual([]);
});

test('one name added on both sides with other settings is a conflict', () => {
  const mine = cfg([...base.rules, rule('weekly', 'mine/')]);
  const server = cfg([...base.rules, rule('weekly', 'theirs/')]);
  const out = threeWay(mine, base, server, SPEC);
  expect(out.conflicts.map((c) => c.text)).toEqual(['Rule weekly: added on the server too, with other settings']);
  expect(threeWay(mine, base, server, SPEC, 'server').merged.rules[1].prefix).toBe('theirs/');
});

test('my rename and the server edit of the same rule both survive', () => {
  const mine = cfg([{ ...base.rules[0], name: 'nightly-eu' }]);
  const server = cfg([rule('nightly', 'logs/')]);
  const out = threeWay(mine, base, server, SPEC);
  expect(json(out.merged.rules)).toEqual([{ name: 'nightly-eu', prefix: 'logs/', enabled: true }]);
  expect(out.conflicts).toEqual([]);
});

test('a rule the server removed while I changed it is a conflict', () => {
  const mine = cfg([{ ...base.rules[0], prefix: 'logs/' }]);
  const out = threeWay(mine, base, cfg([]), SPEC);
  expect(out.conflicts.map((c) => c.text)).toEqual(['Rule nightly: removed on the server, and you changed it']);
});

test('the switch and the tick merge as flat fields', () => {
  const mine = cfg(base.rules, { tick_interval: '2h' });
  const server = cfg(base.rules, { enabled: false });
  const out = threeWay(mine, base, server, SPEC);
  expect(out.merged.enabled).toBe(false);
  expect(out.merged.tick_interval).toBe('2h');
});

test('review B1 for rules: the server removed x and added z, I edited x: z stays, x is a conflict', () => {
  const b = cfg([withRuleUid(rule('x')), withRuleUid(rule('y'))]);
  const mine = cfg([{ ...b.rules[0], prefix: 'logs/' }, b.rules[1]]);
  const server = cfg([rule('z', 'z/'), rule('y')]);
  const out = threeWay(mine, b, server, SPEC);
  expect(out.merged.rules.map((r) => r.name)).toEqual(['x', 'y', 'z']);
  expect(out.conflicts.map((c) => c.text)).toEqual(['Rule x: removed on the server, and you changed it']);
});
