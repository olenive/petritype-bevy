// The tests' fixtures: a stand-in of the test's own, a page instrumented
// before its scripts run, and `viewer`, the page's viewer as the tests
// drive and read it.

const { test: base, expect } = require("@playwright/test");
const { instrument } = require("./instrument.js");
const { startStandIn } = require("./stand-in.js");


/** Waits `ms`. */
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Polls `test` every 50 ms until it holds or `ms` pass: whether it held. */
async function until(test, ms) {
  const deadline = Date.now() + ms;
  for (;;) {
    if (await test()) {
      return true;
    }
    if (Date.now() >= deadline) {
      return false;
    }
    await wait(50);
  }
}

/**
 * Polls `fn` in the page every 50 ms until it returns something truthy, and
 * resolves to that, or fails after `ms`. Playwright's own `waitForFunction`
 * evaluates its predicate as a string inside the page, which the page's
 * policy refuses (no `unsafe-eval`); `page.evaluate` is not governed by it.
 */
async function inPage(page, fn, arg, ms = 60000, what = "the page") {
  const deadline = Date.now() + ms;
  for (;;) {
    const value = await page.evaluate(fn, arg).catch(() => undefined);
    if (value) {
      return value;
    }
    if (Date.now() >= deadline) {
      throw new Error(`${what} did not come within ${ms} ms`);
    }
    await wait(50);
  }
}

/** Waits for the page's program to export the glue as `window.testPageViewer`. */
async function programReady(page, ms = 60000) {
  await inPage(page, () => window.testPageViewer !== undefined, undefined, ms, "window.testPageViewer");
}

/** The page's viewer, as the tests drive and read it. */
class Viewer {
  constructor(page, standIn, messages, network) {
    this.page = page;
    this.standIn = standIn;
    this.messages = messages;
    this.network = network;
  }

  /** A mark in the page's requests, for `requested`. */
  netMark() {
    return this.network.length;
  }

  /**
   * The page's own requests after `mark` whose `METHOD /path` matches
   * `pattern`: `{ at, method, path, status, answeredAt, failure }`, the
   * status and the time of the answer once answered.
   */
  requested(mark, pattern) {
    return this.network
      .slice(mark)
      .filter((request) => pattern.test(`${request.method} ${request.path}`));
  }

  /** Sets the session cookie in the page's browser context, as `/sign-in` does. */
  async signIn(standIn = this.standIn) {
    const answer = await this.page
      .context()
      .request.get(`${standIn.apiOrigin}/sign-in`, { maxRedirects: 0 });
    expect(answer.status()).toBe(303);
  }

  /** Opens the page, with more query parameters, and waits for its program. */
  async open(extra = {}, standIn = this.standIn) {
    await this.page.goto(standIn.pageUrlWith(extra));
    await programReady(this.page);
  }

  /** Waits for `viewer:first-net`: the moment in ms since navigation. */
  async firstNet(timeout = 60000) {
    return inPage(
      this.page,
      () => performance.getEntriesByName("viewer:first-net")[0]?.startTime,
      undefined,
      timeout,
      "viewer:first-net",
    );
  }

  /** Signs in, opens the page and waits for the first net. */
  async live(extra = {}) {
    await this.signIn();
    await this.open(extra);
    await this.firstNet();
    await this.untilStatus("live");
  }

  /** `facts()`: status, marking_version, generation, running, places, frames, theme, read_only. */
  async facts() {
    return this.page.evaluate(() => JSON.parse(window.testPageViewer.facts()));
  }

  async status() {
    return this.page.evaluate(() => window.testPageViewer?.status() ?? "no viewer");
  }

  /**
   * `start(options)` with the stand-in's net on `#viewer`, and `extra`
   * options over them: what it said, or `{ threw }` with the error's
   * message.
   */
  async start(extra = {}) {
    const options = { canvas: "#viewer", apiOrigin: this.standIn.apiOrigin, netId: this.standIn.netId, ...extra };
    return this.page.evaluate((options) => {
      try {
        return window.testPageViewer.start(options);
      } catch (error) {
        return { threw: String(error?.message ?? error) };
      }
    }, options);
  }

  /** `shutdown()`, awaited: resolves once the app has ended. */
  async shutdown() {
    return this.page.evaluate(() => window.testPageViewer.shutdown());
  }

