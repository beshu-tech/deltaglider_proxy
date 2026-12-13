// Client setup at the secret step: config files for three S3 clients. Pure: no React, no I/O.

export type ClientId = 'aws' | 'rclone' | 'boto3';

interface SnippetFile {
  /** Where the client reads it. */
  path: string;
  text: string;
}

export interface ClientSnippet {
  id: ClientId;
  label: string;
  /** Files to save: the secret is only in these, never in a command (shell history). */
  files: SnippetFile[];
  /** A first command that uses the files; it holds no secret. */
  run: string;
  /** What the client needs, in one sentence. */
  note: string;
}

export const SNIPPET_MASK = '••••••••••••••••';
const REGION = 'us-east-1';

/** A profile and remote name every client accepts: letters, digits, `.`, `_` and `-`. */
export function profileName(user: string): string {
  const name = user.replace(/[^A-Za-z0-9._-]/g, '-');
  return name === '' ? 'deltaglider' : name;
}

/** `advanced.public_url` when the proxy has one, else the page origin; no trailing slash. */
export function clientEndpoint(publicUrl: string | null | undefined, origin: string): string {
  const base = publicUrl?.trim() && isPlainHttpUrl(publicUrl.trim()) ? publicUrl.trim() : origin;
  return base.replace(/\/+$/, '');
}

/** An absolute http(s) URL with a host, no query or fragment, and nothing that can break out of a config line or a string. */
function isPlainHttpUrl(text: string): boolean {
  // eslint-disable-next-line no-control-regex
  if (/[\s"'`\\\x00-\x1f\x7f]/.test(text)) return false;
  try {
    const u = new URL(text);
    return (u.protocol === 'http:' || u.protocol === 'https:') && u.hostname !== '' && u.search === '' && u.hash === '' && !text.includes('?') && !text.includes('#');
  } catch {
    return false;
  }
}

/** The text as the page shows it: every copy of the secret masked. Copy uses the full text. */
export function maskedText(text: string, secret: string): string {
  return secret === '' ? text : text.split(secret).join(SNIPPET_MASK);
}

/** The config of each client for one user; every one forces path-style addressing. */
export function clientSnippets({ user, accessKeyId, secret, endpoint }: { user: string; accessKeyId: string; secret: string; endpoint: string }): ClientSnippet[] {
  const p = profileName(user);
  const credentials: SnippetFile = {
    path: '~/.aws/credentials',
    text: `[${p}]\naws_access_key_id = ${accessKeyId}\naws_secret_access_key = ${secret}\n`,
  };
  return [
    {
      id: 'aws',
      label: 'AWS CLI',
      files: [
        credentials,
        { path: '~/.aws/config', text: `[profile ${p}]\nregion = ${REGION}\nendpoint_url = ${endpoint}\ns3 =\n  addressing_style = path\n` },
      ],
      run: `aws --profile ${p} s3 ls`,
      note: 'Needs AWS CLI 2.13 or 1.29 or later, which read endpoint_url from the config file',
    },
    {
      id: 'rclone',
      label: 'rclone',
      files: [
        {
          path: '~/.config/rclone/rclone.conf',
          text: `[${p}]\ntype = s3\nprovider = Other\naccess_key_id = ${accessKeyId}\nsecret_access_key = ${secret}\nendpoint = ${endpoint}\nregion = ${REGION}\nforce_path_style = true\n`,
        },
      ],
      run: `rclone lsd ${p}:`,
      note: 'Add the section to the file that rclone config file names',
    },
    {
      id: 'boto3',
      label: 'boto3',
      files: [
        credentials,
        {
          path: 'deltaglider_client.py',
          text:
            'import boto3\nfrom botocore.config import Config\n\n' +
            `s3 = boto3.Session(profile_name="${p}").client(\n` +
            `    "s3",\n    endpoint_url="${endpoint}",\n    region_name="${REGION}",\n` +
            '    config=Config(s3={"addressing_style": "path"}),\n)\n' +
            'print([b["Name"] for b in s3.list_buckets()["Buckets"]])\n',
        },
      ],
      run: 'python3 deltaglider_client.py',
      note: 'The script reads the keys from the credentials file, not from its code',
    },
  ];
}
