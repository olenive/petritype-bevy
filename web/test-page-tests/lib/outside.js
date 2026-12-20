// The run against a petritype-server outside the stand-in (`tests-outside/`,
// `just page-outside`): what it is told by environment variables, the
// account read from a file, the test page served alone for that server,
// the sign-in through the server's own sign-in page, and the page's
// requests as the log keeps them.
//
// Nothing here writes a secret anywhere: the account's email and password
// are read from their file into memory and typed into the sign-in page,
// the session the browser then holds is passed to the tests' browser
// contexts in memory, and the request log keeps a request's method, its
// path, the names of its query parameters, the names of its body's fields
// and its status, with the `reason` and `detail` of a refusal; never a
// header, a query value or a body.

const { spawn } = require("node:child_process");
const { mkdirSync, readFileSync, writeFileSync } = require("node:fs");
const path = require("node:path");
const { test: base, expect } = require("@playwright/test");
const { instrument } = require("./instrument.js");
const { Viewer, until, wait, inPage } = require("./fixtures.js");
const { repo, binary, bundle } = require("./stand-in.js");
const { readDrawing } = require("./drawing.js");

/** What the run is told, from the environment. */
const settings = {
  /** The server's API origin, for example `http://localhost:8010`. */
  api: (process.env.PETRITYPE_OUTSIDE_API ?? "").replace(/\/$/, ""),
  /** The server's own sign-in page, for example `http://localhost:5173/login`. */
  login: process.env.PETRITYPE_OUTSIDE_LOGIN ?? "",
  /** A file holding the account's email and password. */
  account: process.env.PETRITYPE_OUTSIDE_ACCOUNT ?? "",
  /** A net loaded on the server, stopped; one with subnet places shows the most. */
  net: process.env.PETRITYPE_OUTSIDE_NET ?? "",
  /** A net whose step outlasts the server's bound, or empty to skip that test. */
  slowNet: process.env.PETRITYPE_OUTSIDE_SLOW_NET ?? "",
  /**
   * A Rust net that answers nothing while a transition function runs
   * within a call (`07-silent`), or empty to skip those tests.
   */
  silentNet: process.env.PETRITYPE_OUTSIDE_SILENT_NET ?? "",
  /**
   * A net with keys, controls, a subnet place and a place holding more
   * tokens than a state lists (`08-rich`), or empty to skip those tests.
   */
  richNet: process.env.PETRITYPE_OUTSIDE_RICH_NET ?? "",
  /** The page's port, one the server allows as an origin. */
  pagePort: Number(process.env.PETRITYPE_OUTSIDE_PAGE_PORT ?? 8770),
  /**
   * Where the canvas's screenshots go: beside Playwright's own output, which
   * it empties at the start of every run, so that one engine's run keeps
   * another's.
   */
  shots: path.resolve(process.env.PETRITYPE_OUTSIDE_SHOTS ?? path.join(__dirname, "../outside-results/shots")),
  /** Where each test's findings go, one JSON file per test and engine. */
  findings: path.resolve(path.join(__dirname, "../outside-results/findings")),
};

/** The settings a run cannot go without, by the variable that gives each. */
const NEEDED = {
  PETRITYPE_OUTSIDE_API: settings.api,
  PETRITYPE_OUTSIDE_LOGIN: settings.login,
  PETRITYPE_OUTSIDE_ACCOUNT: settings.account,
  PETRITYPE_OUTSIDE_NET: settings.net,
};

/** The names of the needed variables that are not set. */
function missing() {
  return Object.entries(NEEDED)
    .filter(([, value]) => !value)
    .map(([name]) => name);
}

// ----- the account ---------------------------------------------------------------

/** A line's key, when it names the email or the password. */
function keyOf(name) {
  const key = name.trim().toLowerCase();
  if (/^(e-?mail|user(name)?|login|account)$/.test(key)) return "email";
  if (/^(pass(word)?|pwd|pw)$/.test(key)) return "password";
  return null;
}

