#!/usr/bin/env node
// Generates the atock "packed schedule" mark in every state.
//   node logos/gen.mjs        → writes SVGs, then PNGs via rsvg-convert
//
// The mark is 6 bars. Each in-flight/queued task fills one bar, in SLOTS order.
// 0 tasks = all hollow (idle); 6+ = all filled.

import { writeFileSync, mkdirSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const out = dirname(fileURLToPath(import.meta.url));

// Bars on a 100×100 grid, in fill order: the lone bench row first, then builds packing in.
const SLOTS = [
  { x: 14, y: 18, w: 72 },
  { x: 14, y: 36, w: 36 },
  { x: 54, y: 36, w: 32 },
  { x: 14, y: 54, w: 20 },
  { x: 38, y: 54, w: 48 },
  { x: 14, y: 72, w: 46 },
];
const H = 12;

function bars(filled, fg, stroke) {
  return SLOTS.map((b, i) => {
    if (i < filled) {
      return `<rect x="${b.x}" y="${b.y}" width="${b.w}" height="${H}" rx="${H / 2}" fill="${fg}"/>`;
    }
    // Hollow: stroke sits inside the bar's outline so filled/hollow share the same footprint.
    const s = stroke / 2;
    return `<rect x="${b.x + s}" y="${b.y + s}" width="${b.w - stroke}" height="${H - stroke}" rx="${H / 2 - s}" fill="none" stroke="${fg}" stroke-width="${stroke}"/>`;
  }).join('\n  ');
}

// App icon: square tile with rounded corners.
function tile(filled, theme) {
  const bg = theme === 'dark' ? '#000000' : '#FFFFFF';
  const fg = theme === 'dark' ? '#FFFFFF' : '#000000';
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" width="100" height="100">
  <rect width="100" height="100" rx="22" fill="${bg}"/>
  ${bars(filled, fg, 3)}
</svg>
`;
}

// Menu bar template: black on transparent, cropped tight, heavier outline so hollow bars survive 18px.
// macOS tints template images for light/dark menu bars automatically.
function template(filled) {
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="12 13 76 76" width="76" height="76">
  ${bars(filled, '#000000', 4)}
</svg>
`;
}

const BRAND = 4; // the "hero" state used for the static logo
const jobs = []; // [svgPath, [[pngPath, size], ...]]

function emit(rel, svg, pngs) {
  const p = join(out, rel);
  mkdirSync(dirname(p), { recursive: true });
  writeFileSync(p, svg);
  jobs.push([p, pngs.map(([name, size]) => [join(out, name), size])]);
}

emit('atock.svg', tile(BRAND, 'dark'), [['atock.png', 1024], ['atock-512.png', 512], ['atock-256.png', 256]]);
emit('atock-light.svg', tile(BRAND, 'light'), [['atock-light.png', 1024]]);

for (let n = 0; n <= SLOTS.length; n++) {
  emit(`states/tile-dark-${n}.svg`, tile(n, 'dark'), [[`states/tile-dark-${n}.png`, 512]]);
  emit(`states/tile-light-${n}.svg`, tile(n, 'light'), [[`states/tile-light-${n}.png`, 512]]);
  emit(`menubar/menubar-${n}.svg`, template(n), [
    [`menubar/menubar-${n}.png`, 18],
    [`menubar/menubar-${n}@2x.png`, 36],
    [`menubar/menubar-${n}@3x.png`, 54],
  ]);
}

for (const [svg, pngs] of jobs) {
  for (const [png, size] of pngs) {
    execFileSync('rsvg-convert', ['-w', String(size), '-h', String(size), '-o', png, svg]);
  }
}
console.log(`wrote ${jobs.length} svgs, ${jobs.reduce((a, [, p]) => a + p.length, 0)} pngs`);
