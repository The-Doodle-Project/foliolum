// Browser smoke of the built editor: loads dist/web from a static server in a real Chromium, opens the
// invented demo bulletin (?demo=bulletin) and checks that the canvas painted. Every check can fail:
// a missing wasm, a startup error, a demo that does not open or a blank canvas all turn it red.
//
// The editor draws its own interface on one canvas, so its words are pixels, not DOM text. The text
// assertions are on the page's own loading screen (the DOM, before the wasm starts); what the canvas
// shows is checked by counting colours and by comparing the start screen with the opened demo.
import { expect, test } from "@playwright/test";

const START = "/index.html?webgl";
const DEMO = `${START}&demo=bulletin`;

// Collects what the page reports as wrong: console errors, uncaught exceptions, failed or 4xx/5xx requests.
function watchProblems(page) {
  const problems = [];
  page.on("console", (m) => m.type() === "error" && problems.push(`console.error: ${m.text()}`));
  page.on("pageerror", (e) => problems.push(`pageerror: ${e.message}`));
  page.on("requestfailed", (r) => problems.push(`requestfailed: ${r.url()}`));
  page.on("response", (r) => r.status() >= 400 && problems.push(`HTTP ${r.status()}: ${r.url()}`));
  return problems;
}

// Records the loading screen's text the moment it appears, since the wasm removes it once it has started.
async function recordLoadingText(page) {
  await page.addInitScript(() => {
    window.__loadingText = "";
    const look = () => {
      const el = document.getElementById("foliolum_loading");
      if (el && !window.__loadingText) window.__loadingText = el.textContent;
    };
    new MutationObserver(look).observe(document, { childList: true, subtree: true });
    document.addEventListener("DOMContentLoaded", look);
  });
}

// Waits for the wasm to start (it removes the loading screen), then the canvas is on screen.
async function waitStarted(page) {
  await expect(page.locator("#foliolum_loading")).toHaveCount(0, { timeout: 90_000 });
  await expect(page.locator("#foliolum_canvas")).toBeVisible();
}

async function canvasPng(page) {
  return (await page.locator("#foliolum_canvas").screenshot({ type: "png" })).toString("base64");
}

// How many distinct colours PNG `a` has (sampled on a grid), and what share of the sampled pixels differ from
// PNG `b`. A blank canvas has one colour; an unchanged canvas differs nowhere.
async function compare(page, a, b = "") {
  return page.evaluate(
    async ([x, y]) => {
      const read = async (b64) => {
        const bmp = await createImageBitmap(await (await fetch(`data:image/png;base64,${b64}`)).blob());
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

test("the built editor loads, opens the demo bulletin and paints", async ({ page }) => {
  const problems = watchProblems(page);
  const logs = [];
  page.on("console", (m) => logs.push(m.text()));
  await recordLoadingText(page);

  const demo = page.waitForResponse((r) => r.url().endsWith("/demo/bulletin.pub"));
  await page.goto(DEMO, { waitUntil: "domcontentloaded" });
  await waitStarted(page);

  // The start screen's words, and the graphics error panel left hidden.
  const loading = await page.evaluate(() => window.__loadingText);
  expect(loading).toContain("Foliolum");
  expect(loading).toContain("Based on DesignCraft.");
  await expect(page.locator("#foliolum_graphics_error")).toBeHidden();
  expect((await demo).status()).toBe(200);
  expect(logs.some((l) => l.includes("foliolum-web: wgpu backend"))).toBe(true);

  // The canvas has real content: the opened bulletin and the interface around it use many colours.
  await expect
    .poll(async () => (await compare(page, await canvasPng(page))).colours, { timeout: 60_000, message: "canvas stayed a flat colour" })
    .toBeGreaterThan(50);
  expect((await compare(page, await canvasPng(page))).width).toBeGreaterThan(800);

  expect(problems, problems.join("\n")).toEqual([]);
  await page.screenshot({ path: "test-results/editor.png" });
});

test("the demo bulletin changes what the canvas shows", async ({ page, browser }) => {
  await page.goto(START, { waitUntil: "domcontentloaded" });
  await waitStarted(page);
  const start = await canvasPng(page);

  const other = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  await other.goto(DEMO, { waitUntil: "domcontentloaded" });
  await waitStarted(other);
  // The opened publication adds a page, thumbnails and a document tab: a visible share of the screen.
  await expect
    .poll(async () => (await compare(other, await canvasPng(other), start)).differing, { timeout: 60_000, message: "the demo never changed the canvas" })
    .toBeGreaterThan(0.05);
  await other.close();
});
