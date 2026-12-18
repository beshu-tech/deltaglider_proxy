#!/usr/bin/env bash
# Release-build performance comparison of two proxy binaries (issue #195 R4, P3).
#
#   scripts/perf-compare.sh --a v2.1.0 --b tree            # the real run (quiet host)
#   scripts/perf-compare.sh --a ./old/deltaglider_proxy --b ./new/deltaglider_proxy --rounds 2 \
#       --objects 20 --size-kib 16 --parts 2 --part-mib 5 --delta-mib 1 --delta-variants 3   # a tiny run
#
# A and B are each one of: a path to a binary, a release tag (vX.Y.Z: the
# release's linux binary is downloaded and checked against SHA256SUMS.txt), or
# for B only `tree` (`cargo build --profile dist` of this tree, the shipped
# profile). Each side runs its
# own proxy (filesystem backend, open access) at the same time, idle when it is
# not measured. Round r runs A then B, round r+1 runs B then A, and so on, so a
# drift of the host hits both sides alike. Per workload the table shows the
# median of the per-round B-vs-A difference in percent (positive = B slower)
# and the spread (lowest to highest round).
#
# Workloads: PUT, GET, LIST (flat and with a delimiter), a multipart upload,
# delta PUT (variants of one archive) and delta GET (reconstruction).
#
# Gate (--check): ONLY deterministic values are compared with the baseline file
# (the request count and the stored-byte ratios of the run). Wall-clock never
# fails the script: a slower B is a warning (`::warning::` and a summary line).
#
# Options (all have defaults):
#   --rounds N        interleaved rounds (default 5)
#   --objects N       objects of the PUT/GET/LIST workload (default 200)
#   --size-kib N      size of each (default 64)
#   --parts N --part-mib N   multipart upload (default 3 parts of 8 MiB)
#   --delta-mib N --delta-variants N   delta workload (default 16 MiB, 20 variants)
#   --baseline FILE   the baseline (default docs/benchmark/perf-baseline.json)
#   --check           compare the deterministic values of B with the baseline (exit 1 on a change)
#   --update-baseline write the deterministic values of this run (B side) to the baseline
#   --out DIR         results.json and the proxy logs go here (default a temp dir)
#   --summary FILE    append the table as Markdown (CI: $GITHUB_STEP_SUMMARY)
#   --noise PCT       a difference below PCT percent is "within noise" (default 5)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
A=""; B="tree"; ROUNDS=5; OBJECTS=200; SIZE_KIB=64; PARTS=3; PART_MIB=8; DELTA_MIB=16; DELTA_VARIANTS=20
BASELINE="$ROOT/docs/benchmark/perf-baseline.json"; CHECK=0; UPDATE=0; OUT=""; SUMMARY=""; NOISE=5

while [[ $# -gt 0 ]]; do
  case "$1" in
    --a) A="$2"; shift 2 ;;
    --b) B="$2"; shift 2 ;;
    --rounds) ROUNDS="$2"; shift 2 ;;
    --objects) OBJECTS="$2"; shift 2 ;;
    --size-kib) SIZE_KIB="$2"; shift 2 ;;
    --parts) PARTS="$2"; shift 2 ;;
    --part-mib) PART_MIB="$2"; shift 2 ;;
    --delta-mib) DELTA_MIB="$2"; shift 2 ;;
    --delta-variants) DELTA_VARIANTS="$2"; shift 2 ;;
    --baseline) BASELINE="$2"; shift 2 ;;
    --check) CHECK=1; shift ;;
    --update-baseline) UPDATE=1; shift ;;
    --out) OUT="$2"; shift 2 ;;
    --summary) SUMMARY="$2"; shift 2 ;;
    --noise) NOISE="$2"; shift 2 ;;
    -h | --help) sed -n 2,40p "$0"; exit 0 ;;
    *) echo "error: unknown option '$1' (see --help)" >&2; exit 2 ;;
  esac
