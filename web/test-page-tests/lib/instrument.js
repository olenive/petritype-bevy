// Runs in the page before any of its own scripts, as Playwright's init
// script, which the page's policy does not govern. It changes nothing the
// page does unless a test asks, and keeps what the tests read in
// `window.__testPage`:
//
// - every `securitypolicyviolation`, with its directive and what it blocked;
// - the WebAssembly memory, caught as the glue instantiates the module;
// - the animation frames: how many ran, the time spent in their callbacks,
//   the longest, and when the last one ran;
// - a hidden page, emulated: `emulateHidden(true, { holdFrames })` makes
//   `document.hidden` and `visibilityState` say hidden and dispatches
//   `visibilitychange`, as a browser does for a background tab; with
//   `holdFrames` it also holds every animation frame back until the page
//   is shown, as a browser stops a background tab's frames. Headless
//   browsers keep every page visible, so this is the only hidden page a
//   headless test can have.
// - with the test's setting `noWebgl2`, `getContext("webgl2")` answers
//   null, as a browser without WebGL2 does, until `testPage.restoreWebgl2()`.
// - every `petritype-status` event's status, in `statuses`, and with the
//   clock's time it came, `{ status, at }` in `statusTimes`.

function instrument(settings) {
  const testPage = {
    violations: [],
    memory: null,
    frames: 0,
    frameTime: 0,
    longestFrame: 0,
    lastFrameAt: 0,
    emulated: null,
    holding: false,
    held: [],
    statuses: [],
    statusTimes: [],
  };
  Object.defineProperty(window, "__testPage", { value: testPage });

  // Every status the viewer announced on a canvas, as it bubbles up.
  document.addEventListener(
    "petritype-status",
    (event) => {
      testPage.statuses.push(event.detail?.status);
      testPage.statusTimes.push({ status: event.detail?.status, at: Date.now() });
    },
    true,
  );

  document.addEventListener(
    "securitypolicyviolation",
    (event) =>
      testPage.violations.push({
        directive: event.violatedDirective,
        blocked: event.blockedURI,
        sample: event.sample,
        source: event.sourceFile,
        line: event.lineNumber,
      }),
    true,
  );

  // The module's memory, from either way of instantiating it.
  const keep = (result) => {
    const instance = result instanceof WebAssembly.Instance ? result : result?.instance;
    if (instance?.exports?.memory instanceof WebAssembly.Memory) {
      testPage.memory = instance.exports.memory;
    }
    return result;
  };
  for (const name of ["instantiate", "instantiateStreaming"]) {
    const original = WebAssembly[name];
    if (original) {
      WebAssembly[name] = function (...args) {
        return original.apply(this, args).then(keep);
      };
    }
  }
  testPage.memoryBytes = () => testPage.memory?.buffer.byteLength ?? null;

  // Every animation frame, timed; held back while `holding`.
  const frame = window.requestAnimationFrame.bind(window);
  const run = (callback, time) => {
    const start = performance.now();
    try {
      callback(time);
    } finally {
      const spent = performance.now() - start;
      testPage.frames += 1;
      testPage.frameTime += spent;
      testPage.longestFrame = Math.max(testPage.longestFrame, spent);
      testPage.lastFrameAt = performance.now();
    }
  };
  window.requestAnimationFrame = function (callback) {
    return frame((time) => {
      if (testPage.holding) {
        testPage.held.push(callback);
      } else {
        run(callback, time);
      }
    });
  };
  testPage.resetFrames = () => {
    testPage.frames = 0;
    testPage.frameTime = 0;
    testPage.longestFrame = 0;
  };

  // The page's visibility, the browser's own unless emulated.
  const hidden = Object.getOwnPropertyDescriptor(Document.prototype, "hidden");
  const state = Object.getOwnPropertyDescriptor(Document.prototype, "visibilityState");
  Object.defineProperty(document, "hidden", {
    configurable: true,
    get() {
      return testPage.emulated ?? hidden.get.call(this);
    },
  });
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get() {
      if (testPage.emulated === null) {
        return state.get.call(this);
      }
      return testPage.emulated ? "hidden" : "visible";
    },
  });
  testPage.emulateHidden = (isHidden, { holdFrames = false } = {}) => {
    testPage.emulated = isHidden;
    if (isHidden) {
      testPage.holding = holdFrames;
    }
    document.dispatchEvent(new Event("visibilitychange"));
    if (!isHidden) {
      testPage.holding = false;
      for (const callback of testPage.held.splice(0)) {
        frame((time) => run(callback, time));
      }
    }
  };

  const getContext = HTMLCanvasElement.prototype.getContext;
  if (settings?.noWebgl2) {
    HTMLCanvasElement.prototype.getContext = function (kind, ...rest) {
      return kind === "webgl2" ? null : getContext.call(this, kind, ...rest);
    };
  }
  testPage.restoreWebgl2 = () => {
    HTMLCanvasElement.prototype.getContext = getContext;
  };
}

module.exports = { instrument };
