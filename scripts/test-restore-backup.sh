#!/usr/bin/env bash
# Storage confirmation of the restore scripts, against a stub admin API: the zip script sends only
# the value the operator gives and never resends; the local-copy mode confirms and prints the rows.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
T="$(mktemp -d)"
STUB_PID=""
trap '[[ -n ${STUB_PID} ]] && kill "${STUB_PID}" 2>/dev/null; rm -rf "$T"' EXIT
fail=0

# The stub: 422 with rows and all@<want> unless the confirm header equals <want>; one log line per restore.
cat > "$T/stub.py" <<'EOF'
import http.server, json, os, sys
d = sys.argv[1]
class H(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        if self.path.startswith("/_/api/admin/login"):
            body, code = b"{}", 200
        else:
            want = open(os.path.join(d, "want")).read().strip()
            got = self.headers.get("X-DGP-Confirm-Storage-Change")
            open(os.path.join(d, "log"), "a").write("restore confirm=%s\n" % got)
            if got == want:
                body, code = b'{"users_created":0}', 200
            else:
                body = json.dumps({"storage_changes": [{"subject": "bucket:releases",
                    "before": "hetzner-fsn1", "after": "aws-dr"}], "storage_confirm_all": want}).encode()
                code = 422
        self.send_response(code)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def log_message(self, *a):
        pass
s = http.server.HTTPServer(("127.0.0.1", 0), H)
open(os.path.join(d, "port.tmp"), "w").write(str(s.server_port))
os.rename(os.path.join(d, "port.tmp"), os.path.join(d, "port"))
s.serve_forever()
EOF
python3 -I "$T/stub.py" "$T" & STUB_PID=$!
for _ in $(seq 1 100); do [[ -f "$T/port" ]] && break; sleep 0.05; done
[[ -f "$T/port" ]] || { echo "FAIL stub did not start" >&2; exit 1; }
BASE="http://127.0.0.1:$(cat "$T/port")"
printf 'PK' > "$T/b.zip"

# run <name> <args...>: runs the zip script; its rc, stderr and the stub log go to $T/<name>.*
run() {
    local name="$1" rc=0
    shift
    : > "$T/log"
    DGP_ADMIN_PASSWORD=x "$ROOT/scripts/restore-full-backup-zip.sh" "$@" > "$T/$name.out" 2> "$T/$name.err" || rc=$?
    echo "$rc" > "$T/$name.rc"
    cp "$T/log" "$T/$name.log"
}
rc_is() { [[ $(cat "$T/$1.rc") == "$2" ]] || { echo "FAIL $1: exit $(cat "$T/$1.rc"), want $2" >&2; fail=$((fail + 1)); }; }
rc_not0() { [[ $(cat "$T/$1.rc") != 0 ]] || { echo "FAIL $1: exit 0, want non-zero" >&2; fail=$((fail + 1)); }; }
log_is() { [[ $(cat "$T/$1.log") == "$2" ]] || { echo "FAIL $1: restores were '$(cat "$T/$1.log")', want '$2'" >&2; fail=$((fail + 1)); }; }
says() { grep -F -- "$2" "$T/$1.err" > /dev/null || { echo "FAIL $1: stderr lacks '$2'" >&2; cat "$T/$1.err" >&2; fail=$((fail + 1)); }; }
before=0
done_() { if ((fail == before)); then echo "ok $1"; else echo "FAILED $1" >&2; fi; before=$fail; }

echo all@d1 > "$T/want"
run plain "$BASE" "$T/b.zip"
rc_not0 plain; log_is plain "restore confirm=None"
says plain "bucket:releases: hetzner-fsn1 -> aws-dr"; says plain "--confirm-storage-change all@d1"
done_ no-value-prints-rows-and-the-flag

run given --confirm-storage-change all@d1 "$BASE" "$T/b.zip"
rc_is given 0; log_is given "restore confirm=all@d1"; done_ given-value-is-sent-once

echo all@d2 > "$T/want"
run stale --confirm-storage-change all@d1 "$BASE" "$T/b.zip"
rc_not0 stale; log_is stale "restore confirm=all@d1"; says stale "--confirm-storage-change all@d2"
done_ stale-value-is-not-resent

run bare --confirm-storage-change "$BASE" "$T/b.zip"
rc_not0 bare; log_is bare ""; done_ flag-without-a-value-sends-nothing

# The local-copy mode of restart-local-with-prod-backup.sh and test-prod-config.sh.
: > "$T/log"
rc=0
# shellcheck source=lib/restore-backup.sh
(source "$ROOT/scripts/lib/restore-backup.sh"
 dgp_restore_backup "$BASE" /dev/null "" "$T/b.zip" local-copy "$T/auto.json") 2> "$T/auto.err" || rc=$?
echo "$rc" > "$T/auto.rc"; cp "$T/log" "$T/auto.log"
rc_is auto 0; log_is auto "restore confirm=None
restore confirm=all@d2"
says auto "bucket:releases: hetzner-fsn1 -> aws-dr"; says auto "confirmed"
done_ local-copy-confirms-and-prints-the-rows

((fail == 0))
