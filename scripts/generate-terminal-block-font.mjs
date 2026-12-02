#!/usr/bin/env node
/**
 * Generates `src/components/terminal/pi-term-blocks-macos.ttf`: a minimal
 * TrueType font covering Unicode Block Elements (U+2580–U+2590, U+2594–U+259F)
 * with metrics matching macOS `ui-monospace` (SF Mono: unitsPerEm=2048,
 * ascent=1980, descent=-432, lineGap=0, advanceWidth=1266).
 *
 * macOS SF Mono and Menlo draw half/full block glyphs only within a 1.0em box
 * while their line box is 1.18em, leaving a ~2.5px gap at the top of every row
 * in xterm.js's DOM renderer (causing background bleed above `▀` and horizontal
 * gaps between stacked rows such as Pi's startup logo).
 *
 * Run: `node scripts/generate-terminal-block-font.mjs`
 */
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const UPM = 2048;
const ASC = 1980;
const DESC = -432;
const ADV = 1266;
// Slight outer bleed closes subpixel rounding seams at 1x/2x DPR while
// xterm.js row containers (`overflow: hidden`) clip cleanly to cell bounds.
const TOP_BLEED = 64;
const BOT_BLEED = 64;
const SIDE_BLEED = 8;

const Y_TOP = ASC + TOP_BLEED;
const Y_BOT = DESC - BOT_BLEED;
const H = ASC - DESC; // 2412
const X_LEFT = -SIDE_BLEED;
const X_RIGHT = ADV + SIDE_BLEED;
const X_MID = Math.round(ADV / 2); // 633
const Y_MID = Math.round((ASC + DESC) / 2); // 774

// Clockwise contour in TrueType coordinates = filled rectangle.
const rect = (x0, y0, x1, y1) => [
  [x0, y0],
  [x0, y1],
  [x1, y1],
  [x1, y0],
];

const yFrac = (k) => Math.round(DESC + (H * k) / 8);
const xFrac = (k) => Math.round((ADV * k) / 8);

const glyphDefs = new Map([
  // U+2580 ▀ UPPER HALF BLOCK
  [0x2580, [rect(X_LEFT, Y_MID, X_RIGHT, Y_TOP)]],
  // U+2581..U+2587 LOWER 1/8..7/8 BLOCKS
  [0x2581, [rect(X_LEFT, Y_BOT, X_RIGHT, yFrac(1))]],
  [0x2582, [rect(X_LEFT, Y_BOT, X_RIGHT, yFrac(2))]],
  [0x2583, [rect(X_LEFT, Y_BOT, X_RIGHT, yFrac(3))]],
  [0x2584, [rect(X_LEFT, Y_BOT, X_RIGHT, Y_MID)]],
  [0x2585, [rect(X_LEFT, Y_BOT, X_RIGHT, yFrac(5))]],
  [0x2586, [rect(X_LEFT, Y_BOT, X_RIGHT, yFrac(6))]],
  [0x2587, [rect(X_LEFT, Y_BOT, X_RIGHT, yFrac(7))]],
  // U+2588 █ FULL BLOCK
  [0x2588, [rect(X_LEFT, Y_BOT, X_RIGHT, Y_TOP)]],
  // U+2589..U+258F LEFT 7/8..1/8 BLOCKS
  [0x2589, [rect(X_LEFT, Y_BOT, xFrac(7), Y_TOP)]],
  [0x258a, [rect(X_LEFT, Y_BOT, xFrac(6), Y_TOP)]],
  [0x258b, [rect(X_LEFT, Y_BOT, xFrac(5), Y_TOP)]],
  [0x258c, [rect(X_LEFT, Y_BOT, X_MID, Y_TOP)]],
  [0x258d, [rect(X_LEFT, Y_BOT, xFrac(3), Y_TOP)]],
  [0x258e, [rect(X_LEFT, Y_BOT, xFrac(2), Y_TOP)]],
  [0x258f, [rect(X_LEFT, Y_BOT, xFrac(1), Y_TOP)]],
  // U+2590 ▐ RIGHT HALF BLOCK
  [0x2590, [rect(X_MID, Y_BOT, X_RIGHT, Y_TOP)]],
  // U+2594 ▔ UPPER ONE EIGHTH BLOCK
  [0x2594, [rect(X_LEFT, yFrac(7), X_RIGHT, Y_TOP)]],
  // U+2595 ▕ RIGHT ONE EIGHTH BLOCK
  [0x2595, [rect(xFrac(7), Y_BOT, X_RIGHT, Y_TOP)]],
  // U+2596..U+259F QUADRANTS
  [0x2596, [rect(X_LEFT, Y_BOT, X_MID, Y_MID)]],
  [0x2597, [rect(X_MID, Y_BOT, X_RIGHT, Y_MID)]],
  [0x2598, [rect(X_LEFT, Y_MID, X_MID, Y_TOP)]],
  [0x2599, [rect(X_LEFT, Y_BOT, X_MID, Y_TOP), rect(X_MID, Y_BOT, X_RIGHT, Y_MID)]],
  [0x259a, [rect(X_LEFT, Y_MID, X_MID, Y_TOP), rect(X_MID, Y_BOT, X_RIGHT, Y_MID)]],
  [0x259b, [rect(X_LEFT, Y_BOT, X_MID, Y_TOP), rect(X_MID, Y_MID, X_RIGHT, Y_TOP)]],
  [0x259c, [rect(X_LEFT, Y_MID, X_RIGHT, Y_TOP), rect(X_MID, Y_BOT, X_RIGHT, Y_MID)]],
  [0x259d, [rect(X_MID, Y_MID, X_RIGHT, Y_TOP)]],
  [0x259e, [rect(X_MID, Y_MID, X_RIGHT, Y_TOP), rect(X_LEFT, Y_BOT, X_MID, Y_MID)]],
  [0x259f, [rect(X_MID, Y_BOT, X_RIGHT, Y_TOP), rect(X_LEFT, Y_BOT, X_MID, Y_MID)]],
]);

