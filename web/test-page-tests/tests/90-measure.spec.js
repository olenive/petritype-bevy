// The measurements for the report, run by `just page-measure`, not by
// `just page-test`. Each writes measurements/<name>-<engine>.json. These
// are loopback numbers: no network delay, the stand-in on the same machine.

const { instrument } = require("../lib/instrument.js");
const { keep } = require("../lib/results.js");
const { startStandIn } = require("../lib/stand-in.js");
const { expect, inPage, test, until, Viewer, wait } = require("../lib/fixtures.js");

const VIEWPORT = { width: 1280, height: 800 };

/** A fresh context, its cache empty, signed in, the page opened: `{ context, page, viewer }`. */
async function openViewer(browser, standIn, extra = {}) {
  const context = await browser.newContext({ viewport: VIEWPORT });
  const page = await context.newPage();
  const messages = [];
  const network = [];
  page.on("console", (message) => messages.push({ type: message.type(), text: message.text() }));
  page.on("pageerror", (error) => messages.push({ type: "pageerror", text: String(error) }));
  page.on("crash", () => messages.push({ type: "crash", text: "the page crashed" }));
  page.on("request", (request) => network.push({ at: Date.now(), method: request.method(), path: new URL(request.url()).pathname }));
  await page.addInitScript(instrument, {});
  const viewer = new Viewer(page, standIn, messages, network);
  await viewer.signIn();
  await viewer.open(extra);
  return { context, page, viewer };
}

/** The first-net mark and what led to it, in ms since navigation. */
async function timings(page) {
  await inPage(page, () => performance.getEntriesByName("viewer:first-net")[0], undefined, 90000, "the first net");
  return page.evaluate(() => {
    const wasm = performance.getEntriesByType("resource").find((entry) => entry.name.endsWith("browser_bg.wasm"));
    const glue = performance.getEntriesByType("resource").find((entry) => entry.name.endsWith("browser.js"));
    const navigation = performance.getEntriesByType("navigation")[0];
    return {
      firstNet: performance.getEntriesByName("viewer:first-net")[0].startTime,
      appStart: performance.getEntriesByName("viewer:start")[0]?.startTime ?? null,
      domContentLoaded: navigation?.domContentLoadedEventEnd ?? null,
      wasmFetched: wasm?.responseEnd ?? null,
      wasmTransferBytes: wasm?.transferSize ?? null,
      glueTransferBytes: glue?.transferSize ?? null,
    };
  });
}

/** The JavaScript heap where the engine gives it: Chromium's `performance.memory` and CDP's heap usage. */
async function heap(page, browserName) {
  if (browserName !== "chromium") {
    return null;
  }
  const cdp = await page.context().newCDPSession(page);
  const usage = await cdp.send("Runtime.getHeapUsage");
  const memory = await page.evaluate(() => ({
    usedJSHeapSize: performance.memory.usedJSHeapSize,
    totalJSHeapSize: performance.memory.totalJSHeapSize,
  }));
  await cdp.detach();
  return { ...memory, cdpUsed: usage.usedSize, cdpTotal: usage.totalSize };
}

const median = (values) => {
  const sorted = [...values].sort((a, b) => a - b);
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2 ? sorted[middle] : (sorted[middle - 1] + sorted[middle]) / 2;
};
const range = (values) => [Math.min(...values), Math.max(...values)];

/**
 * The page opened in a browser with a profile of its own on disk, as a
 * person's browser has: Playwright's ordinary contexts keep their cache in
 * memory, too small for the 28 MB module, so a reload there fetches it
 * again. `{ context, page }`, signed in.
 */
async function openPersistent(browserType, profile, options, standIn) {
  const context = await browserType.launchPersistentContext(profile, { ...options, viewport: VIEWPORT });
  const page = context.pages()[0] ?? (await context.newPage());
  await page.addInitScript(instrument, {});
  const viewer = new Viewer(page, standIn, [], []);
  await viewer.signIn();
  await page.goto(standIn.pageUrl);
  return { context, page };
}

