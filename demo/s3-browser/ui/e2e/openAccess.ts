import type { APIRequestContext, APIResponse } from '@playwright/test';

/** A config PUT that confirms an open-access refusal with its own token: the test wants that change. */
export async function putConfirmingOpenAccess(ctx: APIRequestContext, url: string, options: { data: unknown; headers?: Record<string, string> }): Promise<APIResponse> {
  const first = await ctx.put(url, options);
  if (first.ok()) return first;
  const token = ((await first.json().catch(() => ({}))) as { open_access?: { token?: string } }).open_access?.token;
  return token ? ctx.put(url, { ...options, headers: { ...options.headers, 'x-dgp-confirm-open-access': token } }) : first;
}
