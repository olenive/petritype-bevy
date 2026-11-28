// The test page's start-up module, a hosting page as web/EMBEDDING.md
// describes one. It reads what to watch from the page's address
// (`?api=...&net=...`, and `stream_hidden=1`, `theme=light|dark`,
// `read_only=1` and `outside=1`), loads the bundle, starts the viewer on the
// canvas with those options, follows its status by the event on the
// canvas, and wires the buttons. No inline script, no eval, no worker: the
// page's policy allows none.

const params = new URLSearchParams(location.search);
const api = params.get("api") ?? "";
const net = params.get("net") ?? "";
const yes = (name) => ["1", "true", "yes"].includes(params.get(name) ?? "");
// The API is a petritype-server's, outside the stand-in, as the stand-in's
// `--outside-api` prints the address: signing in is that server's, and it
// keeps no count of event streams for the page to read, so the page offers
// neither Sign in and Sign out nor the rounds that count streams.
const outside = yes("outside");

/** The options every start passes: the address's, as a real page would. */
function options() {
  const chosen = { canvas: "#viewer", apiOrigin: api, netId: net };
  const theme = params.get("theme");
  if (theme) {
    chosen.theme = theme;
  }
  if (params.has("read_only")) {
    chosen.readOnly = yes("read_only");
  }
  if (yes("stream_hidden")) {
    chosen.testStreamWhileHidden = true;
  }
  return chosen;
}

const statusLine = document.getElementById("status");
const logBox = document.getElementById("log");
const canvas = document.getElementById("viewer");
const buttons = ["stop", "start", "restart", "rounds"].map((id) => document.getElementById(id));

/** The bundle's exports, once loaded. */
let viewer = null;
/** Set while a button's sequence runs, so the status line is left to it. */
let busy = false;

function say(text) {
  statusLine.textContent = text;
}

function log(text) {
  const stamp = (performance.now() / 1000).toFixed(2).padStart(8);
  logBox.textContent += `${stamp} s  ${text}\n`;
  console.log(`test page: ${text}`);
}

