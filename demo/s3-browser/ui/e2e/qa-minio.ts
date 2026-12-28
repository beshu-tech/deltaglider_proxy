/**
 * A MinIO container of its own for the QA specs that stop and start a backend (qa-health-next, qa-recovery).
 *
 * On a host the container publishes a loopback port. In a container job (CI: the proxy and the browser run in a
 * job container, docker talks to the host daemon) a published port is on the host, not in the job container, so
 * the container joins the network of the job container and listens on a free port there.
 */
import { execFileSync } from 'node:child_process';
import * as fs from 'node:fs';
import { createServer } from 'node:net';
import * as os from 'node:os';

// The image of the CI jobs (scripts/check-workflows.sh makes sure all of them use one digest).
export const MINIO_IMAGE = 'pgsty/silo@sha256:635197cb9f36d01bee221d34d1c7d7960f6a95c48b0b6c01d99cd13bdae51a46';
export const MINIO_USER = 'minioadmin';
export const MINIO_PASSWORD = 'minioadmin123';

export const docker = (...args: string[]) => execFileSync('docker', args, { encoding: 'utf8' }).trim();

export const inContainerJob = () => fs.existsSync('/.dockerenv');

async function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const srv = createServer();
    srv.once('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const { port } = srv.address() as { port: number };
      srv.close(() => resolve(port));
    });
  });
}

/** `docker run` arguments of the container; the endpoint of the proxy and the spec is `http://127.0.0.1:<port>` in both cases. */
export function minioRunArgs(opts: { name: string; port: number; inContainer: boolean; hostname: string; rm: boolean }): string[] {
  const { name, port, inContainer, hostname, rm } = opts;
  return [
    'run', '-d', ...(rm ? ['--rm'] : []), '--name', name,
    ...(inContainer ? ['--network', `container:${hostname}`] : ['-p', `127.0.0.1:${port}:9000`]),
    '-e', `MINIO_ROOT_USER=${MINIO_USER}`, '-e', `MINIO_ROOT_PASSWORD=${MINIO_PASSWORD}`,
    MINIO_IMAGE, 'server', '/data', ...(inContainer ? ['--address', `127.0.0.1:${port}`] : []),
  ];
}

export const minioAnswers = async (endpoint: string) => (await fetch(`${endpoint}/minio/health/live`).catch(() => null))?.ok === true;

/** Wait until MinIO answers; the time of the first answer. */
export async function waitMinio(endpoint: string, timeoutMs = 60_000): Promise<number> {
  const start = Date.now();
  while (Date.now() - start < timeoutMs) {
    if (await minioAnswers(endpoint)) return Date.now();
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error(`MinIO did not answer at ${endpoint}`);
}

/** Start MinIO and wait for its first answer. `rm: false` keeps the stopped container, so it starts again with its data. */
export async function startMinio(name: string, rm: boolean): Promise<{ container: string; endpoint: string }> {
  const port = await freePort();
  const container = docker(...minioRunArgs({ name, port, inContainer: inContainerJob(), hostname: os.hostname(), rm }));
  const endpoint = `http://127.0.0.1:${port}`;
  try {
    await waitMinio(endpoint);
  } catch (e) {
    const logs = docker('logs', '--tail', '20', container);
    docker('rm', '-f', container);
    throw new Error(`${(e as Error).message}\n${logs}`, { cause: e });
  }
  return { container, endpoint };
}
