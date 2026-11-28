// A net with what the Python nets lack (`PETRITYPE_OUTSIDE_RICH_NET`,
// skipped without it): a place holding more tokens than a state lists,
// keys, controls a net declares, and a subnet place, on a Rust net that
// steps at once.
//
// 16. live, the first net, and the crowded place inspected;
// 17. the filter bar with real keys: `distinct`, a value chosen, Project on
//     and off, the filter cleared;
// 18. the legend's controls pressed by their digits, the viewer following;
// 19. the subnet: a parcel shipped into it through its dock, a descent,
//     Stack stepped inside, a token inside;
// 20. Start, and Stop while the net runs, if it runs long enough to press.
//
// Each test that changes the net leaves it stopped and reset.

const { readFilterBar } = require("../lib/drawing.js");
const { test, expect, read, post, keepFindings, shootCanvas, Canvas, asked, wait, until, settings, leaveStopped } = require("../lib/outside.js");

test.use({ netId: settings.richNet || settings.net });

const SKIP = "PETRITYPE_OUTSIDE_RICH_NET is not set";

async function nameWorker(context, netId, ids) {
  const row = (await read(context, "", netId)).body;
  if (row?.worker_id) ids.set(row.worker_id, "{worker}");
}

/** Opens the page live on the net: when its first net came, in ms. */
async function goLive(viewer, context, netId, ids) {
  await viewer.open({ theme: "light" });
  const firstNetMs = await viewer.firstNet();
  await viewer.untilStatus("live", 20000);
  await nameWorker(context, netId, ids);
  return Math.round(firstNetMs);
}

/** The requests after `mark`, the stream aside, as `METHOD path?query {fields} -> status`. */
function since(network, mark, netId) {
  return network
    .slice(mark)
    .filter((entry) => !/\/events$/.test(entry.path))
    .map(
      (entry) =>
        `${entry.method} ${entry.path.replace(netId, "{net}").replace(/\/tokens\/[^/]+$/, "/tokens/{id}")}${entry.query.length ? `?${entry.query.join("&")}` : ""}${entry.fields ? ` {${entry.fields.join(", ")}}` : ""} -> ${entry.status ?? entry.failure ?? "-"}${entry.reason ? ` ${entry.reason}` : ""}`,
    );
}

/** The marking as the server's state counts and lists it, by place, a port by `place/port`. */
function counts(state) {
  const out = {};
  for (const [name, place] of Object.entries(state.marking.places)) {
    if (place.ports) {
      for (const [port, inside] of Object.entries(place.ports)) out[`${name}/${port}`] = [inside.count ?? null, inside.tokens?.length ?? 0];
    } else {
      out[name] = [place.count ?? null, place.tokens?.length ?? 0];
    }
  }
  return out;
}

