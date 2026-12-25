#!/usr/bin/env bash
# Prod-config regression harness: prove that WHATEVER configuration prod
# currently runs still works on the CURRENT branch.
#
# Boots the current branch's release binary in a throwaway dir against the
# real prod state and asserts, DYNAMICALLY (expectations are derived from
# the prod YAML itself, so the script keeps working as prod evolves):
#
#   1. `config lint` accepts the prod YAML.
#   2. The proxy boots and reports healthy.
#   3. Bootstrap admin login works; IAM users / groups / OIDC providers
#      visible through the admin API match the YAML (declarative mode).
#   4. Bucket routing matches the YAML (every bucket on its backend).
#   5. The unified /jobs endpoint lists the YAML replication rules.
#   6. `config export` output passes `config lint` (round-trip).
#   7. S3 with bootstrap creds: ListBuckets shows every YAML bucket, and a
#      PUT+GET sha256 round-trip succeeds on a FILESYSTEM-routed bucket.
#   8. A non-admin declarative user is denied a write outside its grants
#      (fail-closed check — denied before any backend I/O).
#
#   9. YAML-only settings, as the admin API shows them: bucket public
#      prefixes (and an anonymous GET on one of a filesystem bucket),
#      lifecycle and replication rule fields, encryption modes and key ids,
#      OIDC providers and the number of group mapping rules.
#
# SAFETY: the proxy runs in a network namespace with only loopback
# (`unshare -n`, see "Network isolation" below), so it cannot reach any
# remote backend, whatever the boot code writes there (atomicity and
# capability probes, key claims, witness, listing facts). The script
# refuses to run when it cannot make that namespace. Only filesystem-backed
# buckets are written to, and their path lives inside the throwaway dir.
#
# State source (first match wins):
#   $1                          — a prod backup zip. With GUI-mode IAM it is
#                                 restored via the API (mode=preserve-bootstrap,
#                                 like restart-local-with-prod-backup.sh).
#                                 With declarative IAM the YAML is the whole
#                                 state: the proxy boots from it and no
#                                 restore runs (the route answers 403).
#   $TMP_ROOT/dgp-backup-*.zip (newest)
#   $TMP_ROOT/dgp-prod-local — clone of the already-restored local dir
# TMP_ROOT is /tmp (on macOS that is /private/tmp).
#
# The proxy sees only the DGP_* variables that the YAML references with
# ${env:NAME} (plus PRODCONF_KEEP_ENV="NAME ..."), so a variable of the
# calling shell (DGP_LISTEN_ADDR, DGP_BOOTSTRAP_PASSWORD_HASH) cannot change
# the run.
#
# Local-only (needs the prod backup / restored state + its secrets); not
# part of CI. CI covers the sanitized shape via `prod_shape_tests` in
# src/config.rs. Run this before releases, like `cargo test --all`.
set -euo pipefail

# ── Network isolation ───────────────────────────────────────────────────
# The prod config holds the real backend credentials, and the boot code
# writes probe objects to every backend that holds an encrypted bucket
# (src/coordination/atomicity.rs:6-16, cas_probe.rs). Only a namespace
# with loopback alone makes "never writes to a remote backend" true.
only_loopback() {
  awk 'NR > 2 { sub(/:.*/, "", $1); if ($1 != "lo") bad = 1 } END { exit bad }' /proc/net/dev 2>/dev/null
}
isolate_or_die() {
  local self uid gid inner
  if ! only_loopback; then
    [[ -z "${DGP_PRODCONF_REEXEC:-}" ]] || { echo "ERROR: still not isolated after unshare" >&2; exit 1; }
    for tool in unshare ip setpriv realpath; do
      command -v "${tool}" >/dev/null \
        || { echo "ERROR: '${tool}' (Linux) is required to cut the network; refusing to run" >&2; exit 1; }
    done
    self="$(realpath "${BASH_SOURCE[0]}")"
    uid="$(id -u)"; gid="$(id -g)"
    inner='ip link set lo up && exec "$@"'
    if unshare -rn true 2>/dev/null; then       # unprivileged user namespace
      exec env DGP_PRODCONF_REEXEC=1 unshare -rn sh -c "${inner}" sh bash "${self}" "$@"
    elif sudo -n true 2>/dev/null; then         # root, then back to this user
      # shellcheck disable=SC2016 # $0, $1 and $@ expand in the inner shell
      inner='ip link set lo up && exec setpriv --reuid="$0" --regid="$1" --init-groups -- "${@:2}"'
      exec sudo -n -E env "PATH=${PATH}" "HOME=${HOME}" DGP_PRODCONF_REEXEC=1 \
        unshare -n bash -c "${inner}" "${uid}" "${gid}" bash "${self}" "$@"
    fi
    echo "ERROR: cannot create a network namespace (no user namespaces, no passwordless sudo); refusing to run against prod credentials" >&2
    exit 1
  fi
  # A namespace with only lo can still sit on a host route: prove the outside is gone.
  if curl -s --max-time 3 -o /dev/null http://1.1.1.1/ 2>/dev/null; then
    echo "ERROR: the outside network answers; refusing to run" >&2
    exit 1
  fi
}
isolate_or_die "$@"

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# shellcheck source=lib/restore-backup.sh
source "${REPO}/scripts/lib/restore-backup.sh"
BIN="$REPO/target/release/deltaglider_proxy"
PORT="${PORT:-9450}"
BASE="http://127.0.0.1:${PORT}"
PW="testpassword123"
TMP_ROOT="${TMP_ROOT:-/tmp}"
DIR="$(mktemp -d "${TMP_ROOT}/dgp-prodconf-test.XXXXXX")"
COOKIES="${DIR}/cookies.txt"

