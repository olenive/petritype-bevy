// The stand-in for petritype-server (`examples/test_server`), started for
// one test on ports of its own and stopped after it, so that every test
// has its own counts of event streams and its own net, and nothing is
// left running. `just page-test` builds the binary before the tests run.

const { spawn } = require("node:child_process");
const path = require("node:path");

/** The repository's root. */
const repo = path.resolve(__dirname, "../../..");
/** The stand-in, as `cargo build --example test_server` leaves it. */
const binary = path.join(repo, "target/debug/examples/test_server");
/** The bundle `just build-browser` makes. */
const bundle = path.join(repo, "target/browser-bundle");
/** The worker the stand-in's net is on (`stand_in::WORKER_ID`). */
const WORKER_ID = "7a6b5c4d-3e2f-4a1b-9c8d-7e6f5a4b3c2d";

/**
 * Starts a stand-in and resolves once it prints the address to open.
 *
 * `options`: `net` (`post-office`, `traffic-light` or `bakery`), `netId`, `apiHost`
 * (`localhost` or `127.0.0.1`), `crossSiteCookie`, `paceMs`, and the ports,
 * free ones when not given.
 */
async function startStandIn(options = {}) {
  const args = [
    "--page",
    path.join(repo, "web/test-page"),
    "--bundle",
    bundle,
    "--page-port",
    String(options.pagePort ?? 0),
    "--api-port",
    String(options.apiPort ?? 0),
  ];
  if (options.net) args.push("--net", options.net);
  if (options.netId) args.push("--net-id", options.netId);
  if (options.apiHost) args.push("--api-host", options.apiHost);
  if (options.crossSiteCookie) args.push("--cross-site-cookie");
  if (options.paceMs !== undefined) args.push("--pace-ms", String(options.paceMs));
  const child = spawn(binary, args, { cwd: repo, stdio: ["ignore", "pipe", "pipe"] });
  const lines = [];
  let pending = "";
  const take = (chunk) => {
    pending += chunk;
    let end;
    while ((end = pending.indexOf("\n")) >= 0) {
      lines.push({ at: Date.now(), text: pending.slice(0, end) });
      pending = pending.slice(end + 1);
    }
  };
  child.stdout.setEncoding("utf8").on("data", take);
  child.stderr.setEncoding("utf8").on("data", take);
  const exited = new Promise((resolve) => child.once("exit", resolve));

  const deadline = Date.now() + 20000;
  let pageUrl;
  let token;
  while (!pageUrl || !token) {
    for (const { text } of lines) {
      pageUrl ??= text.match(/^\s+(http:\/\/localhost:\d+\/\?api=\S+)$/)?.[1];
      token ??= text.match(/PETRITYPE_TOKEN=(\S+)/)?.[1];
    }
    if (child.exitCode !== null || Date.now() > deadline) {
      child.kill("SIGKILL");
      throw new Error(`the stand-in did not start:\n${lines.map((line) => line.text).join("\n")}`);
    }
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
  const url = new URL(pageUrl);
  const apiOrigin = url.searchParams.get("api");
  const netId = url.searchParams.get("net");

  const standIn = {
    args,
    pageUrl,
    pageOrigin: url.origin,
    apiOrigin,
    netId,
    token,
    lines,

    /** The page's address with more query parameters. */
    pageUrlWith(extra = {}) {
      const address = new URL(pageUrl);
      for (const [key, value] of Object.entries(extra)) {
        address.searchParams.set(key, value);
      }
      return address.toString();
    },

    /** A mark in the stand-in's output, for `since`. */
    mark() {
      return lines.length;
    },

    /** The stand-in's lines after `mark`. */
    since(mark) {
      return lines.slice(mark).map((line) => line.text);
    },

    /** The requests it logged after `mark` whose line matches `pattern`. */
    requests(mark, pattern) {
      return this.since(mark).filter((text) => text.startsWith("api ") && pattern.test(text));
    },

    /** `GET /streams`: open, limit, opened, closed, refused, seq. */
    async streams() {
      const answer = await fetch(`${apiOrigin}/streams`, { cache: "no-store" });
      return answer.json();
    },

    /**
     * The stand-in's busy hook, `POST /busy`: the next `count` relayed
     * routes answer as a net busy in a transition function, `answer` being
     * `net_busy` (503, not sent) or `timeout` (504, and the request goes
     * on). Resolves to `{ answer, left }`.
     */
    async busy(answer, count) {
      const query = new URLSearchParams({ answer, count: String(count) });
      const reply = await fetch(`${apiOrigin}/busy?${query}`, { method: "POST", cache: "no-store" });
      return reply.json();
    },

    /** `GET /busy`: `{ answer, left }`, how many relayed routes are still to answer busy. */
    async busyNow() {
      const reply = await fetch(`${apiOrigin}/busy`, { cache: "no-store" });
      return reply.json();
    },

    /**
     * The stand-in's hook `POST /hold-streams`: with `on` true, every event
     * stream opened from now on waits after its headers, before the
     * worker's marker, as one does whose worker the server has not yet
     * reached; with `on` false they go. Resolves to `{ on, waiting }`.
     */
    async holdStreams(on) {
      const reply = await fetch(`${apiOrigin}/hold-streams?on=${on ? 1 : 0}`, { method: "POST", cache: "no-store" });
      return reply.json();
    },

    /** `GET /hold-streams`: `{ on, waiting }`, how many streams wait before the worker's marker. */
    async heldStreams() {
      const reply = await fetch(`${apiOrigin}/hold-streams`, { cache: "no-store" });
      return reply.json();
    },

    /**
     * The stand-in's hook `POST /slow-states`: the next `count` reads of
     * the loaded net's whole state a viewer makes are answered `ms` after
     * the runner answered them, so that what the net does meanwhile
     * reaches the viewer's stream ahead of the answer. Resolves to
     * `{ ms, left }`.
     */
    async slowStates(ms, count) {
      const query = new URLSearchParams({ ms: String(ms), count: String(count) });
      const reply = await fetch(`${apiOrigin}/slow-states?${query}`, { method: "POST", cache: "no-store" });
      return reply.json();
    },

    /** A route under the net, signed in by the bearer token, as JSON. */
    async api(method, rest, body) {
      const answer = await fetch(`${apiOrigin}/api/nets/${netId}${rest}`, {
        method,
        headers: {
          Authorization: `Bearer ${token}`,
          ...(body === undefined ? {} : { "Content-Type": "application/json" }),
        },
        body: body === undefined ? undefined : JSON.stringify(body),
      });
      return { status: answer.status, body: await answer.json().catch(() => null) };
    },

    /** The net's state as the runner holds it. */
    async state() {
      return (await this.api("GET", "/execution/state")).body;
    },

    /** Ends the stand-in, and waits for it to have ended. */
    async stop() {
      if (child.exitCode !== null || child.signalCode !== null) {
        return;
      }
      child.kill("SIGTERM");
      const ended = await Promise.race([
        exited.then(() => true),
        new Promise((resolve) => setTimeout(() => resolve(false), 3000)),
      ]);
      if (!ended) {
        child.kill("SIGKILL");
        await exited;
      }
    },
  };
  return standIn;
}

module.exports = { repo, binary, bundle, WORKER_ID, startStandIn };