const codepoints = Array.from(glyphDefs.keys()).sort((a, b) => a - b);
const glyphs = [
  { cp: null, contours: [] }, // glyph 0: .notdef
  ...codepoints.map((cp) => ({ cp, contours: glyphDefs.get(cp) })),
];

function encodeSimpleGlyph(contours) {
  if (contours.length === 0) return Buffer.alloc(0);
  let xMin = Infinity;
  let yMin = Infinity;
  let xMax = -Infinity;
  let yMax = -Infinity;
  const pts = [];
  const endPts = [];
  for (const contour of contours) {
    for (const [x, y] of contour) {
      if (x < xMin) xMin = x;
      if (y < yMin) yMin = y;
      if (x > xMax) xMax = x;
      if (y > yMax) yMax = y;
      pts.push([x, y]);
    }
    endPts.push(pts.length - 1);
  }
  const nContours = contours.length;
  const nPts = pts.length;
  const rawLen = 10 + 2 * nContours + 2 + nPts + 4 * nPts;
  const paddedLen = (rawLen + 3) & ~3;
  const b = Buffer.alloc(paddedLen);
  let o = 0;
  b.writeInt16BE(nContours, o); o += 2;
  b.writeInt16BE(xMin, o); o += 2;
  b.writeInt16BE(yMin, o); o += 2;
  b.writeInt16BE(xMax, o); o += 2;
  b.writeInt16BE(yMax, o); o += 2;
  for (const ep of endPts) { b.writeUInt16BE(ep, o); o += 2; }
  b.writeUInt16BE(0, o); o += 2; // instructionLength
  for (let i = 0; i < nPts; i++) b.writeUInt8(0x01, o++);
  let prevX = 0;
  for (const [x] of pts) { b.writeInt16BE(x - prevX, o); o += 2; prevX = x; }
  let prevY = 0;
  for (const [, y] of pts) { b.writeInt16BE(y - prevY, o); o += 2; prevY = y; }
  return b;
}

const glyfChunks = [];
const locaOffsets = [];
let glyfOffset = 0;
let maxPts = 0;
let maxContours = 0;
for (const g of glyphs) {
  locaOffsets.push(glyfOffset);
  const gb = encodeSimpleGlyph(g.contours);
  glyfChunks.push(gb);
  glyfOffset += gb.length;
  const ptsCount = g.contours.reduce((sum, c) => sum + c.length, 0);
  if (ptsCount > maxPts) maxPts = ptsCount;
  if (g.contours.length > maxContours) maxContours = g.contours.length;
}
locaOffsets.push(glyfOffset);
const glyf = Buffer.concat(glyfChunks);
const loca = Buffer.alloc(locaOffsets.length * 4);
locaOffsets.forEach((off, i) => loca.writeUInt32BE(off, i * 4));

