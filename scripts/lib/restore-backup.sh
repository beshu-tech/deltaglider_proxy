# shellcheck shell=bash
# Shared by the scripts that restore a backup zip through POST /_/api/admin/backup.
#
#   source scripts/lib/restore-backup.sh
#   dgp_restore_backup <base-url> <cookie-jar> <query> <zip> <confirm> <out-file>
#
# A restore that moves where stored objects are served answers 422 with
# `storage_changes` and `storage_confirm_all`. The function prints each row.
# <confirm> is one of:
#   ""          send no confirmation; on a 422 print the rows and the flag to run again with, and stop.
#   local-copy  the target is a local throwaway copy: confirm the rows of the 422 and send the restore again.
#   <value>     send `X-DGP-Confirm-Storage-Change: <value>` (the `all@…` value or row tokens that the
#               operator read); on a 422 (the rows changed) print the new rows and stop; never resend.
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
  local -a header=()
  [[ -n ${confirm} && ${confirm} != local-copy ]] && header=(-H "X-DGP-Confirm-Storage-Change: ${confirm}")
  code="$(curl -sS -o "${out}" -w '%{http_code}' -b "${jar}" -X POST "${url}" \
    -H 'Content-Type: application/zip' ${header[@]+"${header[@]}"} --data-binary "@${zip}")"
  if [[ ${code} == 422 ]] && all="$(dgp_restore_rows "${out}")"; then
    if [[ ${confirm} != local-copy ]]; then
      [[ -n ${confirm} ]] && echo "    the rows changed since '${confirm}' was read" >&2
      echo "    nothing was restored; to accept these rows, run again with: --confirm-storage-change ${all}" >&2
      return 1
    fi
    code="$(curl -sS -o "${out}" -w '%{http_code}' -b "${jar}" -X POST "${url}" \
      -H 'Content-Type: application/zip' -H "X-DGP-Confirm-Storage-Change: ${all}" \
      --data-binary "@${zip}")"
    [[ ${code} == 200 ]] && echo "    confirmed these rows (${all}) for this local copy" >&2
  fi
  if [[ ${code} != 200 ]]; then
    echo "    restore failed: HTTP ${code}" >&2
    cat "${out}" >&2 || true
    echo >&2
    return 1
  fi
}
