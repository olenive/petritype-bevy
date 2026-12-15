// 11: read-only is real. Started with `readOnly: true`, the viewer sends
// nothing that changes the net, whatever key is pressed and wherever the
// bar is clicked: the stand-in's request log is the judge. Then
// `set_read_only(false)` and a Fire goes through.

const { keep } = require("../lib/results.js");
const { expect, test, wait } = require("../lib/fixtures.js");

/** A request that changes the net, in the stand-in's log. */
const CHANGES = /^api POST \S+\/(execution\/(fire|step|start|stop|reset)|inject|enable|disable|press)\b/;

/**
 * Every key a person might press on the canvas, the viewer's own among
 * them, but Backspace: the viewer leaves a key's default to the page, and
 * WebKit's Backspace goes back a page.
 */
const KEYS = [
  ..."ABCDEFGHIJKLMNOPQRSTUVWXYZ".split("").map((letter) => `Key${letter}`),
  ..."0123456789".split("").map((digit) => `Digit${digit}`),
  "ArrowRight",
  "ArrowLeft",
  "ArrowUp",
  "ArrowDown",
  "Space",
  "Enter",
  "Minus",
  "Equal",
  "BracketLeft",
  "BracketRight",
  "Comma",
  "Period",
  "Shift+Slash",
  "Escape",
];

test("11. read-only: no key and no click on the bar changes the net; set_read_only(false) and a Fire goes", async ({
  page,
  viewer,
  standIn,
  browserName,
}) => {
  test.setTimeout(120000);
  await viewer.live({ read_only: "1" });
  expect((await viewer.facts()).read_only).toBe(true);
  const before = await standIn.state();
  const mark = standIn.mark();

  await viewer.focusCanvas();
  for (const key of KEYS) {
    await page.keyboard.press(key);
    await wait(30);
  }
  // Twice, since a key that opens a panel may lend another key a meaning.
  for (const key of KEYS) {
    await page.keyboard.press(key);
    await wait(30);
  }
  // The bar along the canvas's top, clicked every 16 pixels, and again.
  const box = await page.locator("#viewer").boundingBox();
  for (let round = 0; round < 2; round++) {
    for (let x = box.x + 8; x < box.x + box.width; x += 16) {
      await page.mouse.click(x, box.y + 20);
    }
  }
  // The legend's rows below it, at the canvas's top left.
  for (let y = box.y + 50; y < box.y + 300; y += 12) {
    for (let x = box.x + 10; x < box.x + 300; x += 40) {
      await page.mouse.click(x, y);
    }
  }
  await wait(2000);
  const sent = standIn.requests(mark, /./);
  const changed = sent.filter((line) => CHANGES.test(line));
  const after = await standIn.state();
  keep("read-only", browserName, { sent, changed, before: before.marking_version, after: after.marking_version });
  expect(changed, "nothing that changes the net reached the stand-in").toEqual([]);
  expect(after.marking_version).toBe(before.marking_version);
  expect(after.generation).toBe(before.generation);

  // Interactive again: a Fire goes through.
  await viewer.call("set_read_only", false);
  await expect.poll(async () => (await viewer.facts()).read_only, { timeout: 5000 }).toBe(false);
  const stepAt = standIn.mark();
  await viewer.focusCanvas();
  await page.keyboard.press("Escape");
  await page.keyboard.press("ArrowRight");
  await expect
    .poll(() => standIn.requests(stepAt, /^api POST \S+\/execution\/fire 200$/).length, { timeout: 10000 })
    .toBe(1);
  const stepped = await standIn.state();
  expect(stepped.marking_version).toBeGreaterThan(after.marking_version);
  await expect
    .poll(async () => (await viewer.facts()).marking_version, { timeout: 10000 })
    .toBe(stepped.marking_version);
});
