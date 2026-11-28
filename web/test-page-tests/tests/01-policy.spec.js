// 1 and 2: the page loads under its content security policy and draws a
// net, and the policy is live.

const { colourStats } = require("../lib/png.js");
const { keep, keepFile } = require("../lib/results.js");
const { expect, test, until, programReady } = require("../lib/fixtures.js");

test("1. signed in, the page draws post-office with no console error and no policy violation", async ({
  page,
  viewer,
  standIn,
  browserName,
}, testInfo) => {
  // Sign-in as a person does it: the API's page sets the cookie and sends
  // the browser back to the page.
  await page.goto(`${standIn.apiOrigin}/sign-in?return=${encodeURIComponent(standIn.pageUrl)}`);
  expect(page.url()).toBe(standIn.pageUrl);
  await programReady(page);
  const firstNet = await viewer.firstNet();
  await viewer.untilStatus("live");
  const facts = await viewer.facts();
  expect(facts.places).toBeGreaterThan(0);

  // A few frames more, so that the screenshot is of a settled canvas.
  await page.waitForTimeout(1500);
  const png = await page.locator("#viewer").screenshot();
  await testInfo.attach("canvas.png", { body: png, contentType: "image/png" });
  keepFile("first-net", browserName, "png", png);
  const colours = colourStats(png);

  const testPage = await viewer.testPage();
  const errors = viewer.errors();
  keep("loads", browserName, {
    firstNetMs: firstNet,
    facts,
    colours,
    violations: testPage.violations,
    errors,
    warnings: viewer.warnings().map((message) => message.text.replace(/%c/g, "").replace(/color: .*$/, "")),
  });
  expect(testPage.violations, "no content security policy violation").toEqual([]);
  expect(errors, "no console error").toEqual([]);
  // Not one flat colour: more than a handful of colours, and the commonest
  // (the background) under 99% of the canvas.
  expect(colours.colours).toBeGreaterThan(8);
  expect(colours.commonest).toBeLessThan(0.99);
});

test("1. the page's Sign in link sets the cookie and the page comes back live", async ({
  page,
  viewer,
  standIn,
  browserName,
}) => {
  await page.goto(standIn.pageUrl);
  await programReady(page);
  // Without the cookie the viewer is refused and says so in the sign-in's
  // words, whichever 401 comes back first, the net's row's or its state's.
  await viewer.untilStatus(/^closed: the session has ended: 401 Unauthorized/);
  keep("signed-out-start", browserName, { status: await viewer.status() });
  await Promise.all([page.waitForEvent("load"), page.click("#sign-in")]);
  expect(page.url()).toBe(standIn.pageUrl);
  await programReady(page);
  await viewer.firstNet();
  await viewer.untilStatus("live");
  const cookies = await page.context().cookies(standIn.apiOrigin);
  const session = cookies.find((cookie) => cookie.name === "petritype_test_page_session");
  expect(session?.httpOnly).toBe(true);
  // The cookie is HttpOnly, so the page cannot read it.
  expect(await page.evaluate(() => document.cookie)).toBe("");
});

test("1. with outside=1, as for a server outside the stand-in, the page offers no Sign in, Sign out or rounds", async ({
  page,
  viewer,
}) => {
  // The stand-in's own API stands in for the outside server here.
  await viewer.live({ outside: "1" });
  for (const hidden of ["#sign-in", "#sign-out", "#rounds"]) {
    expect(await page.isHidden(hidden), `${hidden} is hidden`).toBe(true);
  }
  for (const shown of ["#stop", "#start", "#restart"]) {
    expect(await page.isEnabled(shown), `${shown} is offered`).toBe(true);
  }
  // Shutdown and start again asks nothing of the stand-in's own count of
  // streams, which an outside server does not keep.
  const mark = viewer.netMark();
  await page.click("#restart");
  await expect.poll(() => page.textContent("#log"), { timeout: 20000 }).toMatch(/after start: viewer live/);
  expect(viewer.requested(mark, /\/streams$/)).toEqual([]);
  expect(await page.textContent("#log")).not.toMatch(/failed/);
  expect(viewer.errors()).toEqual([]);
});

test("2. breach.html: the inline script without the nonce is refused and reported", async ({
  page,
  standIn,
  browserName,
}) => {
  await page.goto(`${standIn.pageOrigin}/breach.html`);
  const reported = await until(
    () => page.evaluate(() => window.__testPage.violations.length > 0),
    5000,
  );
  const violations = await page.evaluate(() => window.__testPage.violations);
  const verdict = await page.textContent("#verdict");
  keep("breach", browserName, { violations, verdict });
  expect(reported, "a securitypolicyviolation event").toBe(true);
  expect(violations[0].directive).toMatch(/^script-src/);
  expect(violations[0].blocked).toBe("inline");
  expect(verdict).toContain("did not run");
});
