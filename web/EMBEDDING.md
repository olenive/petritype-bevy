# Holding the viewer in a page

The viewer in a browser is a bundle of two files and a manifest. A page
loads it, starts it on a canvas of its own with the net to watch, and
drives it through eight functions. This is the contract between the bundle
and a hosting page, version 1.

## The files

`just build-browser` writes three files to `target/browser-bundle`:

- `browser.js`, an ES module: the glue that loads the WebAssembly and
  exports the functions below. About 0.12 MB, 0.02 MB compressed.
- `browser_bg.wasm`, the viewer. About 22 MB, about 6 MB compressed.
  Serve it as `application/wasm`, or the browser compiles it more slowly
  and logs a warning.
- `manifest.json`, which says what was built:

  ```json
  {
    "contract_version": 1,
    "protocol_version": 4,
    "viewer_commit": "<the commit of petritype-bevy, 40 hexadecimal digits>",
    "viewer_tree_dirty": false,
    "files": [
      {"name": "browser.js", "bytes": 117435, "sha256": "<64 hexadecimal digits>"},
      {"name": "browser_bg.wasm", "bytes": 20543418, "sha256": "<64 hexadecimal digits>"}
    ]
  }
  ```

  `contract_version` is the version of this contract, the number
  `contract_version()` returns. `protocol_version` is the version of the
  shared protocol the viewer speaks, which the server's nets must speak.
  `viewer_tree_dirty` is true when the build had changes to tracked files
  not yet committed. Each file has its size in bytes and its SHA-256.

Keep `browser.js` and `browser_bg.wasm` together: the glue fetches the
WebAssembly from beside its own address. The bundle holds no path of the
machine that built it.

## Loading it

```js
import init, * as viewer from "/viewer/browser.js";

await init();
if (viewer.contract_version() !== 1) {
  throw new Error("this page speaks version 1 of the viewer's contract");
}
```

`init()` is the module's default export. It fetches and instantiates
`browser_bg.wasm`, and starts nothing. `init({ module_or_path: url })`
fetches it from `url` instead. Call `init()` once per page; the functions
below may be called once it has resolved.

## The functions

Every function is synchronous except `shutdown`. Each that takes effect in
the app (`stop`, `shutdown`, `set_theme`, `set_read_only`, and `start` on
a running app) takes effect at the viewer's next frame, which the call asks
for at once: within a frame, some milliseconds.

### `contract_version()`

Returns the integer version of this contract, `1`. It moves on whenever the
functions change in a way a page written for the version before would not
expect.

### `start(options)`

Starts the viewer, or, with a viewer already running, watches another net
in its place (the same net again is allowed). Returns the status text right
after: `syncing` when it started, or `failed: ` and a sentence when it
cannot run on this page (no WebGL2, below).

`options` is one plain object:

| Option | Type | Needed | What it is |
|---|---|---|---|
| `canvas` | string | yes | A CSS selector for the canvas to draw on, as `document.querySelector` reads it. |
| `apiOrigin` | string | yes | The origin of the server's API, for example `https://api.petritype.example`. A trailing slash is ignored. |
| `netId` | string | yes | The net's id on the server. |
| `theme` | `"light"` or `"dark"` | no | The theme to draw in. Without it, the theme last set by `set_theme` or a start, dark at first. |
| `readOnly` | boolean | no | Whether the view may change the net. Without it, what `set_read_only` or a start last set, false at first. |
| `testStreamWhileHidden` | boolean | no | For tests only: keeps the event stream open while the page is hidden. A page must not pass it. |
| `testPanic` | boolean | no | For tests only: the viewer panics in its first frame. A page must not pass it. |

It throws an `Error` whose message starts `start: ` when:

- the options are not one object: `start: the options must be one plain object`;
- a key is not one of the options, so that a typo is found:
  ``start: `apiOrign` is not an option; the options are canvas, apiOrigin, netId, theme, readOnly, testStreamWhileHidden, testPanic``;
- a needed option is missing or empty, or an option has the wrong type:
  ``start: `netId` is missing``, ``start: `canvas` is empty``,
  ``start: `apiOrigin` must be a string``, ``start: `readOnly` must be true or false``,
  `start: the theme is "light" or "dark", not "blue"`;
- no element matches `canvas`, the selector is not one a browser reads, or
  the element is not a canvas:
  ``start: no element on the page matches `canvas` "#viewer"`` and the like;
- a viewer is running on another canvas: `start: the viewer draws on
  "#viewer"; shut it down before starting it on "#other"`;
- a `shutdown()` has not yet resolved: `start: the viewer is shutting down;
  wait for the promise shutdown() returned`;
- the viewer stopped on an error before: `start: the viewer stopped on an
  error; reload the page to start it again`.

