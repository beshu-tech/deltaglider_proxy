#!/usr/bin/env bash
# Release-build performance comparison of N proxy binaries (issue #195 R4), on the
# filesystem backend or on a MinIO. Extends perf-compare.sh from two sides to N.
#
#   scripts/perf-matrix.sh --side v2.1.0=/path/bin1 --side v2.3.3=/path/bin2 --side main=/path/bin3 \
#       --backend fs --rounds 5 --out ~/.cache/claude-work/perf-195/fs
#   (--data-root /dev/shm puts the data and the spool of each side on tmpfs: no disk noise)
#   scripts/perf-matrix.sh ... --backend minio --minio-endpoint http://localhost:29300
#
# Every side runs its own proxy (open access, in a memory-capped systemd scope) at
# the same time; only the measured side works. Round r uses the sides in a rotated
# order, so every side runs first, middle and last. The table shows, per workload,
# the median per side and the median of the paired per-round difference of each
# later side against each earlier side, with its spread. A difference inside the
# spread, or below --noise percent, is "within noise".
#
# Workloads: PUT small, PUT large (above the spool threshold), GET small, GET
# large, LIST (flat and delimiter), multipart upload, delta PUT, delta GET.
set -euo pipefail

ROUNDS=5; OBJECTS=300; SIZE_KIB=64; LARGE_N=3; LARGE_MIB=32; PARTS=3; PART_MIB=8
DELTA_MIB=8; DELTA_VARIANTS=8; DATA_ROOT=""; GROUPS_="small,large,multipart,delta"; PIN=""; OUT=""; NOISE=3; BACKEND=fs; MAX_LOAD=3
MINIO="http://localhost:29300"; MINIO_USER=minioadmin; MINIO_PASS=minioadmin; SIDES=()

while [[ $# -gt 0 ]]; do
  case "$1" in
    --side) SIDES+=("$2"); shift 2 ;;
    --backend) BACKEND="$2"; shift 2 ;;
    --minio-endpoint) MINIO="$2"; shift 2 ;;
    --rounds) ROUNDS="$2"; shift 2 ;;
    --objects) OBJECTS="$2"; shift 2 ;;
    --size-kib) SIZE_KIB="$2"; shift 2 ;;
    --large-n) LARGE_N="$2"; shift 2 ;;
    --large-mib) LARGE_MIB="$2"; shift 2 ;;
    --parts) PARTS="$2"; shift 2 ;;
    --part-mib) PART_MIB="$2"; shift 2 ;;
    --delta-mib) DELTA_MIB="$2"; shift 2 ;;
    --delta-variants) DELTA_VARIANTS="$2"; shift 2 ;;
    --noise) NOISE="$2"; shift 2 ;;
    --max-load) MAX_LOAD="$2"; shift 2 ;;
    --data-root) DATA_ROOT="$2"; shift 2 ;;
    --groups) GROUPS_="$2"; shift 2 ;;
    --pin) PIN="$2"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    -h | --help) sed -n 2,18p "$0"; exit 0 ;;
    *) echo "error: unknown option '$1' (see --help)" >&2; exit 2 ;;
  esac
