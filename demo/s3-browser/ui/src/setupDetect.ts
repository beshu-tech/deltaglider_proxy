/**
 * Pure helpers for the setup wizard: is this proxy already configured, and
 * which answers does the current configuration imply? On a configured proxy
 * the wizard says what it changes before the steps show, and it must not
 * preselect a backend type that contradicts the running one.
 */

/** The fields the wizard reads from `GET /backends`. */
export interface BackendSummary {
  name: string;
  backend_type: string;
  path: string | null;
  endpoint: string | null;
  region: string | null;
  force_path_style: boolean | null;
}

/** The four configuration sections, as `GET /config/section/:name` returns them. */
export type ConfigSections = Partial<Record<'admission' | 'access' | 'storage' | 'advanced', unknown>>;

function leafPaths(value: unknown, path: string, out: string[]): void {
  if (value === null || value === undefined) return;
  if (typeof value === 'object' && !Array.isArray(value)) {
    for (const [k, v] of Object.entries(value)) leafPaths(v, path ? `${path}.${k}` : k, out);
    return;
  }
  if (Array.isArray(value) && value.length === 0) return;
  // A list of named entries (`storage.backends`) is matched per entry, as the
  // server names env paths: `storage.backends[default].endpoint`. The name is no setting.
  if (Array.isArray(value) && value.every((e) => typeof e === 'object' && e !== null && 'name' in e)) {
    for (const e of value as Array<Record<string, unknown>>) {
      const { name, ...rest } = e;
      const before = out.length;
      leafPaths(rest, `${path}[${String(name)}]`, out);
      if (out.length === before) out.push(`${path}[${String(name)}]`);
    }
    return;
  }
  out.push(path);
}

/**
 * True when the running configuration holds a setting of its own (the server leaves default values out
 * of each section). A value set by an environment variable is not in the file and does not count.
 */
export function hasOwnSettings(sections: ConfigSections, envYamlPaths: readonly string[]): boolean {
  const leaves: string[] = [];
  for (const [name, doc] of Object.entries(sections)) leafPaths(doc, name, leaves);
  return leaves.some((leaf) => !envYamlPaths.some((e) => leaf === e || leaf.startsWith(`${e}.`)));
}

export interface ExistingSetup {
  /** The running configuration is not the default one (see `hasOwnSettings`). */
  configured: boolean;
  /** Type of the default backend (or the only one), if known. */
  kind: 'filesystem' | 's3' | null;
  fsPath: string;
  s3Endpoint: string;
  s3Region: string;
  s3ForcePathStyle: boolean;
}

export function describeExistingSetup(
  backends: BackendSummary[],
  configured: boolean,
  defaultBackend: string | null,
): ExistingSetup {
  const current =
    backends.find((b) => b.name === defaultBackend) ?? (backends.length > 0 ? backends[0] : undefined);
  const type = current?.backend_type;
  return {
    configured,
    kind: type === 's3' ? 's3' : type === 'filesystem' ? 'filesystem' : null,
    fsPath: type === 'filesystem' ? current?.path ?? '' : '',
    s3Endpoint: type === 's3' ? current?.endpoint ?? '' : '',
    s3Region: type === 's3' ? current?.region ?? 'us-east-1' : 'us-east-1',
    s3ForcePathStyle: type === 's3' ? current?.force_path_style ?? true : true,
  };
}
