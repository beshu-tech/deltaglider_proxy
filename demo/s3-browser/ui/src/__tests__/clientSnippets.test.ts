import { expect, test } from 'vitest';
import { clientEndpoint, clientSnippets, maskedText, profileName, SNIPPET_MASK } from '../next/clientSnippets';

// A fixed test value, never a real key.
const SECRET = 'TESTSECRETabcdefghijklmnopqrstuvwxyz0123';
const KEYS = { user: 'ci-uploader', accessKeyId: 'AKCIUPLOADER01', secret: SECRET, endpoint: 'https://s3.example.test' };

const all = () => clientSnippets(KEYS);
const tool = (id: string) => all().find((s) => s.id === id)!;
const text = (id: string) => tool(id).files.map((f) => f.text).join('\n');

test('three clients, each with files to save and a command to run', () => {
  expect(all().map((s) => s.id)).toEqual(['aws', 'rclone', 'boto3']);
  for (const s of all()) {
    expect(s.files.length).toBeGreaterThan(0);
    expect(s.run).not.toBe('');
  }
});

test('every snippet forces path-style addressing and names the endpoint', () => {
  expect(text('aws')).toMatch(/s3 =\n {2}addressing_style = path/);
  expect(text('rclone')).toContain('force_path_style = true');
  expect(text('boto3')).toContain('"addressing_style": "path"');
  for (const id of ['aws', 'rclone', 'boto3']) expect(text(id)).toContain('https://s3.example.test');
});

test('the secret is only in a file to save, never in a command line or in code', () => {
  for (const s of all()) {
    expect(s.run).not.toContain(SECRET);
    expect(s.run).not.toMatch(/export |secret_access_key=|secret=/i);
    for (const f of s.files) {
      // A file that holds the secret is a credentials or config file, not a script.
      if (f.text.includes(SECRET)) expect(f.path).toMatch(/credentials$|rclone\.conf$/);
    }
  }
  expect(text('boto3').split('\n').find((l) => l.includes('import boto3'))).toBeDefined();
  expect(tool('boto3').files.find((f) => f.path.endsWith('.py'))?.text).not.toContain(SECRET);
});

test('the access key and the secret go to the fields each client reads', () => {
  expect(text('aws')).toContain(`aws_access_key_id = AKCIUPLOADER01\naws_secret_access_key = ${SECRET}`);
  expect(text('rclone')).toContain(`access_key_id = AKCIUPLOADER01\nsecret_access_key = ${SECRET}`);
});

test('a profile name is safe for every client: other characters become -', () => {
  expect(profileName('ci-uploader')).toBe('ci-uploader');
  expect(profileName('jane+ops@acme.example')).toBe('jane-ops-acme.example');
  expect(profileName('a=b,c')).toBe('a-b-c');
  expect(profileName('')).toBe('deltaglider');
  expect(tool('aws').run).toBe('aws --profile ci-uploader s3 ls');
  expect(tool('rclone').run).toBe('rclone lsd ci-uploader:');
});

test('the masked text hides every copy of the secret and keeps the rest', () => {
  const f = tool('rclone').files[0];
  const masked = maskedText(f.text, SECRET);
  expect(masked).not.toContain(SECRET);
  expect(masked).toContain(`secret_access_key = ${SNIPPET_MASK}`);
  expect(masked).toContain('access_key_id = AKCIUPLOADER01');
  expect(maskedText('no secret here', SECRET)).toBe('no secret here');
  expect(maskedText('x', '')).toBe('x');
});

test('the endpoint is the public URL when the proxy has one, else the page origin, with no trailing slash', () => {
  expect(clientEndpoint('https://s3.acme.example/', 'http://localhost:9000')).toBe('https://s3.acme.example');
  expect(clientEndpoint(null, 'http://localhost:9000')).toBe('http://localhost:9000');
  expect(clientEndpoint(undefined, 'http://localhost:9000')).toBe('http://localhost:9000');
  expect(clientEndpoint('  ', 'http://localhost:9000')).toBe('http://localhost:9000');
});
