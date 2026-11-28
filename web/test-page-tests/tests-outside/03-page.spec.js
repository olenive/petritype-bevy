// What the page does to the server's streams and routes: a hidden page
// closes its event stream and asks nothing, and shown again reopens it with
// one read of the state; `stop()` and `start()` on one page, round after
// round, each stop ending the stream and no stream refused; and a
// read-only view sends nothing that changes the net, whatever is pressed.
// The server's own count of streams cannot be read from here, so the
// page's requests are the judge.

const { test, expect, read, keepFindings, asked, wait, until } = require("../lib/outside.js");

const EVENTS = /^GET \S+\/events$/;
const OUTER_STATE = (entry) => /\/execution\/state$/.test(entry.path) && !entry.query.includes("nested_id") && !entry.query.includes("path");

async function nameWorker(context, netId, ids) {
  const row = (await read(context, "", netId)).body;
  if (row?.worker_id) ids.set(row.worker_id, "{worker}");
}

test("5. hidden, the stream closes and nothing is asked; shown, it reopens with one read of the state", async ({
  context,
  viewer,
  network,
  netId,
  ids,
  browserName,
}) => {
  const from = Date.now();
  await viewer.open();
  await viewer.firstNet();
  await viewer.untilStatus("live", 20000);
  await nameWorker(context, netId, ids);
  const stream = asked(network, 0, EVENTS).at(-1);
  expect(stream.status).toBe(200);

  const hiddenAt = network.length;
  const hiddenTime = Date.now();
  await viewer.emulateHidden(true, { holdFrames: true });
  const closed = await until(() => stream.endedAt !== undefined, 3000);
  await wait(4000);
  const askedHidden = asked(network, hiddenAt, /./);

  const shownAt = network.length;
  await viewer.emulateHidden(false);
  await viewer.untilStatus("live", 15000);
  await wait(2000);
  const shown = asked(network, shownAt, /./);
  const reopened = shown.filter((entry) => EVENTS.test(`${entry.method} ${entry.path}`));
  const stateReads = shown.filter(OUTER_STATE);
  keepFindings(
    "5-hidden",
    browserName,
    {
      streamClosedMs: closed ? stream.endedAt - hiddenTime : "not seen to close within 3 s",
      streamEnd: stream.failure ?? "finished",
      askedWhileHidden: askedHidden.length,
      reopened: reopened.map((entry) => entry.status),
      outerStateReads: stateReads.length,
      everythingOnShow: shown.map((entry) => `${entry.method} ${entry.path.replace(netId, "{net}")}?${entry.query.join("&")} ${entry.status}`),
      status: await viewer.status(),
      errors: viewer.errors().map((message) => message.text),
    },
    network,
    from,
    ids,
  );
  expect(closed, "the stream ended while the page was hidden").toBe(true);
  expect(askedHidden).toEqual([]);
  expect(reopened.map((entry) => entry.status)).toEqual([200]);
  expect(stateReads.length).toBe(1);
  expect(viewer.errors()).toEqual([]);
});

test("6. stop() and start() on one page, five rounds: each stop ends the stream, each start goes live, none refused", async ({
  context,
  viewer,
  network,
  netId,
  ids,
  browserName,
}) => {
  const from = Date.now();
  await viewer.open();
  await viewer.firstNet();
  await viewer.untilStatus("live", 20000);
  await nameWorker(context, netId, ids);
  const rounds = [];
  for (let round = 1; round <= 5; round++) {
    const stream = asked(network, 0, EVENTS).at(-1);
    const stoppedAt = Date.now();
    await viewer.call("stop");
    const closed = await until(() => stream.endedAt !== undefined, 3000);
    await viewer.untilStatus("closed: the page stopped the viewer", 5000);
    await wait(500);
    const mark = network.length;
    const startedAt = Date.now();
    const said = await viewer.start();
    await viewer.untilStatus("live", 15000);
    const liveMs = Date.now() - startedAt;
    await until(() => asked(network, mark, EVENTS).some((entry) => entry.status), 5000);
    const opened = asked(network, mark, EVENTS);
    rounds.push({
      round,
      closedMs: closed ? stream.endedAt - stoppedAt : "not within 3 s",
      said,
      liveMs,
      opened: opened.map((entry) => entry.status),
    });
    // Paced, a round a second and more.
    await wait(1000);
  }
  const refused = network.filter((entry) => entry.status === 429);
  keepFindings("6-stop-start", browserName, { rounds, refused: refused.length, errors: viewer.errors().map((message) => message.text) }, network, from, ids);
  for (const round of rounds) {
    expect(typeof round.closedMs, `round ${round.round}: the stream ended at the stop`).toBe("number");
    expect(round.opened).toEqual([200]);
  }
  expect(refused).toEqual([]);
  expect(viewer.errors()).toEqual([]);
});

/** A request that changes the net. */
const CHANGES = /^POST \S+\/(execution\/(step|start|stop|reset)|inject|enable|disable|press)$/;

/** Every key a person might press, the viewer's own among them, but Backspace (WebKit goes back a page). */
const KEYS = [
  ..."ABCDEFGHIJKLMNOPQRSTUVWXYZ".split("").map((letter) => `Key${letter}`),
  ..."0123456789".split("").map((digit) => `Digit${digit}`),
  "ArrowRight",
  "ArrowLeft",
  "ArrowUp",
  "ArrowDown",
  "Space",
  "Enter",
  "Minus",
  "Equal",
  "BracketLeft",
  "BracketRight",
  "Comma",
  "Period",
  "Shift+Slash",
  "Escape",
];

test("7. started read-only, no key and no click on the bar sends anything that changes the net", async ({
  page,
  context,
  viewer,
  network,
  netId,
  ids,
  browserName,
}) => {
  const from = Date.now();
  await viewer.open({ read_only: "1" });
  await viewer.firstNet();
  await viewer.untilStatus("live", 20000);
  await nameWorker(context, netId, ids);
  expect((await viewer.facts()).read_only).toBe(true);
  const before = (await read(context, "/execution/state", netId)).body;
  const mark = network.length;
  await viewer.focusCanvas();
  for (let round = 0; round < 2; round++) {
    for (const key of KEYS) {
      await page.keyboard.press(key);
      await wait(30);
    }
  }
  const box = await page.locator("#viewer").boundingBox();
  for (let round = 0; round < 2; round++) {
    for (let x = box.x + 8; x < box.x + box.width; x += 16) {
      await page.mouse.click(x, box.y + 20);
      await wait(15);
    }
  }
  await wait(2000);
  const sent = asked(network, mark, /./);
  const changed = sent.filter((entry) => CHANGES.test(`${entry.method} ${entry.path}`));
  const after = (await read(context, "/execution/state", netId)).body;
  keepFindings(
    "7-read-only",
    browserName,
    {
      sent: sent.length,
      changed: changed.map((entry) => `${entry.method} ${entry.path}`),
      versions: [before.marking_version, after.marking_version],
      generations: [before.generation, after.generation],
      status: await viewer.status(),
      errors: viewer.errors().map((message) => message.text),
    },
    network,
    from,
    ids,
  );
  expect(changed).toEqual([]);
  expect(after.marking_version).toBe(before.marking_version);
  expect(after.generation).toBe(before.generation);
  expect(viewer.errors()).toEqual([]);
});
