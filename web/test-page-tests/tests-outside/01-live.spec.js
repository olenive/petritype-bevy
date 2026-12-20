// The page against the server: it goes live and draws what the server's
// state says; a Step by the viewer's key moves the marking; Start by its
// Activate button, which runs the net to its end, the next press, which
// starts it again, and Reset by its key, reach the server and the viewer
// follows. Every request the page makes is logged.

const { test, expect, read, keepFindings, shootCanvas, Canvas, asked, wait, until } = require("../lib/outside.js");

/** The places the viewer draws for a state: each place, and each port of a subnet place. */
function placesDrawn(state) {
  return state.topology.places.reduce((sum, place) => sum + 1 + (place.ports?.length ?? 0), 0);
}

/** The worker's id, from the net's row, named in the log. */
async function nameWorker(context, netId, ids) {
  const row = (await read(context, "", netId)).body;
  if (row?.worker_id) ids.set(row.worker_id, "{worker}");
  return row;
}

test("1. goes live, draws the places and tokens the state lists, with a clean console and no policy violation", async ({
  page,
  context,
  viewer,
  network,
  netId,
  ids,
  browserName,
}) => {
  const from = Date.now();
  await viewer.open({ theme: "light" });
  const firstNet = await viewer.firstNet();
  await viewer.untilStatus("live", 20000);
  await nameWorker(context, netId, ids);
  const state = (await read(context, "/execution/state", netId)).body;
  const facts = await viewer.facts();
  const drawing = await new Canvas(page).drawing(1000);
  await shootCanvas(page, `live-${browserName}`);
  const plain = state.topology.places.filter((place) => !place.subnet);
  const subnets = state.topology.places.filter((place) => place.subnet);
  const counts = Object.fromEntries(
    plain.map((place) => [place.name, state.marking.places[place.name]?.count ?? 0]),
  );
  const testPage = await viewer.testPage();
  const findings = {
    firstNetMs: Math.round(firstNet),
    state: { net: state.net, runtime: state.runtime, generation: state.generation, marking_version: state.marking_version, running: state.running, counts },
    facts,
    drawn: {
      places: drawing.places.map((place) => place.tokens.length),
      subnets: drawing.subnets.map((subnet) => subnet.ports.length),
    },
    violations: testPage.violations,
    errors: viewer.errors().map((message) => message.text),
    warnings: viewer.warnings().map((message) => message.text.replace(/%c/g, "").replace(/color:.*$/, "").slice(0, 200)),
  };
  keepFindings("1-live", browserName, findings, network, from, ids);

  expect(facts.places, "every place and port drawn").toBe(placesDrawn(state));
  expect(facts.marking_version).toBe(state.marking_version);
  expect(facts.generation).toBe(state.generation);
  expect(facts.running).toBe(state.running);
  // Read from the pixels, in the order the layout ranks them: the plain
  // places, each with as many dots as the state lists tokens, and the
  // subnet places, each with its ports.
  expect(drawing.places.length).toBe(plain.length);
  expect(drawing.subnets.length).toBe(subnets.length);
  expect(drawing.places.map((place) => place.tokens.length).sort()).toEqual(Object.values(counts).sort());
  expect(drawing.subnets.map((subnet) => subnet.ports.length)).toEqual(subnets.map((place) => place.ports.length));
  expect(testPage.violations).toEqual([]);
  expect(viewer.errors()).toEqual([]);
  for (const entry of network) {
    expect(entry.status ?? entry.failure, `${entry.method} ${entry.path}`).toBe(200);
  }
});

test("2. a Step by the viewer's key moves the marking on the server, and the viewer follows", async ({
  page,
  context,
  viewer,
  network,
  netId,
  ids,
  browserName,
}) => {
  const from = Date.now();
  await viewer.open({ theme: "light" });
  await viewer.firstNet();
  await viewer.untilStatus("live", 20000);
  await nameWorker(context, netId, ids);
  const before = (await read(context, "/execution/state", netId)).body;
  const canvas = new Canvas(page);
  const drawnBefore = await canvas.drawing();

  const mark = network.length;
  await viewer.focusCanvas();
  await page.keyboard.press("ArrowRight");
  await expect
    .poll(() => asked(network, mark, /^POST \S+\/execution\/step$/).filter((entry) => entry.status).length, { timeout: 20000 })
    .toBe(1);
  const step = asked(network, mark, /^POST \S+\/execution\/step$/)[0];
  const after = (await read(context, "/execution/state", netId)).body;
  await expect.poll(async () => (await viewer.facts()).marking_version, { timeout: 10000 }).toBe(after.marking_version);
  await viewer.untilStatus("live");
  const drawnAfter = await canvas.drawing(1500);
  await shootCanvas(page, `step-${browserName}`);
  const findings = {
    stepStatus: step.status,
    stepMs: step.answeredAt - step.at,
    versions: [before.marking_version, after.marking_version],
    tokensBefore: drawnBefore.places.map((place) => place.tokens.length),
    tokensAfter: drawnAfter.places.map((place) => place.tokens.length),
    status: await viewer.status(),
    errors: viewer.errors().map((message) => message.text),
  };

  // Back as it was, by the viewer's own key.
  const resetMark = network.length;
  await page.keyboard.press("KeyR");
  await expect
    .poll(() => asked(network, resetMark, /^POST \S+\/execution\/reset$/).filter((entry) => entry.status).length, { timeout: 70000 })
    .toBe(1);
  await viewer.untilStatus("live", 20000);
  keepFindings("2-step", browserName, findings, network, from, ids);

  expect(step.status).toBe(200);
  expect(after.marking_version).toBeGreaterThan(before.marking_version);
  expect(viewer.errors()).toEqual([]);
});

