// Headless Chromium against `scripts/web serve` (docs/WEB.md "Checks").
// Run with `scripts/web test`. One worker: the laptop's builds get 2 cores in all.
import { defineConfig } from "@playwright/test";

export const PORT = 8123; // COOP/COEP from the server
export const BARE_PORT = 8124; // no headers: like a plain static host, the service worker adds them

export default defineConfig({
  testDir: ".",
  testMatch: "*.spec.mjs",
  workers: 1,
  timeout: 120_000,
  expect: { timeout: 15_000 },
  reporter: [["list"]],
  use: {
    baseURL: `http://127.0.0.1:${PORT}/`,
    browserName: "chromium",
    headless: true,
    // An iPhone-sized touch screen; scale 3 checks that the surface is capped at 2x.
    viewport: { width: 390, height: 844 },
    deviceScaleFactor: 3,
    isMobile: true,
    hasTouch: true,
  },
  webServer: [
    { command: `../../scripts/web serve ${PORT}`, url: `http://127.0.0.1:${PORT}/`, reuseExistingServer: false },
    { command: `../../scripts/web serve ${BARE_PORT}`, url: `http://127.0.0.1:${BARE_PORT}/`, reuseExistingServer: false, env: { WEB_BARE: "1" } },
  ],
});