test("16. rich net: live, the crowded place drawn and inspected, and what is asked for it", async ({ page, context, viewer, network, netId, ids, browserName }) => {
  test.skip(!settings.richNet, SKIP);
  test.setTimeout(120000);
  const from = Date.now();
  const firstNetMs = await goLive(viewer, context, netId, ids);
  const state = (await read(context, "/execution/state", netId)).body;
  const facts = await viewer.facts();
  const canvas = new Canvas(page);
  const drawing = await canvas.drawing();
  await shootCanvas(page, `rich-live-${browserName}`);
  // The crowded place, the one with the most dots drawn, selected first by
  // the edge of its ring, before the inspector opens and the canvas
  // narrows: the inspector lists its first tokens and counts the rest.
  const crowded = [...drawing.places].sort((a, b) => b.tokens.length - a.tokens.length)[0];
  const mark = network.length;
  await canvas.click(crowded.x0 + 2, crowded.cy);
  await wait(1500);
  await canvas.away();
  await wait(300);
  await shootCanvas(page, `rich-paged-place-${browserName}`);
  // The inspector's end, its list scrolled down by the wheel: the rows it
  // lists and the count of the rest.
  const box = await canvas.box();
  await page.mouse.move(box.x + box.width - 150, box.y + box.height / 2);
  await page.mouse.wheel(0, 6000);
  await wait(800);
  await page.mouse.move(box.x + box.width - 150, box.y + 5);
  await wait(300);
  await shootCanvas(page, `rich-paged-place-end-${browserName}`);
  const onSelect = since(network, mark, netId);
  // A token of it, read again where the narrower canvas now draws it.
  // A token of it. The inspector narrows the canvas and the net is drawn
  // again where it now fits, and a place drawn selected is not read as a
  // place: Escape clears the selection, and the place is read again.
  await viewer.focusCanvas();
  await page.keyboard.press("Escape");
  const again = [...(await canvas.drawing()).places].sort((a, b) => b.tokens.length - a.tokens.length)[0];
  expect(again?.tokens.length, "the crowded place read again").toBeGreaterThan(0);
  const tokenMark = network.length;
  await canvas.click(again.tokens[0].x, again.tokens[0].y);
  await expect.poll(() => asked(network, tokenMark, /^GET \S+\/tokens\/[^/]+$/).filter((entry) => entry.status).length, { timeout: 10000 }).toBeGreaterThan(0);
  keepFindings(
    "16-rich-live",
    browserName,
    {
      firstNetMs,
      facts,
      server: { generation: state.generation, marking_version: state.marking_version, counts: counts(state), controls: (state.topology.controls ?? state.controls ?? []).map((control) => `${control.name} (${control.kind ?? control.type ?? "?"})`) },
      dotsDrawn: drawing.places.map((place) => place.tokens.length),
      subnetsDrawn: drawing.subnets.map((subnet) => subnet.ports.length),
      askedOnSelectingThePlace: onSelect,
      crowdedMovedPx: [again.cx - crowded.cx, again.cy - crowded.cy],
      askedOnSelectingAToken: since(network, tokenMark, netId),
      errors: viewer.errors().map((message) => message.text),
    },
    network,
    from,
    ids,
  );
  expect(facts.marking_version).toBe(state.marking_version);
  expect(facts.places).toBeGreaterThan(0);
  expect(onSelect, "a place selected asks nothing").toEqual([]);
  expect(viewer.errors()).toEqual([]);
});

test("17. rich net: the filter bar with real keys, a value chosen, Project on and off, and the filter cleared", async ({ page, context, viewer, network, netId, ids, browserName }) => {
  test.skip(!settings.richNet, SKIP);
  test.setTimeout(150000);
  const from = Date.now();
  try {
    await goLive(viewer, context, netId, ids);
    const canvas = new Canvas(page);
    const stages = [];
    const note = (stage, mark, extra = {}) => stages.push({ stage, asked: since(network, mark, netId), ...extra });
    const panel = async () => readFilterBar(await page.locator("#viewer").screenshot());

    let mark = network.length;
    await viewer.focusCanvas();
    await page.keyboard.press("KeyK");
    await expect.poll(() => asked(network, mark, /^POST \S+\/distinct$/).filter((entry) => entry.status).length, { timeout: 15000 }).toBeGreaterThanOrEqual(2);
    await wait(1500);
    await canvas.away();
    await wait(300);
    await shootCanvas(page, `rich-filter-bar-${browserName}`);
    const open = await panel();
    note("filter bar open", mark, { rows: open.rows.map((row) => row.buttons.length) });
    // The rows: a key's `tabs` alone at the right, then its values from the
    // left, and `Project` last.
    const tabsRows = open.rows.filter((row) => row.buttons.length === 1 && row.buttons[0].x0 > 120);
    const firstValues = open.rows[open.rows.indexOf(tabsRows[0]) + 1];
    expect(firstValues, "the first key's values").toBeTruthy();

    mark = network.length;
    await canvas.click(firstValues.buttons[0].cx, firstValues.buttons[0].cy);
    await wait(1500);
    await canvas.away();
    await wait(300);
    await shootCanvas(page, `rich-filter-chosen-${browserName}`);
    const chosen = await panel();
    note("a value chosen", mark, { rows: chosen.rows.map((row) => row.buttons.length) });

    const last = chosen.rows[chosen.rows.length - 1];
    const project = last.buttons[0];
    mark = network.length;
    await canvas.click(project.cx, project.cy);
    await expect.poll(() => asked(network, mark, /^POST \S+\/filter$/).filter((entry) => entry.status).length, { timeout: 15000 }).toBe(1);
    await wait(2500);
    await canvas.away();
    await wait(300);
    await shootCanvas(page, `rich-filter-projected-${browserName}`);
    note("Project on", mark, { facts: await viewer.facts() });

    mark = network.length;
    await canvas.click(project.cx, project.cy);
    await expect.poll(() => asked(network, mark, /^POST \S+\/filter$/).filter((entry) => entry.status).length, { timeout: 15000 }).toBe(1);
    await wait(2500);
    note("Project off", mark, { facts: await viewer.facts() });

    const clear = (await panel()).rows.at(-1).buttons[1];
    mark = network.length;
    if (clear) {
      await canvas.click(clear.cx, clear.cy);
      await wait(1500);
    }
    note("cleared", mark, { clearFound: Boolean(clear) });
    await page.keyboard.press("KeyK");
    const state = (await read(context, "/execution/state", netId)).body;
    const facts = await viewer.facts();
    keepFindings("17-rich-filter", browserName, { stages, errors: viewer.errors().map((message) => message.text) }, network, from, ids);
    const distinct = asked(network, 0, /^POST \S+\/distinct$/);
    expect(distinct.every((entry) => entry.method === "POST" && entry.fields?.includes("key"))).toBe(true);
    expect(asked(network, 0, /^POST \S+\/filter$/).map((entry) => entry.status)).toEqual([200, 200]);
    expect(facts.marking_version).toBe(state.marking_version);
    expect(viewer.errors()).toEqual([]);
  } finally {
    console.log(`  left: ${JSON.stringify(await leaveStopped(context, netId))}`);
  }
});

