// A net whose step outlasts the server's bound (`PETRITYPE_OUTSIDE_SLOW_NET`,
// skipped without it): a Step answered `504 timeout`, the status words from
// then until the firing lands, whatever heartbeats the worker sends while
// the transition function runs, the step not sent again, and the firing
// landing later with the words gone; then Start and Stop by the Activate
// button while its transition function runs, the outside tests' one Stop of
// a running net (01-live's net runs dry too fast to be stopped). Each ends
// with a Reset once the firing has landed.

const { test, expect, read, keepFindings, shootCanvas, Canvas, asked, wait, until, settings } = require("../lib/outside.js");

test.use({ netId: settings.slowNet || settings.net });

async function nameWorker(context, netId, ids) {
  const row = (await read(context, "", netId)).body;
  if (row?.worker_id) ids.set(row.worker_id, "{worker}");
}

/** Resets the net by the viewer's key, `R`, and waits for the new generation: the reset's request. */
async function resetByKey(page, viewer, network, context, netId) {
  const generation = (await viewer.facts()).generation;
  const mark = network.length;
  await viewer.focusCanvas();
  await page.keyboard.press("KeyR");
  await until(() => asked(network, mark, /^POST \S+\/execution\/reset$/).some((entry) => entry.status), 70000);
  const [reset] = asked(network, mark, /^POST \S+\/execution\/reset$/);
  const server = (await read(context, "/execution/state", netId)).body;
  const followed = await until(async () => (await viewer.facts()).generation === server.generation, 15000);
  await viewer.untilStatus("live", 20000);
  return { status: reset?.status, generation: [generation, server.generation], followed };
}

/**
 * Follows the status and the facts every 200 ms until `done` holds or `ms`
 * pass: each change, `{ at, status, running, version }`, `at` in seconds
 * from `from`.
 */
async function follow(viewer, from, done, ms) {
  const changes = [];
  let last = null;
  const deadline = Date.now() + ms;
  for (;;) {
    const facts = await viewer.facts();
    const seen = `${facts.status} | running ${facts.running} | version ${facts.marking_version}`;
    if (seen !== last) {
      changes.push({ at: (Date.now() - from) / 1000, status: facts.status, running: facts.running, version: facts.marking_version });
      last = seen;
    }
    if ((await done(facts)) || Date.now() > deadline) return changes;
    await wait(200);
  }
}

/** A change as a line of the findings. */
function said(change) {
  return `${change.at.toFixed(1).padStart(5)} s  ${change.status} | running ${change.running} | version ${change.version}`;
}

/** The status while the last answer said the net is busy. */
const BUSY = "live, the net is busy";

test("8. a step that outlasts the server's bound: 504 timeout, the words meanwhile, sent once, and the firing lands", async ({
  page,
  context,
  viewer,
  network,
  netId,
  ids,
  browserName,
}) => {
  test.skip(!settings.slowNet, "PETRITYPE_OUTSIDE_SLOW_NET is not set");
  test.setTimeout(240000);
  const from = Date.now();
  await viewer.open({ theme: "light" });
  await viewer.firstNet();
  await viewer.untilStatus("live", 20000);
  await nameWorker(context, netId, ids);
  // From its start, so that its transition is enabled.
  const first = await resetByKey(page, viewer, network, context, netId);
  const before = (await read(context, "/execution/state", netId)).body;

  const mark = network.length;
  await viewer.focusCanvas();
  const pressedAt = Date.now();
  await page.keyboard.press("ArrowRight");
  let shot = false;
  const changes = await follow(
    viewer,
    pressedAt,
    async (facts) => {
      if (!shot && Date.now() - pressedAt > 20000) {
        shot = true;
        await shootCanvas(page, `slow-waiting-${browserName}`);
      }
      return facts.marking_version > before.marking_version + 1 && facts.status === "live";
    },
    90000,
  );
  await wait(3000);
  const steps = asked(network, mark, /^POST \S+\/execution\/step$/);
  const after = (await read(context, "/execution/state", netId)).body;
  const facts = await viewer.facts();
  await shootCanvas(page, `slow-landed-${browserName}`);

  // The busy words come with the 504 and stay until the firing lands: a
  // heartbeat the worker sends while the transition function runs does not
  // end them.
  const busyFrom = changes.findIndex((change) => change.status === BUSY);
  const busyTo = changes.findIndex((change, index) => busyFrom >= 0 && index > busyFrom && change.status !== BUSY);
  const landed = changes.find((change) => change.version > before.marking_version + 1);
  const busyWords = {
    from: busyFrom >= 0 ? changes[busyFrom].at : null,
    to: busyTo >= 0 ? changes[busyTo].at : null,
    landed: landed ? landed.at : null,
  };

  const reset = await resetByKey(page, viewer, network, context, netId);
  keepFindings(
    "8-slow-step",
    browserName,
    {
      steps: steps.map((entry) => ({ status: entry.status, reason: entry.reason, detail: entry.detail, answeredAfterMs: entry.answeredAt - entry.at })),
      changes: changes.map(said),
      busyWords,
      firstReset: first,
      versions: { before: before.marking_version, after: after.marking_version, viewer: facts.marking_version },
      reset,
      errors: viewer.errors().map((message) => message.text),
    },
    network,
    from,
    ids,
  );
  expect(steps.length, "the step is sent once").toBe(1);
  expect(steps[0].status).toBe(504);
  expect(steps[0].reason).toBe("timeout");
  expect(busyWords.from, "the busy words came with the 504").not.toBeNull();
  expect(busyWords.landed, "the firing landed").not.toBeNull();
  expect(busyWords.to, "the busy words went").not.toBeNull();
  // They went with the landing, within a poll or two of it, never before.
  expect(busyWords.to, changes.map(said).join("\n")).toBeGreaterThanOrEqual(busyWords.landed - 1);
  expect(facts.marking_version).toBe(after.marking_version);
  expect(facts.status).toBe("live");
  expect(reset.status).toBe(200);
  expect(reset.followed).toBe(true);
});

