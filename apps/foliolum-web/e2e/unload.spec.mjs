// Leaving the page (close, reload): the browser asks first while a document has unsaved changes, and
// only then. Every test clicks in the editor, since a browser shows this prompt only after a user gesture.
import { expect, test } from "@playwright/test";

import { canvasPng, compare, waitStarted } from "./helpers.mjs";

const DEMO = "/index.html?webgl&demo=bulletin";
// A point of the canvas clear of the ribbon, the panels and the page.
const PASTEBOARD = { x: 300, y: 500 };

// Opens the demo bulletin and clicks the empty pasteboard beside the page.
async function openDemo(page) {
  await page.goto("/index.html?webgl", { waitUntil: "domcontentloaded" });
  await waitStarted(page);
  const start = await canvasPng(page);
  await page.goto(DEMO, { waitUntil: "domcontentloaded" });
  await waitStarted(page);
  await expect
    .poll(async () => (await compare(page, await canvasPng(page), start)).differing, { timeout: 60_000 })
    .toBeGreaterThan(0.05);
  await page.locator("#foliolum_canvas").click({ position: PASTEBOARD });
}

// Deletes everything on the page, and waits until the canvas shows it.
async function edit(page) {
  const before = await canvasPng(page);
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.press("Delete");
  await expect
    .poll(async () => (await compare(page, await canvasPng(page), before)).differing, { timeout: 60_000, message: "the edit never showed" })
    .toBeGreaterThan(0.02);
}

// Closes the tab as a person would. "prompted": the browser asked (and we stayed); "closed": it did not.
async function tryClose(page) {
  const outcome = Promise.race([
    page.waitForEvent("dialog").then(async (dialog) => {
      expect(dialog.type()).toBe("beforeunload");
      await dialog.dismiss();
      return "prompted";
    }),
    page.waitForEvent("close").then(() => "closed"),
  ]);
  await page.close({ runBeforeUnload: true });
  return outcome;
}

// What a `beforeunload` event carries back from the page. Chromium before 119 asks only when
// `returnValue` is set; newer ones are content with `preventDefault`, so the dialog alone can't tell.
async function answer(page) {
  return page.evaluate(() => {
    const event = document.createEvent("BeforeUnloadEvent");
    event.initEvent("beforeunload", false, true);
    window.dispatchEvent(event);
    return { prevented: event.defaultPrevented, returnValueSet: event.returnValue !== "" };
  });
}

const ASKS = { prevented: true, returnValueSet: true };

test("a document with no changes closes without asking", async ({ page }) => {
  await openDemo(page);
  expect(await answer(page)).toEqual({ prevented: false, returnValueSet: false });
  expect(await tryClose(page)).toBe("closed");
});

test("unsaved changes ask before the tab closes", async ({ page }) => {
  await openDemo(page);
  await edit(page);
  expect(await answer(page)).toEqual(ASKS);
  expect(await tryClose(page)).toBe("prompted");
  expect(page.isClosed()).toBe(false);
});

test("a document just saved closes without asking", async ({ page }) => {
  await openDemo(page);
  await edit(page);
  const download = page.waitForEvent("download");
  await page.keyboard.press("ControlOrMeta+s");
  await download;
  expect(await tryClose(page)).toBe("closed");
});

test("unsaved changes still ask after the graphics connection is lost", async ({ page }) => {
  await openDemo(page);
  await edit(page);
  await page.locator("#foliolum_canvas").dispatchEvent("webglcontextlost");
  await expect(page.getByRole("button", { name: /^Save a Copy/ })).toBeVisible();
  expect(await answer(page)).toEqual(ASKS);
  expect(await tryClose(page)).toBe("prompted");
});