/**
 * Reads the email and the password from `file`: two lines, the email then
 * the password, or lines of `key: value` or `key=value` whose keys name
 * them (`email`, `password` and the like), blank lines and `#` lines
 * skipped. Throws, saying only the file's shape, when it cannot: the
 * count of lines and the form of each, never their text.
 */
function readAccount(file) {
  const text = readFileSync(file, "utf8");
  const lines = text.split(/\r?\n/).map((line) => line.trim()).filter((line) => line && !line.startsWith("#"));
  const found = {};
  const forms = [];
  for (const line of lines) {
    const keyed = line.match(/^([A-Za-z_-]+)\s*(?::|=)\s*(.*)$/);
    const key = keyed ? keyOf(keyed[1]) : null;
    if (key && keyed[2]) {
      found[key] = keyed[2].replace(/^(["'])(.*)\1$/, "$2");
      forms.push(line.includes("=") && !line.match(/^[A-Za-z_-]+\s*:/) ? "key=value" : "key: value");
    } else {
      forms.push("plain");
    }
  }
  if (!found.email && !found.password && lines.length === 2) {
    [found.email, found.password] = lines;
  }
  if (!found.email || !found.password) {
    throw new Error(
      `the account file could not be read as an email and a password; its shape: ` +
        `${lines.length} line(s), ${forms.join(", ") || "none"}`,
    );
  }
  return { email: found.email, password: found.password };
}

/**
 * Signs in on the server's sign-in page in a context of its own, and
 * resolves to what the browser then holds (its cookies), kept in memory.
 * Nothing of that page is logged, kept or screenshotted.
 */
async function signIn(browser) {
  const account = readAccount(settings.account);
  const context = await browser.newContext();
  try {
    const page = await context.newPage();
    // Once the page's own script has taken the form: before that, a click
    // submits the bare form, whose fields have no names, and nothing signs in.
    await page.goto(settings.login, { waitUntil: "networkidle" });
    await page.getByLabel("Email").fill(account.email);
    await page.getByLabel("Password").fill(account.password);
    await page.getByRole("button", { name: "Sign in", exact: true }).click();
    const left = await until(async () => new URL(page.url()).pathname !== new URL(settings.login).pathname, 15000);
    const cookies = await context.cookies(settings.api);
    if (!left || cookies.length === 0) {
      throw new Error(
        `the sign-in did not take: ${left ? "the page moved on" : "the page stayed on the sign-in page"}, ` +
          `${cookies.length} cookie(s) for the API origin`,
      );
    }
    return await context.storageState();
  } finally {
    await context.close();
  }
}

// ----- the page, served alone ----------------------------------------------------

/**
 * Serves the test page alone for the server, watching `netId`
 * (`test_server --outside-api`), and resolves once it prints the address
 * to open.
 */
async function startPage(netId) {
  const args = [
    "--page",
    path.join(repo, "web/test-page"),
    "--bundle",
    bundle,
    "--page-port",
    String(settings.pagePort),
    "--outside-api",
    settings.api,
    "--net-id",
    netId,
  ];
  const child = spawn(binary, args, { cwd: repo, stdio: ["ignore", "pipe", "pipe"] });
  const lines = [];
  let pending = "";
  const take = (chunk) => {
    pending += chunk;
    let end;
    while ((end = pending.indexOf("\n")) >= 0) {
      lines.push(pending.slice(0, end));
      pending = pending.slice(end + 1);
    }
  };
  child.stdout.setEncoding("utf8").on("data", take);
  child.stderr.setEncoding("utf8").on("data", take);
  const exited = new Promise((resolve) => child.once("exit", resolve));
  const deadline = Date.now() + 20000;
  let pageUrl;
  while (!pageUrl) {
    pageUrl = lines.map((text) => text.match(/^\s+(http:\/\/localhost:\d+\/\?api=\S+)$/)?.[1]).find(Boolean);
    if (child.exitCode !== null || Date.now() > deadline) {
      child.kill("SIGKILL");
      throw new Error(`the page could not be served:\n${lines.join("\n")}`);
    }
    await wait(25);
  }
  return {
    pageUrl,
    apiOrigin: settings.api,
    netId,
    lines,
    pageUrlWith(extra = {}) {
      const address = new URL(pageUrl);
      for (const [key, value] of Object.entries(extra)) {
        address.searchParams.set(key, value);
      }
      return address.toString();
    },
    async stop() {
      if (child.exitCode !== null || child.signalCode !== null) return;
      child.kill("SIGTERM");
      const ended = await Promise.race([exited.then(() => true), wait(3000).then(() => false)]);
      if (!ended) {
        child.kill("SIGKILL");
        await exited;
      }
    },
  };
}

// ----- the requests --------------------------------------------------------------

/** A path with the ids in it named, so that requests group by route. */
function routeOf(pathname, ids) {
  let route = pathname;
  for (const [id, name] of ids) {
    route = route.split(id).join(name);
  }
  return route.replace(/\/tokens\/[^/]+$/, "/tokens/{id}");
}

/**
 * Watches `page`'s requests to the API origin into `network`, as entries
 * `{ at, method, path, query, fields, status, answeredAt, reason, detail,
 * failure, endedAt }`: `query` the names of the query parameters, `fields`
 * the names of a JSON body's fields, the `reason` and `detail` of an
 * answer of 400 or more, and `endedAt` when the body ended or the request
 * failed, an event stream's included. The page's own files are not kept.
 */
function watchRequests(page, network) {
  const entries = new Map();
  page.on("request", (request) => {
    const url = new URL(request.url());
    if (url.origin !== settings.api) {
      return;
    }
    let fields;
    const body = request.postData();
    if (body) {
      try {
        const parsed = JSON.parse(body);
        fields = parsed && typeof parsed === "object" ? Object.keys(parsed) : [];
      } catch {
        fields = ["(not JSON)"];
      }
    }
    const entry = {
      at: Date.now(),
      method: request.method(),
      path: url.pathname,
      query: [...url.searchParams.keys()],
      fields,
    };
    entries.set(request, entry);
    network.push(entry);
  });
  page.on("response", async (response) => {
    const entry = entries.get(response.request());
    if (!entry) return;
    entry.status = response.status();
    entry.answeredAt = Date.now();
    if (entry.status >= 400) {
      try {
        const answer = JSON.parse(await response.text());
        entry.reason = answer?.reason;
        entry.detail = typeof answer?.detail === "string" ? answer.detail.slice(0, 300) : JSON.stringify(answer?.detail)?.slice(0, 300);
      } catch {
        entry.detail = "(no JSON body)";
      }
    }
  });
  page.on("requestfailed", (request) => {
    const entry = entries.get(request);
    if (entry) {
      entry.failure = request.failure()?.errorText ?? "failed";
      entry.endedAt = Date.now();
    }
  });
  page.on("requestfinished", (request) => {
    const entry = entries.get(request);
    if (entry) entry.endedAt = Date.now();
  });
}

/** One line of the log for a request, the ids in its path named by `ids`. */
function requestLine(entry, from, ids = new Map()) {
  const seconds = ((entry.at - from) / 1000).toFixed(2).padStart(7);
  const query = entry.query.length ? `?${entry.query.join("&")}` : "";
  const fields = entry.fields ? ` {${entry.fields.join(", ")}}` : "";
  const answer = entry.status ?? entry.failure ?? "no answer yet";
  const took = entry.answeredAt ? ` in ${entry.answeredAt - entry.at} ms` : "";
  const refusal = entry.reason || entry.detail ? ` reason=${entry.reason ?? "-"} detail=${JSON.stringify(entry.detail ?? "")}` : "";
  const failed = entry.status && entry.failure ? ` (then ${entry.failure})` : "";
  // A long answer, an event stream's: when it ended, if it has.
  const lasted =
    entry.endedAt && entry.answeredAt && entry.endedAt - entry.answeredAt > 500
      ? `, ended at ${((entry.endedAt - from) / 1000).toFixed(2)} s`
      : entry.status && !entry.endedAt && /\/events$/.test(entry.path)
        ? ", still open"
        : "";
  return `${seconds} s  ${entry.method} ${routeOf(entry.path, ids)}${query}${fields} -> ${answer}${took}${refusal}${failed}${lasted}`;
}

/**
 * Writes a test's findings as JSON under `outside-results/findings`,
 * for the report, and prints them with the page's requests since `from`.
 */
function keepFindings(name, engine, findings, network, from, ids) {
  mkdirSync(settings.findings, { recursive: true });
  const file = path.join(settings.findings, `${name}-${engine}.json`);
  const requests = network.map((entry) => requestLine(entry, from, ids));
  writeFileSync(file, `${JSON.stringify({ ...findings, requests }, null, 2)}\n`);
  console.log(`--- ${name} (${engine}): ${network.length} request(s) to the API origin`);
  for (const line of requests) {
    console.log(`  ${line}`);
  }
  for (const [key, value] of Object.entries(findings)) {
    console.log(`  ${key}: ${typeof value === "string" ? value : JSON.stringify(value)}`);
  }
}

/** A screenshot of the canvas alone, under the shots folder. */
async function shootCanvas(page, name) {
  mkdirSync(settings.shots, { recursive: true });
  const file = path.join(settings.shots, `${name}.png`);
  await page.locator("#viewer").screenshot({ path: file });
  return file;
}

/**
 * The canvas as a test points at it: what it shows, read from a
 * screenshot taken with the pointer moved off it, and clicks at a point of
 * that screenshot.
 */
class Canvas {
  constructor(page) {
    this.page = page;
  }

  async box() {
    return this.page.locator("#viewer").boundingBox();
  }

  /** The pointer to the page's header, off the canvas, so nothing is hovered. */
  async away() {
    await this.page.mouse.move(5, 5);
  }

  /** What the canvas shows now (`readDrawing`), the pointer moved away first. */
  async drawing(settle = 600) {
    await this.away();
    await wait(settle);
    return readDrawing(await this.page.locator("#viewer").screenshot());
  }

  /**
   * A click at a point of the canvas's screenshot, as a hand makes it: the
   * pointer moved there first, then pressed and released over a few
   * frames. A press and release sent in the same instant as the move, as
   * `mouse.click` sends them, was now and then not taken as a click, most
   * often just after a screenshot.
   */
  async click(x, y, options = {}) {
    const box = await this.box();
    await this.page.mouse.move(box.x + x, box.y + y);
    await wait(150);
    await this.page.mouse.down(options);
    await wait(80);
    await this.page.mouse.up(options);
  }
}

/** The requests after `mark` whose `METHOD path` matches `pattern`. */
function asked(network, mark, pattern) {
  return network.slice(mark).filter((entry) => pattern.test(`${entry.method} ${entry.path}`));
}

/** The server's answer to a read of the viewer's own, with the page's session. */
async function read(context, rest, netId, timeout = 30000) {
  const answer = await context.request.get(`${settings.api}/api/nets/${netId}${rest}`, { timeout });
  return { status: answer.status(), body: await answer.json().catch(() => null) };
}

/** The page's own origin, which the server allows and a change from it names. */
function pageOrigin() {
  return `http://localhost:${settings.pagePort}`;
}

/**
 * A change of the test's own, with the page's session and the page's
 * origin, as the page itself would send it: its status, the names of its
 * answer's fields, and a refusal's `reason` and `detail`, never a value.
 */
async function post(context, rest, netId, body = undefined, timeout = 90000) {
  const answer = await context.request.post(`${settings.api}/api/nets/${netId}${rest}`, {
    timeout,
    headers: { Origin: pageOrigin(), ...(body === undefined ? {} : { "Content-Type": "application/json" }) },
    data: body === undefined ? undefined : JSON.stringify(body),
  });
  const parsed = await answer.json().catch(() => null);
  return {
    status: answer.status(),
    fields: parsed && typeof parsed === "object" ? Object.keys(parsed) : [],
    reason: parsed?.reason,
    detail: typeof parsed?.detail === "string" ? parsed.detail.slice(0, 300) : undefined,
    body: parsed,
  };
}

/**
 * Leaves the net as a test must, whatever it did: waits until a read is
 * answered, so that no transition function runs, stops it if it runs,
 * waiting for the landing that answers the stop, and resets it. What it
 * found and did.
 */
async function leaveStopped(context, netId) {
  const done = [];
  let state = null;
  const deadline = Date.now() + 100000;
  while (Date.now() < deadline) {
    const answer = await read(context, "/execution/state?token_limit=0", netId, 20000).catch(() => ({ status: "no answer" }));
    if (answer.status === 200) {
      state = answer.body;
      break;
    }
    done.push(`read ${answer.status}`);
    await wait(2000);
  }
  // A net that runs, or one never answered, a run's firings following each
  // other: a stop, which takes at the next landing even when the server
  // stops waiting for it first.
  const stop = async () => {
    const answer = await post(context, "/execution/stop", netId).catch(() => ({ status: "no answer" }));
    done.push(`stop ${answer.status}`);
  };
  if (!state || state.running) await stop();
  const reset = async () => {
    const answer = await post(context, "/execution/reset", netId).catch(() => ({ status: "no answer" }));
    done.push(`reset ${answer.status}`);
  };
  await reset();
  let after = (await read(context, "/execution/state?token_limit=0", netId, 70000).catch(() => ({ body: null }))).body;
  if (after?.running !== false) {
    await stop();
    await reset();
    after = (await read(context, "/execution/state?token_limit=0", netId, 70000).catch(() => ({ body: null }))).body;
  }
  return { done, running: after?.running ?? null, generation: after?.generation ?? null, marking_version: after?.marking_version ?? null };
}

// ----- the fixtures --------------------------------------------------------------

const test = base.extend({
  /** The session, signed in once per worker and engine, held in memory. */
  session: [
    async ({ browser }, use) => {
      await use(await signIn(browser));
    },
    { scope: "worker" },
  ],

  /** Whether the test's context is signed in. */
  signedIn: [true, { option: true }],

  /** The test's context holds the session, unless `signedIn` is false. */
  storageState: async ({ session, signedIn }, use) => {
    await use(signedIn ? session : { cookies: [], origins: [] });
  },

  /** The net the test watches. */
  netId: [settings.net, { option: true }],

  /** The test page served alone for the server, watching `netId`. */
  served: async ({ netId }, use) => {
    const served = await startPage(netId);
    try {
      await use(served);
    } finally {
      await served.stop();
    }
  },

  messages: async ({}, use) => {
    await use([]);
  },

  network: async ({}, use) => {
    await use([]);
  },

  /** The ids a route may hold, named for the log; a test adds the worker's. */
  ids: async ({ netId }, use) => {
    await use(new Map([[netId, "{net}"]]));
  },

  page: async ({ page, messages, network }, use) => {
    watchRequests(page, network);
    page.on("console", (message) => messages.push({ type: message.type(), text: message.text() }));
    page.on("pageerror", (error) => messages.push({ type: "pageerror", text: String(error?.stack ?? error) }));
    await page.addInitScript(instrument, {});
    await use(page);
  },

  viewer: async ({ page, served, messages, network }, use) => {
    await use(new Viewer(page, served, messages, network));
  },
});

module.exports = {
  settings,
  missing,
  readAccount,
  signIn,
  startPage,
  routeOf,
  requestLine,
  Canvas,
  asked,
  keepFindings,
  shootCanvas,
  read,
  post,
  pageOrigin,
  leaveStopped,
  test,
  expect,
  until,
  wait,
  inPage,
};
