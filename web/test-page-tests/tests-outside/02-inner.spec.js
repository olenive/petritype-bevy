// The inner nets of a net with subnet places, by the viewer's own clicks
// and keys: a token selected, a place selected, a subnet place selected and
// its subnet shown in the side panel, a descent into it and back up by the
// bar's Up button, a port selected, the filter bar opened, and a token
// inside the subnet after a step put one there, then back up by Backspace,
// which must leave the page where it is. What each asks of the server, and
// what it answered, is logged. The net is reset at the end.
//
// The canvas is read from screenshots in the light theme (lib/drawing.js),
// so this needs a net drawn whole on the canvas, a handful of nodes.

const { test, expect, read, keepFindings, shootCanvas, Canvas, asked, wait } = require("../lib/outside.js");

test("3. inner nets: select, the side panel, descend and back, a port, the filter bar, a token inside", async ({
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
  const row = (await read(context, "", netId)).body;
  if (row?.worker_id) ids.set(row.worker_id, "{worker}");
  const state = (await read(context, "/execution/state", netId)).body;
  test.skip(!state.topology.places.some((place) => place.subnet), "the net has no subnet place");
  const canvas = new Canvas(page);
  const shoot = (stage) => shootCanvas(page, `inner-${stage}-${browserName}`);
  const findings = { stages: [] };
  /** What happened at a stage: the requests since `mark`, the status and the facts. */
  const note = async (stage, mark, extra = {}) => {
    const facts = await viewer.facts();
    findings.stages.push({
      stage,
      asked: asked(network, mark, /./).map((entry) => `${entry.method} ${entry.path.replace(netId, "{net}")} ${entry.status ?? entry.failure ?? "-"}`),
      status: facts.status,
      places: facts.places,
      ...extra,
    });
  };
  const outerPlaces = (await viewer.facts()).places;

  // A token: the first dot in a place that has one.
  let drawing = await canvas.drawing();
  let holder = drawing.places.find((place) => place.tokens.length > 0);
  expect(holder, "a place with a token drawn").toBeTruthy();
  let mark = network.length;
  await canvas.click(holder.tokens[0].x, holder.tokens[0].y);
  await expect.poll(() => asked(network, mark, /^GET \S+\/tokens\/[^/]+$/).filter((entry) => entry.status).length, { timeout: 10000 }).toBeGreaterThan(0);
  await note("token selected", mark);
  await shoot("1-token");

  // The place itself, by its ring below the tokens: the inspector lists its tokens.
  drawing = await canvas.drawing();
  holder = drawing.places.find((place) => place.tokens.length > 0);
  mark = network.length;
  await canvas.click(holder.cx, holder.y1 - 3);
  await wait(1000);
  await note("place selected, the inspector's token list", mark);
  await shoot("2-place");

  // The first subnet place, by its box between its ports.
  drawing = await canvas.drawing();
  let subnet = drawing.subnets[0];
  mark = network.length;
  await canvas.click(subnet.cx, subnet.cy);
  await wait(1500);
  await note("subnet place selected", mark);
  await shoot("3-subnet");

  // Its subnet in the side panel, `P`, then folded again.
  mark = network.length;
  await viewer.focusCanvas();
  await page.keyboard.press("KeyP");
  await wait(2000);
  await note("side panel open", mark);
  await shoot("4-panel");
  await page.keyboard.press("KeyP");
  await wait(1000);

  // Descend, `Enter`: the subnet on the canvas.
  const before = await canvas.drawing();
  mark = network.length;
  await page.keyboard.press("Enter");
  await expect.poll(async () => (await viewer.facts()).places, { timeout: 10000 }).not.toBe(outerPlaces);
  await viewer.untilStatus("live");
  const inside = await canvas.drawing(1000);
  await note("descended", mark, { buttons: [before.buttons.length, inside.buttons.length] });
  await shoot("5-descended");

  // Back up by the bar's Up button, the one the descent added.
  const up = inside.buttons.find(
    (button) => !before.buttons.some((old) => Math.abs(old.x0 - button.x0) <= 2 && Math.abs(old.x1 - button.x1) <= 2),
  );
  expect(up, "an Up button on the bar while descended").toBeTruthy();
  mark = network.length;
  await canvas.click(up.cx, up.cy);
  await expect.poll(async () => (await viewer.facts()).places, { timeout: 10000 }).toBe(outerPlaces);
  await note("back up", mark);

  // A port of the first subnet place.
  drawing = await canvas.drawing();
  subnet = drawing.subnets[0];
  mark = network.length;
  await canvas.click(subnet.ports[0].cx, subnet.ports[0].cy);
  await wait(1000);
  await note("port selected", mark);
  await shoot("6-port");

  // The filter bar, `K`: what it asks, and what it offers to filter by.
  mark = network.length;
  await viewer.focusCanvas();
  await page.keyboard.press("KeyK");
  await wait(1500);
  await note("filter bar open", mark);
  await shoot("7-filter");
  await page.keyboard.press("KeyK");
  await wait(500);

  // A step puts a token into the subnet; descend and select it there.
  mark = network.length;
  await page.keyboard.press("Escape");
  await page.keyboard.press("ArrowRight");
  await expect.poll(() => asked(network, mark, /^POST \S+\/execution\/step$/).filter((entry) => entry.status).length, { timeout: 20000 }).toBe(1);
  await wait(2500);
  await note("stepped", mark);
  drawing = await canvas.drawing();
  subnet = drawing.subnets[0];
  await canvas.click(subnet.cx, subnet.cy);
  await wait(500);
  mark = network.length;
  await viewer.focusCanvas();
  await page.keyboard.press("Enter");
  await expect.poll(async () => (await viewer.facts()).places, { timeout: 10000 }).not.toBe(outerPlaces);
  await wait(1000);
  await note("descended after the step", mark);
  const innerDrawing = await canvas.drawing(1000);
  await shoot("8-inside-with-token");
  const innerHolder = innerDrawing.places.find((place) => place.tokens.length > 0);
  findings.innerTokensDrawn = innerDrawing.places.map((place) => place.tokens.length);
  if (innerHolder) {
    mark = network.length;
    await canvas.click(innerHolder.tokens[0].x, innerHolder.tokens[0].y);
    await expect.poll(() => asked(network, mark, /^GET \S+\/tokens\/[^/]+$/).filter((entry) => entry.status).length, { timeout: 10000 }).toBeGreaterThan(0);
    await note("token inside selected", mark);
    await shoot("9-inner-token");
  }
  // Back up by the viewer's key this time, Backspace: the page must stay.
  const address = page.url();
  mark = network.length;
  await viewer.focusCanvas();
  await page.keyboard.press("Backspace");
  await wait(1500);
  findings.backspace = { pageStayed: page.url() === address, now: page.url() === address ? "the page" : page.url() };
  if (page.url() !== address) {
    // Gone back a page: the page again, live, for the reset below.
    await viewer.open({ theme: "light" });
    await viewer.untilStatus("live", 20000);
  }
  await expect.poll(async () => (await viewer.facts()).places, { timeout: 10000 }).toBe(outerPlaces);
  await note("back up by Backspace", mark);

  // Reset by `R`, as it was.
  mark = network.length;
  await viewer.focusCanvas();
  await page.keyboard.press("Escape");
  await page.keyboard.press("KeyR");
  await expect.poll(() => asked(network, mark, /^POST \S+\/execution\/reset$/).filter((entry) => entry.status).length, { timeout: 70000 }).toBe(1);
  await viewer.untilStatus("live", 20000);
  await note("reset", mark);
  findings.errors = viewer.errors().map((message) => message.text);
  const refused = network.filter((entry) => (entry.status ?? 0) >= 400);
  findings.refused = refused.map((entry) => `${entry.method} ${entry.path} ${entry.status} ${entry.reason ?? ""} ${entry.detail ?? ""}`);
  keepFindings("3-inner", browserName, findings, network, from, ids);
  expect(refused).toEqual([]);
  expect(viewer.errors()).toEqual([]);
  expect(findings.backspace.pageStayed, "Backspace on the canvas leaves the page where it is").toBe(true);
});
