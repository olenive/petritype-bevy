// What a screenshot of the canvas shows, read from its pixels, so that a
// test can click a place, a subnet place, a port, a token or a bar button
// of a net it did not lay out itself. It reads the light theme only, the
// colours of this viewer as built: a place's fill, light blue, and a
// token's dot, dark, inside it. Crude, and enough for a net of a handful of
// nodes drawn whole on the canvas.

const { decode } = require("./png.js");

/** The light theme's fill of a place, a subnet place's box and a port. */
const PLACE_FILL = [218, 237, 254];

function near(pixel, colour, tolerance) {
  return (
    Math.abs(pixel[0] - colour[0]) <= tolerance[0] &&
    Math.abs(pixel[1] - colour[1]) <= tolerance[1] &&
    Math.abs(pixel[2] - colour[2]) <= tolerance[2]
  );
}

function same(a, b) {
  return a[0] === b[0] && a[1] === b[1] && a[2] === b[2];
}

/**
 * The bar along the top: its colour, and its height. In each of many columns
 * the bar ends where the first run of 30 pixels not of its colour begins,
 * which steps over a button or a glyph of the status line, both shorter;
 * the height is the least over the columns, since the legend and the filter
 * bar hang under the bar at the left, and the inspector and the side panel
 * at the right, in the bar's own colour, and both may be open at once.
 */
function bar(at, width, height) {
  const barColour = at(width - 3, 2);
  const RUN = 30;
  const bottom = (x) => {
    let run = 0;
    for (let y = 0; y < height; y++) {
      if (same(at(x, y), barColour)) run = 0;
      else if (++run >= RUN) return y - RUN + 1;
    }
    return height;
  };
  let barHeight = height;
  for (let x = 2; x < width - 2; x += 8) barHeight = Math.min(barHeight, bottom(x));
  return { barColour, barHeight };
}

/**
 * Reads a canvas screenshot: `{ width, height, barHeight, buttons, places,
 * subnets, ports }`, in the screenshot's pixels. `buttons` are the bar's
 * buttons from the left, each `{ x0, x1, cx, cy, lit }`; `places`,
 * `subnets` and `ports` each `{ x0, y0, x1, y1, cx, cy }`, a place with
 * `tokens`, the centres of the dark dots inside it, and a subnet place
 * with `ports`, the ports inside its box.
 */
function readDrawing(png) {
  const { width, height, channels, pixels } = decode(png);
  const at = (x, y) => {
    const i = (y * width + x) * channels;
    return [pixels[i], pixels[i + 1], pixels[i + 2]];
  };

  // The bar along the top: its colour and its height.
  const { barColour, barHeight } = bar(at, width, height);
  // Its buttons: runs of another colour across a row near its top, past
  // the narrowest a glyph of the status line makes.
  const buttons = [];
  const row = Math.min(10, barHeight - 1);
  let start = null;
  for (let x = 0; x <= width; x++) {
    const inButton = x < width && !same(at(x, row), barColour);
    if (inButton && start === null) start = x;
    if (!inButton && start !== null) {
      if (x - start >= 15) {
        const colour = at(start + 2, row);
        buttons.push({ x0: start, x1: x - 1, cx: Math.round((start + x - 1) / 2), cy: Math.round(barHeight / 2), colour });
      }
      start = null;
    }
  }

  // The places' fill, below the bar, in connected parts.
  const fill = new Uint8Array(width * height);
  for (let y = barHeight; y < height; y++) {
    for (let x = 0; x < width; x++) {
      if (near(at(x, y), PLACE_FILL, [8, 6, 4])) fill[y * width + x] = 1;
    }
  }
  const seen = new Uint8Array(width * height);
  const parts = [];
  for (let i = 0; i < fill.length; i++) {
    if (!fill[i] || seen[i]) continue;
    const stack = [i];
    seen[i] = 1;
    let [x0, y0, x1, y1, area] = [width, height, 0, 0, 0];
    while (stack.length) {
      const j = stack.pop();
      const x = j % width;
      const y = (j - x) / width;
      area++;
      x0 = Math.min(x0, x);
      x1 = Math.max(x1, x);
      y0 = Math.min(y0, y);
      y1 = Math.max(y1, y);
      for (const k of [j - 1, j + 1, j - width, j + width]) {
        if (k >= 0 && k < fill.length && fill[k] && !seen[k] && Math.abs((k % width) - x) <= 1) {
          seen[k] = 1;
          stack.push(k);
        }
      }
    }
    const [w, h] = [x1 - x0 + 1, y1 - y0 + 1];
    if (area >= 40) parts.push({ x0, y0, x1, y1, w, h, area, cx: Math.round((x0 + x1) / 2), cy: Math.round((y0 + y1) / 2) });
  }

  const ports = parts.filter((part) => Math.max(part.w, part.h) <= 20);
  // A subnet place's box: tall, or of any shape not square with a port
  // inside it.
  const inside = (port, part) => port.cx > part.x0 && port.cx < part.x1 && port.cy > part.y0 && port.cy < part.y1;
  const subnets = parts.filter(
    (part) =>
      part.w >= 24 &&
      (part.h > 1.25 * part.w || (Math.abs(part.w - part.h) > 0.15 * part.w && ports.some((port) => inside(port, part)))),
  );
  const places = parts.filter((part) => part.w >= 20 && Math.abs(part.w - part.h) <= 0.15 * part.w);
  for (const subnet of subnets) {
    subnet.ports = ports.filter(
      (port) => port.cx > subnet.x0 && port.cx < subnet.x1 && port.cy > subnet.y0 && port.cy < subnet.y1,
    );
  }
  // A token is a dark dot inside a place: its dark pixels, in connected
  // parts. Dots that touch are one part, so a crowded place reads fewer.
  for (const place of places) {
    const key = (x, y) => `${x},${y}`;
    const dark = new Set();
    for (let y = place.y0; y <= place.y1; y++) {
      for (let x = place.x0; x <= place.x1; x++) {
        const [r, g, b] = at(x, y);
        if (r + g + b < 260) dark.add(key(x, y));
      }
    }
    const tokens = [];
    const taken = new Set();
    for (const start of dark) {
      if (taken.has(start)) continue;
      taken.add(start);
      const stack = [start];
      let [n, sx, sy] = [0, 0, 0];
      while (stack.length) {
        const [x, y] = stack.pop().split(",").map(Number);
        n++;
        sx += x;
        sy += y;
        for (const [dx, dy] of [[1, 0], [-1, 0], [0, 1], [0, -1]]) {
          const next = key(x + dx, y + dy);
          if (dark.has(next) && !taken.has(next)) {
            taken.add(next);
            stack.push(next);
          }
        }
      }
      if (n >= 4) tokens.push({ x: Math.round(sx / n), y: Math.round(sy / n) });
    }
    place.tokens = tokens;
  }
  places.sort((a, b) => a.cy - b.cy || a.cx - b.cx);
  subnets.sort((a, b) => a.cy - b.cy || a.cx - b.cx);
  return { width, height, barHeight, buttons, places, subnets, ports };
}

