// 13: the canvas leaves the document and comes back, as a single-page app
// that keeps one canvas for the life of the document does with it: stopped
// and taken out, or parked under a hidden parent, then put under another
// parent and started; taken out at once after a shutdown not waited for;
// taken out while the viewer runs, with no stop, and put back. The promise
// these keep is web/EMBEDDING.md's "When the canvas leaves the document".

const { keep } = require("../lib/results.js");
const { expect, test, until, wait } = require("../lib/fixtures.js");

/** How long the canvas stays out of the document, or parked. */
const OUT_MS = 3000;
/** The size of the second frame, unlike the page's own. */
const SECOND = [640, 320];

/**
 * The canvas as it is now: whether it is in the document, its parent's id,
 * its CSS box, its pixels and the page's pixel ratio. The canvas is the one
 * the test kept in `window.__kept`, or the page's `#viewer`.
 */
async function canvasNow(page) {
  return page.evaluate(() => {
    const canvas = window.__kept ?? document.getElementById("viewer");
    const box = canvas.getBoundingClientRect();
    return {
      inDocument: canvas.isConnected,
      parent: canvas.parentElement?.id ?? null,
      css: [Math.round(box.width), Math.round(box.height)],
      pixels: [canvas.width, canvas.height],
      ratio: window.devicePixelRatio,
    };
  });
}

/** Whether the canvas draws at its CSS box's size, times the pixel ratio. */
function drawsAtItsSize(seen) {
  return (
    seen.css[0] > 0 &&
    seen.pixels[0] === Math.round(seen.css[0] * seen.ratio) &&
    seen.pixels[1] === Math.round(seen.css[1] * seen.ratio)
  );
}

/** Waits until the canvas, in the document again, draws at `css`: what it then is. */
async function untilSized(page, css) {
  let seen;
  const held = await until(async () => {
    seen = await canvasNow(page);
    return seen.inDocument && seen.css[0] === css[0] && seen.css[1] === css[1] && drawsAtItsSize(seen);
  }, 10000);
  expect(held, `the canvas at ${css.join(" by ")}, and it is ${JSON.stringify(seen)}`).toBe(true);
  return seen;
}

/** Waits until the canvas, out of the document or parked, draws at 1 by 1 pixels: what it then is. */
async function untilUnsized(page) {
  let seen;
  const held = await until(async () => {
    seen = await canvasNow(page);
    return seen.pixels[0] === 1 && seen.pixels[1] === 1;
  }, 10000);
  expect(held, `the canvas at 1 by 1 pixels, and it is ${JSON.stringify(seen)}`).toBe(true);
  return seen;
}

/** A second frame of another size, at the page's end: the parent the canvas moves to. */
async function secondFrame(page) {
  await page.evaluate(([width, height]) => {
    const frame = document.createElement("div");
    frame.id = "second-frame";
    frame.style.cssText = `width: ${width}px; height: ${height}px; overflow: hidden`;
    document.body.append(frame);
    frame.append(window.__kept);
  }, SECOND);
}

/** A step by the key, with the focus on the canvas: whether the net shown moved on. */
async function aStepShows(viewer, page) {
  const before = (await viewer.facts()).marking_version;
  await viewer.focusCanvas();
  await page.keyboard.press("ArrowRight");
  return until(async () => (await viewer.facts()).marking_version > before, 10000);
}

/** The open event streams stay at `count` for `ms`, checked every 250 ms: whether they did. */
async function streamsStay(standIn, count, ms) {
  const deadline = Date.now() + ms;
  while (Date.now() < deadline) {
    if ((await standIn.streams()).open !== count) {
      return false;
    }
    await wait(250);
  }
  return true;
}

test("13. stopped, taken out of the document, put under another parent of another size and started: live at that size", async ({
  page,
  viewer,
  standIn,
  browserName,
}) => {
  await viewer.live();
  const live = await canvasNow(page);
  expect(drawsAtItsSize(live)).toBe(true);

  // A listener on the canvas itself, and the stop and the removal in one
  // go: the status the stop brings comes at the next frame, with the canvas
  // out of the document.
  await page.evaluate(() => {
    window.__kept = document.getElementById("viewer");
    window.__heard = [];
    window.__kept.addEventListener("petritype-status", (event) => window.__heard.push(event.detail.status));
    window.testPageViewer.stop();
    window.__kept.remove();
  });
  const closedIn = await until(async () => (await standIn.streams()).open === 0, 3000);
  expect(closedIn, "the stream closed after the stop").toBe(true);
  const out = await untilUnsized(page);
  expect(out.inDocument).toBe(false);
  expect(out.css).toEqual([0, 0]);
  expect(await streamsStay(standIn, 0, OUT_MS), "no stream open while the canvas was out").toBe(true);
  expect(await viewer.status()).toBe("closed: the page stopped the viewer");

  await secondFrame(page);
  const said = await viewer.start();
  expect(said).toBe("syncing");
  await viewer.untilStatus("live");
  const moved = await untilSized(page, SECOND);
  expect(moved.parent).toBe("second-frame");
  expect((await standIn.streams()).open).toBe(1);
  expect(await aStepShows(viewer, page), "a step shows on the moved canvas").toBe(true);

  // The canvas's own listener heard every status, the one the stop brought
  // while it was out among them; a listener on the document did not hear
  // that one.
  const heard = await page.evaluate(() => window.__heard.slice());
  expect(heard.slice(0, 3)).toEqual(["closed: the page stopped the viewer", "syncing", "live"]);
  const announced = await viewer.announced();
  expect(announced).not.toContain("closed: the page stopped the viewer");
  keep("canvas-moved", browserName, { live, out, moved, said, heard, announced });
  expect(viewer.errors()).toEqual([]);
});

