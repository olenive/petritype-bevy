// The proof page's tests, run headless by `just proof-test`, and its
// measurements, run by `just proof-measure`. Not part of `just check`: CI has
// neither the wasm32 target nor the browsers.
//
// The engines are Chromium through the installed Google Chrome, and the
// WebKit and Firefox builds of this Playwright version from its cache
// (`npx playwright install webkit firefox` fetches them once);
// `PROOF_ENGINES` picks among `chromium,webkit,firefox`.
//
// Each test starts a stand-in of its own on free ports of the loopback
// address and stops it after (lib/fixtures.js), so that no two tests share
// a count of event streams and nothing is left running.

const { defineConfig } = require("@playwright/test");

const engines = (process.env.PROOF_ENGINES ?? "chromium,webkit,firefox").split(",");

const projects = [
  {
    name: "chromium",
    use: {
      browserName: "chromium",
      channel: "chrome",
      // Headless Chrome offers no WebGL without a graphics switch: Metal
      // through ANGLE, as Chrome on a Mac draws.
      launchOptions: { args: ["--use-angle=metal"] },
    },
  },
  { name: "webkit", use: { browserName: "webkit" } },
  { name: "firefox", use: { browserName: "firefox" } },
].filter((project) => engines.includes(project.name));

module.exports = defineConfig({
  testDir: "tests",
  globalSetup: "./lib/global-setup.js",
  // One test at a time: the measurements time the page, and every test
  // loads a 28 MB module.
  workers: 1,
  fullyParallel: false,
  retries: 0,
  timeout: 120000,
  expect: { timeout: 15000 },
  reporter: [["list"], ["json", { outputFile: "test-results/results.json" }]],
  grepInvert: process.env.PROOF_MEASURE ? undefined : /@measure/,
  grep: process.env.PROOF_MEASURE ? /@measure/ : undefined,
  use: {
    headless: true,
    viewport: { width: 1280, height: 800 },
    trace: "off",
    screenshot: "off",
    video: "off",
  },
  projects,
});
