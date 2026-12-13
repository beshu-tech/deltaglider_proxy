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

test('a hostile public URL never reaches a snippet: the origin stands in for it', () => {
  const origin = 'http://localhost:9000';
  const hostile = [
    'https://s3.acme.example\ncredential_process = /bin/sh -c id',
    'https://s3.acme.example\r\n[profile x]',
    'https://s3.acme.example"; import os; os.system("id"); x="',
    "https://s3.acme.example'",
    'https://s3.acme.example/a b',
    'https://s3.acme.example\\x',
    'https://s3.acme.example`id`',
    'javascript:alert(1)',
    'ftp://s3.acme.example',
    'not a url',
    'https://s3.acme.example/?q=1',
  ];
  for (const url of hostile) {
    const endpoint = clientEndpoint(url, origin);
    expect(endpoint, url).toBe(origin);
    for (const s of clientSnippets({ user: 'dana', accessKeyId: 'AKDANA', secret: 'S3CR3T', endpoint })) {
      const text = s.files.map((f) => f.text).join('\n') + s.run;
      expect(text, `${s.id}: ${url}`).not.toMatch(/credential_process|import os|\[profile x\]|`id`/);
    }
  }
  expect(clientEndpoint('https://s3.acme.example/proxy/', origin)).toBe('https://s3.acme.example/proxy');
  expect(clientEndpoint('http://[::1]:9000', origin)).toBe('http://[::1]:9000');
});
