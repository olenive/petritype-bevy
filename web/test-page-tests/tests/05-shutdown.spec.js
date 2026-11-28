// 5: a true teardown and a second app on one page: `shutdown()`, whose
// promise resolves once the app has ended, then `start()` again, which
// builds a fresh app. The second app sets no logger of its own, so the
// console stays clean.

const { keep } = require("../lib/results.js");
const { expect, test, until } = require("../lib/fixtures.js");

test("5. shutdown ends the app and its stream, and a start after it builds a second app with a clean console", async ({
  viewer,
  standIn,
  browserName,
}) => {
  await viewer.live();
  const mark = viewer.messages.length;
  await viewer.shutdown();
  const statusAfterShutdown = await viewer.status();
  const streamClosed = await until(async () => (await standIn.streams()).open === 0, 3000);
  // A second shutdown with no app resolves at once.
  await viewer.shutdown();

  const said = await viewer.start();
  const live = await until(async () => (await viewer.status()) === "live", 20000);
  const streams = await standIn.streams();
  const announced = await viewer.announced();
  const finding = {
    statusAfterShutdown,
    streamClosed,
    said,
    live,
    statusAfterStart: await viewer.status(),
    streams,
    announced,
    console: viewer.messages.slice(mark),
  };
  keep("shutdown", browserName, finding);

  expect(statusAfterShutdown, "the first app ended").toBe("no app");
  expect(streamClosed, "its stream closed").toBe(true);
  expect(said).toBe("syncing");
  expect(live, "a second app went live").toBe(true);
  expect(streams.open).toBe(1);
  // The canvas told of each change: live, then no app, then the second
  // app syncing and live.
  expect(announced.slice(announced.indexOf("no app"))).toEqual(["no app", "syncing", "live"]);
  expect(viewer.errors(), "no error and no logger refused").toEqual([]);
});
