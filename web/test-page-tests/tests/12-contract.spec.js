// 12: the page's functions as web/EMBEDDING.md gives them: the contract's
// version, options refused by name, the theme and read-only set at any
// time, the status event, the canvas taking keys only while it has the
// focus, and the manifest beside the bundle.

const { keep } = require("../lib/results.js");
const { expect, test, wait } = require("../lib/fixtures.js");

test("12. the contract: its version, refused options, the theme, read-only, the status event and the manifest", async ({
  page,
  viewer,
  standIn,
  browserName,
}) => {
  await viewer.live();
  expect(await viewer.call("contract_version")).toBe(1);

  // A typo, a missing option, a wrong type, a canvas that is not there:
  // each refused with a message that names it, and the viewer as it was.
  const refusals = {
    typo: await viewer.start({ apiOrign: standIn.apiOrigin }),
    missing: await page.evaluate(() => {
      try {
        return window.testPageViewer.start({ canvas: "#viewer", netId: "x" });
      } catch (error) {
        return { threw: error.message };
      }
    }),
    type: await viewer.start({ readOnly: "yes" }),
    theme: await viewer.start({ theme: "blue" }),
    canvas: await viewer.start({ canvas: "#elsewhere" }),
    notObject: await page.evaluate(() => {
      try {
        return window.testPageViewer.start("#viewer");
      } catch (error) {
        return { threw: error.message };
      }
    }),
  };
  expect(refusals.typo.threw).toMatch(/^start: `apiOrign` is not an option; the options are canvas, apiOrigin, netId/);
  expect(refusals.missing.threw).toBe("start: `apiOrigin` is missing");
  expect(refusals.type.threw).toBe("start: `readOnly` must be true or false");
  expect(refusals.theme.threw).toBe('start: the theme is "light" or "dark", not "blue"');
  expect(refusals.canvas.threw).toMatch(/^start: the viewer draws on "#viewer"; shut it down before starting it on "#elsewhere"/);
  expect(refusals.notObject.threw).toBe("start: the options must be one plain object");
  await viewer.untilStatus("live");

  // The theme and read-only, at any time.
  await viewer.call("set_theme", "light");
  await expect.poll(async () => (await viewer.facts()).theme, { timeout: 5000 }).toBe("light");
  await viewer.call("set_read_only", true);
  await expect.poll(async () => (await viewer.facts()).read_only, { timeout: 5000 }).toBe(true);
  await viewer.call("set_read_only", false);
  await viewer.call("set_theme", "dark");
  await expect.poll(async () => (await viewer.facts()).theme, { timeout: 5000 }).toBe("dark");
  const badTheme = await page.evaluate(() => {
    try {
      window.testPageViewer.set_theme("blue");
      return null;
    } catch (error) {
      return error.message;
    }
  });
  expect(badTheme).toBe('set_theme: the theme is "light" or "dark", not "blue"');
  const badMode = await page.evaluate(() => {
    try {
      window.testPageViewer.set_read_only("yes");
      return null;
    } catch (error) {
      return error.message;
    }
  });
  expect(badMode).toBe("set_read_only: read-only is true or false");

  // The status event: each change, in order, with the text status() gives.
  await viewer.call("stop");
  await viewer.untilStatus("closed: the page stopped the viewer");
  await viewer.start();
  await viewer.untilStatus("live");
  await wait(200);
  const announced = await viewer.announced();
  expect(announced.slice(-3)).toEqual(["closed: the page stopped the viewer", "syncing", "live"]);

  // Keys reach the viewer only while the canvas has the focus: a Step
  // pressed with the focus on a button of the page sends nothing.
  const mark = viewer.netMark();
  await page.focus("#stop");
  await page.keyboard.press("ArrowRight");
  await wait(1500);
  const stepsWithoutFocus = viewer.requested(mark, /^POST \S+\/execution\/step$/).length;
  expect(stepsWithoutFocus).toBe(0);
  await viewer.focusCanvas();
  await page.keyboard.press("ArrowRight");
  await expect.poll(() => viewer.requested(mark, /^POST \S+\/execution\/step$/).length, { timeout: 10000 }).toBe(1);

  // The manifest beside the bundle.
  const manifest = await page.evaluate(async () => (await fetch("bundle/manifest.json", { cache: "no-store" })).json());
  expect(manifest.contract_version).toBe(1);
  expect(manifest.protocol_version).toBe(2);
  expect(manifest.viewer_commit).toMatch(/^[0-9a-f]{40}$/);
  expect(typeof manifest.viewer_tree_dirty).toBe("boolean");
  expect(manifest.files.map((file) => file.name)).toEqual(["browser.js", "browser_bg.wasm"]);
  for (const file of manifest.files) {
    expect(file.sha256).toMatch(/^[0-9a-f]{64}$/);
    expect(file.bytes).toBeGreaterThan(0);
  }
  keep("contract", browserName, { refusals, announced, manifest });
  expect(viewer.errors()).toEqual([]);
});
