# IAM permissions and conditions

Reference for the ABAC permission model: rule shape, actions, resource patterns, identity templates, condition operators and keys, LIST scoping, and group resolution.

## Permission shape

Each IAM user carries one or more permission rules, evaluated per request after SigV4 verification:

```json
{
  "effect": "Allow",
  "actions": ["read", "write", "list"],
  "resources": ["releases/firmware/*"],
  "conditions": {
    "IpAddress": { "aws:SourceIp": "203.0.113.0/24" }
  }
}
```

`effect`, `actions`, and `resources` are required; `conditions` is optional.

A permission has no other fields. The proxy refuses a permission with a field that it does not know, for example a misspelled `conditoins`, and the error names the field. If the proxy dropped such a field, the stored rule would grant more than its text says. The same rule applies to every IAM document: the admin API bodies of users, groups, external providers and mapping rules, the declarative IAM document (`access.iam_users`, `access.iam_groups` and the other IAM lists), and the `iam.json` file of a backup.

### Effect

| Value | Meaning |
|-------|---------|
| `Allow` | Grants access when actions, resources, and conditions all match |
| `Deny` | Blocks access when it matches. It overrides every Allow, whether the Deny comes from the user's direct rules or an inherited group |

A request with no matching Allow is implicitly denied.

### Actions

| Action | S3 operations |
|--------|---------------|
| `read` | GetObject, HeadObject, ListParts |
| `write` | PutObject, CopyObject, CreateMultipartUpload, UploadPart, CompleteMultipartUpload, AbortMultipartUpload |
| `delete` | DeleteObject, DeleteObjects |
| `list` | ListBuckets, ListObjectsV2, ListMultipartUploads, HeadBucket |
| `admin` | CreateBucket, DeleteBucket, and every other bucket-level `PUT` or `DELETE` |
| `*` | All actions |

The proxy derives the action from the method and the path: a `GET` or `HEAD` of a key is `read`, and a `GET` or `HEAD` of a bucket is `list`. ListParts is a `GET` of the upload's key, so it needs `read`.

A multipart upload is not bound to the principal that started it, as in S3. A principal that has `write` on the key can upload parts to an open upload of that key, complete it and abort it, and a principal that has `list` on the bucket sees the open uploads of the bucket.

AbortMultipartUpload needs `write` on the upload's key, not `delete`. An abort removes only the parts of an upload that is not complete, and it never removes an object that is already stored at the key. A user who can start an upload can therefore also cancel it, and the open upload stops counting toward that user's share of the open uploads (`DGP_MULTIPART_PRINCIPAL_SHARE_PERCENT`).

A user is an **admin** (admin GUI access, config changes) when at least one Allow rule has actions containing `*` or `admin` AND resources containing `*`. A Deny rule of the same shape (actions `*` or `admin`, resources `*`) removes the admin status. Direct rules and group rules count together.

The conditions of that Allow rule must hold for the admin request. An `aws:SourceIp` condition therefore admits the admin GUI and the admin API only from that address range, at sign-in and on every later request. An admin request carries no other condition key, so a condition on any other key never holds for it. A Deny rule of the admin shape removes the admin status whatever its conditions.

### Resources

Glob patterns matched against `bucket/key`:

| Pattern | Matches |
|---------|---------|
| `*` | Every bucket and key |
| `releases` | Bucket-level operations only (list, create) |
| `releases/*` | Every object in `releases` |
| `releases/firmware/*` | Objects under the `firmware/` prefix |
| `releases/firmware/fw-2.*` | Glob on the object key |

Bucket-level operations match the bare bucket name (no `/*`); object operations match `bucket/*`. Full access to one bucket therefore requires both rules:

```json
[
  { "effect": "Allow", "actions": ["*"], "resources": ["releases"] },
  { "effect": "Allow", "actions": ["*"], "resources": ["releases/*"] }
]
```

A bucket-level request has no object key. When no rule matches the bare bucket name, the proxy checks the request again with the resource `releases/`, which `releases/*` matches. It does this for every action except `admin`. So a rule on `releases/*` alone allows the bucket-level requests for `list`, `delete` and `write`: a LIST request, a batch delete (`POST ?delete`) and a browser form upload. It does not allow `CreateBucket`, `DeleteBucket` or another bucket-level `PUT` or `DELETE`, which need `admin` on `releases` or on `*`. An explicit Deny on the bucket name is final, and a Deny on `releases/*` also wins on the second check.

## Permission templates

Resource strings and string condition values accept identity templates:

| Template | Expands to |
|----------|------------|
| `${iam:username}` | The authenticated user's `name` |
| `${iam:access_key_id}` | The authenticated user's access key ID |

Template facts:

