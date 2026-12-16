import { expect, test } from 'vitest';
import { channelLabel, richParts, SLACK_GUIDE, slackPreview } from '../slackView';

test('bold and code marks split a text into runs', () => {
  expect(richParts('Click **Allow** in `#deploys` now')).toEqual([
    { kind: 'text', text: 'Click ' },
    { kind: 'bold', text: 'Allow' },
    { kind: 'text', text: ' in ' },
    { kind: 'code', text: '#deploys' },
    { kind: 'text', text: ' now' },
  ]);
});

test('a channel shows as Slack shows it', () => {
  expect([channelLabel(' deploys '), channelLabel('#ops'), channelLabel('C0123ABC'), channelLabel('')]).toEqual(['#deploys', '#ops', 'C0123ABC', '']);
});

test('the sample message follows the settings of the way of posting', () => {
  const base = { username: ' Release bot ', channel: 'ops', events: ['ObjectDeleted'], bucket: '', prefix: 'builds/' };
  expect(slackPreview({ ...base, connect: 'webhook' })).toMatchObject({ appName: 'Release bot', verb: 'Deleted', posts: 'webhook channel', bucket: 'releases', key: 'builds/firmware/fw-2.4.1.tar' });
  expect(slackPreview({ ...base, connect: 'bot', events: [] })).toMatchObject({ appName: 'DeltaGlider', verb: 'New object', posts: '#ops' });
});

test('every step of both flows has a title, and the bot flow names the two scopes that the how-to page names', () => {
  for (const steps of Object.values(SLACK_GUIDE)) expect(steps.every((s) => s.title.length > 0)).toBe(true);
  expect(SLACK_GUIDE.bot.flatMap((s) => s.copy ?? [])).toEqual(['chat:write', 'chat:write.public']);
});
