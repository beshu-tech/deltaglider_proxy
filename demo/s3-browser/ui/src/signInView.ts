/** The access key ID of an open-access session (server: `S3SessionCredentials::ANONYMOUS_KEY`). */
export const OPEN_ACCESS_KEY_ID = 'anonymous';

/** The sign-in texts, shared by the classic and the new interface. Pure. */
export const SIGN_IN_TEXT = {
  enterPassword: 'Enter the admin password.',
  enterKeys: 'Enter the access key ID and the secret access key.',
  unreachable: 'Could not reach the S3 API. The server may still be starting, or its storage backend is misconfigured.',
  keysNotSaved: 'Connected, but the server session did not save your credentials. A page reload will ask you to sign in again.',
  storedInvalid: 'Stored credentials are invalid or the endpoint is unreachable.',
  pageHeading: 'Sign in to DeltaGlider Proxy',
  signedOutTitle: 'You signed out',
  signedOutText: 'This server uses open access. Connect again to return to the file browser, or open Settings from the menu after connecting if you need administrator tools.',
  noCredential: 'No IAM user and no bootstrap key pair exist, so the proxy refuses every S3 request. Sign in with the admin password and create an IAM user.',
  passwordHint: 'For first-time setup and recovery',
  withCredentials: 'Sign in with credentials instead',
  orCredentials: 'or use credentials',
  recoveryFoundTitle: 'Database key found',
  recoveryFoundText: 'This key opens the preserved config database (deltaglider_config.db.bak). The server keeps the key in deltaglider_config.db.recovery-key until the next start. Restart the server: at startup it moves the preserved database back into place and encrypts it with the current config DB key.',
  recoveryTitle: 'Config database locked',
  recoveryText: 'The IAM database is encrypted with the config DB key, and no key loaded at startup opens it. The key comes from DGP_CONFIG_DB_KEY or from the key file deltaglider_config.db.key next to the database.',
  recoveryAsk: 'Paste the key that encrypted the database: an earlier value of DGP_CONFIG_DB_KEY, or the content of a backup of the key file.',
  recoveryLost: 'Lost the key? It cannot be recovered, but the old database stays on the server as .db.bak in case the key turns up.',
} as const;