A start that throws changes nothing.

A start on a running viewer keeps the app, drops the connection it had,
which ends its event stream and its requests at once, puts the run mode,
a Fire or Step under way and the selection back as they start, and
connects to the net the options name.

### `stop()`

Drops the connection, which ends the event stream and every request in the
air at once, and leaves the canvas empty, keeping the app, so that a later
`start` is quick (live again in some tens of milliseconds). The status
becomes `closed: the page stopped the viewer`. With no viewer running it
does nothing. Returns nothing.

### `shutdown()`

Ends the app. Returns a promise that resolves once it has ended, when the
status has become `no app`; with no app it resolves at once. Its event
stream and requests end with it. The canvas may be removed at once, before
the promise resolves (below, "When the canvas leaves the document"). Once
it has resolved, `start` builds a fresh app, on the same canvas or another,
which takes longer than a start on a running app (Bevy's start, some
hundreds of milliseconds).

### `set_theme(theme)`

Draws in `"light"` or `"dark"` from the next frame, and remembers it for
the starts after that name no theme. May be called at any time, with or
without a viewer running. Throws `set_theme: the theme is "light" or
"dark", not "blue"` for another string, and `set_theme: the theme is
"light" or "dark"` for a value that is not a string.

### `set_read_only(readOnly)`

Makes the view read-only (`true`) or not (`false`) from the next frame, and
remembers it for the starts after that do not say. May be called at any
time. Throws `set_read_only: read-only is true or false` for anything but a
boolean.

### `status()`

Returns the status text: the words below.

### `facts()`

Returns one line of JSON:

```json
{"status": "live", "marking_version": 12, "generation": 1, "running": false,
 "places": 7, "frames": 431, "theme": "dark", "read_only": false}
```

`status` is the status text; `marking_version` and `generation` are those of
the net shown, as the protocol names them; `running` whether it runs, as
the latest word from the server says (an answer that comes after the event
stream said the net stopped, and is older, does not make it run again);
`places` how many places are drawn; `frames` how many frames the app has
drawn since it started; `theme` and `read_only` as set. While no app runs
the numbers are 0.

## The status

The status text starts with one of these, and a page may branch on the
start:

| Status | When |
|---|---|
| `no app` | No viewer runs: before the first start, after `shutdown()` has resolved. |
| `syncing` | The viewer asks the server for the net's state: after a start, once its event stream is open, and again after a gap in the event stream or when the page is shown again. The canvas keeps what it drew. |
| `live` | The viewer shows the net and follows its events. |
| `closed: ` and a reason | The connection has ended and nothing more is asked of the server. The reasons a page meets: `the page stopped the viewer` after `stop()`; `the session has ended: 401 Unauthorized: ...` when the sign-in has lapsed; `the event stream was refused: 429 ...` when the account holds its limit of event streams; `get_state failed: ...` with the server's refusal, for a net the server does not hold for this user, among others. |
| `failed: ` and a sentence | The viewer cannot run on this page, or stopped on an error: `failed: this browser offers no WebGL2, which the viewer draws with`, or `failed: the viewer stopped on an error: ` and the error's message. |

While the last answer from the server said the net is busy, `syncing` and
`live` are followed by `, the net is busy`: `live, the net is busy`,
`syncing, the net is busy`. The words go with the next answer or event of
the net, a `heartbeat` aside, which counts the firings reserved, in
flight and between tries and the abandoned functions, names the firing in
flight longest, and says nothing of an answer owed. An answer of the net
is a success or a
refusal whose body names a `reason`. A refusal with no `reason`, such as the
`409` the server gives a `fire` or `step` while another of the net is still
in progress, is the server's own word, and leaves the words and every wait
as they were. A busy net is no failure: the viewer keeps
what it drew and asks for the state again no sooner than five seconds
later. Meanwhile it begins no read of its own accord beyond those the busy
net refused, each asked again no sooner than five seconds after its
refusal, so that what it leaves waiting on the server does not grow; what
a person asks for, a click on a token among them, goes at once. When the
words go, it asks what waited at once.

## The event

Whenever the status text changes, the viewer dispatches a `CustomEvent`
named `petritype-status` on the canvas, which bubbles, with
`event.detail.status` the new text:

```js
canvas.addEventListener("petritype-status", (event) => {
  showStatus(event.detail.status);
});
```

It is dispatched after the call or the frame that changed the status has
returned to the page, so a listener may call the functions again. A page
need not poll `status()`. A start without WebGL2 dispatches its `failed: `
status on the canvas it was given.

## What the page must do

- **The canvas.** An `HTMLCanvasElement` the selector finds, on which no
  context has been taken: a canvas gives one kind of context, and the
  viewer takes a WebGL2 one. The viewer sets its `tabindex` to `0`.
