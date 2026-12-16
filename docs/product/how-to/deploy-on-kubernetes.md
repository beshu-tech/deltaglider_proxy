# How to deploy on Kubernetes with Helm

This guide shows you how to run DeltaGlider Proxy in production on Kubernetes with the official Helm chart. For a local proof-of-concept on `kind`, do the [Kubernetes hello world tutorial](../tutorials/kubernetes-hello-world.md) first.

The chart lives in `charts/deltaglider-proxy` and is intentionally minimal: one `Deployment`, one `Service`, a PVC for `/data`, a rendered config file, and an optional Ingress, HPA, PDB, and NetworkPolicy. It deploys the same single-port binary that every other deployment uses. The S3 API is on `/`, the admin UI on `/_/`, health on `/_/health`, and metrics on `/_/metrics`.

The configuration of the proxy lives in the chart values (`config.inline`), and you set it before the install, so this guide uses YAML only. The chart mounts the rendered config file read-only. A change that you make later in the admin UI therefore works in the running pod, but the proxy cannot write it into the file, and the change is lost when the pod restarts. Settings that need a restart (the listener, TLS, the blocking thread pool and the sync bucket) never take effect from the UI at all, and a backup restore that includes the config answers `409 config_file_read_only`. The admin UI shows a warning banner about the read-only file. To keep a change, put it into `config.inline` (export the YAML from the UI if you tried it there first) and run `helm upgrade`. [Two ways to configure DeltaGlider](../explanation/two-ways-to-configure.md) explains how the file and the UI relate. IAM users and groups are not in the file in the default `iam_mode: gui`: they live in the encrypted database on the PVC, so the UI changes to them persist.

## 1. Create the credentials Secret

Keep the credentials outside the values file. Create a Kubernetes Secret outside Helm and point the chart at it.

Minimum filesystem-backed Secret:

```yaml
# not-proxy-config: kubernetes secret
apiVersion: v1
kind: Secret
metadata:
  name: deltaglider-secrets
type: Opaque
stringData:
  DGP_ACCESS_KEY_ID: admin
  DGP_SECRET_ACCESS_KEY: replace-me
  DGP_BOOTSTRAP_PASSWORD_HASH: "JDJiJDEyJ..."
```

If you use an S3 storage backend, add the backend credentials too:

```yaml
# not-proxy-config: kubernetes secret (more stringData keys)
  DGP_BE_AWS_ACCESS_KEY_ID: "..."
  DGP_BE_AWS_SECRET_ACCESS_KEY: "..."
```

Generate the bootstrap password hash with the binary, and use the printed base64 `DGP_BOOTSTRAP_PASSWORD_HASH=...` value. Do not paste the plaintext password into the Secret:

```bash
printf '%s\n' 'your-admin-password' | deltaglider_proxy --set-bootstrap-password
```

## 2. Install the chart

```bash
helm upgrade --install dgp ./charts/deltaglider-proxy \
  --namespace dgp \
  --create-namespace \
  --set auth.createSecret=false \
  --set auth.existingSecret=deltaglider-secrets
```

## 3. Choose the storage backend

**If you use the filesystem backend** (the chart default), object data and the encrypted IAM DB live on the chart PVC. The default `config.inline` renders this proxy config:

```yaml
# validate
storage:
  filesystem: /data/storage
access:
  iam_mode: gui
advanced:
  listen_addr: "0.0.0.0:9000"
  log_level: "deltaglider_proxy=info,tower_http=warn"
```

Size the PVC for your data:

```yaml
# not-proxy-config: helm values
persistence:
  enabled: true
  storageClass: fast-ssd
  size: 500Gi
```

**If you use an S3 backend**, render the S3 config through `config.inline` and keep the backend credentials in the Secret. The chart deliberately does not store them in `config.inline`. The proxy reads them from `DGP_BE_AWS_ACCESS_KEY_ID` / `DGP_BE_AWS_SECRET_ACCESS_KEY`:

```yaml
# not-proxy-config: helm values (config.inline holds the proxy config)
auth:
  createSecret: false
  existingSecret: deltaglider-secrets

config:
  inline: |
    storage:
      s3: https://s3.eu-central-1.amazonaws.com
      region: eu-central-1
      force_path_style: false
    access:
      iam_mode: gui
    advanced:
      listen_addr: "0.0.0.0:9000"
      cache_size_mb: 2048
      log_level: "deltaglider_proxy=info,tower_http=warn"
```

### Why the config is mounted under `/data`

The binary derives the encrypted IAM database path from `DGP_CONFIG`: `dirname($DGP_CONFIG)/deltaglider_config.db`. The chart therefore mounts the rendered config as the single file `/data/deltaglider_proxy.yaml`, read-only from a ConfigMap, over the writable PVC at `/data`. The config DB then lands at `/data/deltaglider_config.db`, on the PVC, where the proxy can write it. Do not mount the config under a read-only ConfigMap directory such as `/config`, or IAM will be disabled because SQLite cannot create the encrypted DB.

## 4. Expose it with Ingress

Route the whole host to the service. The admin UI and S3 API share one listener, so do not split the paths.

