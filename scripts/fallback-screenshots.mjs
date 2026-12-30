// SPDX-License-Identifier: GPL-3.0-or-later
// Screenshots and an axe-core pass of the fallback page (#12), from the
// HTML the helper renders (`cargo run --example fallback_pages -- <pages>`).
// The page is served with the helper's real headers, CSP included; its
// retries get the helper's failure answer, or none at all ("during an
// attempt"). The clock is pinned to 2026-12-25 14:07 UTC.
//
//   NM=<node_modules with playwright-core and axe-core> \
//     node scripts/fallback-screenshots.mjs <pages> <out dir>
//
// It prints the measured type sizes (UI criteria line 6) and exits 1 on
// any axe violation, CSP report, script error or overflow.

import { readFileSync, mkdirSync } from 'node:fs';
import { join } from 'node:path';

const nm = process.env.NM ?? 'node_modules';
const { chromium } = await import(`${nm}/playwright-core/index.mjs`);
const axe = readFileSync(`${nm}/axe-core/axe.min.js`, 'utf8');
const [pages, out] = process.argv.slice(2);
const headers = JSON.parse(readFileSync(join(pages, 'headers.json'), 'utf8'));
const ORIGIN = 'http://127.0.0.1:7391';
const SIZES = [[480, 320], [800, 480], [720, 1280], [1920, 1080]];
const CLASSES = ['network', 'refused', 'timeout', 'dns', 'tls', 'wrong'];
let failed = false;

// [file, size, retries, keys pressed after load, output name]
const SHOTS = [
  ['unreachable-refused-dark', [800, 480], 'fail', [], 'unreachable-refused-dark-800x480'],
  ['unreachable-refused-dark', [1920, 1080], 'fail', [], 'unreachable-refused-dark-1920x1080'],
  ['unreachable-timeout-dark', [480, 320], 'hang', ['Enter'], 'unreachable-timeout-dark-480x320'],
  ['unreachable-tls-light', [720, 1280], 'fail', [], 'unreachable-tls-light-720x1280'],
  ['unreachable-dns-light', [800, 480], 'fail', ['ArrowDown', 'Enter'], 'unreachable-dns-light-800x480'],
  ['unreachable-network-night-unsynced', [1920, 1080], 'fail', [], 'unreachable-network-night-1920x1080'],
  ['unreachable-refused-dark-pseudo', [800, 480], 'fail', [], 'unreachable-refused-dark-800x480-pseudo'],
  ['unreachable-refused-dark-rtl', [800, 480], 'fail', [], 'unreachable-refused-dark-800x480-rtl'],
];

const browser = await chromium.launch({ args: ['--disable-dev-shm-usage'] });

async function open(file, [width, height], retries, bypassCSP = false) {
  const context = await browser.newContext({
    viewport: { width, height }, deviceScaleFactor: 1, timezoneId: 'UTC', locale: 'en-US', bypassCSP,
  });
  await context.clock.install({ time: new Date('2026-12-25T14:07:00Z') });
  const html = readFileSync(join(pages, `${file}.html`), 'utf8');
  const klass = file.split('-')[1];
  await context.route(`${ORIGIN}/**`, (route) => {
    if (route.request().resourceType() === 'document') {
      route.fulfill({ status: 502, headers: { ...headers, 'x-ferroscreen-failure': klass }, body: html });
    } else if (retries === 'busy') {
      // The helper's own error with no class.
      route.fulfill({
        status: 503,
        headers: { 'content-type': 'application/json' },
        body: '{"source":"ferroscreen","error":"too_busy","message":"FerroScreen has too many requests open."}',
      });
    } else if (retries === 'up') {
      route.fulfill({ status: 200, headers: { 'content-type': 'text/html' }, body: '<p>FerroSpot</p>' });
    } else if (retries === 'fail') {
      route.fulfill({
        status: 502,
        headers: { 'content-type': 'application/json', 'x-ferroscreen-failure': klass },
        body: '{"source":"ferroscreen","error":"upstream_unreachable"}',
      });
    } // 'hang': never answered.
  });
  const page = await context.newPage();
  // The page itself comes with a 502 (and a busy retry with a 503), which
  // Chromium reports; anything else (a CSP report, a script error) fails
  // the run.
  page.on('console', (m) => {
    if (m.type() === 'error' && !/status of 50[23]/.test(m.text())) {
      failed = true;
      console.log(`${file}: ${m.text()}`);
    }
  });
  page.on('pageerror', (e) => { failed = true; console.log(`${file}: ${e}`); });
  await page.goto(`${ORIGIN}/screen`);
  return { context, page };
}

