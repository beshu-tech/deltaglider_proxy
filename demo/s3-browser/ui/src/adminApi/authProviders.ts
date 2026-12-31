// === External Auth (OAuth/OIDC) ===
import { adminJson, adminRequest } from './core';
import { ifMatch, type ProviderDependants, type RowRef } from './rowVersion';

export interface AuthProvider {
  id: number;
  name: string;
  provider_type: string;
  enabled: boolean;
  priority: number;
  display_name?: string;
  client_id?: string;
  client_secret?: string;
  issuer_url?: string;
  scopes: string;
  extra_config?: Record<string, unknown>;
  /** Why the stored `extra_config` is refused: no one can sign in with the provider until a save repairs it. */
  extra_config_refused?: string;
  /** Why an enabled provider cannot sign anyone in; the sign-in page does not offer it. */
  sign_in_blocked?: string;
  created_at: string;
  updated_at: string;
  /** Moves with every change of the row; a write sends it back (see RowRef). */
  version: string;
}

interface CreateAuthProviderRequest {
  name: string;
  provider_type: string;
  enabled?: boolean;
  priority?: number;
  display_name?: string;
  client_id?: string;
  client_secret?: string;
  issuer_url?: string;
  scopes?: string;
  extra_config?: Record<string, unknown>;
}

interface UpdateAuthProviderRequest {
  name?: string;
  provider_type?: string;
  enabled?: boolean;
  priority?: number;
  display_name?: string;
  client_id?: string;
  client_secret?: string;
  issuer_url?: string;
  scopes?: string;
  extra_config?: Record<string, unknown>;
  /** With a new issuer: move the old issuer's sign-in links to it. */
  keep_links?: boolean;
}

export interface ProviderTestResult {
  success: boolean;
  issuer?: string;
  authorization_endpoint?: string;
  error?: string;
}

export async function getAuthProviders(): Promise<AuthProvider[]> {
  return adminJson('/api/admin/ext-auth/providers', { context: 'Load auth providers' });
}

export async function createAuthProvider(req: CreateAuthProviderRequest): Promise<AuthProvider> {
  return adminJson('/api/admin/ext-auth/providers', {
    method: 'POST',
    body: req,
    context: 'Create auth provider',
  });
}

export async function updateAuthProvider(row: RowRef, req: UpdateAuthProviderRequest): Promise<AuthProvider> {
  return adminJson(`/api/admin/ext-auth/providers/${row.id}`, {
    method: 'PUT',
    body: req,
    headers: ifMatch(row),
    context: 'Update auth provider',
  });
}

/** Delete a provider, its mapping rules and its sign-in links: `named` lists them as the page shows them. */
export async function deleteAuthProvider(row: RowRef, named: ProviderDependants): Promise<void> {
  await adminRequest(`/api/admin/ext-auth/providers/${row.id}`, {
    method: 'DELETE',
    body: named,
    headers: ifMatch(row),
    context: 'Delete auth provider',
  });
}

/** The provider form as it is now, for a Test connection that saves nothing.
 *  A blank `client_secret` keeps the saved secret. */
export interface ProviderTestForm {
  client_id: string;
  client_secret: string;
  issuer_url: string;
  scopes: string;
  extra_config: Record<string, unknown>;
}

/** Test a provider's discovery with the unsaved form: over the saved
 *  provider when `id` is set, else a provider that is not saved yet.
 *  A failed test is a 200 with `success: false`. */
export async function testAuthProvider(id: number | null, form: ProviderTestForm): Promise<ProviderTestResult> {
  const path = id === null
    ? '/api/admin/ext-auth/providers/test'
    : `/api/admin/ext-auth/providers/${id}/test`;
  return adminJson(path, {
    method: 'POST',
    body: form,
    context: 'Test auth provider',
  });
}
