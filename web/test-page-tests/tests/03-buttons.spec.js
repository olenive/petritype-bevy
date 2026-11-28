// 3: the buttons of the net are real. A Step by the viewer's key changes
// the net on the stand-in and the viewer follows it; Reset by its key; and
// Start and Stop, by the stand-in's routes with the page's cookie, and by
// the viewer's Repeat Step key.

const { keep } = require("../lib/results.js");
const { expect, test } = require("../lib/fixtures.js");

test("3. Step and Reset by the viewer's keys change post-office, and the viewer follows", async ({
  page,
  viewer,
  standIn,
  browserName,
}) => {
  await viewer.live();
  const before = await standIn.state();
  expect((await viewer.facts()).marking_version).toBe(before.marking_version);

  const mark = viewer.netMark();
  const step = /^POST \S+\/execution\/step$/;
  await viewer.focusCanvas();
  await page.keyboard.press("ArrowRight");
  await expect
    .poll(() => viewer.requested(mark, step).filter((request) => request.status === 200).length, { timeout: 10000 })
    .toBe(1);
  const stepped = await standIn.state();
  expect(stepped.marking_version).toBeGreaterThan(before.marking_version);
  await expect
    .poll(async () => (await viewer.facts()).marking_version, { timeout: 10000 })
    .toBe(stepped.marking_version);

  // Reset rebuilds the net: a new generation, which the viewer follows.
  await page.keyboard.press("KeyR");
  await expect
    .poll(
      () => viewer.requested(mark, /^POST \S+\/execution\/reset$/).filter((request) => request.status === 200).length,
      { timeout: 10000 },
    )
    .toBe(1);
  const reset = await standIn.state();
  expect(reset.generation).toBeGreaterThan(stepped.generation);
  await expect
    .poll(async () => (await viewer.facts()).generation, { timeout: 10000 })
    .toBe(reset.generation);
  await viewer.untilStatus("live");
  keep("buttons-step", browserName, { before: before.marking_version, stepped: stepped.marking_version, reset: reset.generation });
  expect(viewer.errors()).toEqual([]);
});

test.describe("on the traffic light", () => {
  test.use({ standInOptions: { net: "traffic-light" } });

  test("3. Start and Stop by the routes with the page's cookie, and Repeat Step by Space", async ({
    page,
    viewer,
    standIn,
    browserName,
  }) => {
    await viewer.live();
    const request = page.context().request;
    const route = (rest) => `${standIn.apiOrigin}/api/nets/${standIn.netId}${rest}`;

    // Start: the net runs on the stand-in, and the viewer says so and
    // follows its marking.
    const started = await request.post(route("/execution/start"));
    expect(started.status()).toBe(200);
    await expect.poll(async () => (await viewer.facts()).running, { timeout: 10000 }).toBe(true);
    const early = (await viewer.facts()).marking_version;
    await expect
      .poll(async () => (await viewer.facts()).marking_version, { timeout: 10000 })
      .toBeGreaterThan(early + 2);

    // Stop: it stops there, and the viewer comes to rest on the same marking.
    const stopped = await request.post(route("/execution/stop"));
    expect(stopped.status()).toBe(200);
    await expect.poll(async () => (await viewer.facts()).running, { timeout: 10000 }).toBe(false);
    const rest = await standIn.state();
    expect(rest.running).toBe(false);
    await expect
      .poll(async () => (await viewer.facts()).marking_version, { timeout: 10000 })
      .toBe(rest.marking_version);

    // Repeat Step, the viewer's own run: Space steps again and again, and
    // Space again ends it.
    const mark = viewer.netMark();
    const steps = () => viewer.requested(mark, /^POST \S+\/execution\/step$/).length;
    await viewer.focusCanvas();
    await page.keyboard.press("Space");
    await expect.poll(steps, { timeout: 15000 }).toBeGreaterThanOrEqual(3);
    await page.keyboard.press("Space");
    await page.waitForTimeout(2000);
    const repeatSteps = steps();
    await page.waitForTimeout(2000);
    expect(steps()).toBe(repeatSteps);
    const final = await standIn.state();
    await expect
      .poll(async () => (await viewer.facts()).marking_version, { timeout: 10000 })
      .toBe(final.marking_version);
    keep("buttons-run", browserName, { early, rest: rest.marking_version, repeatSteps, final: final.marking_version });
    expect(viewer.errors()).toEqual([]);
  });
});
