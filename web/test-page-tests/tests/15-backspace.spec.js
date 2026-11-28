// 15: Backspace on the canvas, the viewer's key for going back up from an
// inner net, leaves the page where it is. WebKit's default for the key is
// to go back a page, so the test page keeps that default from the canvas,
// as web/EMBEDDING.md asks of a page that offers inner nets; met first
// against petritype-server, whose net has subnet places.

const { expect, test, wait } = require("../lib/fixtures.js");

test("15. Backspace on the canvas leaves the page where it is, and the viewer live", async ({ page, viewer }) => {
  // A page before this one, for Backspace to go back to.
  await page.goto("about:blank");
  await viewer.live();
  const address = page.url();
  await viewer.focusCanvas();
  await page.keyboard.press("Backspace");
  await wait(1500);
  expect(page.url()).toBe(address);
  expect(await viewer.status()).toBe("live");
  expect(viewer.errors()).toEqual([]);
});
