// 16: no state read ahead of the stream it depends on. A stream that skips
// the replay hears nothing the worker said before its marker, so the viewer
// reads the net's state only once the marker has come: at the start, and
// when a page hidden a while is shown again. The stand-in's hook
// `/hold-streams` holds a stream before its marker, as one is held whose
// worker the server has not yet reached, and meanwhile the net is reset by
// another hand, as it was once on petritype-server on 25 November 2026. The
// reset's `reloaded` never reaches the viewer, and the viewer must still
// end on the new generation.

const { keep } = require("../lib/results.js");
const { expect, test, until, wait } = require("../lib/fixtures.js");

const stateFetch = /^GET \S+\/execution\/state$/;

/** Waits until the stand-in holds one stream before the worker's marker. */
async function untilHeld(standIn) {
  const held = await until(async () => (await standIn.heldStreams()).waiting === 1, 10000);
  expect(held, "a stream held before the worker's marker").toBe(true);
}

/** Resets the net by the stand-in's route, as another hand would: the state after it. */
async function resetElsewhere(standIn) {
  expect((await standIn.api("POST", "/execution/reset")).status).toBe(200);
  return standIn.state();
}

test("16. a reset before the stream reaches the worker, at the start: the state is read after the marker, and is the new generation", async ({
  viewer,
  standIn,
  browserName,
}) => {
  const before = await standIn.state();
  expect(await standIn.holdStreams(true)).toEqual({ on: true, waiting: 0 });
  await viewer.signIn();
  const mark = viewer.netMark();
  await viewer.open();
  await untilHeld(standIn);
  // Time for a state read, were one sent, to go and come back.
  await wait(500);
  const heldStatus = await viewer.status();
  const readsWhileHeld = viewer.requested(mark, stateFetch).length;
  const reset = await resetElsewhere(standIn);
  expect(reset.generation).toBeGreaterThan(before.generation);
  await standIn.holdStreams(false);
  await expect.poll(async () => (await viewer.facts()).generation, { timeout: 10000 }).toBe(reset.generation);
  await viewer.untilStatus("live");
  const reads = viewer.requested(mark, stateFetch).map((read) => read.status ?? null);
  keep("stream-first-start", browserName, {
    heldStatus,
    readsWhileHeld,
    generations: { before: before.generation, reset: reset.generation },
    reads,
  });
  expect(heldStatus).toBe("syncing");
  expect(readsWhileHeld).toBe(0);
  expect(reads).toEqual([200]);
  expect(viewer.errors()).toEqual([]);
});

test("16. a reset while a page shown again waits for the worker's marker: the gap is said at the marker, and the state read after it is the new generation", async ({
  viewer,
  standIn,
  browserName,
}) => {
  await viewer.live();
  const before = await viewer.facts();
  await viewer.emulateHidden(true);
  expect(await until(async () => (await standIn.streams()).open === 0, 3000)).toBe(true);
  expect(await standIn.holdStreams(true)).toEqual({ on: true, waiting: 0 });
  const shownAt = viewer.netMark();
  await viewer.emulateHidden(false);
  await untilHeld(standIn);
  await wait(500);
  // The drawing of before the page was hidden stays until the marker says
  // the gap, and no state is read before it.
  const heldStatus = await viewer.status();
  const readsWhileHeld = viewer.requested(shownAt, stateFetch).length;
  const reset = await resetElsewhere(standIn);
  expect(reset.generation).toBeGreaterThan(before.generation);
  await standIn.holdStreams(false);
  await expect.poll(async () => (await viewer.facts()).generation, { timeout: 10000 }).toBe(reset.generation);
  await viewer.untilStatus("live");
  const reads = viewer.requested(shownAt, stateFetch).map((read) => read.status ?? null);
  keep("stream-first-shown", browserName, {
    heldStatus,
    readsWhileHeld,
    generations: { before: before.generation, reset: reset.generation },
    reads,
  });
  expect(heldStatus).toBe("live");
  expect(readsWhileHeld).toBe(0);
  expect(reads).toEqual([200]);
  expect(viewer.errors()).toEqual([]);
});
