// A Rust net that answers nothing while a transition function runs within a
// call (`PETRITYPE_OUTSIDE_SILENT_NET`, skipped without it): the server
// answers a request that waits behind the transition function
// `504 timeout` after 15 seconds, and one that would make the seventeenth
// waiting `503 net_busy` at once. What the viewer's busy rules were built
// for, met on a real server:
//
// 11. a step, its busy words until the landing, a token asked by a person
//     meanwhile, and no read of the viewer's own;
// 12. a page hidden and shown while the transition function runs;
// 13. a viewer started while a transition function runs;
// 14. Start, answered only at the first landing, and Stop pressed early in
//     the next firing, answered as the server's bound of 15 s allows and
//     taking at its landing, with what the button and `running` say;
// 15. the cap of sixteen filled by reads of the test's own, a token clicked
//     and a step pressed meanwhile, the step refused `409` by the control
//     plane with no `reason`, which leaves the busy time as it was.
//
// Each test runs one firing of about 40 seconds, one viewer at a time, and
// leaves the net stopped and reset, waiting for any firing to land first,
// whatever happened. The reset of 11 says whether a Rust net's marking
// version starts over.

const { test, expect, read, post, keepFindings, shootCanvas, Canvas, asked, wait, until, settings, leaveStopped } = require("../lib/outside.js");

test.use({ netId: settings.silentNet || settings.net });

const SKIP = "PETRITYPE_OUTSIDE_SILENT_NET is not set";
/** The status while the last answer said the net is busy. */
const BUSY = /, the net is busy$/;
/** The least wait between a refusal and the next ask of the same read, less what the two reports may differ by. */
const FLOOR_MS = 5000 - 150;

async function nameWorker(context, netId, ids) {
  const row = (await read(context, "", netId)).body;
  if (row?.worker_id) ids.set(row.worker_id, "{worker}");
}

/** Seconds from `from` to `at`, to a tenth. */
function secondsFrom(from, at) {
  return at === undefined || at === null ? null : Math.round((at - from) / 100) / 10;
}

/**
 * Follows the viewer's facts every 200 ms until `done` holds or `ms` pass:
 * each change of status, `running` or version, `{ at, status, running,
 * version }`, `at` in seconds from `from`.
 */
async function follow(viewer, from, done, ms) {
  const changes = [];
  let last = null;
  const deadline = Date.now() + ms;
  for (;;) {
    const facts = await viewer.facts();
    const seen = `${facts.status}|${facts.running}|${facts.marking_version}`;
    if (seen !== last) {
      changes.push({ at: secondsFrom(from, Date.now()), status: facts.status, running: facts.running, version: facts.marking_version });
      last = seen;
    }
    if ((await done(facts)) || Date.now() > deadline) return changes;
    await wait(200);
  }
}

/** A change as a line of the findings. */
function said(change) {
  return `${String(change.at.toFixed(1)).padStart(5)} s  ${change.status} | running ${change.running} | version ${change.version}`;
}

/** The requests after `mark`, the event stream aside, as lines timed from `from`. */
function timed(network, mark, from) {
  return network
    .slice(mark)
    .filter((entry) => !/\/events$/.test(entry.path))
    .map((entry) => ({
      route: `${entry.method} ${entry.path.replace(/\/api\/nets\/[^/]+/, "").replace(/\/tokens\/[^/]+$/, "/tokens/{id}") || "/"}${entry.query.length ? `?${entry.query.join("&")}` : ""}`,
      sent: secondsFrom(from, entry.at),
      answered: secondsFrom(from, entry.answeredAt),
      status: entry.status ?? entry.failure ?? null,
      reason: entry.reason ?? null,
    }));
}

/** When the busy words came and went, and when the version first passed `version`, in the seconds of `changes`. */
function busySpan(changes, version) {
  const from = changes.findIndex((change) => BUSY.test(change.status));
  const to = changes.findIndex((change, index) => from >= 0 && index > from && !BUSY.test(change.status));
  const landed = changes.find((change) => change.version > version);
  return { from: from >= 0 ? changes[from].at : null, to: to >= 0 ? changes[to].at : null, landed: landed ? landed.at : null };
}

