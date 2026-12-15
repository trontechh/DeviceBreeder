// Render the shipped dashboard without a running service, USB access or a real profile.
import assert from "node:assert/strict";
import { mkdir } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

const root = new URL("../", import.meta.url);
const output = new URL("docs/screenshots/", root);
const file = path => fileURLToPath(new URL(path, root));
const library = "/demo/firmware";
const now = Date.parse("2026-05-12T10:45:00Z");
const time = minutes => new Date(now - minutes * 60000).toISOString();

function firmware(name, version, chip, folder) {
  return {
    name, version, chip, ok: true,
    manifest_path: `${library}/${folder}/devicebreeder-package.json`,
    parts: [
      { address: chip === "esp32s3" ? "0x00000000" : "0x00001000", file: "bootloader.bin" },
      { address: "0x00008000", file: "partitions.bin" },
      { address: "0x00010000", file: "firmware.bin" },
    ],
  };
}
const station = firmware("Weather Station", "2.4.1", "esp32s3", "weather-2.4.1");
const sensor = firmware("Room Sensor", "1.8.0", "esp32", "sensor-1.8.0");
function record(app, minutes, port, suffix, duration_ms) {
  return {
    timestamp: time(minutes), mac: "02:00:00:00:00:" + suffix, port,
    chip: app.chip === "esp32s3" ? "ESP32-S3" : "ESP32",
    package: app.name, version: app.version, duration_ms, status: "Completed",
  };
}
const state = {
  watcher_running: true,
  health: { status: "healthy" },
  settings: { package_scan_dir: library, max_parallel: 4, default_monitor_baud: 115200, poll_interval: 1 },
  package: station,
  package_catalog: [station, sensor],
  history: [
    record(station, 3, "COM4", "03", 14200),
    record(station, 8, "COM5", "02", 16300),
    record(sensor, 28, "COM3", "01", 12600),
  ],
};
function batch() {
  const devices = [42, 78, 100, 100].map((progress, index) => {
    const port = "COM" + (index + 4);
    const active = progress < 100;
    return {
      id: port, port, description: "CP2102", chip: "ESP32-S3",
      mac: "02:00:00:00:00:0" + (index + 3), auto_supported: true,
      active, connected: true, progress, updated_at: time(0),
      status: active ? "flashing" : "completed",
      message: active ? "Writing firmware" : "Flash verified",
    };
  });
  return {
    ...state, devices, settings: { ...state.settings, auto_flash: true },
    logs: { COM4: ["Preparing Weather Station (2.4.1)", "ESP32-S3 detected", "Writing firmware"] },
    activity: devices.map(({port, message}) => ({ port, level: "info", timestamp: time(0), message })),
  };
}

await mkdir(output, { recursive: true });
const browser = await chromium.launch({ executablePath: process.env.CHROME_PATH || undefined });
try {
  const page = await browser.newPage({
    viewport: { width: 1270, height: 760 }, locale: "en-US", timezoneId: "UTC",
    reducedMotion: "reduce", serviceWorkers: "block",
  });
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.clock.setFixedTime(new Date(now));
  let snapshot = state;
  await page.routeWebSocket("**/*", socket => {
    socket.send(JSON.stringify({ type: "snapshot", data: snapshot }));
  });
  await page.route("**/*", route => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/api/state") return route.fulfill({ json: snapshot });
    if (path === "/favicon.ico") return route.fulfill({ path: file("favicon.ico") });
    if (path === "/" || /^\/static\/assets\/[\w.-]+\.(js|css)$/.test(path)) {
      const asset = path === "/" ? "index.html" : path.slice("/static/".length);
      return route.fulfill({ path: file("devicebreeder/static/dist/" + asset) });
    }
    errors.push("Unexpected request " + path);
    return route.abort();
  });
  for (const [tab, heading, height] of [
    ["dashboard", "Waiting for a device", 750],
    ["firmware", "Firmware Library", 990],
    ["history", "Flash history", 690],
    ["batch", "COM4 Details", 920],
  ]) {
    snapshot = tab === "batch" ? batch() : state;
    await page.setViewportSize({ width: tab === "batch" ? 1480 : 1270, height });
    if (tab === "batch") await page.goto("about:blank");
    await page.goto("http://devicebreeder.invalid/#" + (tab === "batch" ? "dashboard" : tab));
    await page.locator(".db-live[data-online=true]").waitFor();
    await page.getByText(heading, { exact: true }).waitFor();
    await page.evaluate(() => document.fonts.ready);
    if (tab === "batch") {
      const rows = page.locator(".db-ports tbody tr");
      assert.equal(await rows.count(), 4);
      assert.equal(await rows.getByRole("button", { name: "Stop" }).count(), 2);
      assert.equal(await rows.getByRole("button", { name: "Flash again" }).count(), 2);
      for (const width of [740, 965, 1270, 1480]) {
        await page.setViewportSize({ width, height });
        const layout = await rows.evaluateAll(entries => {
          const panel = entries[0].closest(".db-ports");
          return {
            clipped: entries.some(row => row.getBoundingClientRect().bottom > panel.getBoundingClientRect().bottom + 1),
            wrapped: entries.some(row => Array.from(row.querySelectorAll(".db-port, td:nth-child(2) .font-mono, td:nth-child(3) .inline-flex"))
              .some(label => label.clientHeight > parseFloat(getComputedStyle(label).lineHeight) + 6)),
          };
        });
        assert.deepEqual(layout, { clipped: false, wrapped: false }, "Four-port layout at " + width);
      }
      await page.getByRole("button", { name: "COM6" }).press("Enter");
      await page.getByText("COM6 Details").waitFor();
      await page.getByRole("button", { name: "COM4" }).click();
      await page.getByText("COM4 Details").waitFor();
    }
    await page.mouse.move(0, 0);
    // Let the glass overlays finish their initial paint.
    await page.waitForTimeout(500);
    if (errors.length) throw new Error(errors.join("\n"));
    await page.screenshot({ path: fileURLToPath(new URL(tab + ".png", output)), fullPage: true });
  }
} finally {
  await browser.close();
}