done
[[ ${#SIDES[@]} -ge 2 ]] || { echo "error: give at least two --side NAME=BINARY" >&2; exit 2; }
[[ "$BACKEND" == fs || "$BACKEND" == minio ]] || { echo "error: --backend is fs or minio" >&2; exit 2; }
[[ -n "$OUT" ]] || OUT="$(mktemp -d)"
mkdir -p "$OUT"; OUT="$(cd "$OUT" && pwd)"
export PM_SIDES="$(printf '%s\n' "${SIDES[@]}")" PM_BACKEND="$BACKEND" PM_MINIO="$MINIO" PM_MINIO_USER="$MINIO_USER" PM_MINIO_PASS="$MINIO_PASS"
export PM_ROUNDS="$ROUNDS" PM_OBJECTS="$OBJECTS" PM_SIZE_KIB="$SIZE_KIB" PM_LARGE_N="$LARGE_N" PM_LARGE_MIB="$LARGE_MIB"
export PM_PARTS="$PARTS" PM_PART_MIB="$PART_MIB" PM_DELTA_MIB="$DELTA_MIB" PM_DELTA_VARIANTS="$DELTA_VARIANTS"
export PM_GROUPS="$GROUPS_" PM_PIN="$PIN" PM_DATA_ROOT="$DATA_ROOT" PM_NOISE="$NOISE" PM_MAX_LOAD="$MAX_LOAD" PM_OUT="$OUT"

exec python3 -I - <<'PY'
import http.client, json, os, random, re, shutil, signal, socket, statistics, subprocess, sys, tempfile, time

E = os.environ
ROUNDS, OBJECTS, SIZE = int(E["PM_ROUNDS"]), int(E["PM_OBJECTS"]), int(E["PM_SIZE_KIB"]) * 1024
LARGE_N, LARGE = int(E["PM_LARGE_N"]), int(E["PM_LARGE_MIB"]) * 1024 * 1024
PARTS, PART = int(E["PM_PARTS"]), int(E["PM_PART_MIB"]) * 1024 * 1024
DELTA, VARIANTS = int(E["PM_DELTA_MIB"]) * 1024 * 1024, int(E["PM_DELTA_VARIANTS"])
NOISE, OUT, MAX_LOAD = float(E["PM_NOISE"]), E["PM_OUT"], float(E["PM_MAX_LOAD"])
BACKEND = E["PM_BACKEND"]
SIDES = [s.split("=", 1) for s in E["PM_SIDES"].splitlines()]
NAMES = [n for n, _ in SIDES]
RUN = time.strftime("%m%d%H%M%S")
GROUPS = set(E["PM_GROUPS"].split(","))
WORKLOADS = [w for g, ws in (("small", ["put_small", "get_small", "list"]), ("large", ["put_large", "get_large"]),
                             ("multipart", ["multipart"]), ("delta", ["delta_put", "delta_get"])) if g in GROUPS for w in ws]
# bytes moved by a workload, for MB/s
MOVED = {"put_small": OBJECTS * SIZE, "put_large": LARGE_N * LARGE, "get_small": OBJECTS * SIZE * 3,
         "get_large": LARGE_N * LARGE, "multipart": PARTS * PART, "delta_put": VARIANTS * DELTA,
         "delta_get": VARIANTS * DELTA}
LIST_REPEATS = 20


def slug(n):
    return re.sub(r"[^a-z0-9]", "-", n.lower())


def free_port():
    s = socket.socket(); s.bind(("127.0.0.1", 0)); p = s.getsockname()[1]; s.close(); return p


def load1():
    return float(open("/proc/loadavg").read().split()[0])


class Proxy:
    def __init__(self, name, binary):
        self.name = name
        self.dir = tempfile.mkdtemp(prefix=f"pm-{slug(name)}-", dir=E["PM_DATA_ROOT"] or None)
        self.data = os.path.join(self.dir, "data"); os.makedirs(self.data); open(os.path.join(self.data, ".dg-root"), "w").close()
        self.port = free_port()
        cfg = os.path.join(self.dir, "proxy.yaml")
        if BACKEND == "fs":
            storage = f'storage:\n  filesystem: "{self.data}"\n'
        else:
            storage = (f'storage:\n  s3: "{E["PM_MINIO"]}"\n  region: us-east-1\n  force_path_style: true\n'
                       f'  access_key_id: "{E["PM_MINIO_USER"]}"\n  secret_access_key: "{E["PM_MINIO_PASS"]}"\n')
        with open(cfg, "w") as f:
            f.write('access:\n  authentication: "none"\n' + storage +
                    f'advanced:\n  listen_addr: "127.0.0.1:{self.port}"\n')
        env = {k: v for k, v in os.environ.items() if not k.startswith("DGP_")}
        env.update(DGP_CONFIG=cfg, RUST_LOG="deltaglider_proxy=warn", DGP_BOOT_BACKEND_PROBE="off", DGP_BACKEND_ALLOW_LOCAL="true",
                   DGP_SPOOL_DIR=os.path.join(self.dir, "spool"))
        self.log = open(os.path.join(OUT, f"proxy-{slug(name)}.log"), "w")
        cmd = ["systemd-run", "--user", "--scope", "--collect", f"--unit=dgp-perf-{slug(name)}-{RUN}",
               "-p", "MemoryMax=6G", "-q"] + (["taskset", "-c", E["PM_PIN"]] if E["PM_PIN"] else []) + [binary]
        self.proc = subprocess.Popen(cmd, cwd=self.dir, env=env, stdout=self.log, stderr=subprocess.STDOUT)
        for _ in range(300):
            if self.proc.poll() is not None:
                raise SystemExit(f"error: proxy {name} exited at start; see {self.log.name}")
            try:
                c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=2)
                c.request("GET", "/_/health")
                if c.getresponse().status == 200:
                    break
            except OSError:
                pass
            time.sleep(0.1)
        else:
            raise SystemExit(f"error: proxy {name} not healthy; see {self.log.name}")
        self.conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=600)
        self.buckets = []

    def req(self, method, path, body=None, headers=None, ok=(200, 204)):
        self.conn.request(method, path, body=body, headers=headers or {})
        r = self.conn.getresponse()
        data = r.read()
        if r.status not in ok:
            raise SystemExit(f"error: {self.name} {method} {path[:120]}: HTTP {r.status} {data[:200]!r}")
        return r, data

    def hwm_mb(self):
        try:
            for line in open(f"/proc/{self.proc.pid}/status"):
                if line.startswith("VmHWM"):
                    return int(line.split()[1]) / 1024
        except OSError:
            pass
        return None

    def stop(self):
        if self.proc.poll() is None:
            self.proc.send_signal(signal.SIGTERM)
            try:
                self.proc.wait(20)
            except subprocess.TimeoutExpired:
                self.proc.kill()
        self.log.close()
        shutil.rmtree(self.dir, ignore_errors=True)


def blob(seed, n):
    return random.Random(seed).randbytes(n)


def timed(fn):
    t = time.perf_counter(); fn(); return time.perf_counter() - t


def run_round(p, rnd):
    bucket = f"perf195-{RUN}-{slug(p.name)}-{rnd}"[:63].rstrip("-")
    p.conn.close()
    p.conn = http.client.HTTPConnection("127.0.0.1", p.port, timeout=600)  # an idle side loses its keep-alive
    p.req("PUT", f"/{bucket}"); p.buckets.append(bucket)
    out = {}
    if "small" in GROUPS:
        run_small(p, bucket, out)
    if "large" in GROUPS:
        run_large(p, bucket, out)
    if "multipart" in GROUPS:
        run_multipart(p, bucket, out)
    if "delta" in GROUPS:
        run_delta(p, bucket, out)
    return out


def run_small(p, bucket, out):
    small = [blob(1000 + i, SIZE) for i in range(OBJECTS)]
    out["put_small"] = timed(lambda: [p.req("PUT", f"/{bucket}/pass/{i:05d}.jpg", small[i]) for i in range(OBJECTS)])
    out["get_small"] = timed(lambda: [p.req("GET", f"/{bucket}/pass/{i:05d}.jpg") for _ in range(3) for i in range(OBJECTS)])

    def listing():
        for _ in range(LIST_REPEATS):
            p.req("GET", f"/{bucket}?list-type=2&prefix=pass%2F&max-keys=1000")
            p.req("GET", f"/{bucket}?list-type=2&delimiter=%2F")

    out["list"] = timed(listing)


def run_large(p, bucket, out):
    large = [blob(2000 + i, LARGE) for i in range(LARGE_N)]
    out["put_large"] = timed(lambda: [p.req("PUT", f"/{bucket}/large/{i}.jpg", large[i]) for i in range(LARGE_N)])
    out["get_large"] = timed(lambda: [p.req("GET", f"/{bucket}/large/{i}.jpg") for i in range(LARGE_N)])



def run_multipart(p, bucket, out):
    def multipart():
        _, data = p.req("POST", f"/{bucket}/mp/big.jpg?uploads")
        upload = re.search(rb"<UploadId>([^<]+)</UploadId>", data).group(1).decode()
        parts = []
        for n in range(1, PARTS + 1):
            r, _ = p.req("PUT", f"/{bucket}/mp/big.jpg?partNumber={n}&uploadId={upload}", blob(7000 + n, PART))
            parts.append((n, r.getheader("ETag")))
        xml = "<CompleteMultipartUpload>" + "".join(
            f"<Part><PartNumber>{n}</PartNumber><ETag>{e}</ETag></Part>" for n, e in parts) + "</CompleteMultipartUpload>"
        p.req("POST", f"/{bucket}/mp/big.jpg?uploadId={upload}", xml.encode())

    out["multipart"] = timed(multipart)


def run_delta(p, bucket, out):
    base = bytearray(blob(42, DELTA))
    variants = []
    for v in range(VARIANTS + 1):
        b = bytearray(base); r = random.Random(900 + v)
        for _ in range(3):
            at = r.randrange(0, max(1, DELTA - 4096)); b[at:at + 4096] = r.randbytes(4096)
        variants.append(bytes(b))
    p.req("PUT", f"/{bucket}/delta/v0.zip", variants[0])
    out["delta_put"] = timed(lambda: [p.req("PUT", f"/{bucket}/delta/v{v}.zip", variants[v]) for v in range(1, VARIANTS + 1)])
    out["delta_get"] = timed(lambda: [p.req("GET", f"/{bucket}/delta/v{v}.zip") for v in range(1, VARIANTS + 1)])


def wait_quiet(tag):
    end = time.time() + 600
    while load1() > MAX_LOAD and time.time() < end:
        time.sleep(5)
    return load1()


def cleanup_minio(buckets):
    if BACKEND != "minio" or not shutil.which("aws"):
        return
    env = dict(os.environ, AWS_ACCESS_KEY_ID=E["PM_MINIO_USER"], AWS_SECRET_ACCESS_KEY=E["PM_MINIO_PASS"], AWS_DEFAULT_REGION="us-east-1")
    for b in buckets:
        subprocess.run(["aws", "--endpoint-url", E["PM_MINIO"], "s3", "rb", f"s3://{b}", "--force"], env=env,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


proxies = {}
times = {n: [] for n in NAMES}
loads = []
hwm = {}
try:
    start_load = wait_quiet("start")
    if start_load > MAX_LOAD:
        print(f"::warning::host not quiet at start (load1 {start_load})", file=sys.stderr)
    for n, b in SIDES:
        proxies[n] = Proxy(n, b)
    for n in NAMES:
        run_round(proxies[n], "warm")
    for r in range(ROUNDS):
        k = r % len(NAMES)
        order = NAMES[k:] + NAMES[:k]
        for n in order:
            l = wait_quiet(n)
            loads.append({"round": r, "side": n, "load1": l})
            times[n].append(run_round(proxies[n], r))
        print(f"round {r + 1}/{ROUNDS} done (order {','.join(order)}), load1 {load1():.2f}", file=sys.stderr)
    hwm = {n: proxies[n].hwm_mb() for n in NAMES}
finally:
    allb = [b for p in proxies.values() for b in p.buckets]
    for p in proxies.values():
        p.stop()
    cleanup_minio(allb)


def med(x):
    return statistics.median(x)


rows = []
pairs = []
for w in WORKLOADS:
    per = {n: [t[w] for t in times[n]] for n in NAMES}
    row = {"workload": w, "median_ms": {n: med(per[n]) * 1000 for n in NAMES},
           "rel_spread_percent": {n: 100 * (max(per[n]) - min(per[n])) / med(per[n]) for n in NAMES}}
    if w in MOVED:
        row["median_mb_s"] = {n: MOVED[w] / 1e6 / med(per[n]) for n in NAMES}
    cmp = {}
    for i, a in enumerate(NAMES):
        for b in NAMES[i + 1:]:
            diffs = [100.0 * (y - x) / x for x, y in zip(per[a], per[b])]
            m = med(diffs); lo, hi = min(diffs), max(diffs)
            half = (hi - lo) / 2
            verdict = "within noise" if abs(m) <= NOISE or abs(m) <= half else ("slower" if m > 0 else "faster")
            cmp[f"{b} vs {a}"] = {"median_percent": m, "low": lo, "high": hi, "verdict": verdict}
    row["paired"] = cmp
    rows.append(row)

lines = [f"backend={BACKEND}; sides={', '.join(NAMES)}; {ROUNDS} rotated rounds; noise floor {NOISE}%", "",
         "| workload | " + " | ".join(f"{n} ms (MB/s)" for n in NAMES) + " | spread % (max-min)/median |",
         "|---|" + "---:|" * len(NAMES) + "---|"]
for r in rows:
    cells = []
    for n in NAMES:
        s = f"{r['median_ms'][n]:.0f}"
        if "median_mb_s" in r:
            s += f" ({r['median_mb_s'][n]:.1f})"
        cells.append(s)
    lines.append(f"| {r['workload']} | " + " | ".join(cells) + " | " +
                 ", ".join(f"{r['rel_spread_percent'][n]:.0f}" for n in NAMES) + " |")
lines += ["", "Paired difference, median of per-round percent (positive = the later side is slower), [low .. high]:", ""]
keys = list(rows[0]["paired"].keys())
lines += ["| workload | " + " | ".join(keys) + " |", "|---|" + "---|" * len(keys)]
for r in rows:
    lines.append(f"| {r['workload']} | " + " | ".join(
        f"{r['paired'][k]['median_percent']:+.1f}% [{r['paired'][k]['low']:+.1f} .. {r['paired'][k]['high']:+.1f}] {r['paired'][k]['verdict']}"
        for k in keys) + " |")
lines += ["", f"load1 before each run: min {min(l['load1'] for l in loads):.2f}, max {max(l['load1'] for l in loads):.2f}",
          "peak RSS MB: " + ", ".join(f"{n} {v:.0f}" for n, v in hwm.items() if v)]
table = "\n".join(lines)
print(table)
with open(os.path.join(OUT, "results.json"), "w") as f:
    json.dump({"backend": BACKEND, "sides": NAMES, "rounds": ROUNDS, "table": rows, "loads": loads, "peak_rss_mb": hwm,
               "params": {"objects": OBJECTS, "size_kib": SIZE // 1024, "large_n": LARGE_N, "large_mib": LARGE // 2**20,
                          "parts": PARTS, "part_mib": PART // 2**20, "delta_mib": DELTA // 2**20, "variants": VARIANTS},
               "times_seconds": times}, f, indent=2)
with open(os.path.join(OUT, "table.md"), "w") as f:
    f.write(table + "\n")
PY
