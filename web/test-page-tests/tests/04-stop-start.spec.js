// 4: stop and start on one page, the question stage two hangs on. It counts
// as working only if the stand-in sees the stream closed after every stop,
// every start goes live again, and nothing is refused with 429.

const { keep } = require("../lib/results.js");
const { expect, inPage, test, until, wait } = require("../lib/fixtures.js");

/** The stand-in's open stream count reaches `count` within `ms`: the time it took, or null. */
async function streamsReach(standIn, count, ms) {
  const start = Date.now();
  const reached = await until(async () => (await standIn.streams()).open === count, ms);
  return reached ? Date.now() - start : null;
}

test("4. the page's own button: 25 rounds of stop and start", async ({ page, viewer, standIn, browserName }) => {
  test.setTimeout(300000);
  await viewer.live();
  const before = await standIn.streams();
  expect(before.open).toBe(1);
  await page.click("#rounds");
  // The verdict is the page's log's last line, and stays on its status line.
  const verdictIn = (text) => text.match(/(\d+ of 25 rounds: .*)$/m)?.[1];
  await inPage(
    page,
    () => /\d+ of 25 rounds: /.test(document.getElementById("log").textContent),
    undefined,
    280000,
    "the rounds' verdict",
  );
  const log = await page.textContent("#log");
  const verdict = verdictIn(log);
  await page.waitForTimeout(1500);
  expect(await page.textContent("#status")).toBe(verdict);
  const after = await standIn.streams();
  keep("rounds-button", browserName, { verdict, before, after, log });
  expect(verdict).toBe(
    "25 of 25 rounds: every stop closed its stream: yes; every start went live: yes; refused with 429: nothing",
  );
  expect(after.refused).toBe(before.refused);
  expect(after.open).toBe(1);
  expect(viewer.errors()).toEqual([]);
});

test("4. 25 rounds driven by the test, each stop's close timed, each start's first net marked", async ({
  viewer,
  standIn,
  browserName,
}) => {
  test.setTimeout(300000);
  await viewer.live();
  const before = await standIn.streams();
  const rounds = [];
  for (let round = 1; round <= 25; round++) {
    await viewer.call("stop");
    const closedIn = await streamsReach(standIn, 0, 3000);
    const stoppedStatus = await viewer.status();
    const startedAt = Date.now();
    await viewer.start();
    const live = await until(async () => (await viewer.status()) === "live", 10000);
    const liveIn = live ? Date.now() - startedAt : null;
    const openIn = await streamsReach(standIn, 1, 5000);
    rounds.push({ round, closedIn, stoppedStatus, liveIn, openIn });
    expect(closedIn, `round ${round}: the stream closed after the stop`).not.toBeNull();
    expect(stoppedStatus).toBe("closed: the page stopped the viewer");
    expect(liveIn, `round ${round}: live again`).not.toBeNull();
    expect(openIn, `round ${round}: one stream open again`).not.toBeNull();
  }
  const marks = await viewer.page.evaluate(() => performance.getEntriesByName("viewer:first-net").length);
  const after = await standIn.streams();
  keep("rounds-driven", browserName, { before, after, marks, rounds });
  // The first start and 25 more each drew a first net.
  expect(marks).toBe(26);
  expect(after.refused).toBe(before.refused);
  expect(after.opened - before.opened).toBe(25);
  expect(viewer.errors()).toEqual([]);
});

test.describe("on the traffic light, paced", () => {
  test.use({ standInOptions: { net: "traffic-light" } });

  test("4. a stop while a step is in the air, and stops at every moment of a start", async ({
    page,
    viewer,
    standIn,
    browserName,
  }) => {
    test.setTimeout(180000);
    await viewer.live();
    const before = await standIn.streams();

    // A step takes at least the stand-in's 200 ms pace: stop 50 ms into it.
    const mark = viewer.netMark();
    const stepAt = standIn.mark();
    await viewer.focusCanvas();
    await page.keyboard.press("ArrowRight");
    await wait(50);
    await viewer.call("stop");
    expect(await streamsReach(standIn, 0, 3000)).not.toBeNull();
    const step = viewer.requested(mark, /^POST \S+\/execution\/step$/);
    expect(step.length, "one step was asked for").toBe(1);
    // The page let go of the step's answer: its fetch was aborted.
    await expect.poll(() => step[0].failure ?? step[0].status ?? null, { timeout: 5000 }).not.toBeNull();
    const stepEnd = step[0].failure ?? `answered ${step[0].status}`;
    // The runner still took the step.
    await expect
      .poll(() => standIn.since(stepAt).filter((line) => /^api POST \S+\/execution\/step /.test(line)).length, {
        timeout: 5000,
      })
      .toBe(1);
    await viewer.start();
    await viewer.untilStatus("live");
    const state = await standIn.state();
    await expect
      .poll(async () => (await viewer.facts()).marking_version, { timeout: 10000 })
      .toBe(state.marking_version);

    // A stop at every moment of a start: before its first request, while
    // the net's row or its state is asked for, while the stream opens.
    const delays = [0, 1, 2, 5, 10, 20, 35, 50, 75, 100, 150, 250, 400];
    const moments = [];
    for (const delay of delays) {
      await viewer.call("stop");
      expect(await streamsReach(standIn, 0, 3000)).not.toBeNull();
      const at = viewer.netMark();
      await viewer.start();
      await wait(delay);
      await viewer.call("stop");
      const closedIn = await streamsReach(standIn, 0, 3000);
      await wait(100);
      const requests = viewer.network
        .slice(at)
        .filter((request) => request.path.startsWith("/api/"))
        .map((request) => `${request.method} ${request.path.replace(/^\/api\/(nets|workers)\/[^/]+/, "")}: ${request.failure ?? request.status ?? "in the air"}`);
      moments.push({ delay, closedIn, requests });
      expect(closedIn, `a stop ${delay} ms into a start closes everything`).not.toBeNull();
    }
    // Nothing the stopped connections started opens a stream later.
    await wait(3000);
    expect((await standIn.streams()).open).toBe(0);

    // A start on a net the stand-in does not serve, then on its own. The
    // browser logs the two 404s itself, which are expected here.
    const errorsBefore = viewer.errors().length;
    await viewer.start({ netId: "00000000-0000-4000-8000-000000000000" });
    await viewer.untilStatus(/^closed: (?!the page stopped the viewer$)/);
    const unknown = await viewer.status();
    // The server's refusal, as the stand-in words it (14-unknown-net.spec.js).
    expect(unknown).toMatch(/^closed: (get_state failed: net_not_found: No net \S+ belongs to this user\.|could not read net \S+: 404 Not Found)/);
    expect((await standIn.streams()).open).toBe(0);
    const unknownErrors = viewer.errors().slice(errorsBefore);
    expect(unknownErrors.every((error) => /status of 404/.test(error.text))).toBe(true);
    await viewer.start();
    await viewer.untilStatus("live");
    expect(await streamsReach(standIn, 1, 5000)).not.toBeNull();

    const after = await standIn.streams();
    keep("rounds-in-the-air", browserName, { before, after, stepEnd, unknown, unknownErrors, moments });
    expect(after.refused).toBe(before.refused);
    expect(viewer.errors().slice(0, errorsBefore)).toEqual([]);
    expect(viewer.errors().length).toBe(errorsBefore + unknownErrors.length);
  });
});
