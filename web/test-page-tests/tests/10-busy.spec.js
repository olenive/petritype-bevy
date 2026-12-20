// 10: a net busy in a transition function. The stand-in's hook,
// `POST /busy`, makes the next relayed routes answer as the control plane
// answers while the net runs a transition function that does not end:
// `503 net_busy`, the request not sent, or `504 timeout`, the request taken
// and going on. Neither is a failure: the viewer keeps what it has, says
// the net is busy, asks for an owed state no sooner than five seconds after
// each refusal, or at once when an event of the net ends the busy time (any
// but a `heartbeat`, which the stand-in does not send), and sends no step
// again. A step pressed while a step the hook answered `timeout` is still
// in progress is refused `409` by the stand-in, as by the control plane,
// with no `reason`: no word of the net, so the busy time and every read
// owed stay as they were.

const { readDrawing } = require("../lib/drawing.js");
const { colourStats } = require("../lib/png.js");
const { keep, keepFile } = require("../lib/results.js");
const { expect, test, until, wait } = require("../lib/fixtures.js");

const stateFetch = /^GET \S+\/execution\/state$/;
// Fire (`Right`) sends `fire`, which the server relays to `/execution/fire`
// and counts as a step: what is in progress, refused `409` and timed out.
const stepAsk = /^POST \S+\/execution\/fire$/;
/** The status while the last answer said the net is busy. */
const BUSY = /, the net is busy$/;
/** The least wait between a refusal and the next ask of the state. */
const FLOOR_MS = 5000;
/**
 * How far apart the browser's report of an answer and of the next request
 * may be from what the page did, in the other direction: the two events
 * reach the test separately.
 */
const REPORTING_MS = 100;

/** Whether every console error is the browser's own line for a 503 or a 504. */
function onlyBusyStatuses(errors) {
  return errors.every((error) => /status of 50[34]/.test(error.text));
}

/**
 * How long after its `504 timeout` a step the stand-in's hook answered so
 * reaches its runner (`BUSY_LAG`), less what the reports may differ by: it
 * is in progress until then and lands no sooner.
 */
const LANDS_AFTER_MS = 1000 - REPORTING_MS;
/** How close to a span's end a request belongs to the frame that ended it. */
const FRAME_MS = 50;