/**
 * The spans the status said the net is busy, `{ from, to }` on the clock,
 * from the times the page kept of each status (`instrument.js`): the busy
 * time ends in the frame its last status comes, and what the viewer then
 * owes goes in that frame, so a request seen at or after `to` was not
 * asked while busy. `to` is null for a span not yet over.
 */
async function busySpans(page) {
  const times = await page.evaluate(() => window.__testPage.statusTimes.slice());
  const spans = [];
  for (const { status, at } of times) {
    const busy = BUSY.test(status ?? "");
    const open = spans.at(-1);
    if (busy && (!open || open.to !== null)) spans.push({ from: at, to: null });
    if (!busy && open && open.to === null) open.to = at;
  }
  return spans;
}

/**
 * How close to a span's end a request belongs to the frame that ended it:
 * the page stamps a status when its event is dispatched, and Playwright a
 * request when it hears of it, two clocks of the same frame that may come
 * a few milliseconds either way (Firefox hears a request first, the others
 * the status).
 */
const FRAME_MS = 50;

/** Whether `at` lies inside one of `spans`, not in the frame that ended it. */
function whileBusy(spans, at) {
  return spans.some((span) => at >= span.from && (span.to === null || at < span.to - FRAME_MS));
}

/** The spans in seconds from `from`, for the findings. */
function spansFrom(spans, from) {
  return spans.map((span) => [secondsFrom(from, span.from), secondsFrom(from, span.to)]);
}

/** Each ask of the same read after a refusal, sent while the net was busy: the wait since that refusal, in ms. */
function waitsAfterRefusals(entries, spans) {
  const waits = [];
  for (let i = 1; i < entries.length; i++) {
    const before = entries[i - 1];
    if ((before.status ?? 0) >= 500 && whileBusy(spans, entries[i].at)) {
      waits.push(entries[i].at - before.answeredAt);
    }
  }
  return waits;
}

/** Resets by `R` and follows the new generation: the reset's status, and the generation and version before and after. */
async function resetByKey(page, viewer, network, context, netId) {
  const facts = await viewer.facts();
  const mark = network.length;
  await viewer.focusCanvas();
  await page.keyboard.press("KeyR");
  await until(() => asked(network, mark, /^POST \S+\/execution\/reset$/).some((entry) => entry.status), 70000);
  const [reset] = asked(network, mark, /^POST \S+\/execution\/reset$/);
  const server = (await read(context, "/execution/state", netId)).body;
  const followed = await until(async () => (await viewer.facts()).generation === server.generation, 15000);
  await viewer.untilStatus("live", 20000);
  return {
    status: reset?.status,
    generation: [facts.generation, server.generation],
    version: [facts.marking_version, server.marking_version],
    followed,
    viewer: (await viewer.facts()).marking_version,
  };
}

/** Opens the page live on the net: when its first net came, in ms. */
async function goLive(viewer, context, netId, ids) {
  await viewer.open({ theme: "light" });
  const firstNetMs = await viewer.firstNet();
  await viewer.untilStatus("live", 20000);
  await nameWorker(context, netId, ids);
  return Math.round(firstNetMs);
}