test("18. rich net: the legend's controls pressed by their digits, and the viewer following", async ({ page, context, viewer, network, netId, ids, browserName }) => {
  test.skip(!settings.richNet, SKIP);
  test.setTimeout(120000);
  const from = Date.now();
  try {
    await goLive(viewer, context, netId, ids);
    const canvas = new Canvas(page);
    await canvas.away();
    await wait(500);
    await shootCanvas(page, `rich-legend-${browserName}`);
    const stages = [];
    for (const digit of ["1", "2"]) {
      const before = (await read(context, "/execution/state", netId)).body;
      const mark = network.length;
      await viewer.focusCanvas();
      await page.keyboard.press(`Digit${digit}`);
      await expect.poll(() => asked(network, mark, /^POST \S+\/press$/).filter((entry) => entry.status).length, { timeout: 15000 }).toBe(1);
      await wait(2000);
      const after = (await read(context, "/execution/state", netId)).body;
      await expect.poll(async () => (await viewer.facts()).marking_version, { timeout: 10000 }).toBe(after.marking_version);
      const [press] = asked(network, mark, /^POST \S+\/press$/);
      stages.push({
        digit,
        press: { status: press.status, fields: press.fields, reason: press.reason ?? null },
        asked: since(network, mark, netId),
        versions: [before.marking_version, after.marking_version],
        counts: [counts(before), counts(after)],
      });
    }
    await canvas.away();
    await wait(500);
    await shootCanvas(page, `rich-legend-pressed-${browserName}`);
    keepFindings("18-rich-legend", browserName, { stages, errors: viewer.errors().map((message) => message.text) }, network, from, ids);
    for (const stage of stages) {
      expect(stage.press.status).toBe(200);
      expect(stage.versions[1]).toBeGreaterThan(stage.versions[0]);
    }
    expect(viewer.errors()).toEqual([]);
  } finally {
    console.log(`  left: ${JSON.stringify(await leaveStopped(context, netId))}`);
  }
});