done
[[ -n "$A" ]] || { echo "error: --a is required (a binary path or a release tag)" >&2; exit 2; }
[[ -n "$OUT" ]] || OUT="$(mktemp -d)"
mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"

# resolve <spec> <name>: print the path of a binary.
resolve() {
  local spec="$1" name="$2"
  if [[ "$spec" == tree ]]; then
    [[ "$name" == B ]] || { echo "error: 'tree' is allowed for --b only" >&2; exit 2; }
    echo "building the dist binary of this tree..." >&2
    (cd "$ROOT" && cargo build --locked --profile dist --bin deltaglider_proxy) >&2
    echo "${CARGO_TARGET_DIR:-$ROOT/target}/dist/deltaglider_proxy"
  elif [[ "$spec" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-rc\.[0-9]+)?$ ]]; then
    local repo="${GITHUB_REPOSITORY:-beshu-tech/deltaglider_proxy}" dir="$OUT/bin-$name"
    local asset="deltaglider_proxy-${spec}-x86_64-unknown-linux-gnu.tar.gz"
    local url="https://github.com/${repo}/releases/download/${spec}"
    mkdir -p "$dir"
    echo "downloading $asset ..." >&2
    curl -fsSL -o "$dir/$asset" "$url/$asset" >&2
    curl -fsSL -o "$dir/SHA256SUMS.txt" "$url/SHA256SUMS.txt" >&2
    (cd "$dir" && grep " $asset\$" SHA256SUMS.txt | sha256sum -c - >&2)
    tar xzf "$dir/$asset" -C "$dir" >&2
    local bin; bin="$(find "$dir" -type f -name deltaglider_proxy | head -1)"
    [[ -n "$bin" ]] || { echo "error: no deltaglider_proxy in $asset" >&2; exit 1; }
    chmod +x "$bin"
    echo "$bin"
  elif [[ -x "$spec" ]]; then
    echo "$(cd "$(dirname "$spec")" && pwd)/$(basename "$spec")"
  else
    echo "error: '$spec' is neither a vX.Y.Z tag, 'tree' nor an executable file" >&2
    exit 2
  fi
}
BIN_A="$(resolve "$A" A)"
BIN_B="$(resolve "$B" B)"
export PERF_A_BIN="$BIN_A" PERF_B_BIN="$BIN_B" PERF_A_NAME="$A" PERF_B_NAME="$B"
export PERF_ROUNDS="$ROUNDS" PERF_OBJECTS="$OBJECTS" PERF_SIZE_KIB="$SIZE_KIB" PERF_PARTS="$PARTS" PERF_PART_MIB="$PART_MIB"
export PERF_DELTA_MIB="$DELTA_MIB" PERF_DELTA_VARIANTS="$DELTA_VARIANTS" PERF_BASELINE="$BASELINE" PERF_CHECK="$CHECK"
export PERF_UPDATE="$UPDATE" PERF_OUT="$OUT" PERF_SUMMARY="$SUMMARY" PERF_NOISE="$NOISE"

exec python3 -I - <<'PY'
import http.client, json, os, random, re, shutil, signal, socket, statistics, subprocess, sys, tempfile, time

E = os.environ
ROUNDS, OBJECTS, SIZE = int(E["PERF_ROUNDS"]), int(E["PERF_OBJECTS"]), int(E["PERF_SIZE_KIB"]) * 1024
PARTS, PART = int(E["PERF_PARTS"]), int(E["PERF_PART_MIB"]) * 1024 * 1024
DELTA, VARIANTS = int(E["PERF_DELTA_MIB"]) * 1024 * 1024, int(E["PERF_DELTA_VARIANTS"])
NOISE, OUT = float(E["PERF_NOISE"]), E["PERF_OUT"]
SIDES = {"A": E["PERF_A_BIN"], "B": E["PERF_B_BIN"]}
NAMES = {"A": E["PERF_A_NAME"], "B": E["PERF_B_NAME"]}
WORKLOADS = ["put", "get", "list", "multipart", "delta_put", "delta_get"]
LIST_REPEATS = 20


def free_port():
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


