// 8: without WebGL2, and a panic later. Two ways to take WebGL2 away:
// Chrome's own switch, `--disable-webgl2` (WebGL1 stays), and, in every
// engine, the init script answering null to `getContext("webgl2")`.
//
// The bundle asks a scratch canvas of its own for WebGL2 before it builds
// anything. Without it nothing starts: `start` says `failed: ` and a
// sentence, the canvas's event says the same, and the page's own canvas is
// left for the page, which draws its fallback on it (the test page writes
// a sentence there with a 2D context). A later start, once there is
// WebGL2, on a fresh canvas, is not blocked by anything left behind.
//
// A panic later, asked for by the test option `testPanic`, sets a
// `failed: ` status with the panic's message too, and logs it.

const { chromium } = require("@playwright/test");
const { colourStats } = require("../lib/png.js");
const { keep, keepFile } = require("../lib/results.js");
const { expect, inPage, programReady, test, Viewer, wait } = require("../lib/fixtures.js");
const { instrument } = require("../lib/instrument.js");

/** The status of a start without WebGL2. */
const FAILED = "failed: this browser offers no WebGL2, which the viewer draws with";

/** What the page shows once its start has failed. */
async function record(page, viewer) {
  await viewer.signIn();
  await page.goto(viewer.standIn.pageUrl);
  await programReady(page);
  await inPage(page, () => window.testPageViewer.status().startsWith("failed: "), undefined, 15000, "a failed status");
  // The event is dispatched after the call returns.
  await wait(200);
  const png = await page.locator("#viewer").screenshot();
  return {
    png,
    finding: {
      statusLine: await page.textContent("#status"),
      status: await page.evaluate(() => window.testPageViewer.status()),
      announced: await viewer.announced(),
      pageLog: await page.textContent("#log"),
      firstNet: await page.evaluate(() => performance.getEntriesByName("viewer:first-net").length > 0),
      // The page's 2D context: the one it drew its fallback with, which a
      // canvas the viewer had taken for WebGL would not give.
      canvasLeftAlone: await page.evaluate(() => document.getElementById("viewer").getContext("2d") !== null),
      canvas: colourStats(png),
      console: viewer.messages.slice(0, 40),
    },
  };
}

/** The checks both ways share. */
function expectReadable(finding) {
  expect(finding.status).toBe(FAILED);
  expect(finding.announced).toEqual([FAILED]);
  expect(finding.statusLine).toBe(`Viewer: ${FAILED}`);
  expect(finding.firstNet, "no net is drawn").toBe(false);
  expect(finding.canvasLeftAlone, "the page's canvas is the page's").toBe(true);
  // The page's fallback is on it: not one flat colour.
  expect(finding.canvas.colours).toBeGreaterThan(2);
}

test.describe("getContext(\"webgl2\") answers null", () => {
  test.use({ instrumentSettings: { noWebgl2: true } });

  test("8. without WebGL2, emulated: a readable failure, the canvas left to the page, and a later start not blocked", async ({
    page,
    viewer,
    standIn,
    browserName,
  }, testInfo) => {
    const { png, finding } = await record(page, viewer);
    keepFile("no-webgl2-emulated", browserName, "png", png);
    await testInfo.attach("canvas.png", { body: png, contentType: "image/png" });
    expectReadable(finding);
    expect(viewer.errors(), "nothing panicked").toEqual([]);

    // WebGL2 back, and a fresh canvas where the old one was, since the page
    // drew on that one: the next start goes live.
    await page.evaluate(() => {
      window.__testPage.restoreWebgl2();
      const old = document.getElementById("viewer");
      const fresh = document.createElement("canvas");
      fresh.id = "viewer";
      fresh.tabIndex = 0;
      old.replaceWith(fresh);
    });
    const said = await viewer.start();
    await viewer.firstNet();
    await viewer.untilStatus("live");
    finding.later = { said, status: await viewer.status(), streams: await standIn.streams() };
    keep("no-webgl2-emulated", browserName, finding);
    expect(said).toBe("syncing");
    expect(finding.later.streams.open).toBe(1);
    expect(viewer.errors()).toEqual([]);
  });
});

test("8. without WebGL2, Chrome's --disable-webgl2: a readable failure and the canvas left to the page", async ({ standIn, browserName }, testInfo) => {
  test.skip(browserName !== "chromium", "a Chrome switch");
  const browser = await chromium.launch({ channel: "chrome", headless: true, args: ["--use-angle=metal", "--disable-webgl2"] });
  try {
    const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
    const messages = [];
    page.on("console", (message) => messages.push({ type: message.type(), text: message.text() }));
    page.on("pageerror", (error) => messages.push({ type: "pageerror", text: String(error) }));
    await page.addInitScript(instrument, {});
    const viewer = new Viewer(page, standIn, messages, []);
    const { png, finding } = await record(page, viewer);
    finding.webgl2 = await page.evaluate(() => !!document.createElement("canvas").getContext("webgl2"));
    keep("no-webgl2-switch", browserName, finding);
    keepFile("no-webgl2-switch", browserName, "png", png);
    await testInfo.attach("canvas.png", { body: png, contentType: "image/png" });
    expect(finding.webgl2).toBe(false);
    expectReadable(finding);
    expect(viewer.errors(), "nothing panicked").toEqual([]);
  } finally {
    await browser.close();
  }
});

test("8. a panic in the viewer sets a failed status with its message, tells the canvas, and is logged", async ({
  viewer,
  browserName,
}) => {
  await viewer.live();
  await viewer.shutdown();
  const said = await viewer.start({ testPanic: true });
  const failed = await inPage(
    viewer.page,
    () => {
      const status = window.testPageViewer.status();
      return status.startsWith("failed: ") ? status : null;
    },
    undefined,
    15000,
    "a failed status",
  );
  await wait(200);
  const announced = await viewer.announced();
  const finding = {
    said,
    failed,
    announced,
    errors: viewer.errors().map((error) => error.text.split("\n")[0]),
    startAgain: await viewer.start(),
  };
  keep("panic", browserName, finding);
  expect(failed).toMatch(/^failed: the viewer stopped on an error: the page asked for a panic with the option testPanic \(at /);
  expect(announced.at(-1)).toBe(failed);
  // Logged with its message, and the page's own error for the trap.
  expect(finding.errors.some((error) => error.includes("the viewer panicked"))).toBe(true);
  // After a panic the module is not trusted to run again.
  expect(finding.startAgain.threw).toMatch(/reload the page/);
});
