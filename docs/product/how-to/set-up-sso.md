# How to set up OAuth/OIDC single sign-on

*Let people sign in to the admin UI with the identity provider they already have, and land in the right IAM group automatically.*

## Prerequisites

- The proxy reachable at a URL the identity provider can redirect to, for example `https://s3.acme.example` in production. `http://localhost:9000` works for testing against providers that accept localhost callbacks. In production, set `advanced.public_url` to that URL, so that the callback URL does not depend on the `Host` header of a request (see the [configuration reference](../reference/configuration.md#public_url)).
- Admin access to the UI (bootstrap password or an IAM admin like `dana`).
- An IAM group to map people into. This guide uses `Engineering` (see [How to create IAM users and groups](create-iam-users.md)).

## 1. Register the app with your provider

Every provider needs the same redirect URL. The URL has **no provider-name suffix**, because one callback serves every provider:

```
https://s3.acme.example/_/api/admin/oauth/callback
```

If you use Google (Cloud Console):

1. APIs & Services → Credentials → Create credentials → OAuth client ID.
2. Application type: **Web application**.
3. Authorized redirect URIs: add the callback URL above.
4. Save, then copy the **Client ID** and **Client Secret**.
5. The issuer URL is `https://accounts.google.com`.

If you use Okta:

1. Applications → Create App Integration → **OIDC**, **Web Application**.
2. Sign-in redirect URIs: the callback URL above.
3. Assignments: pick the Okta groups that should be allowed to log in.
4. Copy the **Client ID** and **Client Secret**.
5. The issuer URL is the URL of your Okta authorization server. For the default custom server it is `https://<your-org>.okta.com/oauth2/default`; for the org server it is `https://<your-org>.okta.com`.

If you use Azure AD / Entra:

1. App registrations → New registration; Redirect URI (Web): the callback URL above.
2. Certificates & secrets → New client secret. Copy the value immediately, because Azure hides it on the next page load.
3. API permissions → Microsoft Graph → `openid`, `profile`, `email`; add `GroupMember.Read.All` if you will map on AD groups.
4. Copy the **Application (client) ID** and the secret value.
5. The issuer URL is `https://login.microsoftonline.com/<tenant-id>/v2.0`, where `<tenant-id>` is the **Directory (tenant) ID** on the app's overview page.

If you use any other OIDC provider: it works as long as it serves `.well-known/openid-configuration`. Collect the issuer URL, client ID, client secret, and scopes (at minimum `openid email`; add `profile` and `groups` if you map on them).

## 2. Add the provider in the admin UI

The proxy has one provider type, `oidc`. Google, Okta, and Azure AD have no type of their own: each one is an OpenID Connect issuer, so you add it as an `oidc` provider with its issuer URL. The proxy reads the `.well-known/openid-configuration` document of the issuer and takes the authorization, token, and key endpoints from it. The form sets the type to `oidc` for you. In the admin API and in declarative YAML, `provider_type` must be `oidc`. The proxy refuses a provider of any other type when you save it (`422` in the admin API, a refused apply in declarative mode), because it has no sign-in flow for another type.

In the default IAM mode (`gui`), providers live in the encrypted config database, so the admin UI (or the admin API) is the place to add one. The YAML form for declarative mode is in [The same change in YAML](#the-same-change-in-yaml).

In the admin UI:

1. In the sidebar, open **Access → External authentication** (`/_/admin/access/external-auth`), and click **New provider** at the top right of the page.
2. Fill in the form. **Display name** is the label of the sign-in button (`Okta` gives **Sign in with Okta**). **Provider name** is the unique name in URLs and in YAML (`okta`): 1 to 64 letters, digits, dots, dashes and underscores, with no spaces. **Issuer URL**, **Client ID** and **Client secret** come from step 1. **Scopes** needs at least `openid email`; add `profile`, and `groups` when you map on groups. Leave **Enabled** on.
3. Click **Create**.

   ![The External authentication page with the form of a new Okta provider; callout 1 marks the New provider button, callout 2 the provider fields from Display name to Scopes, and callout 3 the Create button.](/_/screenshots/sso-add-provider.webp)

The form shows the **Callback URL** below **Scopes**, with a button that copies it. It is the URL of step 1. When `advanced.public_url` is set, the form shows the URL that the proxy builds from that value. Otherwise, the form shows the URL of the address that the page is open on, so open the page at the address that your users sign in from.

The form has no priority field. In the admin API and in YAML, `priority` sets the order of the buttons on the login page: a provider with a higher number is shown first.

Click **Test connection**, before or after you save. The proxy tests the values that are in the form at that moment and saves nothing. A blank client secret keeps the saved secret for the test. The proxy fetches the issuer's `.well-known/openid-configuration` and reports DNS, TLS, or connectivity problems before any person tries to log in. The error names the underlying cause, for example `invalid peer certificate: UnknownIssuer` for a certificate from a CA that the proxy does not trust. Test Connection also works in declarative IAM mode, because it changes nothing. In the admin API, `POST /_/api/admin/ext-auth/providers/:id/test` tests a saved provider, and an optional JSON body with the form fields replaces the saved values for that test only. `POST /_/api/admin/ext-auth/providers/test` tests a provider that is not saved yet. A test that fails answers `200` with `success: false` and the reason in `error`.

When you change the issuer URL or the network policy of a saved provider and you do not type the client secret again, the proxy clears the stored client secret. A secret that was valid for one identity provider must not be sent to another one. The form tells you this next to the issuer field before you save. The same rule applies when you change the provider through the API or through a declarative configuration. A rename, a client ID or the scopes do not clear it.

A sign-in link belongs to the issuer that made it, because the subject of a person is unique only within one issuer. When you change the issuer URL of a provider that has sign-in links, the form says how many people signed in through the old issuer. After the save, their links stop working, the sign-in list shows each one as **Inactive: made by** the old host, and the next sign-in of such a person creates a new user. The save also ends the sessions that signed in through the provider. When the old and the new URL name one identity provider, for example after a move to a new domain, tick **Keep the links**: the save then moves the links to the new issuer. The proxy refuses this when a person already signed in through the new issuer, and the message names those users; remove their sign-in links, then save again. Declarative IAM has no such option, but a config apply that changes the issuer URL also ends the sessions that signed in through the provider. A delete of a provider also ends its sessions, in the admin interface and in a config apply. In declarative IAM, a rename of a provider is a delete and a create, so it ends the sessions of the old name.

The proxy checks the issuer URL when you save the provider. By default the issuer must use `https://` and a public address, because the proxy refuses requests to private, loopback, and cloud-metadata addresses. A provider that breaks this rule is refused with `422` and a message that names the rule. The client secret is never returned in a response: the API shows `****` in its place.

### An identity provider in a private network

If your identity provider (for example Keycloak or Dex) runs on a private address, or uses a certificate from a private CA, set two keys in the provider's `extra_config`:

| Key | Value | Effect |
|---|---|---|
| `allow_local` | `true` | The issuer, and the endpoints that its discovery document names, may use `http://` and private addresses. This is the same opt-in as `allow_local` on backends and on event delivery. Cloud-metadata, container-credential and link-local addresses stay refused. |
| `ca_cert_path` | path to a PEM file | The certificates in the file are added to the trust roots for this provider. The proxy checks at save time that the file holds at least one certificate. |

In the admin UI, the provider form sets them in its **Network** fields: the **Allow http:// and private addresses** switch sets `allow_local`, and the **CA certificate file** field sets `ca_cert_path`. The form keeps the other keys of `extra_config` when you save. The proxy refuses a key that it does not know; the [provider settings table](../reference/authentication.md#oidc-provider-settings-extra_config) lists every key. If the proxy refuses the provider with `400` or `422`, the form shows the reason under the fields, and the provider stays as it was.

In the admin API, the provider body carries them as `"extra_config": {"allow_local": true, "ca_cert_path": "/etc/deltaglider/idp-ca.pem"}`. In declarative YAML they go under the provider entry:

```yaml
# validate
access:
  auth_providers:
    - name: corp-keycloak
      provider_type: oidc
      client_id: deltaglider
      client_secret: "${env:DGP_KEYCLOAK_SECRET}"
      issuer_url: "https://keycloak.corp.internal/realms/acme"
      scopes: "openid email profile"
      extra_config:
        allow_local: true
        ca_cert_path: /etc/deltaglider/idp-ca.pem
```

The proxy does not use the operating system's certificate store for identity providers. It trusts the public web roots that are built into it, plus the file in `ca_cert_path`.

## 3. Map IdP groups to IAM groups

Mapping rules decide which IAM groups an identity joins, based on its claims. Acme maps the Okta `engineering` group to the `Engineering` IAM group.

In the admin UI:

1. On **Access → External authentication**, click **Add rule** next to **Allowed users and group assignment**. A new, empty rule appears as a row. The row has no group yet, so that no rule gives a group that you did not choose. The proxy does not store the rule until you click **Save rules**, so if you leave the page first, the rule is gone.
2. Fill in the row, which reads as a sentence: "When *match type* field *claim* matches *value* assign to *group*". In the first list, select **Claim value**. Type `groups` in the box after **field** and `engineering` in the box after **matches**. In the list after **assign to**, select `Engineering`. In the last list, select `Okta`, or **All providers**.
3. Click **Save rules**.

   ![A new mapping rule assigns everyone whose groups claim contains engineering to the Engineering group; callout 1 marks the Add rule button, callout 2 the rule, and callout 3 the Save rules button.](/_/screenshots/sso-mapping-rule.webp)

In the new interface (`?ui=next`), click **Add Rule…** instead. A dialog opens with the fields **Match**, **Claim Name**, **Value**, **Group** and **Provider**. The **Group** field starts empty, and the **Add Rule** button stays off until you choose a group. Click **Add Rule** to save the rule at once: this interface has no **Save rules** step.

The match types are **Email pattern** (`*` matches any characters, for example `*@acme.example`), **Email domain**, **Exact email**, **Email regular expression**, and **Claim value**. Both interfaces use these names. An email regular expression must match the whole address, so `@acme\.example` matches nothing and `.*@acme\.example` matches every address at that domain. The proxy writes `^(?:` before your pattern and `)$` after it. The pattern must also compile on its own: a pattern such as `a)|(.*`, which compiles only inside that wrapper, is refused. Rules that you stored before this behavior can match fewer addresses than before. At every start, and every time the IAM index is rebuilt, the proxy writes one warning for each stored email regex rule that does not start with `^` or `.*` and end with `$` or `.*`. Rewrite such a rule with `^` and `$`. A claim-value rule matches when the claim is a string equal to the value, or a list that contains the value, without regard to case. It does not support wildcards. A claim-value rule needs both a claim name and a value, and the proxy refuses a rule that has no claim name or no value. An email regex can have at most 256 characters. Rules that read the email match only when the provider marks the email as verified.

The identity is in the group of every rule that matches. Rule order does not change the result. The proxy checks the rules against the facts of the last sign-in (email, verified flag and claims) each time it loads the users, not only at a login. So a new, changed or deleted rule, and a provider that you disable or remove, change the groups of every matching person at once. An admin cannot remove such a group from one person: the user shows it read-only with "From a mapping rule". To end it, change the rule, or disable the user.

A rule cannot match a claim that changes at every sign-in: `iat`, `exp`, `nbf`, `auth_time`, `nonce`, `at_hash`, `c_hash`, `jti`, `sid`, `session_state`, `uti`, `rh` or `aio`. The proxy does not store these claims, and it refuses such a rule.

Common claim fields: Google `hd` (hosted domain); Okta `groups`; Azure AD `groups` (UUIDs) or `roles` for app roles. For an email match, use one of the email match types.

Use the **Preview** box before you rely on a rule: type an email address and click **Check**, and the UI shows which groups that address would receive. Preview checks only the email: it cannot show the result of a claim-value rule. When a claim-value rule exists, the result says that claim rules are not checked. Group memberships are merged on each login, never replaced, so manual assignments survive SSO.

A first sign-in needs a matching rule. If no rule matches, the proxy refuses the sign-in and creates no user. To let such an account in with no permissions, set `provision_unmapped` to `true` in the `extra_config` of the provider (see the [provider settings table](../reference/authentication.md#oidc-provider-settings-extra_config)).

## The same change in YAML

In the default IAM mode (`gui`), providers and mapping rules live in the encrypted config database, so the admin UI and the admin API are the only ways to change them, and there is no YAML for steps 2 and 3. In declarative IAM mode, the file owns them, and the External authentication page is read-only ([why IAM is the exception](../explanation/two-ways-to-configure.md#iam-is-the-exception)). In that mode, this `access` section declares the same provider and rule:

```yaml
# validate
access:
  iam_mode: declarative
  iam_groups:
    - name: Engineering
      permissions:
        - effect: Allow
          actions: ["read", "list"]
          resources: ["releases/*"]
  auth_providers:
    - name: okta
      provider_type: oidc
      display_name: Okta
      client_id: 0oa1acmedeltaglider
      client_secret: okta-client-secret-from-step-1
      issuer_url: "https://acme.okta.com/oauth2/default"
      scopes: "openid email profile groups"
  group_mapping_rules:
    - provider: okta
      match_type: claim_value
      match_field: groups
      match_value: engineering
      group: Engineering
```

Keep the client secret out of git with `client_secret: "${env:OKTA_CLIENT_SECRET}"`. Apply the file with `deltaglider_proxy config apply deltaglider_proxy.yaml --server https://s3.acme.example`, as in [How to manage IAM as code](manage-iam-as-code.md).

## 4. First login

Open the login page in a private window. A **Sign in with Okta** button now appears. The credential fields move behind **Sign in with credentials instead**:

![The sign-in page of a proxy with the Okta provider; the arrow points at the Sign in with Okta button above the link to sign in with credentials.](/_/screenshots/sso-login-button.webp)

The screenshot shows the button only. It does not show a completed sign-in, because the example issuer is not a real Okta tenant.

Have `dana` click it. She authenticates at the provider, consents, and is redirected back. On success:

- A row appears under **Login activity** on the **External authentication** page, linking the provider's subject ID to a DeltaGlider user.
- The matching mapping rules apply, so `dana` is now a member of `Engineering`.
- She gets a session cookie and lands in the file browser. Only a user with admin permissions (direct or through a group) gets an admin session. Every other user gets a browser-only session, which opens the file browser with the user's own S3 permissions and refuses the admin API with `403`. The bulk copy, move, delete, and ZIP actions of the file browser work in that session, under the same permissions.

Every successful OAuth login shows as `external_login` in **Observability → Audit log**. A failed login shows an error page with one plain sentence in the browser, for example "The sign-in provider's answer was not valid." The page has a `4xx` or `5xx` status, and the browser does not keep it in its cache, because the address of the page holds the authorization code. The failed login also shows as `login_failed` in the audit log, with the name of the provider as its target, as a wrong password does. The cause in the words of the provider or of the token check (for example `InvalidAudience`, `ExpiredSignature` or `Nonce mismatch`) is only in the proxy log, because a person who signs in cannot act on it.

## If the login fails

These three failures come from the provider side:

1. **`invalid_redirect_uri` at the provider.** The registered URI does not match `https://s3.acme.example/_/api/admin/oauth/callback` byte for byte. Check trailing slashes and `http` versus `https`. If a reverse proxy fronts DeltaGlider, also confirm it forwards the same `Host` header the user sees. When `advanced.public_url` (or `DGP_PUBLIC_URL`) is set, the proxy builds the callback URL from that value only, so the URL is always `<public_url>/_/api/admin/oauth/callback`. Without it, the proxy builds the callback URL from the `Host` header. It uses `X-Forwarded-Host` and `X-Forwarded-Proto` only when `DGP_TRUST_PROXY_HEADERS=true` and the request comes from a network in `DGP_TRUSTED_PROXY_CIDRS`, because otherwise any client could choose the host that receives the authorization code.
2. **Azure `groups` claim missing.** Azure AD omits groups by default; in the app registration go to Token configuration → Add groups claim, then retry the flow.
3. **"The sign-in provider did not accept the sign-in" or "The proxy cannot reach the sign-in provider" on the error page, or a failed Test connection.** The proxy could not complete the sign-in with the provider. Read the error of Test connection, or the proxy log, first: it names the cause (DNS, a refused connection, a refused private address, or a TLS error such as `UnknownIssuer`). A `curl` from the proxy container is not a reliable check. `curl` trusts the operating system's certificate store and connects to private addresses, but the proxy does neither unless you set `ca_cert_path` and `allow_local` (see [An identity provider in a private network](#an-identity-provider-in-a-private-network)). So `curl` can succeed while the proxy fails. If `curl` fails too, fix DNS, the network, or the certificate first, because the problem is not in OAuth.

For Google, the proxy asks for the account chooser (`prompt=select_account`), so a browser that is signed in to a personal and a work account asks which one to use. Without it, Google signs in with the browser's current account. To send another `prompt` value, or none, set `prompt` in the provider's `extra_config` (an empty string sends none). Other providers get no `prompt` unless you set one, because not every provider accepts `select_account`.

Three refusals come from the proxy itself. First, the proxy refuses the first login of an account that no mapping rule matches. Without this check, any account at the provider (for a Google provider, any Google account) could sign in and get a user row. The error page says "Access Denied", and the proxy creates no user. To create a user for every account that signs in, and to grant its permissions by hand later, set `provision_unmapped: true` in the provider's `extra_config`. Second, the proxy refuses a login whose email the provider does not mark as verified (an ID token without the `email_verified` claim counts as unverified), and the error page says so. To accept such logins, set `require_email_verified: false` in the provider's `extra_config`; email-based mapping rules still do not match such an identity. Third, after too many failed sign-ins from one address, the proxy locks that address out for a while. The authorize and callback pages then answer `429` with a `Retry-After` header, and the error page names the wait, for example "Try again in 10 min.".

If login succeeds but the user has no permissions, the matching rule targets a group that grants nothing, or an administrator removed the user from the group, or the user signed in before the refusal of unmatched accounts existed. Check with the **Preview** box, and verify the auto-created user row in **Access → Users**. If you rotate the client secret at the provider, update it in the provider form. The change takes effect when you save, with no restart.

## Verify

1. Log in via the provider as a user in the mapped IdP group. Expect a session and membership of `Engineering`. On **Access → Users**, the row of the user carries an **SSO** tag, and the form of the user lists `Engineering` under **Groups & Inherited Access**.
2. Log in as a user outside the mapped group. Expect a login that lands with no group memberships (or no login at all, if the provider restricts assignments).
3. Confirm both attempts in the audit log.

## Related

- [Authentication reference](../reference/authentication.md): auth modes, claim handling, error responses.
- [How to create IAM users and groups](create-iam-users.md): the groups your mapping rules target.
- [How to manage IAM as code](manage-iam-as-code.md): providers and mapping rules can live in YAML too.
- [About authentication and access control](../explanation/security-model.md): how OAuth layers on bootstrap and IAM.
- [Two ways to configure DeltaGlider](../explanation/two-ways-to-configure.md): how the admin UI and the YAML file relate.
