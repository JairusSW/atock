#!/usr/bin/env node
// Generates .github/readme-banner/banner-{dark,light}.svg in Wago's 1280x320 dot-grid style:
// white dots on dark (black dots on light) spelling `atock`, with the `o` as a clock face with hands inside.

import { writeFileSync, mkdirSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const outDir = join(root, '.github', 'readme-banner');
mkdirSync(outDir, { recursive: true });

// Dot-matrix lowercase glyphs on a 20px grid (6 rows tall).
// `o` is 6 cols wide so its hollow interior cleanly frames the clock hands.
const GLYPHS = {
  a: [
    ' ### ',
    '    #',
    ' ####',
    '#   #',
    '#   #',
    ' ####',
  ],
  t: [
    ' #  ',
    '####',
    ' #  ',
    ' #  ',
    ' #  ',
    '  ##',
  ],
  o: [
    ' #### ',
    '#    #',
    '#    #',
    '#    #',
    '#    #',
    ' #### ',
  ],
  c: [
    ' ###',
    '#   ',
    '#   ',
    '#   ',
    '#   ',
    ' ###',
  ],
  k: [
    '#   ',
    '#  #',
    '# # ',
    '##  ',
    '# # ',
    '#  #',
  ],
};

function renderBanner(theme) {
  const isDark = theme === 'dark';
  const fg = isDark ? '#ffffff' : '#000000';
  const gridColor = isDark ? '#808080' : '#808080';
  const accent = isDark ? '#8c7aff' : '#6c5ce7';
  const gridOpacity = isDark ? '0.22' : '0.24';

  const step = 20;
  const r = 6.8;
  const word = 'atock';
  const letterGap = 1; // 1 grid column gap between letters

  // Compute total column span to center horizontally on the 1280px canvas (snapped to 20px grid)
  const totalCols =
    word.split('').reduce((sum, ch) => sum + GLYPHS[ch][0].length, 0) +
    (word.length - 1) * letterGap;
  const wordWidth = (totalCols - 1) * step;
  const startX = Math.round((1280 - wordWidth) / 2 / step) * step + 10;
  const startY = 110; // centers 6 rows (110..210) vertically at y=160

  let dots = '';
  let clockSvg = '';
  let colOffset = 0;

  for (const ch of word) {
    const g = GLYPHS[ch];
    const widthCols = g[0].length;
    for (let row = 0; row < g.length; row++) {
      for (let col = 0; col < widthCols; col++) {
        if (g[row][col] === '#') {
          const cx = (startX + (colOffset + col) * step).toFixed(1);
          const cy = (startY + row * step).toFixed(1);
          dots += `<circle cx="${cx}" cy="${cy}" r="${r.toFixed(2)}"/>`;
        }
      }
    }

    if (ch === 'o') {
      const cx = startX + (colOffset + (widthCols - 1) / 2) * step;
      const cy = startY + ((g.length - 1) / 2) * step;
      // Classic unmistakable clock hands: minute hand straight up (12 o'clock), hour hand to ~3:30
      const mx = cx.toFixed(1);
      const my = (cy - 28).toFixed(1);
      const hx = (cx + 21).toFixed(1);
      const hy = (cy + 10).toFixed(1);
      clockSvg =
        `<g stroke="${accent}" stroke-linecap="round">` +
        `<line x1="${cx.toFixed(1)}" y1="${cy.toFixed(1)}" x2="${hx}" y2="${hy}" stroke-width="7.2"/>` +
        `<line class="hand" style="transform-origin:${cx.toFixed(1)}px ${cy.toFixed(1)}px" x1="${cx.toFixed(1)}" y1="${cy.toFixed(1)}" x2="${mx}" y2="${my}" stroke-width="5.6"/>` +
        `</g>` +
        `<circle cx="${cx.toFixed(1)}" cy="${cy.toFixed(1)}" r="5.6" fill="${accent}"/>`;
    }

    colOffset += widthCols + letterGap;
  }

  return (
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1280 320" width="1280" height="320" role="img" aria-label="atock">` +
    `<title>atock</title>` +
    `<style>.hand{animation:tick 6s steps(12,end) infinite}@keyframes tick{from{transform:rotate(0deg)}to{transform:rotate(360deg)}}@media (prefers-reduced-motion: reduce){*{animation:none!important}}</style>` +
    `<defs>` +
    `<pattern id="g" width="20" height="20" patternUnits="userSpaceOnUse" x="0" y="0"><circle cx="10.0" cy="10.0" r="6.8" fill="${gridColor}" opacity="${gridOpacity}"/></pattern>` +
    `<radialGradient id="fade" cx="50%" cy="50%" r="65%"><stop offset="0" stop-color="#fff"/><stop offset=".7" stop-color="#fff" stop-opacity=".3"/><stop offset="1" stop-color="#fff" stop-opacity="0"/></radialGradient>` +
    `<mask id="m"><rect width="1280" height="320" fill="url(#fade)"/></mask>` +
    `</defs>` +
    `<rect width="1280" height="320" fill="url(#g)" mask="url(#m)"/>` +
    `<g fill="${fg}">${dots}</g>` +
    clockSvg +
    `</svg>`
  );
}

writeFileSync(join(outDir, 'banner-dark.svg'), renderBanner('dark'));
writeFileSync(join(outDir, 'banner-light.svg'), renderBanner('light'));
console.log('wrote .github/readme-banner/banner-dark.svg and banner-light.svg');