const head = Buffer.alloc(54);
head.writeUInt32BE(0x00010000, 0);
head.writeUInt32BE(0x00010000, 4);
head.writeUInt32BE(0, 8);
head.writeUInt32BE(0x5f0f3cf5, 12);
head.writeUInt16BE(0x000b, 16);
head.writeUInt16BE(UPM, 18);
head.writeInt16BE(X_LEFT, 36);
head.writeInt16BE(Y_BOT, 38);
head.writeInt16BE(X_RIGHT, 40);
head.writeInt16BE(Y_TOP, 42);
head.writeUInt16BE(0, 44);
head.writeUInt16BE(8, 46);
head.writeInt16BE(2, 48);
head.writeInt16BE(1, 50); // indexToLocFormat = 1 (long)
head.writeInt16BE(0, 52);

const hhea = Buffer.alloc(36);
hhea.writeUInt32BE(0x00010000, 0);
hhea.writeInt16BE(ASC, 4);
hhea.writeInt16BE(DESC, 6);
hhea.writeInt16BE(0, 8);
hhea.writeUInt16BE(ADV, 10);
hhea.writeInt16BE(X_LEFT, 12);
hhea.writeInt16BE(-SIDE_BLEED, 14);
hhea.writeInt16BE(X_RIGHT, 16);
hhea.writeInt16BE(1, 18);
hhea.writeInt16BE(0, 20);
hhea.writeInt16BE(0, 32);
hhea.writeUInt16BE(glyphs.length, 34);

const hmtx = Buffer.alloc(glyphs.length * 4);
glyphs.forEach((g, i) => {
  hmtx.writeUInt16BE(ADV, i * 4);
  const lsb = g.contours.length > 0 ? Math.min(...g.contours.flat().map(([x]) => x)) : 0;
  hmtx.writeInt16BE(lsb, i * 4 + 2);
});

const maxp = Buffer.alloc(32);
maxp.writeUInt32BE(0x00010000, 0);
maxp.writeUInt16BE(glyphs.length, 4);
maxp.writeUInt16BE(maxPts, 6);
maxp.writeUInt16BE(maxContours, 8);

const os2 = Buffer.alloc(96);
os2.writeUInt16BE(4, 0);
os2.writeInt16BE(ADV, 2);
os2.writeUInt16BE(400, 4);
os2.writeUInt16BE(5, 6);
os2.writeUInt16BE(0, 8);
os2.writeUInt16BE(0x00c0, 62); // REGULAR | USE_TYPO_METRICS
os2.writeUInt16BE(0x2580, 64);
os2.writeUInt16BE(0x259f, 66);
os2.writeInt16BE(ASC, 68);
os2.writeInt16BE(DESC, 70);
os2.writeInt16BE(0, 72);
os2.writeUInt16BE(ASC, 74);
os2.writeUInt16BE(-DESC, 76);
os2.writeInt16BE(1000, 86);
os2.writeInt16BE(1450, 88);
os2.writeUInt16BE(0, 90);
os2.writeUInt16BE(0x20, 92);
os2.writeUInt16BE(1, 94);

const post = Buffer.alloc(32);
post.writeUInt32BE(0x00030000, 0);
post.writeInt16BE(-200, 8);
post.writeInt16BE(100, 10);
post.writeUInt32BE(1, 12); // isFixedPitch

const segments = [
  { start: 0x2580, end: 0x2590, delta: (1 - 0x2580) & 0xffff },
  { start: 0x2594, end: 0x259f, delta: (18 - 0x2594) & 0xffff },
  { start: 0xffff, end: 0xffff, delta: 1 },
];
const segCount = segments.length;
const segCountX2 = segCount * 2;
const searchRange = 2 * Math.pow(2, Math.floor(Math.log2(segCount)));
const entrySelector = Math.floor(Math.log2(segCount));
const rangeShift = segCountX2 - searchRange;
const fmt4Len = 16 + segCount * 8;
const fmt4 = Buffer.alloc(fmt4Len);
let co = 0;
fmt4.writeUInt16BE(4, co); co += 2;
fmt4.writeUInt16BE(fmt4Len, co); co += 2;
fmt4.writeUInt16BE(0, co); co += 2;
fmt4.writeUInt16BE(segCountX2, co); co += 2;
fmt4.writeUInt16BE(searchRange, co); co += 2;
fmt4.writeUInt16BE(entrySelector, co); co += 2;
fmt4.writeUInt16BE(rangeShift, co); co += 2;
for (const s of segments) { fmt4.writeUInt16BE(s.end, co); co += 2; }
fmt4.writeUInt16BE(0, co); co += 2;
for (const s of segments) { fmt4.writeUInt16BE(s.start, co); co += 2; }
for (const s of segments) { fmt4.writeUInt16BE(s.delta, co); co += 2; }
for (let i = 0; i < segCount; i++) { fmt4.writeUInt16BE(0, co); co += 2; }