- The `iam:` prefix is mandatory; a bare `${username}` is **not** substituted. The prefix distinguishes request-time identity substitution from the `${env:NAME}` load-time config expansion. A stale bare `${username}` leaves a literal, unmatchable resource pattern. The rule then matches nothing, so the user is **silently denied**. The save-time config advisories flag this; see [Config advisories](configuration.md#config-advisories).
- Templates are stored raw in the DB/YAML and expanded when the in-memory IAM index is built, after group permissions are merged into each member user.
- Identity values are inserted as they are, because the proxy compares policies against the decoded object key. The user `dana@corp.com` therefore matches the key `home/dana@corp.com/report.pdf`. A value that contains `/`, `*`, `?`, `$`, `{`, `}` or `%` cannot be inserted safely, because it would add a path level or a wildcard. When a user's name or access key contains one of these characters and one of the user's effective permissions uses the matching template, the proxy gives that user no permissions at all and logs a warning.
- Unknown templates are rejected by user/group API validation and by declarative IAM apply.
- User names are unique, so `${iam:username}` gives each user a prefix that no other user shares. The admin API refuses to create a user, clone a user, or rename a user to a name that another user already has, and answers with HTTP 409. When an OAuth or OIDC login creates a new user, the proxy takes the name from the identity provider. Many identity providers let their users change that name, so the proxy adds a suffix when the name is already in use: a second `dana` becomes `dana-2`. A backup import renames such a user with the same suffix rule and lists the rename in its result.
- The isolation holds when a `/` follows the template, as in `home/${iam:username}/*`. Without the `/`, the pattern `home/${iam:username}*` for the user `dana` also matches the prefix `home/dana-2/` of the user `dana-2`.
- A name of `.` or `..` cannot be inserted either, because it is a whole path segment. An OAuth login never creates a user with such a name.
- In declarative mode, a YAML user with its own access key cannot take over a user with the same name that an OAuth login created. The apply fails with an error, and you rename one of the two users. A YAML entry that keeps the access key of the OAuth-created user still manages that user, for example to rotate its secret.
- When the proxy upgrades a database that already holds two users with the same name, it keeps the name for one user and renames each other user with the same suffix rule. A local user keeps the name before a user that an OAuth login created, and otherwise the older user keeps it. It logs a warning for each rename. A renamed user's `${iam:username}` prefix changes with the name.

Example: a per-user home prefix in `db-archive`, shared through the `Engineering` group:

```json
{
  "effect": "Allow",
  "actions": ["read", "write", "list"],
  "resources": ["db-archive/home/${iam:username}/*"]
}
```

For `dana` this expands to `db-archive/home/dana/*`.

## Conditions

Conditions within a single rule are ANDed: all must match for the rule to apply. For a positive operator (`StringLike`, `IpAddress`, …), several values for one key are ORed: one match is enough. A negated operator (`StringNotLike`, `NotIpAddress`, …) takes one value only. To exclude several values, use the opposite rule: a Deny with `StringLike` and the list, in place of an Allow with `StringNotLike`.

When a request has no value for the key of a condition, a positive operator is false and a negated operator is true, as in AWS. A negated operator with a `ForAnyValue:` or `ForAllValues:` qualifier is the exception: it is false when the request has no value for the key. An operator that ends in `IfExists` is true when the key is absent.

The keys `s3:prefix`, `s3:delimiter` and `s3:max-keys` exist only on LIST requests. A negated operator on one of these keys is therefore true for every other request, such as `GetObject`, `PutObject` and `DeleteObject`, and an Allow rule with such a condition would grant all of those requests. For this reason, the proxy refuses an Allow rule with a negated operator (`StringNotLike`, `StringNotEquals`, `StringNotEqualsIgnoreCase`, `NumericNotEquals`, `DateNotEquals`, `NotIpAddress`, `ArnNotEquals`, `ArnNotLike`, or the `IfExists` form of one of them) on one of these keys when you save the rule. Write a positive condition instead, for example `StringLike` with the prefixes that the user may list, or put the negated condition in a Deny rule. A Deny rule with such a condition stays valid, and so does a negated operator with a `ForAnyValue:` or `ForAllValues:` qualifier, because it is false for a request without the key. A stored Allow rule with such a condition (from an older release, for example) grants nothing, and the proxy logs a warning that names the user or group, the rule and the key each time it builds the permission index.

The proxy checks every condition when you save the rule, and refuses one that its policy engine cannot evaluate: a value of the wrong type for its operator (`Null` takes `true` or `false`; a String or Arn operator takes text; a date operator takes a date as text or an epoch number), an empty value list, a positive `ForAllValues:` operator, or an operator that cannot compare the key (an IP or number operator on `s3:prefix`, a String or Arn operator on `s3:max-keys`). AWS evaluates a positive `ForAllValues:` operator as true when the request has no value for the key or when the value is empty, and the proxy sets no key with several values, so such a condition would let a root listing through. A `${iam:…}` variable works only in a String or Arn operator. A rule that is already stored and that the proxy cannot evaluate (synced from an older instance, for example) is contained: an Allow rule grants nothing, and a Deny rule applies without its condition. A declarative YAML file with such a rule still starts the proxy, which logs an error that names the rule and contains it. `config lint` and a config apply refuse the rule.

### Condition operators

| Operator | Description | Example |
|----------|-------------|---------|
| `StringEquals` | Exact string match | `s3:prefix` = `"firmware/"` |
| `StringNotEquals` | Exact string non-match | `s3:prefix` != `"internal/"` |
| `StringLike` | Glob pattern match | `s3:prefix` LIKE `"home/dana/*"` |
| `StringNotLike` | Glob pattern non-match | `s3:prefix` NOT LIKE `".*"` |
| `IpAddress` | CIDR range match | `aws:SourceIp` in `203.0.113.0/24` |
| `NotIpAddress` | CIDR range non-match | `aws:SourceIp` NOT in `203.0.113.0/24` |

In a resource and in a `StringLike`, `StringNotLike`, `ArnLike` or `ArnNotLike` value, `*` stands for any run of characters (also `/`) and `?` for exactly one character. The proxy matches such a pattern against the text of a request in one pass, so the time of a match grows in proportion to the length of the text and never with the number of `*` in the pattern. A client cannot make a request expensive with a long prefix or key: a policy variable in a resource (`${iam:username}`) is replaced and matched in the same way, and the proxy refuses a key or prefix of more than 1024 bytes before it evaluates any policy (for a user whose policy is not an unconditional administrator rule, in every place where the proxy reads a key, including the keys in a `DeleteObjects` body).

### Condition keys

| Key | Type | Available on | Value |
|-----|------|--------------|-------|
| `aws:SourceIp` | IP address (CIDR) | All requests | Client IP: the address of the TCP connection, or the client that `X-Forwarded-For` names when the connection comes from a network in `DGP_TRUSTED_PROXY_CIDRS` |
| `s3:prefix` | String | LIST requests | The `prefix` query parameter (empty when the request has none) |
| `s3:delimiter` | String | LIST requests | The `delimiter` query parameter |
| `s3:max-keys` | Number | LIST requests | The `max-keys` query parameter |

A client can write any `X-Forwarded-For` value, so the proxy reads that header for `aws:SourceIp` only when `DGP_TRUST_PROXY_HEADERS=true` and the connection comes from a reverse proxy that `DGP_TRUSTED_PROXY_CIDRS` lists. The proxy refuses to start with `DGP_TRUST_PROXY_HEADERS=true` and no `DGP_TRUSTED_PROXY_CIDRS`.

The proxy sets no other key, so it refuses a condition on any other key, for example a misspelled `s3:prefx` or `aws:username`. A condition on a key that has no value never matches as written: a negated operator in an `Allow` rule would always be true, and a positive operator in a `Deny` rule would never apply. A rule of this kind that is already stored (for example in a backup from an earlier release) is contained: an `Allow` rule grants nothing, and a `Deny` rule applies without its condition. The server log names the user or group and the rule.

`s3:prefix` string values accept the identity templates above, with the same storage, expansion, and character rules as resource patterns.

### JSON format

```json
{
  "IpAddress": {
    "aws:SourceIp": ["203.0.113.0/24"]
  },
  "StringLike": {
    "s3:prefix": "firmware/*"
  }
}
```

## ListBucket prefix scoping

When a user with prefix-scoped permissions (for example `{ "resources": ["db-archive/home/dana/*"] }`) issues a LIST with an empty prefix, or a prefix wider than the policy covers, the proxy admits the request and post-filters the result:

- The proxy reads only the prefixes that the user's `Allow` rules with `read` or `list` can reach. A rule that grants only `write` or `delete` shows no key, so its prefix is not read. The proxy derives the prefixes from the resource patterns (the text before the first `*` or `?`) and, for a rule with a `StringLike` or `StringEquals` condition on `s3:prefix`, from the condition values. It then merges these listings in key order. The keys outside these prefixes cost nothing, so the cost of a listing follows what the user can see, not the size of the bucket.
- Each returned key and CommonPrefix is checked against the user's policy; only keys with `read` or `list` permission are returned. A `Deny` on `list` for a key hides that key, even when an `Allow` on the whole bucket admits the listing. The proxy checks such a Deny as if the user listed the name of the key or folder as the prefix, so a condition on `s3:prefix` applies to that name. A `Deny` on `list` that may cover keys under a folder hides the folder name in a delimiter listing too, for every delimiter including `/`: the folder appears only when the user can see at least one key under it. The proxy proves this with an extra backend LIST of the folder, so each such folder costs at least one more backend request. Reading all the keys under a folder can take more backend requests than one LIST request may send (the budget below). The page then ends before that folder, it is marked as truncated, and its continuation token holds the progress of the check (the folder and the last key read). That progress is sealed with the token, so a client cannot read it or change it. The next page goes on with the check where it stopped, and it always reads at least one more page of keys, so the check ends. Such a page can be empty while the proxy checks a large folder with hidden keys. No folder is lost, and no folder is shown or hidden because of the budget: the keys under the folder decide it, whatever the budget and whatever `start-after` value the client sends. A budget of 1 works, only with more pages. A `Deny` on `read` alone hides no name, as in AWS: the user can see the key and the folder, but cannot read the object.
- Each page holds exactly `max_keys` visible entries when that many exist after the start of the page, and the page is truncated only when a visible entry follows it. The continuation token of such a page is its last visible entry, never a key that the user cannot see.
- A rule that the proxy cannot narrow to prefixes, such as an `Allow` on the whole bucket with `Deny` exceptions, makes the proxy list the requested prefix and skip the hidden keys. The proxy reads that prefix in backend pages of 1000 keys, whatever `max_keys` is. One LIST request sends at most 50 backend requests (`advanced.filtered_list_max_engine_pages`), so it can skip about 50,000 hidden keys.
- When a request uses up that limit before it fills the page, the proxy returns the visible entries that it found (possibly none), marks the page as truncated, and gives a sealed continuation token (`dg2.`). The token holds the position where the scan stopped, which can be a hidden key. The proxy encrypts and authenticates it with a key that it derives from the config DB key (`DGP_CONFIG_DB_KEY`, or the key file of a single node), so the client cannot read the position or change it. The next request continues from that position, so a client that follows the tokens always gets to the end of the listing. A token that was changed, that belongs to another bucket, prefix or delimiter, or that a proxy with another config DB key sealed, gets `400 InvalidArgument`.
- What a filtered LIST guarantees: the client chooses where a page starts (`start-after`, a continuation token, or a V1 `marker`), but the answer depends only on the visible keys after that point, not on the hidden keys between them, while the hidden keys that the page must skip are fewer than the limit. The remaining leak is this: a page that stops at the limit tells the client that more than about 50,000 hidden keys follow its start. A client that moves `start-after` step by step can find the position of the key where such a run of hidden keys passes the limit, which can reveal one hidden key name per search. The same holds for a large hidden folder: the page boundaries, not the entries, differ between `start-after` values before the folder and values inside it, so a search can find where the folder lies. The leak exists only for runs of hidden keys, or hidden folders, of more than about 50,000 keys. A lower `advanced.filtered_list_max_engine_pages` lowers that number in proportion. To close it, grant the user the prefixes that it may see instead of an `Allow` on the whole bucket with `Deny` exceptions: the proxy then does not read the hidden keys at all.
- Users whose policy covers the full requested scope with `read` or `list`, and who have no `Deny` rule that can match a key under the requested prefix, receive the engine page unchanged, with no filtering cost.

## Workflow-bypass prevention

A PUT to a non-existent bucket returns `404 NoSuchBucket` on every backend. This includes the filesystem backend, where the underlying FS could create the parent directory. Bucket creation requires the `admin` action; it cannot occur as a side effect of a write.

## Canned policy templates

The user form (**Access → Users**, `/_/admin/access/users`) shows four preset buttons above the permission editor. A click replaces the permissions in the form, after a confirmation when the form already has permissions. You can edit them before you save. A new user starts with `read` and `list` on every resource.

| Preset | Permissions |
|----------|-------------|
| Read only | `read`, `list` on every resource |
| Read/Write (no delete) | `read`, `write`, `list` on every resource |
| Read/Write/Delete | `read`, `write`, `delete`, `list` on every resource |
| Full access (admin) | All actions on every resource |

## Group resolution

- A user's effective permissions are the union of their direct rules and the rules of every group they belong to (for example, `dana`'s direct rules plus the `Engineering` group's rules).
- Group permissions are merged into each member at IAM index build time; identity templates expand after this merge.
- Deny precedence applies across the union: a Deny in any source (direct or inherited) overrides Allows from all sources.
- OAuth group mapping rules add group memberships on each login; memberships are merged, never replaced, so manual assignments persist.
- The proxy creates no group by itself. When the first IAM user is created in `gui` mode, the bootstrap pair becomes the user `legacy-admin` with the direct rule `{ "effect": "Allow", "actions": ["*"], "resources": ["*"] }`.

## Related

- [How to create IAM users and groups](../how-to/create-iam-users.md)
- [How to restrict access with conditions](../how-to/restrict-access-with-conditions.md)
- [Authentication and access](authentication.md)
