// 17: what the net does while its state is read. The stand-in's hook
// `/slow-states` reads the state at once and answers late, so that a step
// made meanwhile by another hand reaches the viewer's stream ahead of the
// answer, as a relay's stream can overtake a read's answer. The viewer
// keeps those events and applies the ones newer than the state once it is
// in; until 2026-11-25 it dropped them and stayed behind until the net next
// moved, which post-office, idle after one step, does not.

const { keep } = require("../lib/results.js");
const { expect, test } = require("../lib/fixtures.js");

const stateFetch = /^GET \S+\/execution\/state$/;

test("17. a step made while the first state is read, its events ahead of the answer, is applied once the state is in", async ({
  viewer,
  standIn,
  browserName,
}) => {
  const before = await standIn.state();
  expect(await standIn.slowStates(1500, 1)).toEqual({ ms: 1500, left: 1 });
  await viewer.signIn();
  const mark = viewer.netMark();
  await viewer.open();
  // The first state read is on its way, its answer late.
  await expect.poll(() => viewer.requested(mark, stateFetch).length, { timeout: 15000 }).toBe(1);
  expect((await standIn.api("POST", "/execution/step")).status).toBe(200);
  const stepped = await standIn.state();
  expect(stepped.marking_version).toBeGreaterThan(before.marking_version);
  await viewer.untilStatus("live", 15000);
  await expect.poll(async () => (await viewer.facts()).marking_version, { timeout: 5000 }).toBe(stepped.marking_version);
  const facts = await viewer.facts();
  const reads = viewer.requested(mark, stateFetch).map((read) => ({
    query: [...new URL(read.url).searchParams.keys()],
    status: read.status ?? null,
    answeredAfterMs: read.answeredAt ? read.answeredAt - read.at : null,
  }));
  keep("overtaken-state", browserName, {
    versions: { before: before.marking_version, stepped: stepped.marking_version, viewer: facts.marking_version },
    reads,
  });
  // One read of the whole state, the late one: nothing was read again. The
  // history's recording reads the inner net the step reached, by its id.
  const whole = reads.filter((read) => !read.query.some((name) => ["nested_id", "path", "token_limit"].includes(name)));
  expect(whole.map((read) => read.status)).toEqual([200]);
  expect(whole[0].answeredAfterMs).toBeGreaterThanOrEqual(1400);
  expect(await standIn.slowStates(0, 0)).toEqual({ ms: 0, left: 0 });
  expect(viewer.errors()).toEqual([]);
});