// A net that runs dry within some tens of milliseconds: Stop pressed while
// it runs could land after its end, when Activate starts it again. Stop
// while a transition function runs is pressed in 04-slow, whose function
// lasts 40 seconds.
test("4. Start by the Activate button runs the net to its end, the viewer follows it and shows it stopped, the next press starts it again, and Reset by its key", async ({
  page,
  context,
  viewer,
  network,
  netId,
  ids,
  browserName,
}) => {
  const from = Date.now();
  await viewer.open({ theme: "light" });
  await viewer.firstNet();
  await viewer.untilStatus("live", 20000);
  await nameWorker(context, netId, ids);
  const before = (await read(context, "/execution/state", netId)).body;
  const canvas = new Canvas(page);
  const drawing = await canvas.drawing();
  // Step, Repeat Step, Activate, ...: the bar's third button.
  const activate = drawing.buttons[2];
  const starts = (mark) => asked(network, mark, /^POST \S+\/execution\/start$/).filter((entry) => entry.status);

  // Start: Activate sends `start`, and the net runs to its end.
  const startMark = network.length;
  await canvas.click(activate.cx, activate.cy);
  await expect.poll(() => starts(startMark).length, { timeout: 70000 }).toBe(1);
  // The viewer follows it there, and shows it stopped.
  await expect.poll(async () => (await viewer.facts()).running, { timeout: 30000 }).toBe(false);
  await wait(1500);
  const rest = (await read(context, "/execution/state", netId)).body;
  await expect.poll(async () => (await viewer.facts()).marking_version, { timeout: 10000 }).toBe(rest.marking_version);
  const ended = await viewer.facts();
  await shootCanvas(page, `stopped-${browserName}`);

  // The next press of Activate, the run having ended, sends `start` again,
  // and no `stop`: the net, dry, stops at once, and the viewer says so.
  const againMark = network.length;
  await canvas.click(activate.cx, activate.cy);
  await expect.poll(() => starts(againMark).length, { timeout: 70000 }).toBe(1);
  await wait(1500);
  const again = (await read(context, "/execution/state", netId)).body;
  await expect.poll(async () => (await viewer.facts()).running, { timeout: 30000 }).toBe(false);
  await expect.poll(async () => (await viewer.facts()).marking_version, { timeout: 10000 }).toBe(again.marking_version);
  const stops = asked(network, startMark, /^POST \S+\/execution\/stop$/);

  // Reset by `R`: a new generation, back to the start, which the viewer follows.
  const resetMark = network.length;
  await viewer.focusCanvas();
  await page.keyboard.press("KeyR");
  await expect
    .poll(() => asked(network, resetMark, /^POST \S+\/execution\/reset$/).filter((entry) => entry.status).length, { timeout: 70000 })
    .toBe(1);
  const reset = (await read(context, "/execution/state", netId)).body;
  await expect.poll(async () => (await viewer.facts()).generation, { timeout: 15000 }).toBe(reset.generation);
  await viewer.untilStatus("live", 20000);
  const facts = await viewer.facts();
  const [start] = starts(startMark);
  const [startAgain] = starts(againMark);
  const [resetAsk] = asked(network, resetMark, /^POST \S+\/execution\/reset$/);
  keepFindings(
    "4-start-reset",
    browserName,
    {
      start: start?.status,
      ended: { running: ended.running, marking_version: ended.marking_version },
      startAgain: startAgain?.status,
      stopsSent: stops.length,
      afterAgain: { running: again.running, marking_version: again.marking_version },
      reset: resetAsk?.status,
      versions: { before: before.marking_version, rest: rest.marking_version, reset: reset.marking_version },
      generations: { before: before.generation, reset: reset.generation, viewer: facts.generation },
      status: facts.status,
      errors: viewer.errors().map((message) => message.text),
    },
    network,
    from,
    ids,
  );
  expect(start?.status).toBe(200);
  expect(rest.running).toBe(false);
  expect(ended.running).toBe(false);
  expect(startAgain?.status).toBe(200);
  expect(stops).toEqual([]);
  expect(again.running).toBe(false);
  expect(resetAsk?.status).toBe(200);
  expect(reset.generation).toBeGreaterThan(before.generation);
  expect(facts.marking_version).toBe(reset.marking_version);
  expect(viewer.errors()).toEqual([]);
});
