// Before the run against an outside server: the bundle and the page's
// server must be built, the environment must say where the server is and
// who signs in, the account's file must read as an email and a password,
// and the server must answer. Otherwise no test runs.

const { existsSync } = require("node:fs");
const path = require("node:path");
const { binary, bundle } = require("./stand-in.js");
const { settings, missing, readAccount } = require("./outside.js");

module.exports = async function globalSetup() {
  if (!existsSync(path.join(bundle, "browser.js")) || !existsSync(path.join(bundle, "browser_bg.wasm"))) {
    throw new Error(`No bundle at ${bundle}: run \`just build-browser\` first.`);
  }
  if (!existsSync(binary)) {
    throw new Error(`No page server at ${binary}: run \`cargo build --example test_server\`, as \`just page-outside\` does.`);
  }
  const unset = missing();
  if (unset.length > 0) {
    throw new Error(
      `The run against an outside server needs ${unset.join(", ")}: the API origin, the server's sign-in page, ` +
        `a file holding the account's email and password, and the id of a net loaded there.`,
    );
  }
  readAccount(settings.account);
  // Any answer will do, a refusal of the unsigned request among them: the
  // server is there.
  let status;
  try {
    const answer = await fetch(`${settings.api}/api/nets/${settings.net}`, {
      signal: AbortSignal.timeout(5000),
    });
    status = answer.status;
  } catch (error) {
    throw new Error(`No server answers at ${settings.api}: ${error?.cause?.code ?? error?.message ?? error}`);
  }
  console.log(`The server at ${settings.api} answers (${status} to an unsigned read of the net).`);
};
