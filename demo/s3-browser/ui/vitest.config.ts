import { defineConfig, mergeConfig } from 'vitest/config'
import viteConfig from './vite.config'

// Two projects: pure-logic tests (`*.test.ts`) run in plain Node — fast, no
// DOM; component and hook tests (`*.test.tsx`) run in jsdom with the AntD shims.
export default mergeConfig(
  viteConfig,
  defineConfig({
    test: {
      restoreMocks: true,
      projects: [
        {
          extends: true,
          // The source-scan guards parse the whole tree (0.5-1 s alone); a loaded host takes them past the 5 s default.
          test: { name: 'unit', environment: 'node', include: ['src/**/*.test.ts'], testTimeout: 30_000 },
        },
        {
          extends: true,
          resolve: { conditions: ['browser'], mainFields: ['browser', 'module', 'main'] },
          test: {
            name: 'dom',
            environment: 'jsdom',
            include: ['src/**/*.test.tsx'],
            setupFiles: ['src/test/setup.ts'],
            // The AWS SDK in its browser build, as the bundle ships it: it
            // sends through fetch, so mockFetch sees every S3 request.
            server: { deps: { inline: [/@aws-sdk\//, /@smithy\//, /@aws-crypto\//] } },
            // Full AntD panels take seconds to mount in jsdom; the 5 s
            // default times out on a loaded machine or a 4-vCPU runner.
            testTimeout: 60_000,
          },
        },
      ],
    },
  }),
)
