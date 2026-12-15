// End-to-end test of the embedded UI against a disposable library. Never invokes flash.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { chromium } from "playwright";

const executable = resolve(process.env.DEVICEBREEDER_BIN || "../backend/target/debug/devicebreeder");
const folder = await mkdtemp(join(tmpdir(), "devicebreeder-ui-"));
const seed = {
  timestamp: new Date().toISOString(), mac: "00:11:22:33:44:55", chip: "ESP32-S3",
  port: "test-port", package: "Demo", version: "1.2.3", status: "Completed",
  detail: "Verified", duration_ms: 1250,
};
const expired = { ...seed, mac: "expired", timestamp: new Date(Date.now() - 86401000).toISOString() };
await writeFile(join(folder, "history.json"), JSON.stringify([seed, expired]));
const child = spawn(executable, ["serve", "--port", "0"], {
  cwd: folder, env: { ...process.env, DEVICEBREEDER_CONFIG_DIR: folder },
  stdio: ["ignore", "pipe", "inherit"],
});
let browser;
let page;
const errors = [];
async function preview(name) {
  if (process.env.PREVIEW_DIR) {
    await page.waitForTimeout(550);
    await page.screenshot({ path: join(process.env.PREVIEW_DIR, name + ".png"), fullPage: true });
  }
}