- **Its parent's size.** The viewer sizes the canvas to its parent element,
  and follows it as it changes, so the parent must have a size of its own
  that does not come from the canvas: a height set in CSS, for example
  `height: 70vh`, with `overflow: hidden`.
- **The focus.** The viewer reads keys only while the canvas has the focus.
  It does not take the focus when it starts; the browser gives it to the
  canvas when the canvas is clicked, and a page that wants the keys to work
  at once calls `canvas.focus()`. The viewer does not stop a key's event,
  so the page's own keys keep working, and a key pressed on the canvas also
  reaches the page's listeners on the document; a page whose own shortcuts
  would clash with the viewer's ignores events whose target is the canvas.
  A key's default action stays the browser's too: in WebKit, as tested,
  Backspace on the canvas, the viewer's key for going back up a level, also
  goes back a page, so a page that offers inner nets calls
  `preventDefault()` on a Backspace `keydown` whose target is the canvas.
- **Content security policy.** `script-src` needs `'wasm-unsafe-eval'`, for
  the WebAssembly, and the address the module is served from. The bundle
  runs no inline script, calls no `eval` and starts no worker. `connect-src`
  needs the origin the WebAssembly is fetched from and the API origin. The
  bundle is tested under this policy, served with the page:

  ```
  default-src 'self'; connect-src 'self' <api origin>; script-src 'self' 'wasm-unsafe-eval' 'nonce-...';
  style-src 'self' 'unsafe-inline'; font-src 'self' data:; img-src 'self' data: blob:;
  object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'
  ```
- **Fetches.** Every request the viewer makes goes to the API origin, with
  `credentials: "include"`: the server must answer the page's origin with
  `Access-Control-Allow-Origin` set to it and
  `Access-Control-Allow-Credentials: true`, and allow `Content-Type` on a
  `POST`.

## Sign-in

The viewer signs in with the session cookie the browser holds for the API
origin, and nothing else. It never reads the cookie, which may be
`HttpOnly`, and sends no token. When the server refuses the session (a 401
on any request or on the event stream) the viewer ends with `closed: the
session has ended: 401 Unauthorized: ...` and asks nothing more. The page
signs the person in again and calls `start` again.

## A hidden page

While the page is hidden (`document.hidden`), the viewer closes its event
stream and asks for nothing, and the server sees the stream close at once.
When the page is shown again it opens the stream from that moment, fetches
the net's state once the server's stream has reached the net's worker
(`syncing`, then `live`), and draws the net as it then stands. Events from
the hidden time are not replayed.

## When the canvas leaves the document

A page may take the canvas out of the document and later put the same
element back, under its old parent or another one. A page that builds and
destroys its views, as a single-page app does, can keep one canvas for the
life of the document this way. What a page may do, and what the viewer then
does:

- **Stop, take it out, put it back, start.** After `stop()` the page may
  remove the canvas from the document, or put it under a parent with
  `display: none`, for as long as it likes. Meanwhile no event stream is
  open and nothing is asked of the server. Once the canvas is under a
  parent again, of any size, `start` with the same `canvas` selector goes
  live on it, draws at the size of the parent the canvas then has, and
  follows that parent's size as it changes.
- **Take it out while the viewer runs.** Removing the canvas without
  `stop()` stops nothing: the viewer stays `live`, keeps its event stream
  open and follows the net. Put back under a parent, it draws at that
  parent's size again. A page that keeps the canvas out for longer than a
  moment calls `stop()` first, so that the server does not count a stream
  that nobody is shown.
- **Shut down and take it out at once.** After `shutdown()` the page may
  remove the canvas at once, without waiting for the promise, and the
  promise still resolves. A `start` after it builds a fresh app on the
  canvas the selector then finds, a new element under the same selector
  included.

What holds meanwhile:

- **Its size with no parent.** While the canvas is out of the document, or
  under a parent with `display: none`, its CSS box is 0 by 0 and the viewer
  draws on 1 by 1 of its pixels. Once it is under a parent with a size, the
  viewer sizes it to that parent, as it does on a start: its CSS box takes
  the parent's size, and its pixels are that size times the page's
  `devicePixelRatio`.
- **The element, not the selector.** An app stays on the element it was
  built on. A `start` after `stop()` draws on that element wherever the
  page has put it, and does not look the selector up again, so its
  `canvas` must be the same text as before. To draw on another element, the
  page calls `shutdown()`, waits for its promise, and starts on the new
  element.
- **The status event.** `petritype-status` is dispatched on the canvas
  wherever it is. While the canvas is out of the document the event reaches
  only listeners on the canvas itself and on parents taken out with it, not
  the document's. The status a `stop()` brings comes at the viewer's next
  frame, so a page that removes the canvas right after `stop()` hears
  `closed: the page stopped the viewer` only on the canvas. A page that
  takes the canvas out listens on the canvas, or reads `status()`.
