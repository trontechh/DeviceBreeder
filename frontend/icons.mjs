// Rasterize the vector mark at each platform's native size, without network access.
import { chromium } from "playwright";
import { readFile, writeFile } from "node:fs/promises";
const root = new URL("../", import.meta.url);
const svg = await readFile(new URL("desktop/devicebreeder.svg", root));
const browser = await chromium.launch({ executablePath: process.env.CHROME_PATH || undefined });
try {
  const page = await browser.newPage();
  const sizes = [16, 24, 32, 48, 64, 128, 256];
  const header = Buffer.alloc(6 + 16 * sizes.length);
  header.writeUInt16LE(1, 2);
  header.writeUInt16LE(sizes.length, 4);
  const images = [header];
  let offset = header.length;
  for (const [index, size] of sizes.entries()) {
    const { png, rgba } = await page.evaluate(async ({ size, data }) => {
      const image = new Image();
      image.src = "data:image/svg+xml;base64," + data;
      await image.decode();
      const canvas = document.createElement("canvas");
      canvas.width = canvas.height = size;
      const ctx = canvas.getContext("2d");
      ctx.drawImage(image, 0, 0, size, size);
      return {
        png: canvas.toDataURL().split(",")[1],
        rgba: size === 64 ? Array.from(ctx.getImageData(0, 0, size, size).data) : null,
      };
    }, { size, data: svg.toString("base64") });
    const bytes = Buffer.from(png, "base64");
    if (rgba) await writeFile(new URL("desktop/window.rgba", root), Buffer.from(rgba));
    if (size === 256) await writeFile(new URL("linux-desktop/assets/icon.png", root), bytes);
    const base = 6 + index * 16;
    header[base] = header[base + 1] = size % 256;
    header.writeUInt16LE(1, base + 4);
    header.writeUInt16LE(32, base + 6);
    header.writeUInt32LE(bytes.length, base + 8);
    header.writeUInt32LE(offset, base + 12);
    images.push(bytes);
    offset += bytes.length;
  }
  await writeFile(new URL("favicon.ico", root), Buffer.concat(images));
} finally {
  await browser.close();
}