class Proxy:
    """One proxy (filesystem backend, open access) and a keep-alive connection."""

    def __init__(self, side, binary):
        self.side = side
        self.dir = tempfile.mkdtemp(prefix=f"perf-{side}-")
        self.data = os.path.join(self.dir, "data")
        os.makedirs(self.data)
        open(os.path.join(self.data, ".dg-root"), "w").close()
        self.port = free_port()
        cfg = os.path.join(self.dir, "proxy.yaml")
        with open(cfg, "w") as f:
            f.write(
                'access:\n  authentication: "none"\n'
                f'storage:\n  filesystem: "{self.data}"\n'
                f'advanced:\n  listen_addr: "127.0.0.1:{self.port}"\n'
            )
        env = {k: v for k, v in os.environ.items() if not k.startswith("DGP_")}
        env.update(DGP_CONFIG=cfg, RUST_LOG="deltaglider_proxy=warn", DGP_BOOT_BACKEND_PROBE="off")
        self.log = open(os.path.join(OUT, f"proxy-{side}.log"), "w")
        self.proc = subprocess.Popen([binary], cwd=self.dir, env=env, stdout=self.log, stderr=subprocess.STDOUT)
        for _ in range(300):
            if self.proc.poll() is not None:
                raise SystemExit(f"error: proxy {side} exited at start; see {self.log.name}")
            try:
                c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=2)
                c.request("GET", "/_/health")
                if c.getresponse().status == 200:
                    break
            except OSError:
                pass
            time.sleep(0.1)
        else:
            raise SystemExit(f"error: proxy {side} not healthy; see {self.log.name}")
        self.conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=600)

    def req(self, method, path, body=None, headers=None, ok=(200, 204)):
        self.conn.request(method, path, body=body, headers=headers or {})
        r = self.conn.getresponse()
        data = r.read()
        if r.status not in ok:
            raise SystemExit(f"error: {self.side} {method} {path}: HTTP {r.status} {data[:200]!r}")
        return r, data

    def metrics(self):
        _, data = self.req("GET", "/_/metrics")
        return data.decode()

    def stored_bytes(self):
        total = 0
        for root, _, files in os.walk(self.data):
            for name in files:
                total += os.path.getsize(os.path.join(root, name))
        return total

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
    t = time.perf_counter()
    fn()
    return time.perf_counter() - t


def run_round(p, rnd):
    """Every workload once on proxy `p`; returns {workload: seconds}."""
    bucket = f"perf-r{rnd}"
    p.req("PUT", f"/{bucket}")
    out = {}
    payloads = [blob(1000 + i, SIZE) for i in range(OBJECTS)]
    out["put"] = timed(lambda: [p.req("PUT", f"/{bucket}/pass/{i:05d}.jpg", payloads[i]) for i in range(OBJECTS)])
    out["get"] = timed(lambda: [p.req("GET", f"/{bucket}/pass/{i:05d}.jpg") for i in range(OBJECTS)])

    def listing():
        for _ in range(LIST_REPEATS):
            p.req("GET", f"/{bucket}?list-type=2&prefix=pass%2F&max-keys=1000")
            p.req("GET", f"/{bucket}?list-type=2&delimiter=%2F")

    out["list"] = timed(listing)

    def multipart():
        _, data = p.req("POST", f"/{bucket}/mp/big.jpg?uploads")
        upload = re.search(rb"<UploadId>([^<]+)</UploadId>", data).group(1).decode()
        parts = []
        for n in range(1, PARTS + 1):
            r, _ = p.req("PUT", f"/{bucket}/mp/big.jpg?partNumber={n}&uploadId={upload}", blob(7000 + n, PART))
            parts.append((n, r.getheader("ETag")))
        xml = "<CompleteMultipartUpload>" + "".join(
            f"<Part><PartNumber>{n}</PartNumber><ETag>{e}</ETag></Part>" for n, e in parts
        ) + "</CompleteMultipartUpload>"
        p.req("POST", f"/{bucket}/mp/big.jpg?uploadId={upload}", xml.encode())

    out["multipart"] = timed(multipart)

    base = bytearray(blob(42, DELTA))
    variants = []
    for v in range(VARIANTS + 1):
        b = bytearray(base)
        r = random.Random(900 + v)
        for _ in range(3):
            at = r.randrange(0, max(1, DELTA - 4096))
            b[at : at + 4096] = r.randbytes(4096)
        variants.append(bytes(b))
    p.req("PUT", f"/{bucket}/delta/v0.zip", variants[0])  # the reference baseline (not timed)
    out["delta_put"] = timed(lambda: [p.req("PUT", f"/{bucket}/delta/v{v}.zip", variants[v]) for v in range(1, VARIANTS + 1)])
    out["delta_get"] = timed(lambda: [p.req("GET", f"/{bucket}/delta/v{v}.zip") for v in range(1, VARIANTS + 1)])
    return out


