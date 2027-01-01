// Shared by the browser specs: the editor draws on one canvas, so it is checked by its pixels.
import { expect } from "@playwright/test";

// Waits for the wasm to start (it removes the loading screen), then the canvas is on screen.
export async function waitStarted(page) {
  await expect(page.locator("#foliolum_loading")).toHaveCount(0, { timeout: 90_000 });
  await expect(page.locator("#foliolum_canvas")).toBeVisible();
}

export async function canvasPng(page) {
  return (await page.locator("#foliolum_canvas").screenshot({ type: "png" })).toString("base64");
}

// How many distinct colours PNG `a` has (sampled on a grid), and what share of the sampled pixels differ from
// PNG `b`. A blank canvas has one colour; an unchanged canvas differs nowhere.
export async function compare(page, a, b = "") {
  return page.evaluate(
    async ([x, y]) => {
      const read = async (b64) => {
        // Decoded here, not fetched: the release image's policy does not allow connecting to data: URLs.
        const bytes = Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));
        const bmp = await createImageBitmap(new Blob([bytes], { type: "image/png" }));
        const g = new OffscreenCanvas(bmp.width, bmp.height).getContext("2d");
        g.drawImage(bmp, 0, 0);
        return g.getImageData(0, 0, bmp.width, bmp.height);
      };
      const p = await read(x);
      const q = y ? await read(y) : p;
      const colours = new Set();
      let sampled = 0;
      let differ = 0;
      for (let row = 0; row < p.height; row += 4) {
        for (let col = 0; col < p.width; col += 4) {
          const i = (row * p.width + col) * 4;
          colours.add((p.data[i] << 16) | (p.data[i + 1] << 8) | p.data[i + 2]);
          sampled += 1;
          if (q.width === p.width && (p.data[i] !== q.data[i] || p.data[i + 1] !== q.data[i + 1] || p.data[i + 2] !== q.data[i + 2])) differ += 1;
        }
      }
      return { width: p.width, height: p.height, colours: colours.size, differing: differ / sampled };
    },
    [a, b],
  );
}
