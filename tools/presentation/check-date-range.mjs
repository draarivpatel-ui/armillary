// Measures the Almanac date range control in real Chromium and WebKit builds.
// Usage: node tools/presentation/check-date-range.mjs <out-dir>   (first: cd app && VITE_ARMILLARY_PRESENTATION=1 npm run build)
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const out = path.resolve(process.argv[2] ?? "");
if (!process.argv[2]) {
  console.error("usage: node tools/presentation/check-date-range.mjs <out-dir>");
  process.exit(64);
}
if (out === root || out.startsWith(root + path.sep)) {
  console.error(`refusing: out-dir ${out} is inside the repo`);
  process.exit(65);
}
fs.mkdirSync(out, { recursive: true });

const { chromium, webkit } = await import(path.join(root, "app/node_modules/playwright/index.mjs")).catch(() => import("playwright"));
const { createScreenshotServer } = await import(path.join(root, "app/scripts/server.js"));
const server = createScreenshotServer(path.join(root, "app/dist"));
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const base = `http://127.0.0.1:${server.address().port}/?presentation=1`;

const expected = "Dec 28, 2026 to Jan 2, 2027";
const months = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];

async function gotoMonth(page, wantedYear, wantedMonth) {
  const heading = page.getByTestId("calendar-month-heading");
  for (let step = 0; step < 36; step += 1) {
    const text = (await heading.textContent())?.trim() ?? "";
    const [name, yearText] = text.split(" ");
    const month = months.indexOf(name);
    const year = Number(yearText);
    if (year === wantedYear && month === wantedMonth) return;
    if (month < 0 || !Number.isFinite(year)) throw new Error(`unknown calendar heading: ${text}`);
    const forward = (wantedYear - year) * 12 + wantedMonth - month > 0;
    await page.getByRole("button", { name: forward ? "Next month" : "Previous month" }).click();
  }
  throw new Error(`the calendar did not reach ${months[wantedMonth]} ${wantedYear}`);
}

async function chooseRange(page) {
  await page.getByRole("button", { name: /Date range/i }).click();
  await page.waitForSelector('[data-testid="date-range-popover"]', { timeout: 15000 });
  await gotoMonth(page, 2026, 11);
  await page.getByRole("gridcell", { name: "December 28, 2026" }).click();
  await gotoMonth(page, 2027, 0);
  await page.getByRole("gridcell", { name: "January 2, 2027" }).click();
  await page.keyboard.press("Escape");
  await page.waitForSelector('[data-testid="date-range-popover"]', { state: "detached", timeout: 15000 });
}

async function measureOne(browserType, browserName) {
  const browser = await browserType.launch({ headless: true });
  const runs = [];
  try {
    for (const width of [960, 1100, 1440]) {
      const page = await browser.newPage({ viewport: { width, height: 900 }, deviceScaleFactor: 1 });
      page.setDefaultTimeout(15000);
      await page.goto(base);
      await page.waitForFunction(() => Boolean(window.__armillaryTour), null, { timeout: 15000 });
      await page.locator("body").click({ position: { x: 5, y: 890 } }).catch(() => {});
      await page.keyboard.press("2");
      await page.waitForSelector('[data-testid="almanac-session-item"]', { timeout: 15000 });
      await chooseRange(page);
      for (const textScale of [1, 2]) {
        await page.evaluate((scale) => {
          document.documentElement.style.zoom = String(scale);
        }, textScale);
        await page.waitForTimeout(150);
        const measured = await page.evaluate(() => {
          const trigger = document.querySelector(".obs-date-range-trigger");
          const label = document.querySelector(".obs-date-range-label");
          const fields = document.querySelector(".almanac-filters__fields");
          if (!(trigger instanceof HTMLElement) || !(label instanceof HTMLElement) || !(fields instanceof HTMLElement)) {
            throw new Error("the Almanac date range control is missing");
          }
          const box = trigger.getBoundingClientRect();
          const style = getComputedStyle(trigger);
          const labelStyle = getComputedStyle(label);
          return {
            text: label.textContent?.trim() ?? "",
            triggerWidth: box.width,
            triggerHeight: box.height,
            computedWidth: Number.parseFloat(style.width),
            computedMinHeight: Number.parseFloat(style.minHeight),
            labelClientWidth: label.clientWidth,
            labelScrollWidth: label.scrollWidth,
            labelClientHeight: label.clientHeight,
            labelScrollHeight: label.scrollHeight,
            labelLineHeight: labelStyle.lineHeight,
            labelWhiteSpace: labelStyle.whiteSpace,
            rowControls: Array.from(fields.children).map((el, index) => {
              const r = el.getBoundingClientRect();
              return { index, x: r.x, y: r.y, width: r.width, height: r.height, className: el.className };
            }),
            zoom: getComputedStyle(document.documentElement).zoom,
          };
        });
        const fullText = measured.text === expected;
        const horizontallyReadable = measured.labelScrollWidth <= measured.labelClientWidth + 1;
        const verticallyReadable = measured.labelScrollHeight <= measured.labelClientHeight + 1;
        const widthUnchanged = measured.computedWidth <= 216.75;
        const pass = fullText && horizontallyReadable && verticallyReadable && widthUnchanged;
        runs.push({ browser: browserName, width, textScale, pass, fullText, horizontallyReadable, verticallyReadable, widthUnchanged, ...measured });
      }
      await page.close();
    }
  } finally {
    await browser.close();
  }
  return runs;
}

const runs = [];
try {
  runs.push(...await measureOne(chromium, "chromium"));
  runs.push(...await measureOne(webkit, "webkit"));
} finally {
  server.close();
}
const report = { expected, textScaleMeaning: "1 is the default and 2 is 200 percent browser zoom", runs };
fs.writeFileSync(path.join(out, "date-range-layout.json"), JSON.stringify(report, null, 2));
for (const run of runs) {
  console.log(`${run.pass ? "ok" : "FAIL"} ${run.browser} ${run.width}px scale ${run.textScale}: trigger ${run.triggerWidth}x${run.triggerHeight}, label scroll ${run.labelScrollWidth}x${run.labelScrollHeight}, client ${run.labelClientWidth}x${run.labelClientHeight}`);
}
const failed = runs.filter((run) => !run.pass);
if (failed.length > 0) {
  console.error(`date range layout failed in ${failed.length} browser measurements`);
  process.exit(1);
}
console.log(`date range layout passed in ${runs.length} browser measurements`);