def counters(text):
    """The deterministic values of one run, from /_/metrics."""
    total = 0.0
    saved = 0.0
    decisions = {}
    for line in text.splitlines():
        if line.startswith("#") or not line.strip():
            continue
        m = re.match(r"([a-z_]+)(\{[^}]*\})?\s+([0-9.eE+-]+)$", line.strip())
        if not m:
            continue
        name, labels, val = m.group(1), m.group(2) or "", float(m.group(3))
        if name == "deltaglider_http_requests_total":
            total += val
        elif name == "deltaglider_delta_bytes_saved_total":
            saved += val
        elif name == "deltaglider_delta_decisions_total":
            decisions[labels] = decisions.get(labels, 0) + val
    return {"http_requests": total, "delta_bytes_saved": saved, "delta_decisions": decisions}


proxies = {}
try:
    for side in ("A", "B"):
        proxies[side] = Proxy(side, SIDES[side])
    # One untimed warm-up round per side: first-use costs (page cache, lazy init) hit neither.
    for side in ("A", "B"):
        run_round(proxies[side], "warm")
    base_counters = {s: counters(proxies[s].metrics()) for s in proxies}
    base_stored = {s: proxies[s].stored_bytes() for s in proxies}
    times = {"A": [], "B": []}
    for r in range(ROUNDS):
        order = ("A", "B") if r % 2 == 0 else ("B", "A")
        for side in order:
            times[side].append(run_round(proxies[side], r))
        print(f"round {r + 1}/{ROUNDS} done (order {order[0]},{order[1]})", file=sys.stderr)
    final = {s: counters(proxies[s].metrics()) for s in proxies}
    stored = {s: proxies[s].stored_bytes() - base_stored[s] for s in proxies}
finally:
    for p in proxies.values():
        p.stop()


def delta_of(side):
    f, b = final[side], base_counters[side]
    return {
        "http_requests": f["http_requests"] - b["http_requests"],
        "delta_bytes_saved": f["delta_bytes_saved"] - b["delta_bytes_saved"],
        "delta_decisions": {k: v - b["delta_decisions"].get(k, 0) for k, v in f["delta_decisions"].items()},
    }


det = {s: delta_of(s) for s in ("A", "B")}
logical = ROUNDS * (OBJECTS * SIZE + PARTS * PART + (VARIANTS + 1) * DELTA)
for s in det:
    det[s]["stored_bytes"] = stored[s]
    det[s]["stored_ratio_percent"] = round(100.0 * stored[s] / logical, 2)

rows = []
for w in WORKLOADS:
    a = [t[w] for t in times["A"]]
    b = [t[w] for t in times["B"]]
    diffs = [100.0 * (y - x) / x for x, y in zip(a, b)]
    med = statistics.median(diffs)
    lo, hi = min(diffs), max(diffs)
    half = (hi - lo) / 2
    if abs(med) <= NOISE or abs(med) <= half:
        verdict = "within noise"
    else:
        verdict = "B slower" if med > 0 else "B faster"
    rows.append({"workload": w, "a_ms": statistics.median(a) * 1000, "b_ms": statistics.median(b) * 1000,
                 "diff_percent": med, "spread_low": lo, "spread_high": hi, "verdict": verdict})

