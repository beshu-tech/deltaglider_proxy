# shellcheck shell=bash
# Shared by the scripts that restore a backup zip through POST /_/api/admin/backup.
#
#   source scripts/lib/restore-backup.sh
#   dgp_restore_backup <base-url> <cookie-jar> <query> <zip> <confirm:0|1> <out-file>
#
# A restore that moves where stored objects are served answers 422 with
# `storage_changes` and `storage_confirm_all`. The function prints each row.
# With confirm=1 it sends the restore again with
# `X-DGP-Confirm-Storage-Change: <storage_confirm_all>`; with confirm=0 it stops.
# It returns 0 when the restore answers 200 (the body is in <out-file>).

dgp_restore_rows() {
  python3 -c '
import json, sys
try:
    body = json.load(open(sys.argv[1]))
except Exception:
    sys.exit(1)
rows = body.get("storage_changes") or []
if not rows or not body.get("storage_confirm_all"):
    sys.exit(1)
print("    the backup changes where stored objects are served:", file=sys.stderr)
for r in rows:
    print("    - %s: %s -> %s" % (r.get("subject"), r.get("before"), r.get("after")), file=sys.stderr)
print(body["storage_confirm_all"])
' "$1"
}

dgp_restore_backup() {
  local base="$1" jar="$2" query="$3" zip="$4" confirm="$5" out="$6"
  local url="${base%/}/_/api/admin/backup${query:+?${query}}" code all
  code="$(curl -sS -o "${out}" -w '%{http_code}' -b "${jar}" -X POST "${url}" \
    -H 'Content-Type: application/zip' --data-binary "@${zip}")"
  if [[ ${code} == 422 ]] && all="$(dgp_restore_rows "${out}")"; then
    if [[ ${confirm} != 1 ]]; then
      echo "    nothing was restored; run again with --confirm-storage-change to accept these rows" >&2
      return 1
    fi
    echo "    confirming these rows and sending the restore again" >&2
    code="$(curl -sS -o "${out}" -w '%{http_code}' -b "${jar}" -X POST "${url}" \
      -H 'Content-Type: application/zip' -H "X-DGP-Confirm-Storage-Change: ${all}" \
      --data-binary "@${zip}")"
  fi
  if [[ ${code} != 200 ]]; then
    echo "    restore failed: HTTP ${code}" >&2
    cat "${out}" >&2 || true
    echo >&2
    return 1
  fi
}
