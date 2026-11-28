// 14: a net the account does not hold. The stand-in refuses it as
// petritype-server refused one on 25 November 2026 (its row `404` with the
// server's words alone, a route under it `404 net_not_found`), and the
// viewer closes with the server's reason and asks nothing more.

const { keep } = require("../lib/results.js");
const { expect, test, wait } = require("../lib/fixtures.js");

const OTHER = "00000000-0000-4000-8000-000000000000";

test("14. a start for a net the account does not hold closes with the server's reason, and asks nothing more", async ({
  viewer,
  standIn,
  browserName,
}) => {
  await viewer.signIn();
  const mark = viewer.netMark();
  await viewer.open({ net: OTHER });
  await viewer.untilStatus(/^closed: /, 15000);
  const status = await viewer.status();
  const closedAt = viewer.netMark();
  await wait(3000);
  const asked = viewer
    .requested(mark, /\/api\//)
    .map((request) => `${request.method} ${request.path}: ${request.status ?? request.failure ?? "open"}`);
  keep("unknown-net", browserName, { status, asked, askedAfter: viewer.network.length - closedAt });
  // Whichever refusal the viewer reads first: the state's, or the row's.
  expect([
    `closed: get_state failed: net_not_found: No net ${OTHER} belongs to this user.`,
    `closed: could not read net ${OTHER}: 404 Not Found: {"detail":"Net not found"}`,
  ]).toContain(status);
  expect(viewer.network.length - closedAt).toBe(0);
  expect((await standIn.streams()).opened).toBe(0);
});