// Line 6 and "all within the viewport": the sizes as rendered, and whether
// anything overflows.
function measure() {
  const px = (sel, prop = 'fontSize') => Math.round(parseFloat(getComputedStyle(document.querySelector(sel))[prop]));
  const root = document.scrollingElement;
  return {
    title: px('h1'), reason: px('#reason'), small: px('.retry'),
    button: Math.round(document.querySelector('#try').getBoundingClientRect().height),
    overflowX: root.scrollWidth > root.clientWidth, overflowY: root.scrollHeight > root.clientHeight,
  };
}

mkdirSync(out, { recursive: true });
for (const [file, size, retries, keys, name] of SHOTS) {
  const { context, page } = await open(file, size, retries);
  for (const key of keys) await page.keyboard.press(key);
  await page.waitForTimeout(300);
  const m = await page.evaluate(measure);
  console.log(`${name}: ${JSON.stringify(m)}`);
  if (m.overflowX) failed = true;
  await page.screenshot({ path: join(out, `${name}.png`) });
  await context.close();
}

// Line 7: the burn-in shift a minute after load, with Math.random at both
// ends, must not make the page scroll. 800×480 and 1920×1080 fit without
// scrolling with Details closed; the other two may scroll down, never across.
let shifts = 0;
for (const size of SIZES) {
  for (const random of [0, 0.9999]) {
    const { context, page } = await open('unreachable-refused-dark', size, 'fail');
    await page.evaluate((r) => { Math.random = () => r; }, random);
    await context.clock.runFor(60_000);
    const m = await page.evaluate(measure);
    // What moved, so a shift that never ran can't pass.
    const moved = await page.evaluate(() => [document.querySelector('main'), ...document.querySelectorAll('main > *')]
      .map((e) => e.style.translate).filter(Boolean));
    const fits = size[0] === 800 || size[0] === 1920;
    const bad = m.overflowX || (fits && m.overflowY) || moved.length === 0;
    console.log(`burn-in ${size.join('x')} random=${random}: moved=${JSON.stringify(moved)} overflowX=${m.overflowX} overflowY=${m.overflowY}${bad ? ' FAIL' : ''}`);
    if (bad) failed = true;
    shifts += 1;
    await context.close();
  }
}
console.log(`burn-in: ${shifts} runs`);

// Line 12: only the upstream answering opens the screen. The helper's own
// error without a class keeps the page and its countdown.
for (const [retries, leaves] of [['busy', false], ['up', true]]) {
  const { context, page } = await open('unreachable-refused-dark', [800, 480], retries);
  let tries = 0;
  page.on('request', (r) => { if (r.resourceType() === 'fetch') tries += 1; });
  await page.evaluate(() => { window.stayed = true; });
  await context.clock.runFor(3_000);
  await page.waitForTimeout(300);
  await context.clock.runFor(1_000);
  await page.waitForTimeout(300);
  const left = await page.evaluate(() => window.stayed !== true);
  const bad = tries === 0 || left !== leaves;
  console.log(`retry ${retries}: tries=${tries} left the page=${left}${bad ? ' FAIL' : ''}`);
  if (bad) failed = true;
  await context.close();
}

// Line 27: every class, theme and size, plus the long and RTL variants.
const files = CLASSES.flatMap((c) => ['dark', 'light', 'night'].map((t) => `unreachable-${c}-${t}`));
files.push('unreachable-network-night-unsynced', 'unreachable-refused-dark-pseudo', 'unreachable-refused-dark-rtl');
let runs = 0;
for (const file of files) {
  for (const size of SIZES) {
    const { context, page } = await open(file, size, 'fail', true);
    await page.addScriptTag({ content: axe });
    for (const open of [false, true]) {
      if (open) await page.click('#more');
      const result = await page.evaluate(() => window.axe.run(document, {
        runOnly: { type: 'tag', values: ['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'] },
        rules: { 'target-size': { enabled: true } },
      }));
      runs += 1;
      for (const v of result.violations) {
        failed = true;
        console.log(`axe ${file} ${size.join('x')} details=${open}: ${v.id} ${v.nodes.map((n) => n.target).join(' ')}`);
      }
    }
    await context.close();
  }
}
console.log(`axe: ${runs} runs`);
await browser.close();
process.exit(failed ? 1 : 0);