try {
  const api = await new Promise((ok, fail) => {
    const timer = setTimeout(() => fail(new Error("Local API did not start")), 30000);
    timer.unref();
    child.on("error", fail);
    child.on("exit", () => fail(new Error("Backend exited before startup")));
    createInterface({ input: child.stdout }).on("line", line => {
      if (/^DeviceBreeder http:\/\/127\.0\.0\.1:\d+$/.test(line)) ok(line.split(" ")[1]);
    });
  });
  browser = await chromium.launch({ executablePath: process.env.CHROME_PATH || undefined, headless: true });
  page = await browser.newPage({ viewport: { width: 1270, height: 820 }, reducedMotion: "reduce" });
  page.setDefaultTimeout(45000);
  page.on("pageerror", error => { errors.push(error.message); console.error(error.message); });
  page.on("response", res => {
    if (res.status() >= 400 && !(res.status() === 400 && res.url().endsWith("/api/packages/import"))) {
      errors.push(String(res.status()) + " " + res.url());
    }
  });
  const tab = name => page.locator(".db-nav").getByText(name, { exact: true }).click();
  const button = name => page.getByRole("button", { name, exact: true }).click();
  const state = async () => (await fetch(api + "/api/state")).json();
  await page.goto(api);
  await page.locator(".db-live[data-online=true]").waitFor();
  await preview("devices");
  assert.equal((await state()).settings.auto_flash, false);
  assert.equal((await state()).history.length, 1);
  await page.getByRole("switch", { name: "Scan for devices" }).click();
  await page.locator(".db-live[data-online=false]").waitFor();
  await page.getByRole("switch", { name: "Scan for devices" }).click();
  await page.locator(".db-live[data-online=true]").waitFor();

  async function upload(files) {
    const chosen = page.waitForEvent("filechooser");
    const done = page.waitForResponse(r => r.url().endsWith("/api/packages/import"));
    await button("Choose firmware file");
    await (await chosen).setFiles(files);
    return done;
  }

  const bad = await upload({ name: "invalid.zip", mimeType: "application/zip", buffer: Buffer.from("invalid") });
  assert(!bad.ok());
  await page.getByRole("alert").waitFor();
  assert.equal((await state()).package, null);
  const packages = process.argv.slice(2);
  for (const path of packages) {
    const imported = await (await upload(resolve(path))).json();
    assert.equal(imported.ok, true, imported.detail);
    await page.locator(".db-package h2").filter({ hasText: imported.package.name }).waitFor();
    assert.equal((await state()).package.manifest_path, imported.package.manifest_path);
    const repeated = await (await upload(resolve(path))).json();
    assert.equal(repeated.created, false);
    assert.equal(repeated.package.manifest_path, imported.package.manifest_path);
    console.log("Imported and reused", imported.package.name, imported.package.version);
  }
  await tab("Firmware");
  await page.getByText("Firmware Library", { exact: true }).waitFor();
  await preview("firmware");
  await tab("Serial");
  await page.getByText("Serial Monitor", { exact: true }).waitFor();
  await preview("serial");
  await tab("Settings");
  const count = page.getByLabel("Parallel flashes");
  await count.fill("3");
  const save = page.waitForResponse(r => r.url().endsWith("/api/settings"));
  await button("Save settings");
  assert((await save).ok());
  assert.equal((await state()).settings.max_parallel, 3);
  await preview("settings");
  await tab("History");
  await page.getByText(/00:11:22:33:44:55/).waitFor();
  await page.getByText(/Demo · 1.2.3/).waitFor();
  await preview("history");
  const search = page.getByLabel("Search history");
  await search.fill("missing");
  await page.getByText("No matching attempts").waitFor();
  await search.fill("1.2.3");
  await page.getByText(/Demo · 1.2.3/).waitFor();
  const day = page.getByRole("spinbutton").first();
  await day.press("ArrowUp");
  await page.getByText("No matching attempts").waitFor();
  await page.getByRole("switch", { name: "Filter by day" }).click();
  await page.getByText(/Demo · 1.2.3/).waitFor();
  await button("Clear history");
  await button("Cancel");
  assert.equal((await state()).history.length, 1);
  await button("Clear history");
  await button("Delete all records");
  await page.getByText("No flashes in the last 24 hours").waitFor();
  assert.deepEqual(JSON.parse(await readFile(join(folder, "history.json"), "utf8")), []);
  await tab("Devices");
  await page.setViewportSize({ width: 760, height: 640 });
  await preview("narrow");
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  const nav = page.locator(".db-nav");
  const selected = nav.locator("button[aria-checked=true]");
  const indicator = nav.locator("[data-glass-slide]");
  assert.equal(await nav.locator("canvas").count(), 0);
  assert.equal(await indicator.evaluate(el => getComputedStyle(el).transitionDuration), "0s");
  await selected.press("ArrowRight");
  await page.getByText("Firmware Library", { exact: true }).waitFor();
  assert.equal(await selected.innerText(), "Firmware");
  assert.equal(new URL(page.url()).hash, "#firmware");
  await page.keyboard.press("ArrowLeft");
  await page.waitForURL("**/#dashboard");
  assert.equal(await selected.innerText(), "Devices");

  // Interrupt the slide and check its final position on both sides of the header breakpoint.
  await page.emulateMedia({ reducedMotion: "no-preference" });
  for (const width of [1270, 965, 760, 390, 320]) {
    await page.setViewportSize({ width, height: 720 });
    await tab("Serial");
    await tab("Devices");
    await tab("Settings");
    await page.waitForURL("**/#settings");
    await page.waitForFunction(() => {
      const nav = document.querySelector(".db-nav");
      const active = nav.querySelector("button[aria-checked=true]");
      if (active?.innerText !== "Settings") return false;
      const target = active.getBoundingClientRect();
      const pill = nav.querySelector("[data-glass-slide]").getBoundingClientRect();
      return ["left", "top", "width", "height"].every(k => Math.abs(target[k] - pill[k]) < 1);
    }, null, { timeout: 3000 });
    assert(await nav.locator("button").evaluateAll(buttons =>
      buttons.every(button => button.scrollWidth <= button.clientWidth + 1)), "Clipped tab at " + width);
    assert(await nav.evaluate(el => el.getBoundingClientRect().right <= innerWidth));
  }
  assert.deepEqual(errors, []);
  console.log("DeviceBreeder desktop UI checks passed");
} catch (error) {
  if (page) {
    console.error((await page.locator("body").innerText()).slice(0, 700));
    await preview("failure");
  }
  throw error;
} finally {
  await browser?.close();
  if (child.pid && child.exitCode === null && child.signalCode === null) {
    const exit = once(child, "exit");
    child.kill("SIGINT");
    await exit;
  }
  await rm(folder, { recursive: true, force: true });
}