const cmapHeader = Buffer.alloc(20);
cmapHeader.writeUInt16BE(0, 0);
cmapHeader.writeUInt16BE(2, 2);
cmapHeader.writeUInt16BE(0, 4);
cmapHeader.writeUInt16BE(3, 6);
cmapHeader.writeUInt32BE(20, 8);
cmapHeader.writeUInt16BE(3, 12);
cmapHeader.writeUInt16BE(1, 14);
cmapHeader.writeUInt32BE(20, 16);
const cmap = Buffer.concat([cmapHeader, fmt4]);

const nameStrings = [
  [1, "PiTermBlocks"],
  [2, "Regular"],
  [3, "PiTermBlocks-Regular"],
  [4, "PiTermBlocks Regular"],
  [5, "Version 1.0"],
  [6, "PiTermBlocks-Regular"],
];
const encodedNames = nameStrings.map(([id, str]) => {
  const buf = Buffer.alloc(str.length * 2);
  for (let i = 0; i < str.length; i++) buf.writeUInt16BE(str.charCodeAt(i), i * 2);
  return { id, buf };
});
const nameHeaderLen = 6 + encodedNames.length * 12;
const nameStorage = Buffer.concat(encodedNames.map((n) => n.buf));
const name = Buffer.alloc(nameHeaderLen + nameStorage.length);
name.writeUInt16BE(0, 0);
name.writeUInt16BE(encodedNames.length, 2);
name.writeUInt16BE(nameHeaderLen, 4);
let no = 6;
let strOff = 0;
for (const n of encodedNames) {
  name.writeUInt16BE(3, no);
  name.writeUInt16BE(1, no + 2);
  name.writeUInt16BE(0x0409, no + 4);
  name.writeUInt16BE(n.id, no + 6);
  name.writeUInt16BE(n.buf.length, no + 8);
  name.writeUInt16BE(strOff, no + 10);
  no += 12;
  strOff += n.buf.length;
}
nameStorage.copy(name, nameHeaderLen);

const tableMap = [
  ["OS/2", os2],
  ["cmap", cmap],
  ["glyf", glyf],
  ["head", head],
  ["hhea", hhea],
  ["hmtx", hmtx],
  ["loca", loca],
  ["maxp", maxp],
  ["name", name],
  ["post", post],
].sort((a, b) => (a[0] < b[0] ? -1 : 1));

function calcChecksum(buf) {
  const padded = buf.length % 4 === 0 ? buf : Buffer.concat([buf, Buffer.alloc(4 - (buf.length % 4))]);
  let sum = 0;
  for (let i = 0; i < padded.length; i += 4) {
    sum = (sum + padded.readUInt32BE(i)) >>> 0;
  }
  return sum;
}

const numTables = tableMap.length;
const searchRangeT = Math.pow(2, Math.floor(Math.log2(numTables))) * 16;
const entrySelectorT = Math.floor(Math.log2(numTables));
const rangeShiftT = numTables * 16 - searchRangeT;

const offsetTable = Buffer.alloc(12 + numTables * 16);
offsetTable.writeUInt32BE(0x00010000, 0);
offsetTable.writeUInt16BE(numTables, 4);
offsetTable.writeUInt16BE(searchRangeT, 6);
offsetTable.writeUInt16BE(entrySelectorT, 8);
offsetTable.writeUInt16BE(rangeShiftT, 10);

let dataOffset = offsetTable.length;
const tableBuffers = [];
let headOffsetInFile = 0;
tableMap.forEach(([tag, buf], idx) => {
  const off = 12 + idx * 16;
  offsetTable.write(tag, off, 4, "ascii");
  offsetTable.writeUInt32BE(calcChecksum(buf), off + 4);
  offsetTable.writeUInt32BE(dataOffset, off + 8);
  offsetTable.writeUInt32BE(buf.length, off + 12);
  if (tag === "head") headOffsetInFile = dataOffset;
  const pad = buf.length % 4 === 0 ? 0 : 4 - (buf.length % 4);
  tableBuffers.push(buf, Buffer.alloc(pad));
  dataOffset += buf.length + pad;
});

const fontBuf = Buffer.concat([offsetTable, ...tableBuffers]);
const wholeSum = calcChecksum(fontBuf);
fontBuf.writeUInt32BE((0xb1b0afba - wholeSum) >>> 0, headOffsetInFile + 8);

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const outPath = path.join(repoRoot, "src/components/terminal/pi-term-blocks-macos.ttf");
fs.writeFileSync(outPath, fontBuf);
console.log(`Generated ${path.relative(repoRoot, outPath)} (${fontBuf.length} bytes, ${glyphs.length} glyphs)`);
