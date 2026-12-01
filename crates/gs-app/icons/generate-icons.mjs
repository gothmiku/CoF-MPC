//! Generates the placeholder app/tray icon set without external tooling.
//!
//! Run with: node crates/gs-app/icons/generate-icons.mjs
//!
//! The design is deliberately simple (dark tile, green tunnel ring) so the
//! repository needs no binary design assets and the build stays reproducible.
//! Replace these files with real artwork before shipping.

import { deflateSync } from "node:zlib";
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n += 1) {
    let c = n;
    for (let k = 0; k < 8; k += 1) {
      c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    }
    table[n] = c >>> 0;
  }
  return table;
})();

function crc32(buffer) {
  let crc = 0xffffffff;
  for (const byte of buffer) {
    crc = CRC_TABLE[(crc ^ byte) & 0xff] ^ (crc >>> 8);
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function chunk(type, data) {
  const length = Buffer.alloc(4);
  length.writeUInt32BE(data.length, 0);
  const body = Buffer.concat([Buffer.from(type, "ascii"), data]);
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(body), 0);
  return Buffer.concat([length, body, crc]);
}

/// Draws the icon and returns RGBA pixels.
function pixels(size) {
  const rgba = Buffer.alloc(size * size * 4);
  const center = (size - 1) / 2;
  const outer = size * 0.44;
  const ring = size * 0.30;
  const dot = size * 0.13;
  for (let y = 0; y < size; y += 1) {
    for (let x = 0; x < size; x += 1) {
      const dx = x - center;
      const dy = y - center;
      const distance = Math.hypot(dx, dy);
      const offset = (y * size + x) * 4;
      // Rounded dark tile.
      if (distance > outer) {
        continue;
      }
      rgba[offset] = 0x16;
      rgba[offset + 1] = 0x1b;
      rgba[offset + 2] = 0x22;
      rgba[offset + 3] = 255;
      // Green ring, then a lighter hub.
      if (Math.abs(distance - ring) < size * 0.055) {
        rgba[offset] = 0x3f;
        rgba[offset + 1] = 0xb9;
        rgba[offset + 2] = 0x50;
      } else if (distance < dot) {
        rgba[offset] = 0x58;
        rgba[offset + 1] = 0xa6;
        rgba[offset + 2] = 0xff;
      }
    }
  }
  return rgba;
}

function png(size) {
  const header = Buffer.alloc(13);
  header.writeUInt32BE(size, 0);
  header.writeUInt32BE(size, 4);
  header[8] = 8; // bit depth
  header[9] = 6; // RGBA
  header[10] = 0;
  header[11] = 0;
  header[12] = 0;

  const rgba = pixels(size);
  const raw = Buffer.alloc((size * 4 + 1) * size);
  for (let y = 0; y < size; y += 1) {
    raw[y * (size * 4 + 1)] = 0; // filter: none
    rgba.copy(raw, y * (size * 4 + 1) + 1, y * size * 4, (y + 1) * size * 4);
  }

  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", header),
    chunk("IDAT", deflateSync(raw, { level: 9 })),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

function ico(entries) {
  const header = Buffer.alloc(6);
  header.writeUInt16LE(0, 0);
  header.writeUInt16LE(1, 2);
  header.writeUInt16LE(entries.length, 4);

  let offset = 6 + entries.length * 16;
  const directory = [];
  for (const entry of entries) {
    const item = Buffer.alloc(16);
    item[0] = entry.size >= 256 ? 0 : entry.size;
    item[1] = entry.size >= 256 ? 0 : entry.size;
    item[2] = 0;
    item[3] = 0;
    item.writeUInt16LE(1, 4);
    item.writeUInt16LE(32, 6);
    item.writeUInt32LE(entry.png.length, 8);
    item.writeUInt32LE(offset, 12);
    directory.push(item);
    offset += entry.png.length;
  }
  return Buffer.concat([header, ...directory, ...entries.map((e) => e.png)]);
}

function icns(pngData) {
  const elementHeader = Buffer.alloc(8);
  elementHeader.write("ic09", 0, "ascii"); // 512x512 PNG
  elementHeader.writeUInt32BE(pngData.length + 8, 4);
  const body = Buffer.concat([elementHeader, pngData]);
  const header = Buffer.alloc(8);
  header.write("icns", 0, "ascii");
  header.writeUInt32BE(body.length + 8, 4);
  return Buffer.concat([header, body]);
}

mkdirSync(here, { recursive: true });

const sizes = new Map([
  [32, png(32)],
  [128, png(128)],
  [256, png(256)],
  [512, png(512)],
]);

writeFileSync(join(here, "32x32.png"), sizes.get(32));
writeFileSync(join(here, "128x128.png"), sizes.get(128));
writeFileSync(join(here, "128x128@2x.png"), sizes.get(256));
writeFileSync(join(here, "icon.png"), sizes.get(512));
writeFileSync(join(here, "icon.ico"), ico([
  { size: 32, png: sizes.get(32) },
  { size: 256, png: sizes.get(256) },
]));
writeFileSync(join(here, "icon.icns"), icns(sizes.get(512)));

console.log("wrote placeholder icons to", here);