test("11. silent net: a step waits out its transition function, a token a person clicks meanwhile is asked again no sooner than five seconds after each refusal, and the viewer begins no read of its own", async ({
  page,
  context,
  viewer,
  network,
  netId,
  ids,
  browserName,
}) => {
  test.skip(!settings.silentNet, SKIP);
  test.setTimeout(300000);
  const from = Date.now();
  let left;
  try {
    const firstNetMs = await goLive(viewer, context, netId, ids);
    const before = (await read(context, "/execution/state", netId)).body;
    const canvas = new Canvas(page);
    const holder = (await canvas.drawing()).places.find((place) => place.tokens.length > 0);
    expect(holder, "a place with a token drawn").toBeTruthy();

    const mark = network.length;
    await viewer.focusCanvas();
    const t0 = Date.now();
    await page.keyboard.press("ArrowRight");
    await wait(2000);
    const clickedAt = Date.now();
    await canvas.click(holder.tokens[0].x, holder.tokens[0].y);
    let shot = false;
    const changes = await follow(
      viewer,
      t0,
      async (facts) => {
        if (!shot && Date.now() - t0 > 22000) {
          shot = true;
          await shootCanvas(page, `silent-busy-${browserName}`);
        }
        return facts.marking_version > before.marking_version && facts.status === "live";
      },
      100000,
    );
    const span = busySpan(changes, before.marking_version);
    const spans = await busySpans(page);
    await wait(3000);
    const after = (await read(context, "/execution/state", netId)).body;
    const facts = await viewer.facts();
    const requests = timed(network, mark, t0);
    const steps = asked(network, mark, /^POST \S+\/execution\/step$/);
    const tokens = asked(network, mark, /^GET \S+\/tokens\/[^/]+$/);
    const others = network
      .slice(mark)
      .filter((entry) => whileBusy(spans, entry.at) && !/\/events$/.test(entry.path))
      .filter((entry) => !/\/tokens\/[^/]+$/.test(entry.path));
    const waits = waitsAfterRefusals(tokens, spans);
    const reset = await resetByKey(page, viewer, network, context, netId);
    keepFindings(
      "11-silent-step",
      browserName,
      {
        firstNetMs,
        step: steps.map((entry) => ({ status: entry.status, reason: entry.reason, answeredAfterS: secondsFrom(entry.at, entry.answeredAt) })),
        busyWords: span,
        busySpansS: spansFrom(spans, t0),
        tokenClickedAtS: secondsFrom(t0, clickedAt),
        tokenAsks: tokens.map((entry) => ({ sent: secondsFrom(t0, entry.at), answered: secondsFrom(t0, entry.answeredAt), status: entry.status ?? null, reason: entry.reason ?? null })),
        waitsAfterRefusalsMs: waits,
        readsOfItsOwnWhileBusy: others.map((entry) => `${entry.method} ${entry.path}`),
        changes: changes.map(said),
        requests,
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
    expect(span.from, "the busy words came").not.toBeNull();
    expect(span.landed, "the firing landed").not.toBeNull();
    expect(span.to, "the busy words went with the landing, not before").toBeGreaterThanOrEqual(span.landed - 1);
    expect(tokens.length, "the token was asked").toBeGreaterThan(0);
    expect(tokens[0].at - clickedAt, "a person's read goes at once").toBeLessThan(1500);
    for (const waited of waits) expect(waited).toBeGreaterThanOrEqual(FLOOR_MS);
    expect(others, "no read of the viewer's own while busy").toEqual([]);
    expect(facts.marking_version).toBe(after.marking_version);
    expect(reset.status).toBe(200);
    expect(reset.followed).toBe(true);
  } finally {
    left = await leaveStopped(context, netId);
    console.log(`  left: ${JSON.stringify(left)}`);
  }
});

test("12. silent net: a page hidden and shown while the transition function runs closes and reopens its stream, reads the state once after the marker, and catches up after the landing", async ({
  page,
  context,
  viewer,
  network,
  netId,
  ids,
  browserName,
}) => {
  test.skip(!settings.silentNet, SKIP);
  test.setTimeout(300000);
  const from = Date.now();
  try {
    await goLive(viewer, context, netId, ids);
    const before = (await read(context, "/execution/state", netId)).body;
    const mark = network.length;
    await viewer.focusCanvas();
    const t0 = Date.now();
    await page.keyboard.press("ArrowRight");
    await viewer.untilStatus(BUSY, 25000);
    const hiddenAt = Date.now();
    await viewer.emulateHidden(true);
    await wait(4000);
    const shownAt = Date.now();
    await viewer.emulateHidden(false);
    const changes = await follow(viewer, t0, async (facts) => facts.marking_version > before.marking_version && facts.status === "live", 100000);
    const span = busySpan(changes, before.marking_version);
    const spans = await busySpans(page);
    // The landing: the end of the last busy span, the frame in which every
    // owed read goes.
    const landedAt = spans.at(-1)?.to ?? t0 + 1000 * (span.landed ?? 1000);
    await wait(3000);
    const after = (await read(context, "/execution/state", netId)).body;
    const facts = await viewer.facts();
    const between = (start, end) => network.slice(mark).filter((entry) => entry.at >= start && entry.at < end);
    const whileHidden = between(hiddenAt, shownAt);
    const afterShown = between(shownAt, landedAt);
    const streams = afterShown.filter((entry) => /\/events$/.test(entry.path));
    const states = afterShown.filter((entry) => /\/execution\/state$/.test(entry.path) && !entry.query.includes("nested_id"));
    const streamBefore = network.slice(mark).find((entry) => /\/events$/.test(entry.path)) ?? network.find((entry) => /\/events$/.test(entry.path));
    const reset = await resetByKey(page, viewer, network, context, netId);
    keepFindings(
      "12-silent-hidden",
      browserName,
      {
        hiddenAtS: secondsFrom(t0, hiddenAt),
        shownAtS: secondsFrom(t0, shownAt),
        streamEndedAtS: secondsFrom(t0, streamBefore?.endedAt),
        askedWhileHidden: whileHidden.filter((entry) => !/\/events$/.test(entry.path)).map((entry) => `${entry.method} ${entry.path}`),
        afterShown: afterShown.map((entry) => ({ route: `${entry.method} ${entry.path.replace(netId, "{net}")}`, sent: secondsFrom(t0, entry.at), answered: secondsFrom(t0, entry.answeredAt), status: entry.status ?? null, reason: entry.reason ?? null })),
        busyWords: span,
        busySpansS: spansFrom(spans, t0),
        afterLanding: network.slice(mark).filter((entry) => entry.at >= landedAt && entry.at < landedAt + 2000 && !/\/events$/.test(entry.path)).map((entry) => `${entry.method} ${entry.path.replace(netId, "{net}")} -> ${entry.status ?? "-"}`),
        changes: changes.map(said),
        requests: timed(network, mark, t0),
        versions: { before: before.marking_version, after: after.marking_version, viewer: facts.marking_version },
        reset,
        errors: viewer.errors().map((message) => message.text),
      },
      network,
      from,
      ids,
    );
    expect(whileHidden.filter((entry) => !/\/events$/.test(entry.path)), "nothing asked while hidden").toEqual([]);
    expect(streams.length, "one stream opened when shown").toBe(1);
    // One state read after the marker, and, if a busy net refused it, the
    // same read asked again no sooner than five seconds after each refusal:
    // no burst.
    expect(states.length, "a state read after the marker").toBeGreaterThanOrEqual(1);
    expect(states[0].at, "the state read after the stream opened").toBeGreaterThanOrEqual(streams[0].at);
    for (let i = 1; i < states.length; i++) {
      expect(states[i - 1].status, "a state read asked again only after a refusal").toBeGreaterThanOrEqual(500);
      expect(states[i].at - states[i - 1].answeredAt, "and no sooner than five seconds after it").toBeGreaterThanOrEqual(FLOOR_MS);
    }
    expect(facts.marking_version).toBe(after.marking_version);
    expect(facts.status).toBe("live");
  } finally {
    console.log(`  left: ${JSON.stringify(await leaveStopped(context, netId))}`);
  }
});

test("13. silent net: a viewer started while a transition function runs says so while its first state read waits, and goes live after the landing without a reload", async ({
  page,
  context,
  viewer,
  network,
  netId,
  ids,
  browserName,
}) => {
  test.skip(!settings.silentNet, SKIP);
  test.setTimeout(300000);
  const from = Date.now();
  try {
    const before = (await read(context, "/execution/state", netId)).body;
    await nameWorker(context, netId, ids);
    // The firing, begun by another hand: a step of the test's own, not waited
    // for.
    const t0 = Date.now();
    const stepping = post(context, "/execution/step", netId);
    await wait(1500);
    const openedAt = Date.now();
    await viewer.open({ theme: "light" });
    const address = page.url();
    const changes = await follow(viewer, t0, async (facts) => facts.marking_version > before.marking_version && facts.status === "live", 100000);
    const step = await stepping;
    await wait(3000);
    const after = (await read(context, "/execution/state", netId)).body;
    const facts = await viewer.facts();
    const announced = await viewer.announced();
    const states = asked(network, 0, /^GET \S+\/execution\/state$/).filter((entry) => !entry.query.includes("nested_id"));
    keepFindings(
      "13-silent-late-viewer",
      browserName,
      {
        openedAtS: secondsFrom(t0, openedAt),
        directStep: { status: step.status, reason: step.reason ?? null },
        statusWords: [...new Set(announced)],
        changes: changes.map(said),
        stateReads: states.map((entry) => ({ sent: secondsFrom(t0, entry.at), answered: secondsFrom(t0, entry.answeredAt), status: entry.status ?? null, reason: entry.reason ?? null })),
        requests: timed(network, 0, t0),
        reloaded: page.url() !== address,
        versions: { before: before.marking_version, after: after.marking_version, viewer: facts.marking_version },
        errors: viewer.errors().map((message) => message.text),
      },
      network,
      from,
      ids,
    );
    expect(facts.status).toBe("live");
    expect(facts.marking_version).toBe(after.marking_version);
    expect(page.url()).toBe(address);
  } finally {
    console.log(`  left: ${JSON.stringify(await leaveStopped(context, netId))}`);
  }
});

test("14. silent net: Start is answered only at the first landing, Stop pressed early in the next firing is answered as the server's bound allows and takes at its landing; what the Activate button and running say throughout", async ({
  page,
  context,
  viewer,
  network,
  netId,
  ids,
  browserName,
}) => {
  test.skip(!settings.silentNet, SKIP);
  test.setTimeout(360000);
  const from = Date.now();
  try {
    await goLive(viewer, context, netId, ids);
    const canvas = new Canvas(page);
    const drawing = await canvas.drawing();
    const activate = drawing.buttons[2];
    const idle = drawing.buttons[2].colour.join(",");
    const mark = network.length;
    const t0 = Date.now();
    await canvas.click(activate.cx, activate.cy);
    // The button lit or not, and the facts, every two seconds or so, until
    // the start is answered; then Stop pressed early in the next firing,
    // until that is answered and the net shows stopped.
    const timeline = [];
    const look = async (what) => {
      const facts = await viewer.facts();
      const lit = (await canvas.drawing(100)).buttons[2]?.colour.join(",") !== idle;
      timeline.push(`${String(secondsFrom(t0, Date.now()).toFixed(1)).padStart(5)} s  ${what}: activate ${lit ? "lit" : "idle"} | ${facts.status} | running ${facts.running} | version ${facts.marking_version}`);
      return { ...facts, lit };
    };
    const started = () => asked(network, mark, /^POST \S+\/execution\/start$/).find((entry) => entry.status);
    while (!started() && Date.now() - t0 < 75000) {
      await look("start in the air");
      await wait(1500);
    }
    const answered = await look("start answered");
    await wait(3000);
    await look("the next firing runs");
    const stopMark = network.length;
    const stopAt = Date.now();
    await canvas.click(activate.cx, activate.cy);
    // Until the next landing, which moves the version, and the net shows
    // stopped.
    let landedAt = null;
    for (;;) {
      const facts = await look(asked(network, stopMark, /^POST \S+\/execution\/stop$/).some((entry) => entry.status) ? "stop answered" : "stop in the air");
      if (landedAt === null && facts.marking_version > answered.marking_version) landedAt = Date.now();
      if ((landedAt !== null && !facts.running && !facts.lit) || Date.now() - stopAt > 80000) break;
      await wait(1500);
    }
    await wait(1500);
    const facts = await look("after");
    await shootCanvas(page, `silent-stopped-${browserName}`);
    const after = (await read(context, "/execution/state", netId, 70000)).body;
    const [start] = asked(network, mark, /^POST \S+\/execution\/start$/);
    const stops = asked(network, stopMark, /^POST \S+\/execution\/stop$/);
    const answer = (entry) => entry && { status: entry.status ?? null, reason: entry.reason ?? null, sentAtS: secondsFrom(t0, entry.at), answeredAfterS: secondsFrom(entry.at, entry.answeredAt) };
    keepFindings(
      "14-silent-start-stop",
      browserName,
      {
        start: answer(start),
        stops: stops.map(answer),
        stopPressedAtS: secondsFrom(t0, stopAt),
        landedAtS: secondsFrom(t0, landedAt),
        timeline,
        requests: timed(network, mark, t0),
        after: { server: { running: after?.running, marking_version: after?.marking_version }, viewer: { running: facts.running, marking_version: facts.marking_version, status: facts.status, activate: facts.lit ? "lit" : "idle" } },
        errors: viewer.errors().map((message) => message.text),
      },
      network,
      from,
      ids,
    );
    expect(start?.status).toBe(200);
    expect(start.answeredAt - start.at, "start answered at the first landing").toBeGreaterThan(30000);
    expect(stops.length, "the stop sent once").toBe(1);
    expect(landedAt, "the next firing landed").not.toBeNull();
    // The server waits 15 s for a stop as for a step: one sent further from
    // the landing is answered `timeout`, and takes at the landing anyway.
    const wait15 = landedAt - stops[0].at;
    if (wait15 > 17000) expect([stops[0].status, stops[0].reason]).toEqual([504, "timeout"]);
    if (wait15 < 13000) expect(stops[0].status).toBe(200);
    expect(after.running).toBe(false);
    expect(facts.running, "the viewer says stopped").toBe(false);
    expect(facts.lit, "and Activate is idle").toBe(false);
    expect(facts.marking_version).toBe(after.marking_version);
  } finally {
    console.log(`  left: ${JSON.stringify(await leaveStopped(context, netId))}`);
  }
});

test("15. silent net: with sixteen reads of the test's own waiting behind the transition function, a token clicked is answered net_busy at once and a step pressed is refused 409 by the control plane, which leaves the busy time as it was: the step is not sent again, the read is asked again no sooner than five seconds after each refusal, and the viewer recovers after the landing", async ({
  page,
  context,
  viewer,
  network,
  netId,
  ids,
  browserName,
}) => {
  test.skip(!settings.silentNet, SKIP);
  test.setTimeout(300000);
  const from = Date.now();
  try {
    await goLive(viewer, context, netId, ids);
    const before = (await read(context, "/execution/state", netId)).body;
    const canvas = new Canvas(page);
    const holder = (await canvas.drawing()).places.find((place) => place.tokens.length > 0);
    expect(holder, "a place with a token drawn").toBeTruthy();
    // The firing, begun by a step of the test's own; its own wait ends at
    // 15 s.
    const t0 = Date.now();
    const step = await post(context, "/execution/step", netId);
    // Sixteen different reads of the test's own, from one client, waiting
    // behind the transition function.
    const filledAt = Date.now();
    const filling = Array.from({ length: 16 }, (_, n) =>
      read(context, `/execution/state?token_limit=${n}`, netId, 60000).then(
        (answer) => ({ n, status: answer.status, reason: answer.body?.reason ?? null, answeredAtS: secondsFrom(t0, Date.now()) }),
        (error) => ({ n, status: "no answer", reason: String(error?.message ?? error).slice(0, 80) }),
      ),
    );
    await wait(1500);
    const mark = network.length;
    const clickedAt = Date.now();
    await canvas.click(holder.tokens[0].x, holder.tokens[0].y);
    await wait(1500);
    await viewer.focusCanvas();
    const steppedAt = Date.now();
    await page.keyboard.press("ArrowRight");
    let shot = false;
    const changes = await follow(
      viewer,
      t0,
      async (facts) => {
        if (!shot && Date.now() - steppedAt > 2000) {
          shot = true;
          await shootCanvas(page, `silent-cap-${browserName}`);
        }
        return facts.marking_version > before.marking_version && facts.status === "live";
      },
      100000,
    );
    const span = busySpan(changes, before.marking_version);
    const spans = await busySpans(page);
    await wait(4000);
    const fills = await Promise.all(filling);
    const after = (await read(context, "/execution/state", netId)).body;
    const facts = await viewer.facts();
    const tokens = asked(network, mark, /^GET \S+\/tokens\/[^/]+$/);
    const steps = asked(network, mark, /^POST \S+\/execution\/step$/);
    const waits = waitsAfterRefusals(tokens, spans);
    // The step's refusal, `409` from the control plane while the test's own
    // step runs, with no `reason`: no word of the net, so the busy time goes
    // on across it, nothing owed goes in its frame, and the owed read is
    // asked again five seconds after its last refusal.
    const refusedAt = steps[0]?.answeredAt ?? null;
    const across = refusedAt === null ? null : spans.find((span) => span.from <= refusedAt && (span.to === null || span.to > refusedAt + FRAME_MS));
    const inTheStepsFrame = tokens
      .filter((entry) => refusedAt !== null && Math.abs(entry.at - refusedAt) < FRAME_MS)
      .map((entry) => ({ sent: secondsFrom(t0, entry.at), sinceItsRefusalMs: entry.at - (tokens[tokens.indexOf(entry) - 1]?.answeredAt ?? entry.at), status: entry.status ?? null }));
    const next = refusedAt === null ? undefined : tokens.find((entry, index) => index > 0 && entry.at > refusedAt);
    const nextWaitMs = next ? next.at - tokens[tokens.indexOf(next) - 1].answeredAt : null;
    keepFindings(
      "15-silent-cap",
      browserName,
      {
        directStep: { status: step.status, reason: step.reason ?? null, answeredAtS: secondsFrom(t0, filledAt) },
        fills,
        tokenClickedAtS: secondsFrom(t0, clickedAt),
        stepPressedAtS: secondsFrom(t0, steppedAt),
        tokenAsks: tokens.map((entry) => ({ sent: secondsFrom(t0, entry.at), answeredAfterMs: entry.answeredAt - entry.at, status: entry.status ?? null, reason: entry.reason ?? null })),
        steps: steps.map((entry) => ({ sent: secondsFrom(t0, entry.at), answeredAfterMs: entry.answeredAt - entry.at, status: entry.status ?? null, reason: entry.reason ?? null })),
        waitsAfterRefusalsMs: waits,
        askedInTheFrameOfTheStepsRefusal: inTheStepsFrame,
        busyAcrossTheStepsRefusalS: across ? [secondsFrom(t0, across.from), secondsFrom(t0, across.to)] : null,
        firstAskAfterTheStepsRefusal: next ? { sent: secondsFrom(t0, next.at), sinceItsRefusalMs: nextWaitMs, status: next.status ?? null } : null,
        busyWords: span,
        busySpansS: spansFrom(spans, t0),
        changes: changes.map(said),
        requests: timed(network, mark, t0),
        versions: { before: before.marking_version, after: after.marking_version, viewer: facts.marking_version },
        errors: viewer.errors().map((message) => message.text),
      },
      network,
      from,
      ids,
    );
    expect(tokens.length).toBeGreaterThan(0);
    expect(tokens[0].status, "the token's read refused at once").toBeGreaterThanOrEqual(400);
    expect(tokens[0].answeredAt - tokens[0].at).toBeLessThan(1500);
    expect(steps.length, "the step is sent once").toBe(1);
    expect(steps[0].status, "refused by the control plane").toBe(409);
    expect(steps[0].reason ?? null, "with no reason").toBeNull();
    expect(across, "the busy time goes on across the 409").toBeTruthy();
    expect(inTheStepsFrame, "nothing owed asked in the frame of the 409").toEqual([]);
    expect(next, "the owed read asked again after the 409").toBeTruthy();
    expect(whileBusy(spans, next.at), "while the net is still busy").toBe(true);
    expect(nextWaitMs, "five seconds after its last refusal").toBeGreaterThanOrEqual(FLOOR_MS);
    for (const waited of waits) expect(waited).toBeGreaterThanOrEqual(FLOOR_MS);
    expect(facts.status).toBe("live");
    expect(facts.marking_version).toBe(after.marking_version);
  } finally {
    console.log(`  left: ${JSON.stringify(await leaveStopped(context, netId))}`);
  }
});
