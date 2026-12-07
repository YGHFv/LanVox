import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: "./tests",
  fullyParallel: true,
  workers: 2,
  use: {
    baseURL: "http://127.0.0.1:1421",
    viewport: { width: 1480, height: 940 },
    launchOptions: { channel: process.env.PLAYWRIGHT_CHANNEL || "msedge" },
  },
  webServer: {
    command: "pnpm build && pnpm preview --host 127.0.0.1 --port 1421 --strictPort",
    url: "http://127.0.0.1:1421",
    reuseExistingServer: !process.env.CI,
  },
});