```yaml
# not-proxy-config: helm values
ingress:
  enabled: true
  className: nginx
  annotations:
    nginx.ingress.kubernetes.io/proxy-body-size: "0"
  hosts:
    - host: s3.acme.example
      paths:
        - path: /
          pathType: Prefix
  tls:
    - secretName: dgp-tls
      hosts:
        - s3.acme.example

env:
  - name: DGP_TRUST_PROXY_HEADERS
    value: "true"
  - name: DGP_TRUSTED_PROXY_CIDRS
    value: "10.42.0.0/16"   # the pod network of the ingress controller
```

Set `DGP_TRUST_PROXY_HEADERS=true` only when the proxy is behind a trusted ingress controller. The proxy then reads `X-Forwarded-For` only on a connection from a network in `DGP_TRUSTED_PROXY_CIDRS`, and uses that client address for the per-IP rate limit, admin-session IP binding, admission `source_ip_list` rules, and IAM `aws:SourceIp` conditions. Set `DGP_TRUSTED_PROXY_CIDRS` to the pod network of the ingress controller; the proxy refuses to start with `DGP_TRUST_PROXY_HEADERS=true` and no `DGP_TRUSTED_PROXY_CIDRS`. The proxy also does not count a connection from this network against its per-address connection limit (`DGP_MAX_CONNECTIONS_PER_IP`). Without `DGP_TRUSTED_PROXY_CIDRS`, every client of the ingress controller counts as one address, and the proxy closes the connections above that limit, so the ingress controller answers its clients with `502 Bad Gateway`. If the pod is reachable without the ingress, leave `DGP_TRUST_PROXY_HEADERS` set to `false`. If your ingress controller has a request read-timeout (most do), raise it for large uploads. See [How to serve TLS](serve-tls.md).

## 5. Validate before deploy

```bash
helm lint ./charts/deltaglider-proxy
helm template dgp ./charts/deltaglider-proxy
helm lint ./charts/deltaglider-proxy -f charts/deltaglider-proxy/examples/s3-values.yaml
```

Validate the application config inside `config.inline` separately:

```bash
deltaglider_proxy config lint deltaglider_proxy.yaml
```

## Security defaults

The chart ships the hardening that the Dockerfile expects. Leave these settings alone:

- non-root user/group `999`
- `readOnlyRootFilesystem: true`, `allowPrivilegeEscalation: false`, all Linux capabilities dropped
- service account token automount disabled by default
- `/tmp` provided by `emptyDir`; persistent `/data` volume for mutable state

## Size `/tmp` for the spool

The proxy writes upload bodies above the spool threshold, large delta reconstructions and multipart parts to its spool directory (`DGP_SPOOL_DIR`, default `/tmp/dgp-spool`). In the chart, `/tmp` is an `emptyDir` with the size limit `tmp.sizeLimit` (default `2Gi`). The kubelet evicts a pod whose `emptyDir` grows past its limit, so the chart sets `DGP_SPOOL_MAX_BYTES` to three quarters of `tmp.sizeLimit` (1.5 GiB with the default). Give `tmp.sizeLimit` in `Mi` or `Gi`; another unit fails the render. Raise it for larger or more concurrent uploads: one multipart upload can hold at most half of the spool budget, so the largest multipart object with the default limit is 768 MiB. The spool also keeps the verified reference files of delta folders on an S3 backend (the reference cache, at most a third of the spool budget by default). These files count against `DGP_SPOOL_MAX_BYTES`, so they cannot push the `emptyDir` past its limit. They stay when the container restarts, and they are lost when the pod is deleted, because an `emptyDir` lives as long as its pod.

```yaml
# not-proxy-config: helm values
tmp:
  sizeLimit: 16Gi   # DGP_SPOOL_MAX_BYTES = 12 GiB
```

## Replicas

`replicaCount` defaults to `1`. Keep it there. The chart has no multipart-aware
routing. With more than one replica behind a round-robin Service, S3 multipart uploads
fail with `NoSuchUpload`, because the state of an upload lives only on the pod that
started it. For a multi-pod deployment, use the official operator instead. It deploys
the consistent-hashing router that this requires: [How to scale out with the Kubernetes
operator](scale-out-with-the-kubernetes-operator.md).

The chart uses `updateStrategy.type: Recreate`. Keep it for any deployment with one shared volume: a rolling update is not allowed, because the proxy accepts only one process for each state directory. The proxy takes a lock on its state directory (the folder of `deltaglider_config.db` on the PVC), and a second process on the same directory waits up to `DGP_STATE_LOCK_WAIT_SECS` (default 60 seconds) and then exits with an error that names the directory. A rolling update starts the new pod while the old pod still runs on the same volume, so the new pod cannot start. The chart also sets `terminationGracePeriodSeconds: 60`, because a stop takes up to 45 seconds: up to 10 seconds for the running requests, up to 15 seconds for the backend writes of clients that left and a maintenance job (both at the same time), up to 10 seconds for the event outbox and up to 10 seconds for the work on the blocking threads (`DGP_SHUTDOWN_TIMEOUT_SECS`). The Kubernetes default of 30 seconds is shorter than a stop.

