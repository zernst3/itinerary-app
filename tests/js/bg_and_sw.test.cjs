const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

function loadBgTextures() {
  const src = fs.readFileSync(path.join(__dirname, '../../docs/bg_textures.js'), 'utf8');
  const sandbox = { window: {}, Math, Date, Number, String, Array, Object, parseInt };
  sandbox.globalThis = sandbox;
  vm.runInNewContext(src, sandbox, { filename: 'bg_textures.js' });
  return sandbox.window.ItineraryBgTextures;
}

test('computeSubsolarPoint matches solstices and solar noon longitude', () => {
  const T = loadBgTextures();
  // June 21 at 12:00 UTC -> sun near Tropic of Cancer (+23.4°) and Prime Meridian (~0° lon).
  const juneNoon = T.computeSubsolarPoint(new Date('2026-06-21T12:00:00Z'));
  assert.ok(juneNoon.sunLat > 22 && juneNoon.sunLat <= 23.5, `expected ~+23.4°, got ${juneNoon.sunLat}`);
  assert.ok(Math.abs(juneNoon.sunLon) < 1, `expected ~0° lon at 12:00 UTC, got ${juneNoon.sunLon}`);

  // Dec 21 at 18:00 UTC -> sun near Tropic of Capricorn (-23.4°) and ~-90° lon (Americas noon).
  const decEvening = T.computeSubsolarPoint(new Date('2026-12-21T18:00:00Z'));
  assert.ok(decEvening.sunLat < -22 && decEvening.sunLat >= -23.5, `expected ~-23.4°, got ${decEvening.sunLat}`);
  assert.ok(Math.abs(decEvening.sunLon - (-90)) < 1, `expected ~-90° lon, got ${decEvening.sunLon}`);
});

test('computeLocalSolar distinguishes daytime noon from midnight in NYC and Tokyo', () => {
  const T = loadBgTextures();
  // 17:00 UTC = 12:00 PM EST in NYC (daytime), 2:00 AM JST in Tokyo (nighttime).
  const dt = new Date('2026-12-29T17:00:00Z');
  const nyc = T.computeLocalSolar(dt, 40.7128, -74.006);
  const tokyo = T.computeLocalSolar(dt, 35.6762, 139.6503);

  assert.ok(nyc.elevDeg > 15, `expected NYC noon sun > 15°, got ${nyc.elevDeg}`);
  assert.ok(tokyo.elevDeg < -30, `expected Tokyo 2am sun < -30°, got ${tokyo.elevDeg}`);
});

test('getRegionalPalette selects distinct regional styles for Rome, Tokyo, Amsterdam, Riga, and NYC', () => {
  const T = loadBgTextures();
  assert.equal(T.getRegionalPalette(41.9, 12.5).name, 'Mediterranean');
  assert.equal(T.getRegionalPalette(35.68, 139.76).name, 'Japanese');
  assert.equal(T.getRegionalPalette(52.37, 4.89).name, 'Dutch Canal');
  assert.equal(T.getRegionalPalette(56.95, 24.11).name, 'Baltic / Hanseatic');
  assert.equal(T.getRegionalPalette(40.71, -74.01).name, 'Urban');
});

test('parseOsmColor parses hex and named OSM building colors and rejects invalid strings', () => {
  const T = loadBgTextures();
  assert.equal(T.parseOsmColor('#ff8800'), 0xff8800);
  assert.equal(T.parseOsmColor('  Terracotta '), 0xb85a3a);
  assert.equal(T.parseOsmColor('not-a-color'), null);
  assert.equal(T.parseOsmColor(null), null);
});

test('docs/sw.js is valid JavaScript, caches all core viewer modules, and suppresses OS push when app is open', () => {
  const swPath = path.join(__dirname, '../../docs/sw.js');
  const swSrc = fs.readFileSync(swPath, 'utf8');
  // Parse syntax via vm.Script to catch any accidental syntax error immediately.
  assert.doesNotThrow(() => new vm.Script(swSrc, { filename: 'sw.js' }));

  for (const asset of [
    '/viewer_helpers.js',
    '/bg_textures.js',
    '/bg_scene.js',
    '/bg_live_engine.js',
    '/calendar.js',
  ]) {
    assert.ok(swSrc.includes(asset), `sw.js ASSETS must include ${asset}`);
  }
  assert.ok(
    swSrc.includes('visibilityState') || swSrc.includes('focused'),
    'sw.js should detect foreground clients to show in-app toast instead of duplicate OS push'
  );
});

test('docs/index.html renders crossed-out original times for delayed events and bg_live_engine.js enables 3D sky & fog', () => {
  const html = fs.readFileSync(path.join(__dirname, '../../docs/index.html'), 'utf8');
  assert.ok(html.includes('orig-time-strike'), 'index.html must style crossed-out original times');
  assert.ok(html.includes('ev.original_start_time'), 'index.html must show crossed-out original departure time');
  assert.ok(html.includes('ev.original_end_time'), 'index.html must show crossed-out original arrival time');

  const engine = fs.readFileSync(path.join(__dirname, '../../docs/bg_live_engine.js'), 'utf8');
  assert.ok(engine.includes('makeSkyGradientTexture'), 'bg_live_engine.js must render solar sky gradient for Google 3D tiles');
  assert.ok(engine.includes('new THREE.Fog('), 'bg_live_engine.js must apply horizon distance fog to prevent hard tile cutoff');
  assert.ok(engine.includes("addEventListener('load-model'"), 'bg_live_engine.js must enable fog on loaded 3D tile meshes');
});
