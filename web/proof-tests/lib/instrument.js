// Runs in the page before any of its own scripts, as Playwright's init
// script, which the page's policy does not govern. It changes nothing the
// page does unless a test asks, and keeps what the tests read in
// `window.__proof`:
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
// - with `PROOF_NO_WEBGL2` set by the test, `getContext("webgl2")` answers
//   null, as a browser without WebGL2 does, until `proof.restoreWebgl2()`.
// - every `petritype-status` event's status, in `statuses`.

function instrument(settings) {
  const proof = {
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
  };
  Object.defineProperty(window, "__proof", { value: proof });

  // Every status the viewer announced on a canvas, as it bubbles up.
  document.addEventListener("petritype-status", (event) => proof.statuses.push(event.detail?.status), true);

  document.addEventListener(
    "securitypolicyviolation",
    (event) =>
      proof.violations.push({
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
      proof.memory = instance.exports.memory;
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
  proof.memoryBytes = () => proof.memory?.buffer.byteLength ?? null;

  // Every animation frame, timed; held back while `holding`.
  const frame = window.requestAnimationFrame.bind(window);
  const run = (callback, time) => {
    const start = performance.now();
    try {
      callback(time);
    } finally {
      const spent = performance.now() - start;
      proof.frames += 1;
      proof.frameTime += spent;
      proof.longestFrame = Math.max(proof.longestFrame, spent);
      proof.lastFrameAt = performance.now();
    }
  };
  window.requestAnimationFrame = function (callback) {
    return frame((time) => {
      if (proof.holding) {
        proof.held.push(callback);
      } else {
        run(callback, time);
      }
    });
  };
  proof.resetFrames = () => {
    proof.frames = 0;
    proof.frameTime = 0;
    proof.longestFrame = 0;
  };

  // The page's visibility, the browser's own unless emulated.
  const hidden = Object.getOwnPropertyDescriptor(Document.prototype, "hidden");
  const state = Object.getOwnPropertyDescriptor(Document.prototype, "visibilityState");
  Object.defineProperty(document, "hidden", {
    configurable: true,
    get() {
      return proof.emulated ?? hidden.get.call(this);
    },
  });
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get() {
      if (proof.emulated === null) {
        return state.get.call(this);
      }
      return proof.emulated ? "hidden" : "visible";
    },
  });
  proof.emulateHidden = (isHidden, { holdFrames = false } = {}) => {
    proof.emulated = isHidden;
    if (isHidden) {
      proof.holding = holdFrames;
    }
    document.dispatchEvent(new Event("visibilitychange"));
    if (!isHidden) {
      proof.holding = false;
      for (const callback of proof.held.splice(0)) {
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
  proof.restoreWebgl2 = () => {
    HTMLCanvasElement.prototype.getContext = getContext;
  };
}

module.exports = { instrument };