test("@measure time from navigation to the first drawn net, cold and warm", async ({
  playwright,
  channel,
  launchOptions,
  standIn,
  browserName,
}, testInfo) => {
  test.setTimeout(900000);
  const browserType = playwright[browserName];
  const options = { headless: true, ...(channel ? { channel } : {}), ...launchOptions };
  const runs = [];
  for (let run = 0; run < 7; run++) {
    // A fresh profile: nothing cached. Then a reload of the same tab, and
    // a new browser on the same profile, as a visit the next day.
    const profile = testInfo.outputPath(`profile-${run}`);
    let { context, page } = await openPersistent(browserType, profile, options, standIn);
    const cold = await timings(page);
    await wait(1000);
    await page.reload();
    const reload = await timings(page);
    await context.close();
    ({ context, page } = await openPersistent(browserType, profile, options, standIn));
    const returning = await timings(page);
    await context.close();
    runs.push({ cold, reload, returning });
  }
  const summary = (pick) => {
    const values = runs.map(pick).filter((value) => value !== null && value !== undefined);
    return values.length ? { median: median(values), range: range(values), values } : null;
  };
  keep("time", browserName, {
    persistent: true,
    cold: summary((run) => run.cold.firstNet),
    reload: summary((run) => run.reload.firstNet),
    returning: summary((run) => run.returning?.firstNet),
    coldAppStart: summary((run) => run.cold.appStart),
    reloadAppStart: summary((run) => run.reload.appStart),
    returningAppStart: summary((run) => run.returning?.appStart),
    coldWasmFetched: summary((run) => run.cold.wasmFetched),
    reloadWasmTransfer: summary((run) => run.reload.wasmTransferBytes),
    returningWasmTransfer: summary((run) => run.returning?.wasmTransferBytes),
    runs,
  });
});

test("@measure memory with post-office, and with the traffic light running two minutes", async ({
  browser,
  browserName,
}) => {
  test.setTimeout(600000);
  const samples = {};
  const postOffice = await startStandIn({});
  try {
    const { context, page, viewer } = await openViewer(browser, postOffice);
    await viewer.firstNet();
    await wait(10000);
    samples.postOffice = { wasmBytes: (await viewer.testPage()).memoryBytes, heap: await heap(page, browserName) };
    await context.close();
  } finally {
    await postOffice.stop();
  }
  // The traffic light at a 20 ms pace: some 50 firings a second.
  const traffic = await startStandIn({ net: "traffic-light", paceMs: 20 });
  try {
    const { context, page, viewer } = await openViewer(browser, traffic);
    await viewer.firstNet();
    await wait(2000);
    const series = [];
    const sample = async (at) =>
      series.push({
        at,
        wasmBytes: (await viewer.testPage()).memoryBytes,
        heap: await heap(page, browserName),
        facts: await viewer.facts(),
        seq: (await traffic.streams()).seq,
      });
    await sample(0);
    await traffic.api("POST", "/execution/start");
    for (const at of [30, 60, 90, 120]) {
      await wait(30000);
      await sample(at);
    }
    await traffic.api("POST", "/execution/stop");
    samples.trafficLight = series;
    samples.errors = viewer.errors();
    await context.close();
  } finally {
    await traffic.stop();
  }
  keep("memory", browserName, samples);
});

/** Main-thread and process time over `seconds` with `page` as it is: CDP's metrics where the engine has them. */
async function busy(browser, page, viewer, browserName, seconds) {
  const cdp = browserName === "chromium" ? await page.context().newCDPSession(page) : null;
  const system = browserName === "chromium" ? await browser.newBrowserCDPSession() : null;
  const metrics = async () => {
    if (!cdp) return null;
    const { metrics } = await cdp.send("Performance.getMetrics");
    return Object.fromEntries(metrics.map(({ name, value }) => [name, value]));
  };
  const processes = async () => {
    if (!system) return null;
    const { processInfo } = await system.send("SystemInfo.getProcessInfo");
    const byType = {};
    for (const { type, cpuTime } of processInfo) byType[type] = (byType[type] ?? 0) + cpuTime;
    return byType;
  };
  if (cdp) await cdp.send("Performance.enable", { timeDomain: "threadTicks" });
  await page.evaluate(() => window.__testPage.resetFrames());
  const framesBefore = viewer ? (await viewer.facts()).frames : 0;
  const [m0, p0, t0] = [await metrics(), await processes(), Date.now()];
  await wait(seconds * 1000);
  const [m1, p1, t1] = [await metrics(), await processes(), Date.now()];
  const testPage = await page.evaluate(() => ({ frames: window.__testPage.frames, frameTime: window.__testPage.frameTime, longest: window.__testPage.longestFrame }));
  const framesAfter = viewer ? (await viewer.facts()).frames : 0;
  const elapsed = (t1 - t0) / 1000;
  const delta = (name) => (m0 && m1 ? m1[name] - m0[name] : null);
  const result = {
    seconds: elapsed,
    animationFrames: testPage.frames,
    animationFramesPerSecond: testPage.frames / elapsed,
    appFramesPerSecond: viewer ? (framesAfter - framesBefore) / elapsed : null,
    frameCallbackMsPerSecond: testPage.frameTime / elapsed,
    longestFrameCallbackMs: testPage.longest,
    taskSecondsPerSecond: delta("TaskDuration") === null ? null : delta("TaskDuration") / elapsed,
    scriptSecondsPerSecond: delta("ScriptDuration") === null ? null : delta("ScriptDuration") / elapsed,
    processCpuSecondsPerSecond: p0 && p1 ? Object.fromEntries(Object.keys(p1).map((type) => [type, (p1[type] - (p0[type] ?? 0)) / elapsed])) : null,
  };
  if (cdp) await cdp.detach();
  if (system) await system.detach();
  return result;
}