test("13. stopped and parked under a parent with display none, then put under another parent and started: live at that size", async ({
  page,
  viewer,
  standIn,
  browserName,
}) => {
  await viewer.live();
  await viewer.call("stop");
  await page.evaluate(() => {
    window.__kept = document.getElementById("viewer");
    const attic = document.createElement("div");
    attic.id = "attic";
    attic.style.display = "none";
    document.body.append(attic);
    attic.append(window.__kept);
  });
  expect(await until(async () => (await standIn.streams()).open === 0, 3000)).toBe(true);
  const parked = await untilUnsized(page);
  expect(parked.inDocument).toBe(true);
  expect(parked.parent).toBe("attic");
  expect(parked.css).toEqual([0, 0]);
  expect(await streamsStay(standIn, 0, OUT_MS), "no stream open while the canvas was parked").toBe(true);

  await secondFrame(page);
  expect(await viewer.start()).toBe("syncing");
  await viewer.untilStatus("live");
  const shown = await untilSized(page, SECOND);
  expect(shown.parent).toBe("second-frame");
  expect(await aStepShows(viewer, page), "a step shows on the moved canvas").toBe(true);
  keep("canvas-parked", browserName, { parked, shown });
  expect(viewer.errors()).toEqual([]);
});

test("13. a shutdown not waited for and the canvas removed at once: the promise resolves, and a start on a new canvas goes live", async ({
  page,
  viewer,
  standIn,
  browserName,
}) => {
  await viewer.live();
  await page.evaluate(() => {
    window.__ended = false;
    window.testPageViewer.shutdown().then(() => {
      window.__ended = true;
    });
    document.getElementById("viewer").remove();
  });
  const ended = await until(async () => page.evaluate(() => window.__ended), 10000);
  expect(ended, "the shutdown's promise resolved").toBe(true);
  expect(await viewer.status()).toBe("no app");
  expect(await until(async () => (await standIn.streams()).open === 0, 3000)).toBe(true);

  // A new canvas, under the same selector, where the old one was.
  await page.evaluate(() => {
    const canvas = document.createElement("canvas");
    canvas.id = "viewer";
    document.getElementById("frame").append(canvas);
  });
  expect(await viewer.start()).toBe("syncing");
  await viewer.untilStatus("live", 20000);
  // The frame's box inside its borders.
  const frame = await page.evaluate(() => {
    const frame = document.getElementById("frame");
    return [frame.clientWidth, frame.clientHeight];
  });
  const fresh = await untilSized(page, frame);
  expect(fresh.parent).toBe("frame");
  expect((await standIn.streams()).open).toBe(1);
  expect(await aStepShows(viewer, page), "a step shows on the new canvas").toBe(true);
  keep("canvas-shutdown-removed", browserName, { fresh });
  expect(viewer.errors()).toEqual([]);
});

test("13. taken out of the document while live, with no stop, then put back: still live, and at its size again", async ({
  page,
  viewer,
  standIn,
  browserName,
}) => {
  await viewer.live();
  const before = await canvasNow(page);
  await page.evaluate(() => {
    window.__kept = document.getElementById("viewer");
    window.__kept.remove();
  });
  const out = await untilUnsized(page);
  expect(out.inDocument).toBe(false);
  expect(out.css).toEqual([0, 0]);
  // Nothing stops: the viewer is live, its stream open.
  expect(await streamsStay(standIn, 1, OUT_MS), "the stream stayed open").toBe(true);
  expect(await viewer.status()).toBe("live");

  await page.evaluate(() => document.getElementById("frame").append(window.__kept));
  const back = await untilSized(page, before.css);
  expect(back.parent).toBe("frame");
  expect(await viewer.status()).toBe("live");
  expect(await aStepShows(viewer, page), "a step shows on the canvas put back").toBe(true);
  keep("canvas-removed-live", browserName, { before, out, back });
  expect(viewer.errors()).toEqual([]);
});