test("19. rich net: a parcel shipped into the depot through its dock, a descent, Stack stepped inside, and a token inside", async ({ page, context, viewer, network, netId, ids, browserName }) => {
  test.skip(!settings.richNet, SKIP);
  test.setTimeout(150000);
  const from = Date.now();
  const stages = [];
  try {
    await goLive(viewer, context, netId, ids);
    const canvas = new Canvas(page);
    const outerPlaces = (await viewer.facts()).places;
    const note = async (stage, mark, extra = {}) => stages.push({ stage, asked: since(network, mark, netId), facts: await viewer.facts(), ...extra });
    const server = async () => (await read(context, "/execution/state?token_limit=0", netId)).body;
    const following = async () => {
      const state = await server();
      await expect.poll(async () => (await viewer.facts()).marking_version, { timeout: 15000 }).toBe(state.marking_version);
      return state;
    };

    // The stepper fires Sort while a parcel waits, so Ship moves one to the
    // depot only once the parcels are gone: a run of the test's own empties
    // them onto the depot's shelf first, in well under a second.
    let mark = network.length;
    const run = await post(context, "/execution/start", netId);
    expect(await until(async () => {
      const state = await server();
      return state.running === false && state.marking.places.Parcels.count === 0 && state.marking.places.Sorted.count === 0;
    }, 60000), "the run sorts and ships every parcel").toBe(true);
    let state = await following();
    await note("run to the end by the test", mark, { start: { status: run.status, fields: run.fields }, counts: counts(state) });

    // A parcel added by the legend's first control, sorted by a step, and
    // shipped to the depot's dock by the next.
    mark = network.length;
    await viewer.focusCanvas();
    await page.keyboard.press("Digit1");
    await expect.poll(() => asked(network, mark, /^POST \S+\/press$/).filter((entry) => entry.status).length, { timeout: 15000 }).toBe(1);
    state = await following();
    await note("a parcel added", mark, { counts: counts(state) });
    for (const what of ["Sort", "Ship"]) {
      await note(`before the step for ${what}`, network.length, { status: await viewer.status() });
      mark = network.length;
      await viewer.focusCanvas();
      await page.keyboard.press("ArrowRight");
      await expect.poll(() => asked(network, mark, /^POST \S+\/execution\/step$/).filter((entry) => entry.status).length, { timeout: 15000 }).toBe(1);
      state = await following();
      await note(`stepped: ${what}`, mark, { counts: counts(state) });
      // Right steps only while the stepper is idle, the firing drawn.
      await wait(2000);
    }
    const docked = counts(state)["Depot/Dock"][0];

    // The depot, selected by its box, and entered.
    const subnet = (await canvas.drawing()).subnets[0];
    expect(subnet, "a subnet place drawn").toBeTruthy();
    await canvas.click(subnet.cx, subnet.cy);
    await wait(500);
    mark = network.length;
    await viewer.focusCanvas();
    await page.keyboard.press("Enter");
    await expect.poll(async () => (await viewer.facts()).places, { timeout: 10000 }).not.toBe(outerPlaces);
    await viewer.untilStatus("live");
    await wait(1000);
    const insideBefore = await canvas.drawing();
    await shootCanvas(page, `rich-inside-${browserName}`);
    await note("descended", mark, { dotsDrawn: insideBefore.places.map((place) => place.tokens.length) });

    // A step from inside steps the whole net, the inner net first: Stack
    // takes the parcel from the dock to the shelf.
    mark = network.length;
    await page.keyboard.press("ArrowRight");
    await expect.poll(() => asked(network, mark, /^POST \S+\/execution\/step$/).filter((entry) => entry.status).length, { timeout: 15000 }).toBe(1);
    await wait(1500);
    const stacked = await server();
    await note("stepped from inside: Stack", mark, { counts: counts(stacked) });

    // A token inside: one of the shelf's, drawn with the most dots.
    const insideAfter = await canvas.drawing(1000);
    await shootCanvas(page, `rich-inside-stacked-${browserName}`);
    const holder = [...insideAfter.places].sort((a, b) => b.tokens.length - a.tokens.length)[0];
    mark = network.length;
    if (holder?.tokens.length) {
      await canvas.click(holder.tokens[0].x, holder.tokens[0].y);
      await expect.poll(() => asked(network, mark, /^GET \S+\/tokens\/[^/]+$/).filter((entry) => entry.status).length, { timeout: 10000 }).toBeGreaterThan(0);
    }
    await note("a token inside", mark, { dotsDrawn: insideAfter.places.map((place) => place.tokens.length) });
    const inside = asked(network, mark, /^GET \S+\/tokens\/[^/]+$/);

    // Back up.
    mark = network.length;
    await viewer.focusCanvas();
    await page.keyboard.press("Backspace");
    await expect.poll(async () => (await viewer.facts()).places, { timeout: 10000 }).toBe(outerPlaces);
    await note("back up", mark);
    expect(docked, "Ship put the parcel in the depot's dock").toBe(1);
    expect(counts(stacked)["Depot/Dock"][0], "Stack took it from the dock").toBe(0);
    expect(counts(stacked)["Depot/Shelf"][0], "and put it on the shelf").toBe(counts(state)["Depot/Shelf"][0] + 1);
    expect(inside.map((entry) => [entry.status, entry.query.includes("nested_id")]), "a token inside asked by its nested id").toEqual([[200, true]]);
    const refused = network.filter((entry) => (entry.status ?? 0) >= 400);
    expect(refused.map((entry) => `${entry.method} ${entry.path} ${entry.status}`)).toEqual([]);
    expect(viewer.errors()).toEqual([]);
  } finally {
    keepFindings("19-rich-subnet", browserName, { stages, errors: viewer.errors().map((message) => message.text) }, network, from, ids);
    console.log(`  left: ${JSON.stringify(await leaveStopped(context, netId))}`);
  }
});