PASS=0
FAIL=0
note() { printf '    %s\n' "$*"; }
ok()   { PASS=$((PASS+1)); printf '\033[32m ok \033[0m %s\n' "$*"; }
bad()  { FAIL=$((FAIL+1)); printf '\033[31mFAIL\033[0m %s\n' "$*"; }
check(){ if "$@" >/dev/null 2>&1; then ok "${ASSERT}"; else bad "${ASSERT}"; fi; }

# SIGTERM, then up to ~20 s for the exit (the capability probe removes its keys), then SIGKILL.
stop_proxy() {  # stop_proxy [dir of proxy.pid, default DIR]
  local pid pdir="${1:-${DIR}}"
  [[ -f "${pdir}/proxy.pid" ]] || return 0
  pid="$(cat "${pdir}/proxy.pid")"
  kill "${pid}" 2>/dev/null || return 0
  for _ in $(seq 1 40); do
    kill -0 "${pid}" 2>/dev/null || return 0
    sleep 0.5
  done
  kill -9 "${pid}" 2>/dev/null || true
}

cleanup() {
  stop_proxy "${DIR}/probe"
  stop_proxy
  rm -rf "${DIR}"
}
trap cleanup EXIT

[[ -x "${BIN}" ]] || { echo "ERROR: ${BIN} missing — run 'cargo build --release' first" >&2; exit 1; }
command -v aws >/dev/null || { echo "ERROR: aws cli required" >&2; exit 1; }

# The names of the ${env:NAME} refs in a YAML on stdin.
# shellcheck disable=SC2016 # a literal pattern
env_refs() { grep -oE '\$\{env:[A-Za-z0-9_]+' | sed 's/^\${env://' | sort -u; }

# Drop every DGP_* variable except the ones the YAML references (KEEP_ENV).
KEEP_ENV="${PRODCONF_KEEP_ENV:-}"
clean_dgp_env() {
  local v
  for v in $(compgen -e | grep '^DGP_' || true); do
    case " ${KEEP_ENV} " in *" ${v} "*) ;; *) unset "${v}" ;; esac
  done
}

# Is something listening on the port? lsof on macOS, ss on Linux.
port_in_use() {
  if command -v lsof >/dev/null; then
    lsof -ti ":$1" -sTCP:LISTEN >/dev/null 2>&1
  else
    [[ -n "$(ss -Hltn "sport = :$1")" ]]
  fi
}

# ── Acquire prod state ──────────────────────────────────────────────────
# shellcheck disable=SC2012 # the names are our own dgp-backup-*.zip
BACKUP="${1:-$(ls -t "${TMP_ROOT}"/dgp-backup-*.zip 2>/dev/null | head -1 || true)}"
start_proxy() {  # start_proxy [dir to run in, default DIR]
  local rdir="${1:-${DIR}}"
  # Fail loudly if something already holds the port — otherwise the health
  # probe below would happily talk to a STALE instance and every assertion
  # would test the wrong process (same trap tests/common/mod.rs guards).
  if port_in_use "${PORT}"; then
    echo "ERROR: port ${PORT} already in use — kill the stray instance or set PORT=" >&2
    return 1
  fi
  # `&` on the proxy command alone: `$!` must be the proxy's PID, not a
  # subshell's (killing a subshell leaves the proxy running with prod
  # credentials, and the next start finds the port taken).
  ( cd "${rdir}" || exit 1
    clean_dgp_env
    # No outside network: the 'enforce' gate would exit when every backend is remote.
    DGP_BOOT_BACKEND_PROBE=warn DGP_LISTING_FACTS_GC=false nohup "${BIN}" --listen "127.0.0.1:${PORT}" > "${rdir}/proxy.log" 2>&1 &
    echo $! > "${rdir}/proxy.pid" )
  for _ in $(seq 1 40); do
    curl -fsS -o /dev/null "${BASE}/_/health" 2>/dev/null && return 0
    sleep 0.5
  done
  echo "ERROR: proxy did not become healthy; log tail:" >&2
  tail -20 "${rdir}/proxy.log" >&2
  return 1
}

