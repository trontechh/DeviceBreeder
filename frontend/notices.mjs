// Copy license texts for the libraries shipped in the checked-in dashboard.
import { readFile, readdir, writeFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { join } from "node:path";

const base = fileURLToPath(new URL("./", import.meta.url));
const { packages } = JSON.parse(await readFile(join(base, "package-lock.json"), "utf8"));
const groups = new Map();
for (const [key, info] of Object.entries(packages)) {
  if (!key || (info.dev && key !== "node_modules/tailwindcss")) continue;
  const name = key.replace(/^node_modules\//, "");
  if (name.startsWith("@types/") || name === "csstype") continue;
  const dir = join(base, key);
  const files = (await readdir(dir)).filter(file => /^(license|notice)(\.md|\.txt)?$/i.test(file));
  const paths = files.map(file => join(dir, file));
  // Some Radix primitives omit the shared MIT license from their npm archives.
  if (!paths.length && name.startsWith("@radix-ui/") && info.license === "MIT") {
    paths.push(join(base, "node_modules/@radix-ui/react-scroll-area/LICENSE"));
  }
  if (!paths.length) throw new Error("Missing license text for " + name);
  for (const path of paths) {
    const text = (await readFile(path, "utf8")).replace(/\r\n/g, "\n").trim().replace(/[ \t]+$/gm, "");
    const members = groups.get(text) || [];
    members.push(name + " " + info.version);
    groups.set(text, members);
  }
}
const parts = [
  "DeviceBreeder dashboard dependencies",
  "Generated with node frontend/notices.mjs from the locked npm packages.\n" +
    "Liquid Glass is licensed separately in frontend/src/components/liquid-glass/LICENSE.",
];
for (const [text, names] of groups) parts.push(names.join("\n") + "\n\n" + text);
await writeFile(join(base, "../docs/dashboard-notices.txt"), parts.join("\n\n" + "-".repeat(72) + "\n\n") + "\n");
