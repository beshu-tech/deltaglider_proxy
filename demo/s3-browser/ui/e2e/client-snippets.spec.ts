/**
 * The client setup snippets of the secret step (src/next/clientSnippets.ts),
 * run as the user would: each file saved under a fresh HOME, then the real
 * client does PUT, GET and LIST against the e2e proxy with the bootstrap keys.
 * The endpoint names `localhost`, not an IP address: a client that ignored the
 * path-style setting would send `<bucket>.localhost` and fail.
 *
 * A client missing on the host skips its test, unless CLIENT_SNIPPETS_REQUIRED
 * is set (CI installs the three clients and sets it). Override the binaries
 * with SNIPPET_AWS, SNIPPET_PYTHON (one that has boto3) and SNIPPET_RCLONE.
 */
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { expect, test } from '@playwright/test';
import { clientSnippets, type ClientId } from '../src/next/clientSnippets';

test.skip(process.env.E2E_AUTH !== 'bootstrap', 'signs with the bootstrap keys');

const BIN: Record<ClientId, string> = {
  aws: process.env.SNIPPET_AWS ?? 'aws',
  boto3: process.env.SNIPPET_PYTHON ?? 'python3',
  rclone: process.env.SNIPPET_RCLONE ?? 'rclone',
};
const PROBE: Record<ClientId, string[]> = { aws: ['--version'], boto3: ['-c', 'import boto3'], rclone: ['version'] };

function available(id: ClientId): boolean {
  return spawnSync(BIN[id], PROBE[id], { stdio: 'ignore' }).status === 0;
}

/** A HOME with the snippet's files at their paths; the environment holds no AWS variable. */
function home(id: ClientId, endpoint: string) {
  const dir = mkdtempSync(join(tmpdir(), `snippet-${id}-`));
  const snippet = clientSnippets({ user: `e2e+${id}@example`, accessKeyId: process.env.E2E_ACCESS_KEY!, secret: process.env.E2E_SECRET_KEY!, endpoint }).find((s) => s.id === id)!;
  for (const f of snippet.files) {
    const path = join(dir, f.path.replace(/^~\//, ''));
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, f.text);
  }
  const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !k.startsWith('AWS_') && k !== 'XDG_CONFIG_HOME' && !k.startsWith('RCLONE_')));
  const run = (args: string[], input?: string) => execFileSync(BIN[id], args, { cwd: dir, env: { ...env, HOME: dir }, input, encoding: 'utf8', timeout: 60_000 });
  return { dir, snippet, run };
}

const endpointOf = (baseURL: string | undefined) => (baseURL ?? '').replace('127.0.0.1', 'localhost');
const BODY = 'hello from the snippet test\n';

for (const id of ['aws', 'rclone', 'boto3'] as const) {
  test(`${id}: the snippet does PUT, GET and LIST against the proxy`, async ({ baseURL }) => {
    if (!available(id)) {
      if (process.env.CLIENT_SNIPPETS_REQUIRED) throw new Error(`${BIN[id]} is not on this host`);
      test.skip(true, `${BIN[id]} is not on this host`);
    }
    const { dir, snippet, run } = home(id, endpointOf(baseURL));
    const bucket = `snip-${id}-${Date.now().toString(36)}`;
    const key = `dir/${id}.txt`;
    writeFileSync(join(dir, 'body.txt'), BODY);
    const [cmd, ...args] = snippet.run.split(' ');
    if (id === 'aws') {
      const p = ['--profile', args[1]];
      run([...p, 's3', 'mb', `s3://${bucket}`]);
      run([...p, 's3', 'cp', 'body.txt', `s3://${bucket}/${key}`]);
      expect(run([...p, 's3', 'cp', `s3://${bucket}/${key}`, '-'])).toBe(BODY);
      expect(run([...p, 's3', 'ls', `s3://${bucket}/dir/`])).toContain(`${id}.txt`);
      expect(run(args)).toContain(bucket);
    } else if (id === 'rclone') {
      const remote = args[1];
      run(['mkdir', `${remote}${bucket}`]);
      run(['copyto', 'body.txt', `${remote}${bucket}/${key}`]);
      expect(run(['cat', `${remote}${bucket}/${key}`])).toBe(BODY);
      expect(run(['lsf', `${remote}${bucket}/dir`])).toContain(`${id}.txt`);
      expect(run(args)).toContain(bucket);
    } else {
      const script = snippet.files.find((f) => f.path.endsWith('.py'))!;
      // The snippet as saved, then the three operations on its client.
      const ops = `${script.text}\ns3.create_bucket(Bucket="${bucket}")\ns3.put_object(Bucket="${bucket}", Key="${key}", Body=${JSON.stringify(BODY)}.encode())\nprint(s3.get_object(Bucket="${bucket}", Key="${key}")["Body"].read().decode(), end="")\nprint(",".join(o["Key"] for o in s3.list_objects_v2(Bucket="${bucket}", Prefix="dir/")["Contents"]))\n`;
      writeFileSync(join(dir, 'ops.py'), ops);
      const out = run(['ops.py']);
      expect(out).toContain(BODY + key);
      expect(run([args[0]])).toContain(bucket);
    }
    expect(cmd).toBe(id === 'boto3' ? 'python3' : id);
  });
}
