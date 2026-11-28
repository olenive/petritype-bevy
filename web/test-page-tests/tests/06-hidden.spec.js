// 6: a hidden page holds no stream. The page is hidden by emulation (see
// lib/instrument.js), its animation frames held back as a browser stops a
// background tab's: headless browsers keep every page visible. The long
// comparison with the net unpaced is a measurement, in 90-measure.spec.js.

const { keep } = require("../lib/results.js");
const { expect, test, until, wait } = require("../lib/fixtures.js");

const stateFetch = /^GET \S+\/execution\/state$/;

test.describe("on the traffic light, running", () => {
  test.use({ standInOptions: { net: "traffic-light" } });

  test("6. hidden, the stream closes; shown, it reopens, the state is fetched once and the viewer is live", async ({
    page,
    viewer,
    standIn,
    browserName,
  }) => {
    await viewer.live();
    expect((await standIn.streams()).open).toBe(1);
    expect((await standIn.api("POST", "/execution/start")).status).toBe(200);
    await expect.poll(async () => (await viewer.facts()).running, { timeout: 10000 }).toBe(true);

    const hiddenAt = viewer.netMark();
    await viewer.emulateHidden(true, { holdFrames: true });
    const closed = await until(async () => (await standIn.streams()).open === 0, 3000);
    expect(closed, "the stream closed while the page is hidden").toBe(true);
    const seqHidden = (await standIn.streams()).seq;
    await wait(4000);
    expect((await standIn.streams()).open).toBe(0);
    const seqShown = (await standIn.streams()).seq;
    expect(seqShown, "the net ran on meanwhile").toBeGreaterThan(seqHidden);
    // Nothing asked for while hidden but the stream that was ended.
    expect(viewer.requested(hiddenAt, /./)).toEqual([]);

    const shownAt = viewer.netMark();
    const shownTime = Date.now();
    await viewer.emulateHidden(false);
    const reopened = await until(async () => (await standIn.streams()).open === 1, 5000);
    expect(reopened, "the stream reopened when the page was shown").toBe(true);
    await viewer.untilStatus("live");
    const liveIn = Date.now() - shownTime;
    // The viewer catches up with the running net.
    await expect
      .poll(
        async () => (await viewer.facts()).marking_version >= (await standIn.state()).marking_version - 3,
        { timeout: 10000 },
      )
      .toBe(true);
    await wait(1000);
    const fetched = viewer.requested(shownAt, stateFetch).length;
    const requests = viewer.network.slice(shownAt).map((request) => `${request.method} ${request.path}: ${request.status ?? request.failure ?? "open"}`);
    keep("hidden-closes", browserName, { seqHidden, seqShown, liveIn, fetched, requests });
    expect(fetched, "the state was fetched once on return").toBe(1);
    expect(viewer.errors()).toEqual([]);
  });

  test("6. with stream_hidden=1 the stream stays open while hidden, and no state is fetched on return", async ({
    viewer,
    standIn,
    browserName,
  }) => {
    await viewer.live({ stream_hidden: "1" });
    expect((await standIn.api("POST", "/execution/start")).status).toBe(200);
    await expect.poll(async () => (await viewer.facts()).running, { timeout: 10000 }).toBe(true);
    const hiddenAt = viewer.netMark();
    await viewer.emulateHidden(true, { holdFrames: true });
    await wait(4000);
    expect((await standIn.streams()).open, "the stream is still open").toBe(1);
    await viewer.emulateHidden(false);
    await viewer.untilStatus("live");
    await expect
      .poll(
        async () => (await viewer.facts()).marking_version >= (await standIn.state()).marking_version - 3,
        { timeout: 10000 },
      )
      .toBe(true);
    const fetched = viewer.requested(hiddenAt, stateFetch).length;
    keep("hidden-streams", browserName, { fetched });
    expect(fetched).toBe(0);
    expect((await standIn.streams()).open).toBe(1);
    expect(viewer.errors()).toEqual([]);
  });
});
