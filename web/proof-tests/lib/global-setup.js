// Before any test: the bundle and the stand-in must be there.

const { existsSync } = require("node:fs");
const path = require("node:path");
const { binary, bundle } = require("./stand-in.js");

module.exports = function globalSetup() {
  if (!existsSync(path.join(bundle, "browser.js")) || !existsSync(path.join(bundle, "browser_bg.wasm"))) {
    throw new Error(`No bundle at ${bundle}: run \`just build-browser\` first.`);
  }
  if (!existsSync(binary)) {
    throw new Error(`No stand-in at ${binary}: run \`cargo build --example proof_server\`, as \`just proof-test\` does.`);
  }
};
