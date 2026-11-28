// The bar along the canvas's top in a narrow frame: screenshots of the
// canvas with the frame 700 and 500 pixels wide, as a page's drawing column
// often is, and where the bar's buttons end against the canvas's right edge.

const { test, expect, keepFindings, shootCanvas, Canvas } = require("../lib/outside.js");

for (const width of [700, 500]) {
  test.describe(`${width} pixels wide`, () => {
    test.use({ viewport: { width, height: 800 } });

    test(`the bar in a frame ${width} pixels wide`, async ({ page, viewer, network, netId, browserName }) => {
      const from = Date.now();
      await viewer.open({ theme: "light" });
      await viewer.firstNet();
      await viewer.untilStatus("live", 20000);
      const drawing = await new Canvas(page).drawing(1000);
      await shootCanvas(page, `narrow-${width}-${browserName}`);
      const last = drawing.buttons.at(-1);
      keepFindings(
        `narrow-${width}`,
        browserName,
        {
          canvas: [drawing.width, drawing.height],
          buttons: drawing.buttons.map((button) => [button.x0, button.x1]),
          lastButtonEnds: last?.x1,
          touchesTheEdge: last ? last.x1 >= drawing.width - 1 : null,
        },
        network,
        from,
        new Map([[netId, "{net}"]]),
      );
      expect(drawing.buttons.length).toBeGreaterThan(0);
    });
  });
}
