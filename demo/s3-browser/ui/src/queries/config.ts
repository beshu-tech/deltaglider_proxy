/**
 * Admin config query.
 *
 * Only `useAdminConfig` / `useIamMode` are exported because they are the only
 * shapes call sites use. Add `useConfigYaml`, `useConfigSection`, etc. as
 * panels adopt them. Keeping unused exports here would just earn knip warnings.
 */
import { useQuery } from '@tanstack/react-query';
import { signedInKeyOf } from '../signedInUser';
import { getAdminConfig, getSection, getSectionVersioned, whoami, type AdminConfig, type AdmissionBlock, type IamMode } from '../adminApi';
import { normalizeUiError } from '../errorHandling';
import { findEnvOverride, type EnvOverride } from '../envOverrides';
import { useSessionExpiredOn } from '../hooks/useSessionExpiredOn';
import { qk } from './keys';

export function useAdminConfig(options?: {
  enabled?: boolean;
  /** Called when the load fails because the session expired. */
  onSessionExpired?: () => void;
}) {
  const query = useQuery<AdminConfig>({
    queryKey: qk.config(),
    queryFn: getAdminConfig,
    // Callers without an admin session (e.g. InspectorPanel for an anonymous
    // public-bucket viewer) pass `enabled: false` to skip the fetch — it would
    // 403. Defaults to enabled so existing callers are unaffected.
    enabled: options?.enabled ?? true,
  });
  useSessionExpiredOn(query.error, options?.onSessionExpired);
  return query;
}

/**
 * Where IAM state lives, as the IAM panels must act on it. `readOnly` is true
 * in declarative mode AND while the config is not loaded (loading, or the load
 * failed): a declarative install 403s every IAM write, so the UI must not
 * enable mutation buttons on a guess. `loadError` explains a failed load.
 */
export function useIamMode(onSessionExpired?: () => void): {
  iamMode: IamMode | undefined;
  readOnly: boolean;
  loadError: string;
} {
  const { data, error } = useAdminConfig({ onSessionExpired });
  return {
    iamMode: data?.iam_mode,
    readOnly: !data || data.iam_mode === 'declarative',
    loadError: error ? normalizeUiError(error, 'Failed to load the IAM mode') : '',
  };
}

/**
 * The environment override for one field (by YAML path, or by variable name
 * for env-only settings), or null. Reads the shared cached config query, so
 * every FormField on a page costs one request in total.
 */
export function useEnvOverride(yamlPath?: string, envVar?: string): EnvOverride | null {
  const { data } = useAdminConfig({ enabled: yamlPath !== undefined || envVar !== undefined });
  return findEnvOverride(data?.env_overrides, yamlPath, envVar);
}

/**
 * All four configuration sections as the file would hold them (defaults left
 * out). Keyed under `qk.config()`, so every config invalidation refreshes it.
 */
export function useConfigSections() {
  return useQuery({
    queryKey: [...qk.config(), 'sections'] as const,
    queryFn: async () => {
      const [admission, access, storage, advanced] = await Promise.all(
        (['admission', 'access', 'storage', 'advanced'] as const).map((n) => getSection(n)),
      );
      return { admission, access, storage, advanced };
    },
  });
}

/** The cache key of the request rules: under `qk.config()`, so every config write refreshes them. */
export const ADMISSION_RULES_KEY = [...qk.config(), 'section', 'admission'] as const;

/** The request rules (`admission.blocks`) with the section version a write sends in `If-Match`. */
export function useAdmissionRules(onSessionExpired?: () => void) {
  const query = useQuery({
    queryKey: ADMISSION_RULES_KEY,
    queryFn: async () => {
      const { body, version } = await getSectionVersioned<{ blocks?: AdmissionBlock[] } | null>('admission');
      return { value: body?.blocks ?? [], version };
    },
  });
  useSessionExpiredOn(query.error, onSessionExpired);
  return query;
}

/** Under the config key, so a config write refreshes it. */
export const WHOAMI_KEY = [...qk.config(), 'whoami'] as const;

/** The access key id of the user that this session signs in as (null when none): the user that the server refuses to disable or delete. App stores the answer it already has under `WHOAMI_KEY`; this reads it and sends no request. */
export function useSignedInKey(): string | null {
  return useQuery({ queryKey: WHOAMI_KEY, queryFn: ({ signal }) => whoami(signal), enabled: false, select: signedInKeyOf }).data ?? null;
}

/** Whether the proxy has open access (whoami mode "open": auth.rs whoami_mode, IamState::Disabled). */
export function useOpenAccess() {
  return useQuery({ queryKey: WHOAMI_KEY, queryFn: ({ signal }) => whoami(signal), select: (w) => w.mode === 'open' });
}