/**
 * Reads the filter bar down the left edge, `width` pixels wide, in a canvas
 * screenshot: its buttons as `{ x0, y0, x1, y1, cx, cy }`, in rows from the
 * top, each row `{ cy, buttons }` from the left. A button is a rectangle of
 * one colour, other than the bar's own, between 12 and 34 pixels high and
 * at least 20 wide, its label's pixels the holes in it. Whatever its
 * colour, so a lit or a dim button is read as an idle one is.
 */
function readFilterBar(png, width = 240) {
  const { width: full, height, channels, pixels } = decode(png);
  const at = (x, y) => {
    const i = (y * full + x) * channels;
    return [pixels[i], pixels[i + 1], pixels[i + 2]];
  };
  const { barColour, barHeight } = bar(at, full, height);
  const right = Math.min(width, full);
  const seen = new Uint8Array(full * height);
  const buttons = [];
  for (let y = barHeight; y < height; y++) {
    for (let x = 0; x < right; x++) {
      const i = y * full + x;
      if (seen[i]) continue;
      const colour = at(x, y);
      if (same(colour, barColour)) {
        seen[i] = 1;
        continue;
      }
      // One run of this exact colour, in connected parts.
      const stack = [i];
      seen[i] = 1;
      let [x0, y0, x1, y1, area] = [x, y, x, y, 0];
      while (stack.length) {
        const j = stack.pop();
        const px = j % full;
        const py = (j - px) / full;
        area++;
        x0 = Math.min(x0, px);
        x1 = Math.max(x1, px);
        y0 = Math.min(y0, py);
        y1 = Math.max(y1, py);
        for (const k of [j - 1, j + 1, j - full, j + full]) {
          const kx = k % full;
          if (k >= barHeight * full && k < full * height && kx < right && Math.abs(kx - px) <= 1 && !seen[k] && same(at(kx, (k - kx) / full), colour)) {
            seen[k] = 1;
            stack.push(k);
          }
        }
      }
      const [w, h] = [x1 - x0 + 1, y1 - y0 + 1];
      if (w >= 20 && h >= 12 && h <= 34 && area >= 0.5 * w * h) {
        buttons.push({ x0, y0, x1, y1, cx: Math.round((x0 + x1) / 2), cy: Math.round((y0 + y1) / 2) });
      }
    }
  }
  buttons.sort((a, b) => a.cy - b.cy || a.x0 - b.x0);
  const rows = [];
  for (const button of buttons) {
    const row = rows.find((candidate) => Math.abs(candidate.cy - button.cy) <= 4);
    if (row) row.buttons.push(button);
    else rows.push({ cy: button.cy, buttons: [button] });
  }
  for (const row of rows) row.buttons.sort((a, b) => a.x0 - b.x0);
  return { barHeight, rows };
}

module.exports = { readDrawing, readFilterBar };
