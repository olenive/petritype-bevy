// The status a page shows when the server refuses: a start for a net id the
// server does not hold, and a page with no sign-in. Each must end without
// asking again.

const { test, expect, keepFindings, wait } = require("../lib/outside.js");

/** A net id no server holds: a version 4 UUID of zeros and the version's digits. */
const UNKNOWN_NET = "00000000-0000-4000-8000-000000000000";

/** Waits for a `closed: ` status: the status, the requests then, and those asked in five seconds after. */
async function untilClosed(viewer, network) {
  await viewer.untilStatus(/^closed: /, 20000);
  const status = await viewer.status();
  const closedAt = network.length;
  await wait(5000);
  return { status, askedAfter: network.slice(closedAt).map((entry) => `${entry.method} ${entry.path}`) };
}

test.describe("for a net the server does not hold", () => {
  test.use({ netId: UNKNOWN_NET });

  test("9. a start for a net id the server does not hold: the status", async ({ viewer, network, browserName }) => {
    const from = Date.now();
    await viewer.open();
    const { status, askedAfter } = await untilClosed(viewer, network);
    const ids = new Map([[UNKNOWN_NET, "{unknown net}"]]);
    keepFindings("9-unknown-net", browserName, { status, askedAfter, announced: await viewer.announced(), errors: viewer.errors().map((message) => message.text) }, network, from, ids);
    expect(askedAfter).toEqual([]);
  });
});

test.describe("signed out", () => {
  test.use({ signedIn: false });

  test("10. no sign-in: the status", async ({ viewer, network, netId, browserName }) => {
    const from = Date.now();
    await viewer.open();
    const { status, askedAfter } = await untilClosed(viewer, network);
    keepFindings("10-signed-out", browserName, { status, askedAfter, announced: await viewer.announced(), errors: viewer.errors().map((message) => message.text) }, network, from, new Map([[netId, "{net}"]]));
    expect(status).toMatch(/^closed: the session has ended: 401 Unauthorized/);
    expect(askedAfter).toEqual([]);
  });
});