test("20. rich net: Start by the Activate button, Stop by it while the net runs if the run lasts long enough to press, and the viewer following", async ({ page, context, viewer, network, netId, ids, browserName }) => {
  test.skip(!settings.richNet, SKIP);
  test.setTimeout(240000);
  const from = Date.now();
  try {
    await goLive(viewer, context, netId, ids);
    const before = (await read(context, "/execution/state", netId)).body;
    const canvas = new Canvas(page);
    const activate = (await canvas.drawing()).buttons[2];
    const mark = network.length;
    const t0 = Date.now();
    await canvas.click(activate.cx, activate.cy);
    // The viewer's word that the net runs, for a second, then Stop; the
    // start's answer may come only later, a run going on meanwhile.
    const timeline = [];
    const look = async (what) => {
      const facts = await viewer.facts();
      const [startNow] = asked(network, mark, /^POST \S+\/execution\/start$/);
      timeline.push(`${((Date.now() - t0) / 1000).toFixed(1)} s  ${what}: running ${facts.running} | version ${facts.marking_version} | ${facts.status} | start ${startNow ? (startNow.status ?? "in the air") : "not sent"}`);
      return facts;
    };
    let runningSince = null;
    const deadline = Date.now() + 10000;
    while (Date.now() < deadline) {
      const facts = await look("after Start");
      if (facts.running) runningSince ??= Date.now();
      if (runningSince && Date.now() - runningSince > 1000) break;
      await wait(250);
    }
    const stillRunning = runningSince !== null && (await look("before Stop")).running;
    const stopMark = network.length;
    if (stillRunning) {
      await canvas.click(activate.cx, activate.cy);
      await until(() => asked(network, stopMark, /^POST \S+\/execution\/stop$/).some((entry) => entry.status), 70000);
      await look("stop answered");
    }
    await until(async () => !(await look("waiting for the end")).running && asked(network, mark, /^POST \S+\/execution\/start$/).some((entry) => entry.status), 120000);
    const ranFor = Date.now() - t0;
    await wait(2000);
    const after = (await read(context, "/execution/state", netId)).body;
    await expect.poll(async () => (await viewer.facts()).marking_version, { timeout: 15000 }).toBe(after.marking_version);
    await shootCanvas(page, `rich-after-run-${browserName}`);
    const [start] = asked(network, mark, /^POST \S+\/execution\/start$/);
    const [stop] = asked(network, stopMark, /^POST \S+\/execution\/stop$/);
    keepFindings(
      "20-rich-start-stop",
      browserName,
      {
        timeline,
        start: start && { status: start.status ?? null, reason: start.reason ?? null, ms: start.answeredAt ? start.answeredAt - start.at : null },
        stop: stillRunning ? stop && { status: stop.status ?? null, reason: stop.reason ?? null, ms: stop.answeredAt ? stop.answeredAt - stop.at : null } : "not pressed: the run did not last a second by the viewer's word",
        ranForMs: ranFor,
        versions: { before: before.marking_version, after: after.marking_version },
        counts: [counts(before), counts(after)],
        pages: asked(network, mark, /^GET \S+\/place-tokens$/).map((entry) => `${entry.query.join("&")} -> ${entry.status}`),
        errors: viewer.errors().map((message) => message.text),
      },
      network,
      from,
      ids,
    );
    expect(start?.status).toBe(200);
    if (stillRunning) expect(stop?.status).toBe(200);
    expect(after.running).toBe(false);
    expect(viewer.errors()).toEqual([]);
  } finally {
    console.log(`  left: ${JSON.stringify(await leaveStopped(context, netId))}`);
  }
});
