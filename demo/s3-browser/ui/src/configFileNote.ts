/** The banner line when the config file is on a read-only mount: one text for both interfaces. Only the listener, TLS, blocking threads and the sync bucket need a restart (see systemView.test.ts). */
export const configFileNote = (path: string | undefined): string =>
  `The config file${path ? ` ${path}` : ''} is read-only. A change that you apply here works until the next restart. A setting that needs a restart (listener, TLS, blocking threads, sync bucket) never takes effect. Export the YAML and update your deployment`;