With config sync set up, replication rules elect one leader per rule through an S3-CAS lease in the sync bucket (default `lease_ttl: "300s"`, `heartbeat_interval: "60s"`); a dead leader's lease lapses and a peer takes over automatically. Lifecycle rules take an S3 lease per rule in the same bucket, and a re-encrypt, migrate or metadata-backfill job takes an S3 lease for its bucket, so each of them runs on one pod at a time. A verify of a replication rule takes an S3 lease for its rule. Delete, copy and move jobs still use node-local database leases, so they may run on more than one pod. Their operations are idempotent, so this wastes work but does not corrupt data. Do not scale above one replica if each pod has its own independent `/data/deltaglider_config.db`. In that shape, each pod is an independent control plane. To run more than one instance, set up config sync and a shared `DGP_CONFIG_DB_KEY` first: [How to run multiple instances (HA)](run-multiple-instances.md).

## Turn on encryption for buckets that hold objects

When you add `aes256-gcm-proxy` to `config.inline` and run `helm upgrade`, the pod restarts with the new file, and no config write runs. After it starts, the proxy checks each bucket that encrypts: it reads the stored view of the whole bucket: every stored form of every object and every baseline. For a bucket that holds plaintext objects only and that no proxy encrypted before (the proxy remembers this in the jobs database of each pod, so keep the volume of `/data`: the record is per pod, and a new pod or a pod with an empty volume decides from the scan alone), it opens the conversion window and queues the re-encrypt job, and the log names both. Clients read the plaintext history until the job converts it, and the job then closes the window. For any other bucket with plaintext, the log has a warning that names the request that starts the conversion. See [A conversion that a restart starts](../reference/encryption.md#a-conversion-that-a-restart-starts).

## Useful values

| Value | Purpose |
|---|---|
| `image.repository` / `image.tag` | Container image. Defaults to chart `appVersion`. |
| `auth.existingSecret` | Secret created outside Helm. Minimum keys: `DGP_ACCESS_KEY_ID`, `DGP_SECRET_ACCESS_KEY`, `DGP_BOOTSTRAP_PASSWORD_HASH`; add `DGP_BE_AWS_*` for S3 backends, and `DGP_CONFIG_DB_KEY` when config sync is set. Keeps credentials out of Helm values and release history. |
| `auth.configDbKey` | `DGP_CONFIG_DB_KEY` when the chart creates the Secret. Leave it empty for one replica: the proxy then keeps a generated key file next to the IAM database on the PVC. Required, and the same on every replica, with config sync. |
| `config.inline` | Canonical DeltaGlider YAML rendered into `/data/deltaglider_proxy.yaml`. |
| `persistence.*` | PVC settings for `/data`. |
| `tmp.sizeLimit` | Size limit of the `/tmp` `emptyDir` that holds the spool, in `Mi` or `Gi` (default `2Gi`). The chart sets `DGP_SPOOL_MAX_BYTES` to three quarters of it. |
| `updateStrategy` / `terminationGracePeriodSeconds` | `Recreate` and `60` by default. Keep them: one process at a time may use the state directory, and a stop takes up to 45 seconds, which is more than the Kubernetes default of 30 seconds. |
| `ingress.*` | Optional host/TLS routing. |
| `env` / `envFrom` | Extra non-secret env and env sources. |
| `backendCredentials.*` | Convenience S3 backend env values when the chart creates the Secret. |
| `networkPolicy.*` / `autoscaling.*` | Optional pod-level network policy / HPA. |

## Verify

```bash
kubectl -n dgp rollout status deploy/dgp-deltaglider-proxy
helm test dgp -n dgp        # starts a curl pod; fails unless /_/health returns success
```

Then from outside the cluster:

```bash
curl -fsS https://s3.acme.example/_/health
aws --endpoint-url https://s3.acme.example s3 ls
```

The liveness probe hits `GET /_/health` (fast, no I/O); the readiness probe hits `GET /_/ready` with `timeoutSeconds: 5` (the checks run at the same time and take 3 seconds at the longest, so the Kubernetes default of 1 second would be too short), and it checks the storage backends, the config DB, the jobs DB and the spool directory. A pod whose config DB no key opens (`config_db: "key_mismatch"`) is not ready, because it answers `503` to every S3 request, so the Service sends it no traffic. That includes the recovery wizard, which a Service cannot reach. Reach the wizard with `kubectl port-forward pod/<name> 9000:9000` and open `http://localhost:9000/_/admin`. A pod stays out of rotation when it cannot reach any of its backends. With several backends, the pod stays ready while at least one backend answers, and the buckets on a backend that is down answer `503`. A pod stuck out of `Running` usually means the PVC didn't bind or the config failed validation. `kubectl logs` shows the startup error.

## Related

- [Kubernetes hello world](../tutorials/kubernetes-hello-world.md): the local `kind` walkthrough
- [How to scale out with the Kubernetes operator](scale-out-with-the-kubernetes-operator.md): multi-pod deployments
- [How to take a proxy to production](go-to-production.md): the full production checklist
- [How to serve TLS](serve-tls.md): ingress timeouts and forwarded headers
- [Configuration reference](../reference/configuration.md): every field in `config.inline`
