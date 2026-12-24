// 19: a refused press and the viewer's log. A press the net refuses puts a
// line of its own under the bar, with an edge in a failure's colour, which
// stands until a click on it opens the log on the refusals; J closes the
// log and opens it again. Read from the canvas's pixels, in the light theme.

const { decode } = require("../lib/png.js");
const { keep } = require("../lib/results.js");
const { expect, test, until, wait } = require("../lib/fixtures.js");

/** The light theme's colours of the line's edge, a failed transition's, and of the bar and what hangs under it. */
const EDGE = [252, 129, 129];
const BAR = [237, 242, 247];
/** The bar's height, in the page's pixels. */
const BAR_HEIGHT = 40;

/**
 * What stands under the bar now: `edge`, where the refusal's line begins,
 * or null without one, and `beside`, how far down the bar's colour goes at
 * the canvas's right edge, which the open log reaches whatever it holds.
 */
async function underBar(page) {
  const { width, height, channels, pixels } = decode(await page.locator("#viewer").screenshot());
  const is = (x, y, colour) => {
    const i = (y * width + x) * channels;
    return colour.every((part, k) => Math.abs(pixels[i + k] - part) <= 3);
  };
  let edge = null;
  for (let x = 0; x < width && !edge; x++) {
    if (is(x, BAR_HEIGHT + 4, EDGE) && is(x, BAR_HEIGHT + 14, EDGE)) edge = { x, y: BAR_HEIGHT + 10 };
  }
  let beside = 0;
  while (BAR_HEIGHT + beside < height && is(width - 3, BAR_HEIGHT + beside, BAR)) beside++;
  return { edge, beside };
}

test.describe("on the traffic light", () => {
  test.use({ standInOptions: { net: "traffic-light" } });

  test("19. a refused press stands on a line of its own until a click, which opens the log, and J closes it", async ({
    page,
    viewer,
    browserName,
  }) => {
    await viewer.live({ theme: "light" });
    const box = await page.locator("#viewer").boundingBox();
    const shows = (holds) => until(async () => holds(await underBar(page)), 5000);
    await viewer.focusCanvas();
    expect(await underBar(page)).toEqual({ edge: null, beside: 0 });

    // `4` presses Release, a launch with nothing reserved: refused.
    const mark = viewer.netMark();
    await page.keyboard.press("Digit4");
    await expect
      .poll(() => viewer.requested(mark, /^POST \S+\/press$/).map((press) => press.status >= 400), { timeout: 5000 })
      .toEqual([true]);
    expect(await shows(({ edge }) => edge), "the refusal's line").toBe(true);

    // It stands well past the three seconds a note has, and through a key
    // that changes the view alone.
    await wait(4000);
    await page.keyboard.press("KeyM");
    await wait(500);
    const { edge } = await underBar(page);
    expect(edge, "the line still there").toBeTruthy();

    await page.mouse.click(box.x + edge.x + 20, box.y + edge.y);
    expect(await shows(({ edge, beside }) => !edge && beside > 40), "the log in the line's place").toBe(true);
    const open = await underBar(page);
    await page.keyboard.press("KeyJ");
    expect(await shows(({ beside }) => beside === 0), "closed by J").toBe(true);
    await page.keyboard.press("KeyJ");
    expect(await shows(({ beside }) => beside > 40), "opened by J").toBe(true);

    // The next press of a control that drives the net puts the line away.
    await page.keyboard.press("KeyJ");
    await page.keyboard.press("Digit4");
    expect(await shows(({ edge }) => edge), "refused again").toBe(true);
    await page.keyboard.press("Digit2");
    expect(await shows(({ edge }) => !edge), "put away by Change").toBe(true);
    keep("log", browserName, { edge, open });
    // The browser logs each refusal's status, and nothing else goes wrong.
    const others = viewer.errors().filter((error) => !/status of (4|5)\d\d/.test(error.text));
    expect(others).toEqual([]);
  });
});