test("8. Start and Stop by the Activate button while a transition function runs, then Reset once it has landed", async ({
  page,
  context,
  viewer,
  network,
  netId,
  ids,
  browserName,
}) => {
  test.skip(!settings.slowNet, "PETRITYPE_OUTSIDE_SLOW_NET is not set");
  test.setTimeout(240000);
  const from = Date.now();
  await viewer.open({ theme: "light" });
  await viewer.firstNet();
  await viewer.untilStatus("live", 20000);
  await nameWorker(context, netId, ids);
  const first = await resetByKey(page, viewer, network, context, netId);
  const before = (await read(context, "/execution/state", netId)).body;
  const canvas = new Canvas(page);
  const activate = (await canvas.drawing()).buttons[2];

  const startMark = network.length;
  const pressedAt = Date.now();
  await canvas.click(activate.cx, activate.cy);
  await until(() => asked(network, startMark, /^POST \S+\/execution\/start$/).some((entry) => entry.status), 70000);
  const running = await until(async () => (await viewer.facts()).running, 5000);
  await wait(2000);
  const stopMark = network.length;
  const stopAt = Date.now();
  await canvas.click(activate.cx, activate.cy);
  await until(() => asked(network, stopMark, /^POST \S+\/execution\/stop$/).some((entry) => entry.status), 30000);
  const changes = await follow(
    viewer,
    pressedAt,
    async (facts) => !facts.running && facts.marking_version > before.marking_version + 1 && facts.status === "live",
    90000,
  );
  await wait(3000);
  const after = (await read(context, "/execution/state", netId)).body;
  const facts = await viewer.facts();

  const reset = await resetByKey(page, viewer, network, context, netId);
  const final = (await read(context, "/execution/state", netId)).body;
  const [start] = asked(network, startMark, /^POST \S+\/execution\/start$/);
  const [stop] = asked(network, stopMark, /^POST \S+\/execution\/stop$/);
  const answer = (entry) => entry && { status: entry.status, reason: entry.reason, detail: entry.detail, ms: entry.answeredAt - entry.at };
  keepFindings(
    "8-slow-start-stop",
    browserName,
    {
      start: answer(start),
      runningSeen: running,
      stop: answer(stop),
      stopSentAfterMs: stop ? stop.at - stopAt : null,
      changes: changes.map(said),
      after: { running: after.running, marking_version: after.marking_version, viewer: facts.marking_version, viewerRunning: facts.running },
      firstReset: first,
      reset,
      final: { running: final.running, generation: final.generation },
      errors: viewer.errors().map((message) => message.text),
    },
    network,
    from,
    ids,
  );
  expect(start?.status).toBe(200);
  expect(stop?.status).toBe(200);
  expect(after.running).toBe(false);
  expect(facts.marking_version).toBe(after.marking_version);
  expect(reset.status).toBe(200);
  expect(reset.followed).toBe(true);
  expect(final.running).toBe(false);
});
