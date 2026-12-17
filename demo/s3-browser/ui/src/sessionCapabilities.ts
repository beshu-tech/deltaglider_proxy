/**
 * What this browser session is allowed to do (UI + s3client), aligned with the server’s
 * session checks (file-browser vs full administrator sign-in).
 */

type SessionCheck = { valid: boolean; admin_gui: boolean };

export type SessionCapabilities = {
  /** Signed in through Admin (bootstrap, OAuth, or admin IAM login-as). */
  adminGui: boolean;
  /** Signed in with an access key on the connect screen — files only until Admin is opened. */
  signedInForFilesOnly: boolean;
  /** `GET /api/admin/buckets` merged into `listBuckets()` origins. */
  canLoadBucketOrigins: boolean;
  /** `GET /api/admin/config` (Inspector bucket policy, etc.). */
  canFetchFullAdminConfig: boolean;
  /**
   * Bulk copy / move / delete / ZIP (`/api/admin/objects/*`). Any signed-in
   * session: for a files-only session the server checks every key against
   * the user's own permissions and reports denied keys one by one.
   */
  canUseBulkActions: boolean;
};

const NONE: SessionCapabilities = {
  adminGui: false,
  signedInForFilesOnly: false,
  canLoadBucketOrigins: false,
  canFetchFullAdminConfig: false,
  canUseBulkActions: false,
};

export function deriveSessionCapabilities(s: SessionCheck): SessionCapabilities {
  if (!s.valid) return { ...NONE };
  const adminGui = s.admin_gui === true;
  const signedInForFilesOnly = s.valid && !adminGui;
  return {
    adminGui,
    signedInForFilesOnly,
    canLoadBucketOrigins: adminGui,
    canFetchFullAdminConfig: adminGui,
    canUseBulkActions: true,
  };
}

/** A session that Sign Out can end: open access has none, unless an admin signed in to Settings. */
export function hasSessionToEnd(mode: string | undefined, adminGui: boolean): boolean {
  return mode !== 'open' || adminGui;
}

/**
 * The "Signed in for files only" tip: for an administrator who signed in with an access key (it
 * points at the Settings sign-in). Open access has no sign-in, and a user who is no administrator
 * has nothing to sign in to.
 */
export function showsFilesOnlyTip(mode: string | undefined, caps: Pick<SessionCapabilities, 'signedInForFilesOnly'>, canAdmin: boolean): boolean {
  return mode !== 'open' && caps.signedInForFilesOnly && canAdmin;
}

/** The account menu's Settings entry: administrators only, and not on a screen that has its own button. */
export function showsSettingsEntry(canAdmin: boolean, view: string, topBarHasSettings: boolean): boolean {
  return canAdmin && view !== 'admin' && !topBarHasSettings;
}