function wait(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/** Polls `test` every 50 ms until it holds or `ms` pass: whether it held. */
async function until(test, ms) {
  const deadline = performance.now() + ms;
  for (;;) {
    if (await test()) {
      return true;
    }
    if (performance.now() >= deadline) {
      return false;
    }
    await wait(50);
  }
}

/** The stand-in's count of event streams, `GET /streams` on the API origin. */
async function streams() {
  const answer = await fetch(`${api}/streams`, { credentials: "omit", cache: "no-store" });
  return answer.json();
}

function status() {
  return viewer ? viewer.status() : "no viewer";
}

function wireLinks() {
  const back = encodeURIComponent(location.href);
  const signIn = document.getElementById("sign-in");
  const signOut = document.getElementById("sign-out");
  if (outside) {
    signIn.hidden = true;
    signOut.hidden = true;
    document.getElementById("rounds").hidden = true;
  } else if (api) {
    signIn.href = `${api}/sign-in?return=${back}`;
    signOut.href = `${api}/sign-out?return=${back}`;
  } else {
    signIn.removeAttribute("href");
    signOut.removeAttribute("href");
  }
}

/** Starts the viewer with the address's options, and logs what it said. */
function start() {
  const said = viewer.start(options());
  log(`start: ${said}`);
  return said;
}

// ----- the buttons ------------------------------------------------------------

async function stop() {
  viewer.stop();
  log("stop: asked");
}

/** Shutdown, then a fresh app on the same page: whether both work. */
async function restart() {
  await viewer.shutdown();
  log(`shutdown: the app has ended, the status says ${status()}`);
  if (!outside) {
    log(`after shutdown: ${(await streams()).open} event stream(s) open at the stand-in`);
  }
  start();
  const live = await until(() => status() === "live", 10000);
  log(`after start: viewer ${status()}${live ? "" : " (not live after 10 s)"}`);
}

/** Stop and start `count` times; each stop must close the stream. */
async function rounds(count) {
  const before = await streams();
  // The streams that are not this page's: any other tab's or viewer's.
  const others = before.open - (status() === "live" ? 1 : 0);
  log(`rounds: ${before.open} stream(s) open before, ${others} of them not this page's`);
  let everyStopClosed = true;
  let everyStartLive = true;
  let done = 0;
  for (let round = 1; round <= count; round++) {
    say(`Round ${round} of ${count}: stopping`);
    const stoppedAt = performance.now();
    viewer.stop();
    const closed = await until(async () => (await streams()).open <= others, 3000);
    const closedIn = (performance.now() - stoppedAt).toFixed(0);
    const afterStop = await streams();
    everyStopClosed &&= closed;
    log(
      `round ${round}: stopped, ${afterStop.open} stream(s) open` +
        (closed ? `, closed within ${closedIn} ms` : ", still open after 3 s"),
    );
    say(`Round ${round} of ${count}: starting`);
    viewer.start(options());
    const live = await until(() => status() === "live", 10000);
    await until(async () => (await streams()).open > others, 5000);
    const afterStart = await streams();
    everyStartLive &&= live;
    log(`round ${round}: started, viewer ${status()}, ${afterStart.open} stream(s) open`);
    done = round;
    if (status().startsWith("closed")) {
      break;
    }
  }
  const after = await streams();
  const refused = after.refused - before.refused;
  const verdict =
    `${done} of ${count} rounds: every stop closed its stream: ${everyStopClosed ? "yes" : "no"}; ` +
    `every start went live: ${everyStartLive ? "yes" : "no"}; refused with 429: ` +
    `${refused === 0 ? "nothing" : `${refused} time(s)`}`;
  log(verdict);
  say(verdict);
}

/** Runs one button's sequence, the others off meanwhile. */
function wire(id, action) {
  document.getElementById(id).addEventListener("click", async () => {
    if (busy || !viewer) {
      return;
    }
    busy = true;
    buttons.forEach((button) => (button.disabled = true));
    try {
      await action();
    } catch (error) {
      log(`${id} failed: ${error?.stack ?? error}`);
    } finally {
      busy = false;
      buttons.forEach((button) => (button.disabled = false));
    }
  });
}

// ----- start-up ---------------------------------------------------------------

async function load() {
  wireLinks();
  // Backspace is the viewer's key for going back up from an inner net, and
  // WebKit's default for it is to go back a page: a page that offers inner
  // nets keeps that default from the canvas (web/EMBEDDING.md, The focus).
  // The viewer still reads the key.
  canvas.addEventListener("keydown", (event) => {
    if (event.key === "Backspace") {
      event.preventDefault();
    }
  });
  // What the viewer says of itself, as it changes, while no button's
  // sequence holds the status line; the verdict of one stays until then.
  canvas.addEventListener("petritype-status", (event) => {
    if (!busy) {
      say(`Viewer: ${event.detail.status}`);
    }
  });
  let glue;
  try {
    glue = await import("./bundle/browser.js");
    // Instantiates the WebAssembly; nothing starts until `start`.
    await glue.default();
  } catch (error) {
    say("No viewer at /bundle/browser.js: build it with `just build-browser`.");
    log(String(error?.stack ?? error));
    return;
  }
  viewer = glue;
  // The bundle's exports, for the developer tools' console and the tests in
  // web/test-page-tests.
  window.testPageViewer = glue;
  log(`start-up: the bundle speaks contract version ${glue.contract_version()}`);
  if (!api || !net) {
    say("The address needs ?api=<the API origin>&net=<the net's id>, as the stand-in prints.");
    return;
  }
  wire("stop", stop);
  wire("start", start);
  wire("restart", restart);
  if (!outside) {
    wire("rounds", () => rounds(25));
  }
  try {
    const said = start();
    if (said.startsWith("failed: ")) {
      // The page's own drawing in place of the viewer: here, a sentence on
      // the canvas, which the viewer has left alone.
      const context = canvas.getContext("2d");
      if (context) {
        context.font = "16px system-ui, sans-serif";
        context.fillText(`The viewer cannot run here: ${said.slice("failed: ".length)}`, 16, 32);
      }
      return;
    }
  } catch (error) {
    say(`The viewer could not start: ${error?.message ?? error}`);
    log(String(error?.stack ?? error));
    return;
  }
  buttons.forEach((button) => (button.disabled = false));
}

load();