- **The focus.** The viewer reads keys only while the canvas has the
  focus. Once the canvas is back, a page that wants the keys to work at once
  calls `canvas.focus()` again.

The test page's tests do each of these in Chromium, WebKit and Firefox,
with the canvas out for three seconds, and find the console clean and a
firing, by `Right`, drawn on the canvas afterwards.

## Drawing

The viewer draws a frame only when something changed: an event or an
answer arrived, a token is moving or a node flashing, the pointer or a key
did something on the canvas, the canvas's size or the theme changed, or a
request waits for its answer. An idle net draws one frame a second. A page
costs next to nothing while its net is idle.

## Firing

A person's Fire (`Right`) sends `fire`, one firing, the net's choice;
Step (`S`) sends `step`, a maximal step: every transition of the net's own
that can fire now, at once; Repeat Fire (`Space`) sends `fire` again once
each is drawn; Activate sends `start`, and leaving it `stop`. A `fire` or
`step` is answered at its launch, and its landings come on the event
stream. A launch control's press sends `press`, which launches its
transition's oldest reservation with its widget's value. The inspector's Launch sends
`launch`, which the server has no route for as built: it is answered
`unsupported` and the status line says so. A transition function's note,
the text a landing carries (`landed`'s `note`), is shown as text on the
canvas: on the status line beside the count of landings, with the
transition's last landing in the inspector, and in the history's caption.

## Read-only

In a read-only view nothing that changes the net is sent: no `fire`,
`step`, `launch`, start, stop, reset, inject, switch on, switch off or
press, from any key, button, row of the legend, or anything else. The
bar's buttons that would change it are not drawn; the legend's rows and the
inspector's Launch are dimmed. What showing the net needs still goes: the
state, the tokens, the token filter's queries. `set_read_only` switches it
at any time; a Fire, Step or run under way when the view becomes read-only
stops where it is, and the net itself goes on as the server runs it.

The bundle offers nothing that means nothing in a page: there is no button
that opens an inner net in a window of the operating system's, and no
button that saves the activity record to a file.

## Without WebGL2

The viewer draws through WebGL2. Before it builds anything, `start` asks a
canvas of its own, never put on the page, for a WebGL2 context. Without one
nothing starts: `start` returns `failed: this browser offers no WebGL2,
which the viewer draws with`, the same is dispatched on the canvas, the
status is that text, and the page's canvas is left alone, so the page may
take a 2D context on it for a drawing of its own, or put something else in
its place. A later `start`, on a canvas no context has been taken on, tries
again, and nothing of the failed start is left to stop it.

## A failure later

Should the viewer stop on an error (a Rust panic), the status becomes
`failed: the viewer stopped on an error: ` and the error's message, the
event is dispatched, and the message is logged to the console with its
stack, followed by the browser's own `RuntimeError: unreachable`. The
bundle cannot be trusted after that: `start` throws, and the page reloads to
start the viewer again.

## One app per page

A page holds one viewer at a time, on one canvas. After `shutdown()` has
resolved, a fresh one may start on the same canvas or another. The bundle
sets the console's logger once per page, so a second app logs no error.

## An example

```html
<main id="frame" style="height: 70vh; overflow: hidden">
  <canvas id="viewer" tabindex="0"></canvas>
</main>
<p id="viewer-status" role="status"></p>
<script type="module" src="/viewer/host.js"></script>
```

```js
// host.js
import init, * as viewer from "/viewer/browser.js";

const canvas = document.getElementById("viewer");
const line = document.getElementById("viewer-status");

canvas.addEventListener("petritype-status", ({ detail }) => {
  line.textContent = detail.status;
  if (detail.status.startsWith("closed: the session has ended")) {
    line.textContent = "Your session has ended. Sign in again to watch the net.";
  }
});

await init();
if (viewer.contract_version() !== 1) {
  throw new Error("this page speaks version 1 of the viewer's contract");
}

const said = viewer.start({
  canvas: "#viewer",
  apiOrigin: "https://api.petritype.example",
  netId: "6f1c2d4e-8a90-4b1c-9d2e-3f4a5b6c7d8e",
  theme: matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light",
  readOnly: true,
});
if (said.startsWith("failed: ")) {
  // The page's own drawing in place of the viewer.
  showFallback(canvas, said.slice("failed: ".length));
}

// Later: another net, the theme, leaving the page's view.
// viewer.start({ canvas: "#viewer", apiOrigin, netId: other });
// viewer.set_theme("light");
// viewer.stop();
// await viewer.shutdown();
```