test("@measure processor use over thirty seconds: an idle net, a stopped viewer, and a page with no viewer", async ({
  browser,
  standIn,
  browserName,
}) => {
  test.setTimeout(300000);
  const { context, page, viewer } = await openViewer(browser, standIn);
  await viewer.firstNet();
  await wait(5000);
  const renderer = await page.evaluate(() => {
    const gl = document.createElement("canvas").getContext("webgl2");
    const info = gl?.getExtension("WEBGL_debug_renderer_info");
    return info ? gl.getParameter(info.UNMASKED_RENDERER_WEBGL) : gl?.getParameter(gl.RENDERER) ?? null;
  });
  const idle = await busy(browser, page, viewer, browserName, 30);
  await viewer.call("stop");
  await wait(2000);
  const stopped = await busy(browser, page, viewer, browserName, 30);
  await page.goto(`${standIn.pageOrigin}/breach.html`);
  await wait(2000);
  const blank = await busy(browser, page, null, browserName, 30);
  keep("idle", browserName, { renderer, idle, stopped, blank });
  await context.close();
});

/**
 * Steps the net from the page with its cookie, as a second client would,
 * and times the moment the viewer has applied the step's version: from the
 * step's request and from its answer, in ms. First it waits, up to 15 s,
 * for the viewer to draw no more than five frames a second, so that the
 * step meets a viewer that is not drawing every frame, where it does; the
 * frames drawn in the second before are kept. The viewer's facts are read
 * between the page's tasks on a message channel, so a frame run outside an
 * animation frame is seen as soon as one inside it.
 */
async function stepToFrame(page, standIn) {
  return page.evaluate(
    async ({ api, net }) => {
      const facts = () => JSON.parse(window.testPageViewer.facts());
      let framesBefore = null;
      for (let tries = 0; tries < 15; tries++) {
        const first = facts().frames;
        await new Promise((resolve) => setTimeout(resolve, 1000));
        framesBefore = facts().frames - first;
        if (framesBefore <= 5) {
          break;
        }
      }
      const channel = new MessageChannel();
      const tick = () =>
        new Promise((resolve) => {
          channel.port1.onmessage = resolve;
          channel.port2.postMessage(0);
        });
      const asked = performance.now();
      const answer = await fetch(`${api}/api/nets/${net}/execution/step`, { method: "POST", credentials: "include" });
      const answered = performance.now();
      const body = await answer.json();
      const version = body.marking_version;
      const deadline = performance.now() + 10000;
      let shown = null;
      while (performance.now() < deadline) {
        if (facts().marking_version >= version) {
          shown = performance.now();
          break;
        }
        await tick();
      }
      channel.port1.close();
      return {
        status: answer.status,
        framesBefore,
        version,
        fromAsk: shown === null ? null : shown - asked,
        fromAnswer: shown === null ? null : shown - answered,
      };
    },
    { api: standIn.apiOrigin, net: standIn.netId },
  );
}

test("@measure the time from a Step on the stand-in to the frame that shows it", async ({ browser, browserName }) => {
  test.setTimeout(300000);
  // The traffic light unpaced, so that a step is answered at once and never
  // runs the net dry.
  const standIn = await startStandIn({ net: "traffic-light", paceMs: 0 });
  try {
    const { context, page, viewer } = await openViewer(browser, standIn);
    await viewer.firstNet();
    await viewer.untilStatus("live");
    await wait(3000);
    const samples = [];
    for (let round = 0; round < 15; round++) {
      samples.push(await stepToFrame(page, standIn));
    }
    const fps = await page.evaluate(async () => {
      window.__testPage.resetFrames();
      const start = performance.now();
      await new Promise((resolve) => setTimeout(resolve, 2000));
      return (window.__testPage.frames * 1000) / (performance.now() - start);
    });
    const shown = samples.filter((sample) => sample.fromAsk !== null);
    const pick = (name) => shown.map((sample) => sample[name]);
    keep("step-to-frame", browserName, {
      samples,
      fromAsk: shown.length ? { median: median(pick("fromAsk")), range: range(pick("fromAsk")) } : null,
      fromAnswer: shown.length ? { median: median(pick("fromAnswer")), range: range(pick("fromAnswer")) } : null,
      animationFramesPerSecondAfterTheLastStep: fps,
      errors: viewer.errors(),
    });
    await context.close();
    expect(shown.length, "every step was shown").toBe(samples.length);
  } finally {
    await standIn.stop();
  }
});