lines = [f"A = {NAMES['A']}, B = {NAMES['B']}; {ROUNDS} interleaved rounds",
         "", "| workload | A ms | B ms | B vs A | spread | verdict |", "|---|---:|---:|---:|---|---|"]
for r in rows:
    lines.append(f"| {r['workload']} | {r['a_ms']:.0f} | {r['b_ms']:.0f} | {r['diff_percent']:+.1f}% | "
                 f"{r['spread_low']:+.1f}% .. {r['spread_high']:+.1f}% | {r['verdict']} |")
lines += ["", "Deterministic values (same on a quiet and a busy host):", "",
          "| value | A | B |", "|---|---:|---:|"]
for k in ("http_requests", "delta_bytes_saved", "stored_bytes", "stored_ratio_percent"):
    lines.append(f"| {k} | {det['A'][k]:,.2f} | {det['B'][k]:,.2f} |" if k.endswith("percent") else f"| {k} | {det['A'][k]:,.0f} | {det['B'][k]:,.0f} |")
table = "\n".join(lines)
print(table)

result = {"a": NAMES["A"], "b": NAMES["B"], "rounds": ROUNDS,
          "params": {"objects": OBJECTS, "size_kib": SIZE // 1024, "parts": PARTS, "part_mib": PART // (1024 * 1024),
                     "delta_mib": DELTA // (1024 * 1024), "delta_variants": VARIANTS},
          "table": rows, "deterministic": det,
          "times_seconds": times}
with open(os.path.join(OUT, "results.json"), "w") as f:
    json.dump(result, f, indent=2)

warnings = [f"{r['workload']}: B is {r['diff_percent']:+.1f}% against A (spread {r['spread_low']:+.1f}% .. {r['spread_high']:+.1f}%)"
            for r in rows if r["verdict"] == "B slower"]
if os.environ.get("PERF_SUMMARY"):
    with open(os.environ["PERF_SUMMARY"], "a") as f:
        f.write("## Performance: B against A\n\n" + table + "\n\n")
        for w in warnings:
            f.write(f"- :warning: {w}\n")
        f.write("\nWall-clock is a warning only; the gate is the deterministic values.\n")
for w in warnings:
    print(f"::warning::perf-compare {w}")

base_path = E["PERF_BASELINE"]
params = result["params"] | {"rounds": ROUNDS}
b_det = det["B"]
if E["PERF_UPDATE"] == "1":
    keep = {"params": params,
            "deterministic": {k: b_det[k] for k in ("http_requests", "delta_bytes_saved", "stored_bytes", "stored_ratio_percent")},
            "note": "The gate compares only these deterministic values. Timing is never stored: each run compares A and B in matched rounds."}
    os.makedirs(os.path.dirname(base_path), exist_ok=True)
    with open(base_path, "w") as f:
        json.dump(keep, f, indent=2)
        f.write("\n")
    print(f"baseline written: {base_path}")
if E["PERF_CHECK"] == "1":
    if not os.path.exists(base_path):
        raise SystemExit(f"error: --check needs a baseline file: {base_path} (create it with --update-baseline)")
    base = json.load(open(base_path))
    if base["params"] != params:
        raise SystemExit(f"error: the baseline was recorded with other parameters: {base['params']} != {params}")
    bad = []
    want = base["deterministic"]
    if b_det["http_requests"] != want["http_requests"]:
        bad.append(f"http_requests {b_det['http_requests']:g} != baseline {want['http_requests']:g}")
    for k in ("delta_bytes_saved", "stored_bytes"):
        # A codec release can move a delta by a few bytes: 1 percent.
        if abs(b_det[k] - want[k]) > 0.01 * max(want[k], 1):
            bad.append(f"{k} {b_det[k]:g} is more than 1% from the baseline {want[k]:g}")
    if bad:
        raise SystemExit("error: the deterministic values changed:\n  " + "\n  ".join(bad))
    print("deterministic values match the baseline")
PY
