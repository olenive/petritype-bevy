// The test page against a petritype-server outside the stand-in, run by
// `just page-outside`: the tests in `tests-outside/`, kept apart from the
// stand-in's so that `just page-test` needs no server. Not part of `just
// check`, nor of CI: it needs a server, an account on it and nets loaded
// there. `lib/outside.js` says what the environment must give.
//
// The engines are those of `playwright.config.js`, and `PAGE_ENGINES`
// picks among them the same way. One test at a time, against one server:
// the page's port is one the server allows as an origin, and a gentle run
// holds one event stream at a time.

const { defineConfig } = require("@playwright/test");

const engines = (process.env.PAGE_ENGINES ?? "chromium,webkit,firefox").split(",");

const projects = [
  {
    name: "chromium",
    use: {
      browserName: "chromium",
      channel: "chrome",
      launchOptions: { args: ["--use-angle=metal"] },
    },
  },
  { name: "webkit", use: { browserName: "webkit" } },
  { name: "firefox", use: { browserName: "firefox" } },
].filter((project) => engines.includes(project.name));

module.exports = defineConfig({
  testDir: "tests-outside",
  globalSetup: "./lib/outside-setup.js",
  workers: 1,
  fullyParallel: false,
  retries: 0,
  timeout: 180000,
  expect: { timeout: 20000 },
  reporter: [["list"]],
  use: {
    headless: true,
    viewport: { width: 1280, height: 800 },
    // No trace, video, screenshot on failure or HAR: a request's headers
    // carry the session cookie, and the sign-in page holds the password.
    trace: "off",
    screenshot: "off",
    video: "off",
  },
  projects,
});