# SAFETY: the restored config holds the REAL backend credentials. Turn off
# every background job that writes on its own (replication, lifecycle, event
# delivery) BEFORE any proxy loads it: the restore applies the config to a
# running proxy at once, and prod runs as one instance with no
# cross-instance locks. The rules stay in the YAML, so step 5 still sees them.
neutralize_yaml() {  # neutralize_yaml <in.yaml> <out.yaml>
  python3 - "$1" "$2" <<'PY'
import sys, yaml
cfg = yaml.safe_load(open(sys.argv[1])) or {}
storage = cfg.get('storage') or {}
for section in ('replication', 'lifecycle'):
    if isinstance(storage.get(section), dict):
        storage[section]['enabled'] = False
advanced = cfg.get('advanced') or {}
if isinstance(advanced.get('event_delivery'), dict):
    advanced['event_delivery']['enabled'] = False
yaml.safe_dump(cfg, open(sys.argv[2], 'w'), sort_keys=False)
PY
}
neutralize_backup() {  # neutralize_backup <in.zip> <out.zip>
  local work="${DIR}/backup-src"
  mkdir -p "${work}" && unzip -q "$1" -d "${work}"
  neutralize_yaml "${work}/config.yaml" "${work}/config.yaml"
  python3 - "${work}" <<'PY'
import hashlib, json, os, sys
d = sys.argv[1]
m = json.load(open(os.path.join(d, 'manifest.json')))
for f in m.get('files', []):
    data = open(os.path.join(d, f['name']), 'rb').read()
    f['bytes'], f['sha256'] = len(data), hashlib.sha256(data).hexdigest()
json.dump(m, open(os.path.join(d, 'manifest.json'), 'w'), indent=2)
PY
  ( cd "${work}" && zip -q -X "$2" manifest.json config.yaml iam.json secrets.json )
  cp "${work}/iam.json" "${DIR}/backup-iam.json"
  rm -rf "${work}"
}

if [[ -n "${BACKUP}" && -f "${BACKUP}" ]]; then
  echo "==> Source: backup zip ${BACKUP}"
  neutralize_backup "${BACKUP}" "${DIR}/backup-safe.zip"
  BACKUP="${DIR}/backup-safe.zip"
  IAM_MODE="$(unzip -p "${BACKUP}" config.yaml | python3 -c "
