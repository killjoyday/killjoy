import { defineConfig } from 'vitest/config';

// The demo server (`pnpm demo`, or the `dashboard-demo` example) listens here.
const demo = process.env.MAST_DEMO_URL ?? 'http://127.0.0.1:47311';

export default defineConfig({
  build: {
    // Not `dist`: the build VM's sync skips directories named dist, and the
    // Rust build embeds this directory (see crates/mast-api/build.rs).
    outDir: 'build',
    emptyOutDir: true,
    target: 'es2022',
    assetsInlineLimit: 0,
    sourcemap: false,
  },
  server: {
    port: 5173,
    strictPort: true,
    proxy: {
      // The loopback server refuses other origins, so the proxy drops the
      // development server's Origin and presents the demo's own Host.
      '/v1': {
        target: demo,
        changeOrigin: true,
        configure: (proxy) => {
          proxy.on('proxyReq', (request) => {
            request.removeHeader('origin');
            request.removeHeader('sec-fetch-site');
          });
        },
      },
    },
  },
  test: {
    include: ['src/**/*.test.ts', 'src/**/*.test.tsx'],
    environment: 'node',
  },
});
