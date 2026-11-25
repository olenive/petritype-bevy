// 7: a sign-in that ends. The viewer stops, says the session has ended,
// and does not keep asking.

const { keep } = require("../lib/results.js");
const { expect, test, wait, programReady } = require("../lib/fixtures.js");

/** The status once a 401 has ended the transport, whichever request it answered. */
const ENDED = /^closed: the session has ended: 401 Unauthorized/;

test("7. signed out on the stand-in while watching: the next request ends the viewer, with no retries", async ({
  page,
  viewer,
  standIn,
  browserName,
}) => {
  await viewer.live();
  const before = await standIn.streams();
  // The session ends on the stand-in, as a sign-out elsewhere would end it.
  const signOut = await page.context().request.get(`${standIn.apiOrigin}/sign-out`, { maxRedirects: 0 });
  expect(signOut.status()).toBe(303);
  // The open stream was signed in when it opened, so nothing ends until
  // the viewer next asks for something: a Step.
  await wait(1000);
  const statusBeforeStep = await viewer.status();
  const mark = viewer.netMark();
  await viewer.focusCanvas();
  await page.keyboard.press("ArrowRight");
  await viewer.untilStatus(ENDED, 10000);
  const endedAt = viewer.netMark();
  await wait(10000);
  const after = await standIn.streams();
  const asked = viewer.network.slice(mark).map((request) => `${request.method} ${request.path}: ${request.status ?? request.failure ?? "open"}`);
  const finding = {
    statusBeforeStep,
    status: await viewer.status(),
    asked,
    askedAfterEnd: viewer.network.length - endedAt,
    before,
    after,
  };
  keep("session-ends", browserName, finding);
  expect(statusBeforeStep).toBe("live");
  expect(finding.status).toMatch(ENDED);
  // No hammering: nothing asked for after the refusal, and no stream opened.
  expect(finding.askedAfterEnd).toBe(0);
  expect(after.opened).toBe(before.opened);
  // Nothing of the ended connection stays open on the stand-in.
  expect(after.open, "the ended connection's stream is closed").toBe(0);
});

test("7. the page's Sign out link: the page comes back signed out, says so, and does not retry", async ({
  page,
  viewer,
  standIn,
  browserName,
}) => {
  await viewer.live();
  await Promise.all([page.waitForEvent("load"), page.click("#sign-out")]);
  expect(page.url()).toBe(standIn.pageUrl);
  await programReady(page);
  await viewer.untilStatus(ENDED, 15000);
  const mark = viewer.netMark();
  const before = await standIn.streams();
  await wait(10000);
  const after = await standIn.streams();
  keep("session-signed-out", browserName, {
    status: await viewer.status(),
    before,
    after,
    askedAfter: viewer.network.length - mark,
  });
  expect(viewer.network.length - mark).toBe(0);
  expect(after.opened).toBe(before.opened);
  expect(after.open).toBe(0);
});
