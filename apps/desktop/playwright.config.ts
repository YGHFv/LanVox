import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "./tests",
  fullyParallel: true,
  workers: 2,
  // The store harness installs a native environment before loading production
  // modules. Give it a separate worker cache from browser/pure API specs.
  projects: [
    { name: "client", testIgnore: "**/docker-events-store.spec.ts" },
    { name: "store", testMatch: "**/docker-events-store.spec.ts" },
  ],
  use: {
    baseURL: "http://127.0.0.1:1421",
    viewport: { width: 1480, height: 940 },
    launchOptions: { channel: process.env.PLAYWRIGHT_CHANNEL || "msedge" },
  },
  webServer: [
    {
      command: "pnpm build && pnpm preview --host 127.0.0.1 --port 1421 --strictPort",
      url: "http://127.0.0.1:1421",
      reuseExistingServer: !process.env.CI,
    },
    {
      command: "pnpm dev --host 127.0.0.1 --port 1420 --strictPort",
      url: "http://127.0.0.1:1420",
      reuseExistingServer: !process.env.CI,
    },
  ],
});