  /**
   * The status texts the canvas's `petritype-status` events carried since
   * the page loaded, in order (see `instrument.js`).
   */
  async announced() {
    return this.page.evaluate(() => window.__testPage.statuses.slice());
  }

  /** Waits until the status is `status` (or matches it), failing after `ms`. */
  async untilStatus(status, ms = 15000) {
    const matches = (text) => (status instanceof RegExp ? status.test(text) : text === status);
    const held = await until(async () => matches(await this.status()), ms);
    expect(held, `the viewer to be ${status}, and it is ${await this.status()}`).toBe(true);
  }

  /** Calls one of the glue's exports. */
  async call(name, ...args) {
    return this.page.evaluate(([name, args]) => window.testPageViewer[name](...args), [name, args]);
  }

  /** What the init script kept: frames, memory, violations. */
  async testPage() {
    return this.page.evaluate(() => ({
      violations: window.__testPage.violations,
      frames: window.__testPage.frames,
      frameTime: window.__testPage.frameTime,
      longestFrame: window.__testPage.longestFrame,
      memoryBytes: window.__testPage.memoryBytes(),
      heldFrames: window.__testPage.held.length,
    }));
  }

  /** The keyboard's focus on the canvas, where the viewer reads its keys. */
  async focusCanvas() {
    await this.page.evaluate(() => document.getElementById("viewer").focus());
  }

  /** Hides or shows the page, emulated (see `instrument.js`). */
  async emulateHidden(hidden, options = {}) {
    await this.page.evaluate(
      ([hidden, options]) => window.__testPage.emulateHidden(hidden, options),
      [hidden, options],
    );
  }

  /**
   * The console's errors, page errors, and Bevy's own ERROR lines, which it
   * logs with `console.log` and `%c` styling.
   */
  errors() {
    return this.messages.filter(
      (message) =>
        message.type === "error" ||
        message.type === "pageerror" ||
        /\bERROR\b/.test(message.text.replace(/%c/g, " ")),
    );
  }

  /** The console's warnings and Bevy's own WARN lines. */
  warnings() {
    return this.messages.filter(
      (message) => message.type === "warning" || /\bWARN\b/.test(message.text.replace(/%c/g, " ")),
    );
  }
}

const test = base.extend({
  /** The stand-in's flags for this test: see `startStandIn`. */
  standInOptions: [{}, { option: true }],
  /** What the init script does beyond watching: `{ noWebgl2 }`. */
  instrumentSettings: [{}, { option: true }],

  standIn: async ({ standInOptions }, use, testInfo) => {
    const standIn = await startStandIn(standInOptions);
    try {
      await use(standIn);
    } finally {
      await standIn.stop();
      await testInfo.attach("stand-in.log", {
        body: standIn.lines.map((line) => line.text).join("\n"),
        contentType: "text/plain",
      });
    }
  },

  messages: async ({}, use) => {
    await use([]);
  },

  network: async ({}, use) => {
    await use([]);
  },

  page: async ({ page, messages, network, instrumentSettings }, use, testInfo) => {
    const entries = new Map();
    page.on("request", (request) => {
      const url = new URL(request.url());
      const entry = { at: Date.now(), method: request.method(), path: url.pathname, url: request.url() };
      entries.set(request, entry);
      network.push(entry);
    });
    page.on("response", (response) => {
      const entry = entries.get(response.request());
      if (entry) {
        entry.status = response.status();
        entry.answeredAt = Date.now();
      }
    });
    page.on("requestfailed", (request) => {
      const entry = entries.get(request);
      if (entry) entry.failure = request.failure()?.errorText ?? "failed";
    });
    page.on("console", (message) => messages.push({ type: message.type(), text: message.text() }));
    page.on("pageerror", (error) =>
      messages.push({ type: "pageerror", text: String(error?.stack ?? error) }),
    );
    await page.addInitScript(instrument, instrumentSettings);
    try {
      await use(page);
    } finally {
      await testInfo.attach("console.log", {
        body: messages.map((message) => `[${message.type}] ${message.text}`).join("\n"),
        contentType: "text/plain",
      });
    }
  },

  viewer: async ({ page, standIn, messages, network }, use) => {
    await use(new Viewer(page, standIn, messages, network));
  },
});

module.exports = { expect, wait, until, inPage, programReady, Viewer, test };