/** One hidden spell with the net unpaced: the net runs only while the page is hidden. */
async function hiddenSpell(browser, browserName, streamWhileHidden, seconds) {
  const standIn = await startStandIn({ net: "traffic-light", paceMs: 0 });
  try {
    const { context, page, viewer } = await openViewer(browser, standIn, streamWhileHidden ? { stream_hidden: "1" } : {});
    await viewer.firstNet();
    await viewer.untilStatus("live");
    await wait(2000);
    const before = { wasmBytes: (await viewer.testPage()).memoryBytes, heap: await heap(page, browserName), seq: (await standIn.streams()).seq };
    const netMark = viewer.netMark();
    // A page that crashes is a finding: when, and what it had read by then.
    let crashedAt = null;
    page.on("crash", () => (crashedAt ??= Date.now()));
    await viewer.emulateHidden(true, { holdFrames: true });
    const hiddenAt = Date.now();
    await wait(500);
    await standIn.api("POST", "/execution/start");
    const middle = [];
    for (let at = 15; at <= seconds; at += 15) {
      await wait(15000);
      middle.push({
        at,
        wasmBytes: await page.evaluate(() => window.__testPage.memoryBytes()).catch(() => null),
        open: (await standIn.streams()).open,
        seq: (await standIn.streams()).seq,
      });
    }
    await standIn.api("POST", "/execution/stop");
    const stoppedState = await standIn.state();
    const streams = await standIn.streams();
    const hiddenEvents = streams.seq - before.seq;
    if (crashedAt !== null) {
      const result = {
        streamWhileHidden,
        hiddenSeconds: seconds,
        firings: stoppedState.marking_version,
        hiddenEvents,
        streamsWhileHidden: middle,
        before,
        crashedAfterSeconds: (crashedAt - hiddenAt) / 1000,
        messages: viewer.messages.filter((message) => message.type !== "log").slice(0, 20),
      };
      await context.close().catch(() => {});
      return result;
    }
    await page.evaluate(() => window.__testPage.resetFrames());
    const shownAt = Date.now();
    await viewer.emulateHidden(false);
    const live = await until(async () => (await viewer.status().catch(() => "gone")) === "live", 120000);
    const liveMs = Date.now() - shownAt;
    const caughtUp = await until(
      async () => ((await viewer.facts().catch(() => null))?.marking_version ?? -1) >= stoppedState.marking_version,
      180000,
    );
    const caughtUpMs = Date.now() - shownAt;
    await wait(1000);
    const after = {
      wasmBytes: (await viewer.testPage().catch(() => ({}))).memoryBytes ?? null,
      heap: await heap(page, browserName).catch(() => null),
      frames: await page.evaluate(() => ({ frames: window.__testPage.frames, longest: window.__testPage.longestFrame })).catch(() => null),
    };
    const stateFetches = viewer.network.slice(netMark).filter((request) => /\/execution\/state$/.test(request.path)).length;
    const result = {
      streamWhileHidden,
      hiddenSeconds: seconds,
      firings: stoppedState.marking_version,
      hiddenEvents,
      streamsWhileHidden: middle,
      before,
      after,
      live,
      liveMs,
      caughtUp,
      caughtUpMs,
      stateFetches,
      messages: viewer.messages.filter((message) => message.type !== "log").slice(0, 20),
    };
    await context.close().catch(() => {});
    return result;
  } finally {
    await standIn.stop();
  }
}

test("@measure a hidden page with the net unpaced: the stream closed, and the stream kept open", async ({
  browser,
  browserName,
}) => {
  test.setTimeout(900000);
  const seconds = Number(process.env.PAGE_HIDDEN_SECONDS ?? 60);
  const closing = await hiddenSpell(browser, browserName, false, seconds);
  keep("hidden-burst-closing", browserName, closing);
  const streaming = await hiddenSpell(browser, browserName, true, seconds);
  keep("hidden-burst-streaming", browserName, streaming);
  expect(closing.live).toBe(true);
});
