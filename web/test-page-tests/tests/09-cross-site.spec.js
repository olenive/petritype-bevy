// 9: the cross-site cookie. The page on `localhost`, the API on `127.0.0.1`:
// two sites, as production's frontend and control plane are. The cookie is
// `SameSite=None; Secure` over plain HTTP on the loopback address. Does the
// engine keep it, and send it from the page to the other site? Recorded
// per engine; the answer is a finding, not a pass or a failure.

const { keep } = require("../lib/results.js");
const { test, until, programReady } = require("../lib/fixtures.js");

test.use({ standInOptions: { apiHost: "127.0.0.1", crossSiteCookie: true } });

test("9. a SameSite=None; Secure cookie over HTTP on loopback, sent from localhost to 127.0.0.1", async ({
  page,
  viewer,
  standIn,
  browserName,
}, testInfo) => {
  // Sign-in by a top-level visit to the API's site, as a person makes it.
  await page.goto(`${standIn.apiOrigin}/sign-in?return=${encodeURIComponent(standIn.pageUrl)}`);
  // Every cookie the context holds: asked for by the API's http:// address,
  // Playwright would leave a Secure cookie out.
  const cookies = await page.context().cookies();
  const kept =
    cookies.find((cookie) => cookie.name === "petritype_test_page_session" && cookie.domain === "127.0.0.1") ?? null;
  await programReady(page);
  const settled = await until(async () => /^(live|closed)/.test(await viewer.status()), 20000);
  const sent = viewer.network.filter((request) => request.url.startsWith(standIn.apiOrigin));
  const finding = {
    apiOrigin: standIn.apiOrigin,
    pageOrigin: standIn.pageOrigin,
    kept: kept && { sameSite: kept.sameSite, secure: kept.secure, httpOnly: kept.httpOnly },
    settled,
    status: await viewer.status(),
    firstRequests: sent.slice(0, 4).map((request) => `${request.method} ${request.path}: ${request.status ?? request.failure}`),
    violations: (await viewer.testPage()).violations,
  };
  keep("cross-site", browserName, finding);
  testInfo.annotations.push({
    type: "finding",
    description: `cookie kept: ${kept ? "yes" : "no"}; viewer: ${finding.status}`,
  });
});