test("10. a busy net: the viewer says so, keeps its drawing, asks no faster than every five seconds, and is live again", async ({
  page,
  viewer,
  standIn,
  browserName,
}, testInfo) => {
  test.setTimeout(90000);
  await viewer.live();
  const before = await viewer.facts();
  expect(before.places).toBeGreaterThan(0);

  // Hidden and shown again: the stream's reopening is a gap, and the state
  // read after it meets a busy net, twice.
  await viewer.emulateHidden(true);
  expect(await until(async () => (await standIn.streams()).open === 0, 3000)).toBe(true);
  expect(await standIn.busy("net_busy", 2)).toEqual({ answer: "net_busy", left: 2 });
  const shownAt = viewer.netMark();
  await viewer.emulateHidden(false);
  await viewer.untilStatus(BUSY, 10000);
  const busyStatus = await viewer.status();
  expect(busyStatus).toBe("syncing, the net is busy");

  // The drawing is kept: the same places at the same marking, on a canvas
  // that is not one flat colour.
  await wait(500);
  const during = await viewer.facts();
  expect(during.places).toBe(before.places);
  expect(during.marking_version).toBe(before.marking_version);
  const png = await page.locator("#viewer").screenshot();
  await testInfo.attach("busy-canvas.png", { body: png, contentType: "image/png" });
  keepFile("busy-canvas", browserName, "png", png);
  const colours = colourStats(png);
  expect(colours.colours).toBeGreaterThan(8);
  expect(colours.commonest).toBeLessThan(0.99);

  // Live again without a reload, once the stand-in answers.
  await viewer.untilStatus("live", 30000);
  await expect
    .poll(() => viewer.requested(shownAt, stateFetch).map((ask) => ask.status ?? null), { timeout: 5000 })
    .toEqual([503, 503, 200]);
  const asks = viewer.requested(shownAt, stateFetch);
  const waits = asks.slice(1).map((ask, n) => ask.at - asks[n].answeredAt);
  const after = await viewer.facts();
  keep("busy-state", browserName, {
    busyStatus,
    before,
    during,
    after,
    colours,
    asks: asks.map((ask) => ({ at: ask.at, answeredAt: ask.answeredAt, status: ask.status })),
    waits,
  });
  // Never sooner than the floor, and not much later.
  for (const waited of waits) {
    expect(waited).toBeGreaterThanOrEqual(FLOOR_MS - REPORTING_MS);
    expect(waited).toBeLessThan(FLOOR_MS + 2000);
  }
  expect(after.places).toBe(before.places);
  expect(await standIn.busyNow()).toEqual({ answer: null, left: 0 });
  // Nothing else was asked of the busy net: until the state came, the asks
  // of the state are all.
  const others = viewer
    .requested(shownAt, /^(GET|POST) \/api\/nets\//)
    .filter((request) => request.at < asks[2].at && !stateFetch.test(`${request.method} ${request.path}`));
  expect(others).toEqual([]);
  expect(onlyBusyStatuses(viewer.errors()), JSON.stringify(viewer.errors())).toBe(true);
});

test("10. a step a busy net did not answer is not sent again, what it does arrives on the stream, and one not sent may be asked again", async ({
  page,
  viewer,
  standIn,
  browserName,
}) => {
  await viewer.live();
  const before = await standIn.state();

  // Answered `timeout`: the step goes on on the stand-in, a second later.
  expect((await standIn.busy("timeout", 1)).left).toBe(1);
  const mark = viewer.netMark();
  await viewer.focusCanvas();
  await page.keyboard.press("ArrowRight");
  await viewer.untilStatus("live, the net is busy", 5000);
  await expect
    .poll(async () => (await standIn.state()).marking_version, { timeout: 10000 })
    .toBeGreaterThan(before.marking_version);
  const stepped = await standIn.state();
  // The viewer follows it from the stream, and the event ends the words.
  await expect
    .poll(async () => (await viewer.facts()).marking_version, { timeout: 10000 })
    .toBe(stepped.marking_version);
  await viewer.untilStatus("live");
  await wait(2000);
  const timedOut = viewer.requested(mark, stepAsk).map((ask) => ask.status ?? null);
  expect(timedOut, "one step, not sent again").toEqual([504]);

  // Answered `net_busy`: not sent, and the next press goes.
  expect((await standIn.busy("net_busy", 1)).left).toBe(1);
  const again = viewer.netMark();
  await page.keyboard.press("ArrowRight");
  await viewer.untilStatus("live, the net is busy", 5000);
  expect((await standIn.state()).marking_version).toBe(stepped.marking_version);
  await page.keyboard.press("ArrowRight");
  await expect
    .poll(() => viewer.requested(again, stepAsk).map((ask) => ask.status ?? null), { timeout: 10000 })
    .toEqual([503, 200]);
  await viewer.untilStatus("live");
  const final = await standIn.state();
  await expect
    .poll(async () => (await viewer.facts()).marking_version, { timeout: 10000 })
    .toBe(final.marking_version);
  keep("busy-step", browserName, {
    before: before.marking_version,
    stepped: stepped.marking_version,
    final: final.marking_version,
    timedOut,
    steps: viewer.requested(again, stepAsk).map((ask) => ask.status ?? null),
  });
  expect(onlyBusyStatuses(viewer.errors()), JSON.stringify(viewer.errors())).toBe(true);
});

test("10. an event of the net ends the busy time, and the state it owes is asked at once, not five seconds after the refusal", async ({
  viewer,
  standIn,
  browserName,
}) => {
  await viewer.live();

  // Hidden and shown again: the state read after the stream's reopening
  // meets a busy net, once, and is owed.
  await viewer.emulateHidden(true);
  expect(await until(async () => (await standIn.streams()).open === 0, 3000)).toBe(true);
  expect(await standIn.busy("net_busy", 1)).toEqual({ answer: "net_busy", left: 1 });
  const shownAt = viewer.netMark();
  await viewer.emulateHidden(false);
  await viewer.untilStatus("syncing, the net is busy", 10000);
  expect(await standIn.busyNow()).toEqual({ answer: null, left: 0 });

  // A step made on the server: its events on the stream are the net's,
  // and end the busy time.
  const steppedAt = Date.now();
  expect((await standIn.api("POST", "/execution/step")).status).toBe(200);
  await viewer.untilStatus("live", 10000);
  // The refusal, then the ask the event brought. The state read while the
  // step's events still arrive may be read again after it, by the version
  // rule, as after any gap.
  await expect
    .poll(() => viewer.requested(shownAt, stateFetch).slice(0, 2).map((ask) => ask.status ?? null), {
      timeout: 5000,
    })
    .toEqual([503, 200]);
  const asks = viewer.requested(shownAt, stateFetch);
  const waited = asks[1].at - asks[0].answeredAt;
  const state = await standIn.state();
  await expect
    .poll(async () => (await viewer.facts()).marking_version, { timeout: 10000 })
    .toBe(state.marking_version);
  keep("busy-event", browserName, {
    asks: asks.map((ask) => ({ at: ask.at, answeredAt: ask.answeredAt, status: ask.status })),
    steppedAt,
    waited,
  });
  // Asked after the event, and well before the five seconds were out.
  expect(asks[1].at).toBeGreaterThanOrEqual(steppedAt - REPORTING_MS);
  expect(waited).toBeLessThan(FLOOR_MS - 2000);
  expect(onlyBusyStatuses(viewer.errors()), JSON.stringify(viewer.errors())).toBe(true);
});

test("10. a step refused 409 while another step is in progress is no word of the net: the busy time and the read it owes stay as they were until the step lands", async ({
  page,
  viewer,
  standIn,
  browserName,
}) => {
  await viewer.live({ theme: "light" });
  const before = await standIn.state();
  const box = await page.locator("#viewer").boundingBox();
  await page.mouse.move(5, 5);
  await wait(600);
  const drawn = readDrawing(await page.locator("#viewer").screenshot());
  const holder = drawn.places.find((place) => place.tokens.length > 0);
  expect(holder, "a place with a token drawn").toBeTruthy();

  // A token clicked, its value refused `net_busy`: the busy time begins,
  // and the value is owed, to be asked again no sooner than five seconds on.
  expect((await standIn.busy("net_busy", 1)).left).toBe(1);
  const mark = viewer.netMark();
  await page.mouse.move(box.x + holder.tokens[0].x, box.y + holder.tokens[0].y);
  await wait(150);
  await page.mouse.down();
  await wait(80);
  await page.mouse.up();
  const tokenAsk = /^GET \S+\/tokens\/[^/]+$/;
  expect(await until(() => viewer.requested(mark, tokenAsk).some((ask) => ask.status), 5000), "the value asked").toBe(true);
  await viewer.untilStatus("live, the net is busy", 5000);

  // Step, answered `timeout`: in progress on the stand-in for a second.
  // Step again at once: refused `409` without reaching the runner.
  expect((await standIn.busy("timeout", 1)).left).toBe(1);
  await viewer.focusCanvas();
  await page.keyboard.press("ArrowRight");
  expect(await until(() => viewer.requested(mark, stepAsk).some((ask) => ask.status), 5000), "the first step answered").toBe(true);
  await page.keyboard.press("ArrowRight");
  expect(await until(() => viewer.requested(mark, stepAsk).filter((ask) => ask.status).length === 2, 5000), "the second step answered").toBe(true);
  const steps = viewer.requested(mark, stepAsk);
  const refused = steps[1];

  // The step lands, its events end the busy time, and the viewer is live.
  await expect
    .poll(async () => (await standIn.state()).marking_version, { timeout: 10000 })
    .toBeGreaterThan(before.marking_version);
  await viewer.untilStatus("live", 10000);
  await wait(1500);
  const state = await standIn.state();
  await expect
    .poll(async () => (await viewer.facts()).marking_version, { timeout: 10000 })
    .toBe(state.marking_version);

  const times = await page.evaluate(() => window.__testPage.statusTimes.slice());
  const spans = [];
  for (const { status, at } of times) {
    const busy = BUSY.test(status ?? "");
    const open = spans.at(-1);
    if (busy && (!open || open.to !== null)) spans.push({ from: at, to: null });
    if (!busy && open && open.to === null) open.to = at;
  }
  const span = spans.find((span) => span.from <= refused.answeredAt + FRAME_MS && (span.to === null || span.to > refused.answeredAt - FRAME_MS));
  const tokens = viewer.requested(mark, tokenAsk);
  const early = tokens.filter((ask) => ask.at > tokens[0].answeredAt && span && ask.at < span.to - FRAME_MS);
  keep("busy-step-in-progress", browserName, {
    steps: steps.map((ask) => ({ at: ask.at, answeredAt: ask.answeredAt, status: ask.status ?? null })),
    tokens: tokens.map((ask) => ({ at: ask.at, answeredAt: ask.answeredAt, status: ask.status ?? null })),
    spans,
    sinceTheRefusalMs: span?.to ? span.to - refused.answeredAt : null,
    sinceTheTimeoutMs: span?.to ? span.to - steps[0].answeredAt : null,
  });
  expect(tokens[0].status, "the value refused, busy").toBe(503);
  expect(steps.map((ask) => ask.status), "one step answered timeout, one refused 409, neither sent again").toEqual([504, 409]);
  expect(viewer.warnings().some((warning) => warning.text.includes("http_409")), "the 409 named by its status").toBe(true);
  // The busy time did not end at the 409: one span from the value's
  // refusal to the landing, a second or so after the timeout.
  expect(span, "busy when the 409 came").toBeTruthy();
  expect(span.from).toBeLessThanOrEqual(tokens[0].answeredAt + FRAME_MS);
  expect(span.to, "the busy time over").not.toBeNull();
  expect(span.to - steps[0].answeredAt, "ended by the landing, not by the 409").toBeGreaterThanOrEqual(LANDS_AFTER_MS);
  // And the owed value was not asked again before it, but in the frame the
  // landing ended the busy time, well before its five seconds were out.
  expect(early, "the owed value not asked again while busy").toEqual([]);
  expect(tokens.length, "the owed value asked again").toBeGreaterThan(1);
  expect(tokens[1].at).toBeGreaterThanOrEqual(span.to - FRAME_MS);
  expect(tokens[1].at - tokens[0].answeredAt).toBeLessThan(FLOOR_MS - 2000);
  // The browser's lines for the refusals, and for a `404` if the step took
  // the token clicked, the letter delivered meanwhile.
  expect(
    viewer.errors().every((error) => /status of (404|409|50[34])/.test(error.text)),
    JSON.stringify(viewer.errors()),
  ).toBe(true);
});
