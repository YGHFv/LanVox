// Dependency-free RGBA PNG / Windows ICO generator. Run with `pnpm icons`.
import { cpSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { deflateSync } from "node:zlib";

const directory = fileURLToPath(new URL("../../src-tauri/icons/", import.meta.url));
mkdirSync(directory, { recursive: true });

function crc32(bytes) {
  let crc = 0xffffffff;
  for (const byte of bytes) {
    crc ^= byte;
    for (let bit = 0; bit < 8; bit++) crc = (crc >>> 1) ^ ((crc & 1) ? 0xedb88320 : 0);
  }
  return (crc ^ 0xffffffff) >>> 0;
}
function chunk(type, data) {
  const name = Buffer.from(type);
  const length = Buffer.alloc(4);
  length.writeUInt32BE(data.length);
  const checksum = Buffer.alloc(4);
  checksum.writeUInt32BE(crc32(Buffer.concat([name, data])));
  return Buffer.concat([length, name, data, checksum]);
}
function roundedRect(x, y, left, top, width, height, radius) {
  const dx = Math.max(left + radius - x, 0, x - (left + width - radius));
  const dy = Math.max(top + radius - y, 0, y - (top + height - radius));
  return dx * dx + dy * dy <= radius * radius;
}
function png(size) {
  const rows = Buffer.alloc((size * 4 + 1) * size);
  const bars = [{ x: .245, y: .405, h: .19 }, { x: .39, y: .245, h: .51 }, { x: .535, y: .34, h: .32 }, { x: .68, y: .44, h: .12 }];
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) {
      const rgba = [0, 0, 0, 0];
      // Four samples keep the small icon edges smooth without any imaging package.
      for (const sy of [.25, .75]) for (const sx of [.25, .75]) {
        const u = (x + sx) / size;
        const v = (y + sy) / size;
        if (!roundedRect(u, v, .025, .025, .95, .95, .235)) continue;
        const isBar = bars.some((bar) => roundedRect(u, v, bar.x, bar.y, .078, bar.h, .039));
        const blend = (u + v) / 2;
        const color = isBar ? [247, 242, 255] : [172 - 54 * blend, 142 - 63 * blend, 247 - 34 * blend];
        for (let channel = 0; channel < 3; channel++) rgba[channel] += color[channel] / 4;
        rgba[3] += 255 / 4;
      }
      const offset = y * (size * 4 + 1) + 1 + x * 4;
      // PNG stores unpremultiplied channels.
      for (let channel = 0; channel < 3; channel++) rows[offset + channel] = rgba[3] ? Math.round(rgba[channel] * 255 / rgba[3]) : 0;
      rows[offset + 3] = Math.round(rgba[3]);
    }
  }
  const header = Buffer.alloc(13);
  header.writeUInt32BE(size, 0);
  header.writeUInt32BE(size, 4);
  header[8] = 8;
  header[9] = 6; // 8-bit RGBA, as required by tauri-build.
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", header), chunk("IDAT", deflateSync(rows)), chunk("IEND", Buffer.alloc(0))]);
}

const sizes = [32, 128, 256];
const images = sizes.map(png);
for (let index = 0; index < sizes.length; index++) writeFileSync(`${directory}/${sizes[index] === 256 ? "icon" : `${sizes[index]}x${sizes[index]}`}.png`, images[index]);
const header = Buffer.alloc(6 + 16 * sizes.length);
header.writeUInt16LE(1, 2);
header.writeUInt16LE(sizes.length, 4);
let offset = header.length;
for (let index = 0; index < sizes.length; index++) {
  const entry = 6 + index * 16;
  header[entry] = sizes[index] === 256 ? 0 : sizes[index];
  header[entry + 1] = header[entry];
  header.writeUInt16LE(1, entry + 4);
  header.writeUInt16LE(32, entry + 6);
  header.writeUInt32LE(images[index].length, entry + 8);
  header.writeUInt32LE(offset, entry + 12);
  offset += images[index].length;
}
writeFileSync(`${directory}/icon.ico`, Buffer.concat([header, ...images]));
console.log(`Generated 32 / 128 / 256px RGBA PNGs and a 3-image ICO in ${directory}`);

// Use Tauri's platform sizing so Android always derives from the same source.
const packaging = fileURLToPath(new URL("../../../../.packaging/", import.meta.url));
mkdirSync(packaging, { recursive: true });
const scratch = mkdtempSync(resolve(packaging, "icons-"));
try {
  const cli = fileURLToPath(new URL("../../node_modules/@tauri-apps/cli/tauri.js", import.meta.url));
  const result = spawnSync(process.execPath, [cli, "icon", resolve(directory, "icon.png"), "--output", scratch], { stdio: "inherit" });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error(`Tauri icon generation failed (${result.status})`);
  cpSync(resolve(scratch, "android"), resolve(directory, "android"), { recursive: true });
} finally {
  if (!resolve(scratch).startsWith(resolve(packaging) + sep)) throw new Error("Unsafe icon scratch directory");
  rmSync(scratch, { recursive: true, force: true });
}
