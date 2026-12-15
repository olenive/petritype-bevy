// 18: a net on a simulated clock behind the stand-in, whose server has no
// route for the clock: the viewer shows the net and offers no control of
// its clock. Advance's key, A, sends nothing, the clock stays where it
// stood, and a Fire, a frame later, is the only request that changes the
// net.

const { keep } = require("../lib/results.js");
const { expect, test } = require("../lib/fixtures.js");

/** A request that changes the net, in the page's own requests. */
const CHANGES = /^POST \S+\/(execution\/\w+|inject|enable|disable|press)$/;

test.describe("on the bakery", () => {
  test.use({ standInOptions: { net: "bakery" } });

  test("18. a simulated clock over the relay: no control of it, and its key sends nothing", async ({
    page,
    viewer,
    standIn,
    browserName,
  }) => {
    await viewer.live();
    const before = await standIn.state();
    expect(before.clock).toEqual({
      kind: "simulated",
      now: "2026-12-12T06:00:00.000Z",
      rate: 0,
      next_due: "2026-12-12T06:10:00.000Z",
    });
    expect((await viewer.facts()).marking_version).toBe(before.marking_version);

    const mark = viewer.netMark();
    await viewer.focusCanvas();
    await page.keyboard.press("KeyA");
    await page.keyboard.press("ArrowRight");
    await expect
      .poll(() => viewer.requested(mark, /^POST \S+\/execution\/fire$/).length, { timeout: 10000 })
      .toBe(1);
    const changes = viewer.requested(mark, CHANGES).map((request) => `${request.method} ${request.path}`);
    expect(changes.length).toBe(1);
    expect(changes[0]).toMatch(/\/execution\/fire$/);
    const after = await standIn.state();
    expect(after.clock.now).toBe(before.clock.now);
    await viewer.untilStatus("live");
    keep("clock-relay", browserName, { clock: after.clock.now, changes: changes.length });
    expect(viewer.errors()).toEqual([]);
  });
});
