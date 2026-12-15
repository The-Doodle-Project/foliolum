import { defineConfig } from "@playwright/test";

const port = 8769;

export default defineConfig({
  testDir: ".",
  testMatch: "*.spec.mjs",
  timeout: 240_000,
  retries: 0,
  workers: 1,
  reporter: [["list"], ["json", { outputFile: "results.json" }]],
  // Fail rather than pass when the selection is empty.
  failOnFlakyTests: true,
  forbidOnly: true,
  use: {
    baseURL: `http://127.0.0.1:${port}`,
    viewport: { width: 1280, height: 800 },
    trace: "retain-on-failure",
    screenshot: "only-on-failure",
    // Headless Chromium has no GPU; software GL is slow but works (the page forces ?webgl).
    launchOptions: { args: ["--use-gl=angle", "--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist"] },
  },
  webServer: {
    command: `node serve.mjs ${process.env.DIST_DIR ?? "../../../dist/web"} ${port}`,
    url: `http://127.0.0.1:${port}/index.html`,
    reuseExistingServer: false,
    timeout: 30_000,
  },
});