import sys, yaml
print(((yaml.safe_load(sys.stdin) or {}).get('access') or {}).get('iam_mode', 'gui'))")"
  # A restore resolves only the `${env:NAME}` refs that the boot config uses,
  # so a config with refs boots from itself (its secrets come from this env).
  REFS="$(unzip -p "${BACKUP}" config.yaml | env_refs)"
  MISSING=()
  for n in ${REFS}; do [[ -n "${!n:-}" ]] || MISSING+=("${n}"); done
  if ((${#MISSING[@]})); then
    echo "ERROR: the prod config references env vars that are unset here: ${MISSING[*]}" >&2
    echo "       run under the prod secret env with the names the deployment uses" >&2
    exit 1
  fi
  KEEP_ENV="${KEEP_ENV} ${REFS//$'\n'/ }"
  RESTORE=1
  if [[ "${IAM_MODE}" == declarative ]]; then
    # POST /backup is an IAM route: 403 iam_declarative (src/demo.rs:89-93,
    # src/api/admin/auth.rs:1750-1782). The YAML holds config + IAM, the boot
    # reconciles IAM from it, and a restore would add only secrets.json (what
    # the ${env:} refs replace) and the bootstrap hash (kept local by
    # preserve-bootstrap, src/api/admin/backup.rs:124-126).
    RESTORE=0
    if unzip -p "${BACKUP}" secrets.json | python3 -c "
import json, sys
sys.exit(0 if not any((json.load(sys.stdin) or {}).values()) else 1)"; then
      unzip -p "${BACKUP}" config.yaml > "${DIR}/deltaglider_proxy.yaml"
    else
      echo "ERROR: the backup holds secrets.json values, and a declarative-IAM proxy refuses the restore; put the secrets in the YAML as \${env:NAME} refs" >&2
      exit 1
    fi
  elif [[ -n "${REFS}" ]]; then
    unzip -p "${BACKUP}" config.yaml > "${DIR}/deltaglider_proxy.yaml"
  else
  cat > "${DIR}/deltaglider_proxy.yaml" <<EOF
access:
  access_key_id: admin
  secret_access_key: seed-placeholder-overwritten-by-restore
storage:
  backend:
    type: filesystem
    path: ${DIR}/data
EOF
  fi
  ( cd "${DIR}" && clean_dgp_env && printf '%s\n' "${PW}" | "${BIN}" --set-bootstrap-password >/dev/null )
  if ((RESTORE)); then
    start_proxy
    curl -fsS -c "${COOKIES}" -X POST "${BASE}/_/api/admin/login" \
      -H 'Content-Type: application/json' -d "{\"password\":\"${PW}\"}" -o /dev/null
    # Auto-confirm (design §4): the target is this throwaway instance in a loopback namespace; the rows are printed.
    dgp_restore_backup "${BASE}" "${COOKIES}" "mode=preserve-bootstrap" "${BACKUP}" local-copy "${DIR}/restore.json"
    stop_proxy
    for _ in $(seq 1 20); do
      port_in_use "${PORT}" || break
      sleep 0.5
    done
  else
    note "declarative IAM: no restore, the proxy boots from the backup YAML"
  fi
elif [[ -d ${TMP_ROOT}/dgp-prod-local ]]; then
  echo "==> Source: clone of ${TMP_ROOT}/dgp-prod-local (no backup zip found)"
  cp "${TMP_ROOT}"/dgp-prod-local/deltaglider_proxy.yaml "${DIR}/"
  cp "${TMP_ROOT}"/dgp-prod-local/deltaglider_config.db "${DIR}/" 2>/dev/null || true
  # The bootstrap hash lives in a hidden sidecar file — without it the
  # proxy generates a fresh password and quarantines the cloned DB.
  cp "${TMP_ROOT}"/dgp-prod-local/.deltaglider_bootstrap_hash "${DIR}/" 2>/dev/null || true
  neutralize_yaml "${DIR}/deltaglider_proxy.yaml" "${DIR}/deltaglider_proxy.yaml"
else
  echo "ERROR: no prod state found (no backup zip, no ${TMP_ROOT}/dgp-prod-local)" >&2
  exit 1
fi

YAML="${DIR}/deltaglider_proxy.yaml"
KEEP_ENV="${KEEP_ENV} $(env_refs < "${YAML}" | tr '\n' ' ')"

# S3 identity of the script. A declarative YAML can hold an IAM user whose access key id
# equals the bootstrap key id (prod: `admin`), and its secret then wins over the bootstrap
# secret. So the script adds its own full-access user to the throwaway YAML and signs as it.
S3_KEY="admin"
S3_SECRET="${PW}"
if [[ "$(python3 -c "import sys, yaml; print(((yaml.safe_load(open(sys.argv[1])) or {}).get('access') or {}).get('iam_mode', 'gui'))" "${YAML}")" == declarative ]]; then
  S3_KEY="PRODCONFHARNESSKEY1"
  S3_SECRET="$(od -An -N16 -tx1 /dev/urandom | tr -d ' \n')"
  S3_KEY="${S3_KEY}" S3_SECRET="${S3_SECRET}" python3 - "${YAML}" <<'PY'
import os, sys, yaml
cfg = yaml.safe_load(open(sys.argv[1])) or {}
users = cfg.setdefault('access', {}).setdefault('iam_users', [])
assert not any(u.get('access_key_id') == os.environ['S3_KEY'] for u in users)
users.append({'name': 'prodconf-harness', 'access_key_id': os.environ['S3_KEY'],
              'secret_access_key': os.environ['S3_SECRET'], 'enabled': True,
              'permissions': [{'id': 0, 'effect': 'Allow', 'actions': ['*'], 'resources': ['*']}]})
yaml.safe_dump(cfg, open(sys.argv[1], 'w'), sort_keys=False)
PY
  note "declarative IAM: S3 steps sign as the harness user 'prodconf-harness' (added to the throwaway YAML)"
fi

# Filesystem backends in the restored YAML may point at the source dir's
# relative ./data — make sure relative paths resolve inside OUR dir (they
# do: the proxy runs with CWD=${DIR}).

# ── Derive expectations from the prod YAML itself ───────────────────────
EXPECT_JSON="${DIR}/expect.json"
python3 - "$YAML" > "${EXPECT_JSON}" <<'PY'
import json, os, re, sys, yaml
raw = open(sys.argv[1]).read()
# Resolve ${env:NAME} / ${env:NAME:-default} like the proxy does at load —
# once prod's YAML moves to secret-free templates, expectations (incl. the
# non-admin denial probe's credentials) must use the resolved values.
def _resolve(m):
    name, default = m.group(1), m.group(2)
    val = os.environ.get(name, '')
    if val:
        return val
    if default is not None:
        return default
    print(f'warning: ${{env:{name}}} unset while deriving expectations', file=sys.stderr)
    return m.group(0)
raw = re.sub(r'\$\{env:([A-Za-z_][A-Za-z0-9_]*)(?::-([^}]*))?\}', _resolve, raw)
cfg = yaml.safe_load(raw)
access = cfg.get('access') or {}
storage = cfg.get('storage') or {}
backends = {b['name']: b for b in (storage.get('backends') or [])}
fs_backends = [n for n, b in backends.items() if b.get('type') == 'filesystem']
buckets = storage.get('buckets') or {}
default_backend = storage.get('default_backend')
out = {
    'users': sorted(u['name'] for u in (access.get('iam_users') or [])),
    'user_keys': {u['name']: [u['access_key_id'], u['secret_access_key']]
                  for u in (access.get('iam_users') or [])},
    'nonadmin_users': sorted(
        u['name'] for u in (access.get('iam_users') or [])
        if 'Administrators' not in (u.get('groups') or [])
        and not any('*' in (p.get('actions') or []) and '*' in (p.get('resources') or [])
                    for p in (u.get('permissions') or []))),
    'groups': sorted(g['name'] for g in (access.get('iam_groups') or [])),
    'providers': sorted(p['name'] for p in (access.get('auth_providers') or [])),
    'iam_mode': access.get('iam_mode', 'gui'),
    'buckets': {name: (pol or {}).get('backend') or default_backend
                for name, pol in buckets.items()},
    'fs_buckets': sorted(name for name, pol in buckets.items()
                         if ((pol or {}).get('backend') or default_backend) in fs_backends),
    'replication_rules': [r['name'] for r in ((storage.get('replication') or {}).get('rules') or [])],
    'lifecycle_rules': [r['name'] for r in ((storage.get('lifecycle') or {}).get('rules') or [])],
    'replication_full': (storage.get('replication') or {}).get('rules') or [],
    'lifecycle_full': (storage.get('lifecycle') or {}).get('rules') or [],
    # bucket -> public prefixes ('' = the whole bucket)
    'public': {name: sorted((pol or {}).get('public_prefixes') or [''])
               for name, pol in buckets.items()
               if (pol or {}).get('public_prefixes') or (pol or {}).get('public')},
    # encryption blocks: mode and key id only, never key material
    'enc_buckets': {name: {'mode': pol['encryption'].get('mode'), 'key_id': pol['encryption'].get('key_id'),
                           'has_key': bool(pol['encryption'].get('key'))}
                    for name, pol in buckets.items() if (pol or {}).get('encryption')},
    'enc_backends': {n: {'mode': b['encryption'].get('mode'), 'key_id': b['encryption'].get('key_id'),
                         'has_key': bool(b['encryption'].get('key'))}
                     for n, b in backends.items() if b.get('encryption')},
    'provider_fields': {p['name']: {k: p[k] for k in ('provider_type', 'issuer_url', 'client_id', 'enabled',
                                                      'display_name', 'scopes', 'priority') if k in p}
                        for p in (access.get('auth_providers') or [])},
    'mappings': sorted([m.get('match_type'), m.get('match_value'), m.get('group')]
                       for m in (access.get('group_mapping_rules') or [])),
}
# GUI-mode IAM lives in the database, not the YAML: the backup's iam.json
# holds what the restore must bring back (users, groups, providers, mapping rules).
iam_path = os.path.join(os.path.dirname(sys.argv[1]), 'backup-iam.json')
if out['iam_mode'] != 'declarative' and os.path.exists(iam_path):
    iam = json.load(open(iam_path))
    out['users'] = sorted(u['name'] for u in iam.get('users', [])
                          if u.get('auth_source', 'local') != 'external')
    out['groups'] = sorted(g['name'] for g in iam.get('groups', []))
    out['providers'] = sorted(p['name'] for p in iam.get('auth_providers', []))
    out['provider_fields'] = {p['name']: {k: p[k] for k in ('provider_type', 'issuer_url', 'client_id', 'enabled',
                                                           'display_name', 'scopes', 'priority') if k in p}
                              for p in iam.get('auth_providers', [])}
    gname = {g['id']: g['name'] for g in iam.get('groups', [])}
    out['mappings'] = sorted([m.get('match_type'), m.get('match_value'), gname.get(m.get('group_id'))]
                             for m in iam.get('mapping_rules', []))
    out['iam_source'] = 'backup iam.json'
else:
    out['iam_source'] = 'YAML'
json.dump(out, sys.stdout)
PY
note "expectations: $(python3 -c "import json;d=json.load(open('${EXPECT_JSON}'));print(f\"IAM from {d['iam_source']}: {len(d['users'])} users, {len(d['groups'])} groups, {len(d['providers'])} providers, {len(d['buckets'])} buckets, {len(d['replication_rules'])} repl rules\")")"

# ── 1. config lint ──────────────────────────────────────────────────────
ASSERT="config lint accepts the prod YAML"
check "${BIN}" config lint "${YAML}"

# ── 2. boot + health ────────────────────────────────────────────────────
start_proxy
ASSERT="proxy boots healthy on the prod config"
check curl -fsS "${BASE}/_/health"

# ── 3. admin login + IAM surface ────────────────────────────────────────
ASSERT="bootstrap admin login"
check curl -fsS -c "${COOKIES}" -X POST "${BASE}/_/api/admin/login" \
  -H 'Content-Type: application/json' -d "{\"password\":\"${PW}\"}"

# Filesystem-routed buckets have no directory yet in a fresh clone —
# create them through the S3 API (safe: their backend path lives inside
# the throwaway dir). Remote s3-backed buckets are NEVER created/touched.
export AWS_ACCESS_KEY_ID="${S3_KEY}" AWS_SECRET_ACCESS_KEY="${S3_SECRET}" AWS_EC2_METADATA_DISABLED=true
EP=(--endpoint-url "${BASE}")
while read -r fsb; do
  [[ -n "$fsb" ]] && aws "${EP[@]}" s3 mb "s3://${fsb}" >/dev/null 2>&1 || true
done <<<"$(python3 -c "import json;d=json.load(open('${EXPECT_JSON}'));print('\n'.join(d['fs_buckets']))")"

api_matches() { # <assert-label> <url> <python-predicate over (resp, expect)>
  local label="$1" url="$2" pred="$3"
  if curl -fsS -b "${COOKIES}" "${url}" -o "${DIR}/resp.json" 2>/dev/null \
     && python3 -c "
import json
resp = json.load(open('${DIR}/resp.json'))
expect = json.load(open('${EXPECT_JSON}'))
assert ${pred}, (resp, expect)
" 2>"${DIR}/pred.err"; then
    ok "${label}"
  else
    bad "${label} $(head -c 200 "${DIR}/pred.err" 2>/dev/null)"
  fi
}

# Declarative-mode contract: LOCAL users exactly mirror the YAML;
# OAuth-born users (auth_source == 'external') are preserved by the
# reconciler and may appear in addition.
api_matches "IAM users match the expectations (externals allowed)" "${BASE}/_/api/admin/users" \
  "(lambda users: sorted(u['name'] for u in users if u.get('auth_source') != 'external') == expect['users'])(resp if isinstance(resp, list) else resp.get('users', []))"
api_matches "IAM groups match the expectations" "${BASE}/_/api/admin/groups" \
  "set(expect['groups']) <= set(g['name'] for g in (resp if isinstance(resp, list) else resp.get('groups', [])))"
api_matches "OIDC providers match the expectations" "${BASE}/_/api/admin/ext-auth/providers" \
  "sorted(p['name'] for p in (resp if isinstance(resp, list) else resp.get('providers', []))) == expect['providers']"

# ── 4. bucket routing ───────────────────────────────────────────────────
api_matches "bucket→backend routing matches the YAML" "${BASE}/_/api/admin/buckets" \
  "(lambda rows: all(any(b['name'] == name and b.get('backend_name') == origin for b in rows) for name, origin in expect['buckets'].items() if name in expect['fs_buckets']) and all(b.get('backend_name') == expect['buckets'][b['name']] for b in rows if b['name'] in expect['buckets']))(resp.get('buckets', []))"

# ── 5. jobs endpoint lists the replication rules ────────────────────────
api_matches "unified /jobs lists YAML replication rules" "${BASE}/_/api/admin/jobs" \
  "all(any(('replication' in str(j.get('id','')) and rule in str(j.get('id',''))) or rule == j.get('name') for j in (resp.get('jobs') if isinstance(resp, dict) else resp)) for rule in expect['replication_rules'])"

# ── 6. export → lint round-trip ─────────────────────────────────────────
ASSERT="config export passes config lint (round-trip)"
if curl -fsS -b "${COOKIES}" "${BASE}/_/api/admin/config/export" -o "${DIR}/export.yaml" \
   && "${BIN}" config lint "${DIR}/export.yaml" >/dev/null 2>&1; then
  ok "${ASSERT}"
else
  bad "${ASSERT}"
fi

# ── 7. S3 surface with bootstrap creds ──────────────────────────────────
ASSERT="S3 ListBuckets shows every filesystem-routed YAML bucket"
if LIST="$(aws "${EP[@]}" s3api list-buckets --query 'Buckets[].Name' --output text 2>/dev/null)" \
   && python3 -c "
import json, sys
expect = json.load(open('${EXPECT_JSON}'))
got = set('''${LIST:-}'''.split())
missing = set(expect['fs_buckets']) - got
assert not missing, f'missing buckets: {missing}'
remote_missing = set(expect['buckets']) - set(expect['fs_buckets']) - got
if remote_missing:
    print(f'note: remote-backed buckets not listed (backend unreachable?): {sorted(remote_missing)}', file=sys.stderr)
"; then
  ok "${ASSERT}"
else
  bad "${ASSERT}"
fi

FS_BUCKET="$(python3 -c "import json;d=json.load(open('${EXPECT_JSON}'));print(d['fs_buckets'][0] if d['fs_buckets'] else '')")"
if [[ -n "${FS_BUCKET}" ]]; then
  ASSERT="PUT+GET sha256 round-trip on filesystem bucket '${FS_BUCKET}'"
  dd if=/dev/urandom of="${DIR}/blob.bin" bs=1048576 count=2 2>/dev/null
  SUM1="$(shasum -a 256 "${DIR}/blob.bin" | cut -d' ' -f1)"
  if aws "${EP[@]}" s3 cp "${DIR}/blob.bin" "s3://${FS_BUCKET}/__prodconf_test/blob.bin" --no-progress >/dev/null 2>&1 \
     && aws "${EP[@]}" s3 cp "s3://${FS_BUCKET}/__prodconf_test/blob.bin" "${DIR}/blob.out" --no-progress >/dev/null 2>&1 \
     && [[ "$(shasum -a 256 "${DIR}/blob.out" | cut -d' ' -f1)" == "${SUM1}" ]]; then
    ok "${ASSERT}"
    aws "${EP[@]}" s3 rm "s3://${FS_BUCKET}/__prodconf_test/blob.bin" >/dev/null 2>&1 || true
  else
    bad "${ASSERT}"
  fi
else
  note "skip: no filesystem-routed bucket for write round-trip"
fi

# ── 8. non-admin declarative user is denied outside its grants ──────────
read -r NA_USER NA_KEY NA_SECRET <<<"$(python3 -c "
import json
d = json.load(open('${EXPECT_JSON}'))
for name in d['nonadmin_users']:
    k, s = d['user_keys'][name]
    print(name, k, s); break
" )" || true
if [[ -n "${NA_USER:-}" && -n "${FS_BUCKET}" ]]; then
  ASSERT="non-admin '${NA_USER}' denied writing ${FS_BUCKET}/__prodconf_denied (fail-closed)"
  if AWS_ACCESS_KEY_ID="${NA_KEY}" AWS_SECRET_ACCESS_KEY="${NA_SECRET}" \
     aws "${EP[@]}" s3 cp "${DIR}/blob.bin" "s3://${FS_BUCKET}/__prodconf_denied/blob.bin" --no-progress >/dev/null 2>&1; then
    bad "${ASSERT} — write unexpectedly SUCCEEDED"
    AWS_ACCESS_KEY_ID="${S3_KEY}" AWS_SECRET_ACCESS_KEY="${S3_SECRET}" \
      aws "${EP[@]}" s3 rm "s3://${FS_BUCKET}/__prodconf_denied/blob.bin" >/dev/null 2>&1 || true
  else
    ok "${ASSERT}"
  fi
else
  note "skip: no non-admin user or no fs bucket for the denial probe"
fi

# ── 9. YAML-only settings, as the admin API returns them ────────────────
# The expectations come from the YAML; a field that the proxy drops or
# changes on load shows here. Secrets are never compared.
cat > "${DIR}/checks.py" <<'PY'
import json, sys

def rows(resp, key):
    return resp if isinstance(resp, list) else resp.get(key, [])

def rules_match(want, got, what):
    assert [r['name'] for r in want] == [r.get('name') for r in got], \
        f"{what} names {[r.get('name') for r in got]} != YAML {[r['name'] for r in want]}"
    for w, g in zip(want, got):
        bad = {k: (v, g.get(k)) for k, v in w.items() if g.get(k) != v}
        assert not bad, f"{what} '{w['name']}' (YAML, API): {bad}"

def public_prefixes(resp, e, _):
    b = resp.get('buckets') or {}
    got = {n: sorted((p or {}).get('public_prefixes') or ([''] if (p or {}).get('public') else [])) for n, p in b.items()}
    got = {n: v for n, v in got.items() if v}
    assert got == e['public'], f"public prefixes {got} != YAML {e['public']}"

def lifecycle(resp, e, _):
    rules_match(e['lifecycle_full'], (resp.get('lifecycle') or {}).get('rules') or [], 'lifecycle rule')

def replication(resp, e, _):
    rules_match(e['replication_full'], (resp.get('replication') or {}).get('rules') or [], 'replication rule')

def enc_check(want, got, what):
    for name, w in want.items():
        g = got.get(name)
        assert g is not None, f"{what} '{name}' missing from the API"
        assert g.get('mode') == w['mode'], f"{what} '{name}' mode {g.get('mode')} != YAML {w['mode']}"
        assert g.get('has_key') == w['has_key'], f"{what} '{name}' has_key {g.get('has_key')} != YAML {w['has_key']}"
        if w['key_id']:
            assert g.get('key_id') == w['key_id'], f"{what} '{name}' key_id {g.get('key_id')} != YAML {w['key_id']}"

def enc_buckets(resp, e, _):
    enc_check(e['enc_buckets'], {r['name']: r.get('effective_encryption') or {} for r in rows(resp, 'buckets')}, 'bucket')

def enc_backends(resp, e, _):
    enc_check(e['enc_backends'], {r['name']: r.get('encryption') or {} for r in rows(resp, 'backends')}, 'backend')

def providers(resp, e, _):
    got = {p['name']: p for p in rows(resp, 'providers')}
    assert sorted(got) == sorted(e['provider_fields']), f"providers {sorted(got)} != YAML {sorted(e['provider_fields'])}"
    for name, w in e['provider_fields'].items():
        bad = {k: (v, got[name].get(k)) for k, v in w.items() if got[name].get(k) != v}
        assert not bad, f"provider '{name}' (YAML, API): {bad}"

def mappings(resp, e, groups):
    names = {g['id']: g['name'] for g in rows(groups, 'groups')}
    got = sorted([m.get('match_type'), m.get('match_value'), names.get(m.get('group_id'))] for m in rows(resp, 'mappings'))
    assert len(got) == len(e['mappings']), f"{len(got)} mapping rules != YAML {len(e['mappings'])}"
    assert got == e['mappings'], f"mapping rules differ: API {got} YAML {e['mappings']}"

fn, resp, expect = sys.argv[1:4]
extra = json.load(open(sys.argv[4])) if len(sys.argv) > 4 else None
globals()[fn](json.load(open(resp)), json.load(open(expect)), extra)
PY
api_check() { # <label> <url> <function of checks.py> [<url of a second resource>]
  local label="$1" url="$2" fn="$3" url2="${4:-}" extra=()
  if [[ -n "${url2}" ]]; then
    curl -fsS -b "${COOKIES}" "${url2}" -o "${DIR}/resp2.json" 2>/dev/null || { bad "${label} (GET ${url2} failed)"; return; }
    extra=("${DIR}/resp2.json")
  fi
  if curl -fsS -b "${COOKIES}" "${url}" -o "${DIR}/resp.json" 2>/dev/null \
     && python3 -I "${DIR}/checks.py" "${fn}" "${DIR}/resp.json" "${EXPECT_JSON}" "${extra[@]}" 2>"${DIR}/pred.err"; then
    ok "${label}"
  else
    bad "${label} $(tail -n 1 "${DIR}/pred.err" 2>/dev/null | head -c 400)"
  fi
}
api_check "bucket public prefixes match the YAML (admin API view)" "${BASE}/_/api/admin/config/section/storage" public_prefixes
api_check "lifecycle rule fields match the YAML" "${BASE}/_/api/admin/config/section/storage" lifecycle
api_check "replication rule fields match the YAML" "${BASE}/_/api/admin/config/section/storage" replication
api_check "bucket encryption modes and key ids match the YAML" "${BASE}/_/api/admin/buckets" enc_buckets
api_check "backend encryption modes and key ids match the YAML" "${BASE}/_/api/admin/backends" enc_backends
api_check "OIDC provider fields match the YAML" "${BASE}/_/api/admin/ext-auth/providers" providers
api_check "group mapping rules match the YAML (count and content)" "${BASE}/_/api/admin/ext-auth/mappings" mappings "${BASE}/_/api/admin/groups"

# Anonymous GET on a public prefix: a filesystem bucket round-trips the bytes;
# a remote bucket (backend unreachable here) must pass admission, not answer 401/403.
# Outside the prefix the anonymous answer is 403.
PUBLIC_LINES="$(python3 -c "
import json
d = json.load(open('${EXPECT_JSON}'))
for b, prefixes in d['public'].items():
    for p in prefixes:
        print(b, 'fs' if b in d['fs_buckets'] else 'remote', p or '-', sep='\t')")"
if [[ -z "${PUBLIC_LINES}" ]]; then
  note "skip: the YAML has no public prefix"
else
  anon_code() { curl -s -o "${DIR}/anon.out" -w '%{http_code}' --max-time 20 "${BASE}/$1" || true; }
  while IFS=$'\t' read -r PB PKIND PP; do
    [[ "${PP}" == "-" ]] && PP=""
    PKEY="${PP}__prodconf_public.bin"
    ASSERT="anonymous GET on public prefix '${PB}/${PP}' (${PKIND})"
    if [[ "${PKIND}" == fs ]]; then
      aws "${EP[@]}" s3 cp "${DIR}/blob.bin" "s3://${PB}/${PKEY}" --no-progress >/dev/null 2>&1 || true
      CODE="$(anon_code "${PB}/${PKEY}")"
      if [[ "${CODE}" == 200 && "$(shasum -a 256 "${DIR}/anon.out" | cut -d' ' -f1)" == "${SUM1:-}" ]]; then ok "${ASSERT}"; else bad "${ASSERT}: HTTP ${CODE}"; fi
      aws "${EP[@]}" s3 rm "s3://${PB}/${PKEY}" >/dev/null 2>&1 || true
    else
      CODE="$(anon_code "${PB}/${PKEY}")"
      if [[ "${CODE}" != 401 && "${CODE}" != 403 && "${CODE}" != 000 ]]; then ok "${ASSERT}: admitted (HTTP ${CODE})"; else bad "${ASSERT}: HTTP ${CODE}"; fi
    fi
    if [[ -n "${PP}" ]]; then
      ASSERT="anonymous GET outside the public prefix of '${PB}' is denied"
      CODE="$(anon_code "${PB}/__prodconf_private.bin")"
      if [[ "${CODE}" == 403 ]]; then ok "${ASSERT}"; else bad "${ASSERT}: HTTP ${CODE}"; fi
    fi
  done <<<"${PUBLIC_LINES}"
fi

# ── 10. .dg-root: per filesystem backend, does boot refuse an existing EMPTY directory? ──
# The script never writes the marker. The run above started in a fresh directory, where the
# proxy creates each data directory with its marker. Prod may hold an empty directory
# instead: the probe below boots the YAML over empty relative directories and reads the log.
ASSERT="no filesystem backend refused its data directory in the fresh run"
if grep -q "\[storage\] the data directory .* \.dg-root" "${DIR}/proxy.log"; then bad "${ASSERT}"; else ok "${ASSERT}"; fi
FS_ROOTS="$(python3 - "${YAML}" <<'PY'
import sys, yaml
s = (yaml.safe_load(open(sys.argv[1])) or {}).get('storage') or {}
for b in s.get('backends') or []:
    if b.get('type') == 'filesystem':
        print(b['name'], b.get('path', ''), sep='\t')
if isinstance(s.get('filesystem'), str):
    print('default', s['filesystem'], sep='\t')
PY
)"
if [[ -z "${FS_ROOTS}" ]]; then
  note "dg-root: the YAML has no filesystem backend"
else
  stop_proxy
  for _ in $(seq 1 20); do port_in_use "${PORT}" || break; sleep 0.5; done
  PDIR="${DIR}/probe"
  mkdir -p "${PDIR}" && cp "${YAML}" "${PDIR}/deltaglider_proxy.yaml"
  cp "${DIR}/.deltaglider_bootstrap_hash" "${PDIR}/" 2>/dev/null || true
  while IFS=$'\t' read -r FN FP; do
    [[ "${FP}" == /* || -z "${FP}" ]] || mkdir -p "${PDIR}/${FP}"
  done <<<"${FS_ROOTS}"
  if start_proxy "${PDIR}" >/dev/null 2>&1; then
    while IFS=$'\t' read -r FN FP; do
      if [[ "${FP}" == /* || -z "${FP}" ]]; then
        note "dg-root: backend '${FN}' (${FP:-no path}): absolute path, not probed; an existing empty directory on its parent's device is refused, so create ${FP}/.dg-root before the upgrade"
      elif grep -qF "${FP#./}' is empty and has no .dg-root" "${PDIR}/proxy.log"; then
        note "dg-root: backend '${FN}' (${FP}): an existing empty directory is REFUSED; on prod create ${FP}/.dg-root if the directory is empty (a missing directory is created, one with files is adopted)"
      else
        note "dg-root: backend '${FN}' (${FP}): served even when the directory exists empty"
      fi
    done <<<"${FS_ROOTS}"
  else
    note "dg-root: the probe boot failed; per-backend verdicts missing"
  fi
  stop_proxy "${PDIR}"
fi

echo
echo "── ${PASS} passed, ${FAIL} failed ──"
[[ ${FAIL} -eq 0 ]]
