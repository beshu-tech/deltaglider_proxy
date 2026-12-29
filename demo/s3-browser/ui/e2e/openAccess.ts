import type { APIRequestContext, APIResponse } from '@playwright/test';

/** Send, and on an open-access refusal send again with its own token: the test wants that change. */
async function confirmingOpenAccess(send: (extra: Record<string, string>) => Promise<APIResponse>): Promise<APIResponse> {
  const first = await send({});
  if (first.ok()) return first;
  const token = ((await first.json().catch(() => ({}))) as { open_access?: { token?: string } }).open_access?.token;
  return token ? send({ 'x-dgp-confirm-open-access': token }) : first;
}

/** A config PUT that confirms an open-access refusal. */
export function putConfirmingOpenAccess(ctx: APIRequestContext, url: string, options: { data: unknown; headers?: Record<string, string> }): Promise<APIResponse> {
  return confirmingOpenAccess((extra) => ctx.put(url, { ...options, headers: { ...options.headers, ...extra } }));
}

/** A user DELETE that confirms an open-access refusal (the last user of an open server). */
export function deleteUserConfirmingOpenAccess(ctx: APIRequestContext, id: number, headers: Record<string, string> = {}): Promise<APIResponse> {
  return confirmingOpenAccess((extra) => ctx.delete(`/_/api/admin/users/${id}`, { headers: { 'If-Match': '*', ...headers, ...extra } }));
}
