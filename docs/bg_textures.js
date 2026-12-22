// Procedural textures, regional architectural palettes, solar astronomy, and sky dome
// for itinerary-app's Three.js event-adaptive 3D background engine.
(function (root) {
  'use strict';

  function computeSubsolarPoint(date) {
    const d = date instanceof Date ? date : new Date();
    const startOfYear = Date.UTC(d.getUTCFullYear(), 0, 1);
    const dayOfYear = Math.floor((d.getTime() - startOfYear) / 86400000) + 1;
    const sunLat = -23.44 * Math.cos(((2 * Math.PI) / 365) * (dayOfYear + 10));
    const utcHours = d.getUTCHours() + d.getUTCMinutes() / 60 + d.getUTCSeconds() / 3600;
    const sunLon = ((((12 - utcHours) * 15) + 540) % 360) - 180;
    return { sunLat, sunLon, utcHours };
  }

  function computeLocalSolar(date, lat, lon) {
    const { sunLat, sunLon, utcHours } = computeSubsolarPoint(date);
    const phi = (lat * Math.PI) / 180;
    const delta = (sunLat * Math.PI) / 180;
    const H = ((lon - sunLon) * Math.PI) / 180;
    const sinElev = Math.max(-1, Math.min(1, Math.sin(phi) * Math.sin(delta) + Math.cos(phi) * Math.cos(delta) * Math.cos(H)));
    const elevRad = Math.asin(sinElev);
    const elevDeg = (elevRad * 180) / Math.PI;
    const azRad = Math.atan2(Math.sin(H), Math.cos(H) * Math.sin(phi) - Math.tan(delta) * Math.cos(phi));
    return { elevRad, elevDeg, azRad, sunLat, sunLon, utcHours };
  }

  // Regional architectural wall & roof palettes inferred from (lat, lon)
  function getRegionalPalette(lat, lon) {
    // Italy / Mediterranean
    if (lat >= 36 && lat <= 46 && lon >= 6 && lon <= 19) {
      return {
        name: 'Mediterranean',
        walls: [0xd9b38c, 0xe2c29d, 0xcf9f78, 0xdcc7a8, 0xc78f6c],
        roofs: [0xa64b33, 0xb85a3a, 0x99422b, 0xc26946],
        road: 0x3b4046,
        ground: 0x263438,
      };
    }
    // Japan / East Asia
    if (lat >= 30 && lat <= 46 && lon >= 128 && lon <= 146) {
      return {
        name: 'Japanese',
        walls: [0xdcd6c8, 0xbfa98e, 0x9b8977, 0xc9c2b5, 0x6b6058],
        roofs: [0x2e363e, 0x3a434d, 0x252c33, 0x454f59],
        road: 0x353b42,
        ground: 0x223332,
      };
    }
    // Netherlands / Benelux
    if (lat >= 50.5 && lat <= 53.6 && lon >= 3.2 && lon <= 7.3) {
      return {
        name: 'Dutch Canal',
        walls: [0x7d4438, 0x5d3b36, 0x9e6b52, 0xc9b9a6, 0x464e54],
        roofs: [0x333940, 0x8f4331, 0x2b3138, 0x6e3a2c],
        road: 0x3b3f45,
        ground: 0x213536,
      };
    }
    // Baltics & Poland (Riga, Tallinn, Warsaw)
    if (lat >= 50 && lat <= 60.5 && lon >= 14 && lon <= 29) {
      return {
        name: 'Baltic / Hanseatic',
        walls: [0xd8c39e, 0xc99c8e, 0xb5c2b0, 0xded2bc, 0xc2a887],
        roofs: [0x9e4332, 0xb3523a, 0x475c55, 0x7d3a2d],
        road: 0x3a4147,
        ground: 0x233638,
      };
    }
    // North America / Default Urban
    return {
      name: 'Urban',
      walls: [0x9c6652, 0xb59c84, 0x7a8994, 0xc2b6a3, 0x677580],
      roofs: [0x3c434a, 0x4d5359, 0x5c4a42, 0x343b42],
      road: 0x343a40,
      ground: 0x203134,
    };
  }

  // Parse OSM CSS-like color tag if valid hex/named
  function parseOsmColor(str) {
    if (!str || typeof str !== 'string') return null;
    const s = str.trim().toLowerCase();
    if (/^#[0-9a-f]{6}$/.test(s)) return parseInt(s.slice(1), 16);
    const map = {
      white: 0xe6e4de, beige: 0xdcc8a8, cream: 0xe5d6b8, yellow: 0xd9be73,
      ochre: 0xcf9b5e, orange: 0xc97d4b, red: 0xa3483b, brown: 0x7d5843,
      grey: 0x8a9299, gray: 0x8a9299, darkgrey: 0x525a61, black: 0x2d3338,
      pink: 0xcfa09c, green: 0x628c70, blue: 0x5b7f99, terracotta: 0xb85a3a,
    };
    return map[s] || null;
  }

  // Filled equirectangular Earth texture (blue oceans + green continents + highlighted visited countries)
  function buildEarthTexture(geo, visitedSet) {
    const W = 2048;
    const H = 1024;
    const canvas = document.createElement('canvas');
    canvas.width = W;
    canvas.height = H;
    const ctx = canvas.getContext('2d');

    const oceanGrad = ctx.createLinearGradient(0, 0, 0, H);
    oceanGrad.addColorStop(0.0, '#1e5b82');
    oceanGrad.addColorStop(0.25, '#1b6fa3');
    oceanGrad.addColorStop(0.5, '#1e7db8');
    oceanGrad.addColorStop(0.75, '#1b6fa3');
    oceanGrad.addColorStop(1.0, '#1e5b82');
    ctx.fillStyle = oceanGrad;
    ctx.fillRect(0, 0, W, H);

    const drawPolygon = (rings, fillStyle) => {
      ctx.fillStyle = fillStyle;
      ctx.beginPath();
      for (const ring of rings) {
        if (!ring || ring.length < 3) continue;
        let prevLon = ring[0][0];
        ctx.moveTo(((prevLon + 180) / 360) * W, ((90 - ring[0][1]) / 180) * H);
        for (let i = 1; i < ring.length; i++) {
          const lon = ring[i][0];
          const lat = ring[i][1];
          const x = ((lon + 180) / 360) * W;
          const y = ((90 - lat) / 180) * H;
          if (Math.abs(lon - prevLon) > 180) ctx.moveTo(x, y);
          else ctx.lineTo(x, y);
          prevLon = lon;
        }
        ctx.closePath();
      }
      ctx.fill('evenodd');
    };

    if (geo && Array.isArray(geo.features)) {
      for (const feat of geo.features) {
        const isVisited = visitedSet.has(String(feat.id));
        const fill = isVisited ? '#41a66a' : '#2e8555';
        const g = feat.geometry;
        if (!g) continue;
        if (g.type === 'Polygon') drawPolygon(g.coordinates, fill);
        else if (g.type === 'MultiPolygon') {
          for (const poly of g.coordinates) drawPolygon(poly, fill);
        }
      }
    }

    const tex = new THREE.CanvasTexture(canvas);
    if (THREE.SRGBColorSpace) tex.colorSpace = THREE.SRGBColorSpace;
    tex.needsUpdate = true;
    return tex;
  }

  // Soft wispy cloud texture for the rotating outer cloud layer on the Earth globe
  function buildCloudTexture() {
    const W = 1024;
    const H = 512;
    const canvas = document.createElement('canvas');
    canvas.width = W;
    canvas.height = H;
    const ctx = canvas.getContext('2d');
    ctx.clearRect(0, 0, W, H);

    // Deterministic pseudo-random cloud puffs arranged in realistic latitude bands
    let seed = 4219;
    const rand = () => {
      seed = (seed * 16807) % 2147483647;
      return (seed - 1) / 2147483646;
    };
    for (let i = 0; i < 320; i++) {
      const cx = rand() * W;
      const band = rand();
      const cy = band < 0.35
        ? H * (0.12 + rand() * 0.24)
        : band < 0.7
          ? H * (0.42 + rand() * 0.16)
          : H * (0.64 + rand() * 0.24);
      const rx = 28 + rand() * 88;
      const ry = 10 + rand() * 28;
      const g = ctx.createRadialGradient(cx, cy, 2, cx, cy, rx);
      g.addColorStop(0, `rgba(255, 255, 255, ${(0.55 + rand() * 0.35).toFixed(2)})`);
      g.addColorStop(0.55, `rgba(255, 255, 255, ${(0.25 + rand() * 0.25).toFixed(2)})`);
      g.addColorStop(1, 'rgba(255, 255, 255, 0)');
      ctx.save();
      ctx.translate(cx, cy);
      ctx.scale(1, ry / rx);
      ctx.translate(-cx, -cy);
      ctx.fillStyle = g;
      ctx.beginPath();
      ctx.arc(cx, cy, rx, 0, Math.PI * 2);
      ctx.fill();
      ctx.restore();
    }
    const tex = new THREE.CanvasTexture(canvas);
    tex.wrapS = THREE.RepeatWrapping;
    tex.needsUpdate = true;
    return tex;
  }

  // High-res 512x512 PBR architectural facade textures:
  // diffuse map + bumpMap (recessed windows & masonry) + roughnessMap (matte wall / glossy glass) + warm varied emissiveMap
  function buildWindowTextures() {
    const W = 512;
    const H = 512;

    const makeCanvas = () => {
      const c = document.createElement('canvas');
      c.width = W;
      c.height = H;
      return [c, c.getContext('2d')];
    };

    const [diffC, dCtx] = makeCanvas();
    const [bumpC, bCtx] = makeCanvas();
    const [roughC, rCtx] = makeCanvas();
    const [emisC, eCtx] = makeCanvas();

    // Base plaster / stone wall
    dCtx.fillStyle = '#dcdad5';
    dCtx.fillRect(0, 0, W, H);
    bCtx.fillStyle = '#d8d8d8'; // raised wall surface
    bCtx.fillRect(0, 0, W, H);
    rCtx.fillStyle = '#e0e0e0'; // matte masonry (high roughness ~0.88)
    rCtx.fillRect(0, 0, W, H);
    eCtx.fillStyle = '#000000';
    eCtx.fillRect(0, 0, W, H);

    let seed = 9187;
    const rand = () => {
      seed = (seed * 16807) % 2147483647;
      return (seed - 1) / 2147483646;
    };

    // Subtle stone/brick masonry grain across wall
    for (let i = 0; i < 1800; i++) {
      const gx = rand() * W;
      const gy = rand() * H;
      const v = Math.floor(205 + rand() * 32);
      dCtx.fillStyle = `rgba(${v},${v - 2},${v - 6},0.22)`;
      dCtx.fillRect(gx, gy, 10 + rand() * 14, 4 + rand() * 5);
    }

    // 8 floors vertically x 8 bays horizontally -> scaled to real ~3.4m per floor in bg_scene.js
    const cols = 8;
    const rows = 8;
    const cw = W / cols;
    const ch = H / rows;

    for (let r = 0; r < rows; r++) {
      // Architectural floor cornice ledge + subtle underside AO shadow
      const fy = r * ch;
      dCtx.fillStyle = 'rgba(255,255,255,0.18)';
      dCtx.fillRect(0, fy, W, 3);
      dCtx.fillStyle = 'rgba(0,0,0,0.14)';
      dCtx.fillRect(0, fy + 3, W, 4);
      bCtx.fillStyle = '#ffffff';
      bCtx.fillRect(0, fy, W, 4);

      for (let c = 0; c < cols; c++) {
        const wx = c * cw + 12;
        const wy = fy + 14;
        const ww = cw - 24;
        const wh = ch - 24;

        // Window trim / lintel & sill
        dCtx.fillStyle = 'rgba(255,255,255,0.22)';
        dCtx.fillRect(wx - 3, wy - 4, ww + 6, 4);
        dCtx.fillRect(wx - 4, wy + wh, ww + 8, 5);
        bCtx.fillStyle = '#f5f5f5';
        bCtx.fillRect(wx - 3, wy - 4, ww + 6, 4);
        bCtx.fillRect(wx - 4, wy + wh, ww + 8, 5);

        // Recessed window pane (darker in bumpMap, shiny low-roughness in roughnessMap)
        const glassGrad = dCtx.createLinearGradient(wx, wy, wx, wy + wh);
        glassGrad.addColorStop(0, '#1f3644');
        glassGrad.addColorStop(0.55, '#2c4c5e');
        glassGrad.addColorStop(1, '#1a2c38');
        dCtx.fillStyle = glassGrad;
        dCtx.fillRect(wx, wy, ww, wh);

        // Diagonal sky sheen reflection on glass
        dCtx.fillStyle = 'rgba(195, 232, 248, 0.24)';
        dCtx.beginPath();
        dCtx.moveTo(wx + 2, wy + 2);
        dCtx.lineTo(wx + ww - 2, wy + 2);
        dCtx.lineTo(wx + 2, wy + wh * 0.65);
        dCtx.closePath();
        dCtx.fill();

        // Window frame & central mullion cross
        dCtx.fillStyle = 'rgba(220, 225, 228, 0.45)';
        dCtx.fillRect(wx + ww / 2 - 1, wy, 2, wh);
        dCtx.fillRect(wx, wy + wh * 0.48, ww, 2);

        bCtx.fillStyle = '#383838'; // recessed glass
        bCtx.fillRect(wx, wy, ww, wh);
        rCtx.fillStyle = '#242424'; // glossy reflective glass (~0.14 roughness!)
        rCtx.fillRect(wx, wy, ww, wh);

        // Varied warm interior lighting at night (~46% lit, warm amber/cream gradient)
        if (rand() < 0.46) {
          const eGrad = eCtx.createLinearGradient(wx, wy, wx, wy + wh);
          const warmTop = rand() < 0.65 ? '#ffcb77' : '#ffe8b6';
          const warmBot = rand() < 0.5 ? '#e89b48' : '#ffd285';
          eGrad.addColorStop(0, warmTop);
          eGrad.addColorStop(1, warmBot);
          eCtx.fillStyle = eGrad;
          eCtx.fillRect(wx + 2, wy + 2, ww - 4, wh - 4);
          // Mullion silhouette over lit window
          eCtx.fillStyle = '#261a0e';
          eCtx.fillRect(wx + ww / 2 - 1, wy, 2, wh);
          eCtx.fillRect(wx, wy + wh * 0.48, ww, 2);
        }
      }
    }

    const cfgTex = (canvas, isColor) => {
      const t = new THREE.CanvasTexture(canvas);
      t.wrapS = THREE.RepeatWrapping;
      t.wrapT = THREE.RepeatWrapping;
      // Scale UVs so 8 texture rows match 8 real floors (~4.1m/floor -> ~32.8m = 1.80 scene units -> 0.46 repeat/unit)
      t.repeat.set(0.52, 0.46);
      if (isColor && THREE.SRGBColorSpace) t.colorSpace = THREE.SRGBColorSpace;
      t.anisotropy = 4;
      t.needsUpdate = true;
      return t;
    };

    return {
      map: cfgTex(diffC, true),
      bumpMap: cfgTex(bumpC, false),
      roughnessMap: cfgTex(roughC, false),
      emissiveMap: cfgTex(emisC, true),
    };
  }

  // Procedural 512x512 organic grass/park PBR texture (multi-tone blades + bump)
  function buildGrassTexture() {
    const W = 512, H = 512;
    const c = document.createElement('canvas'); c.width = W; c.height = H;
    const ctx = c.getContext('2d');
    const bc = document.createElement('canvas'); bc.width = W; bc.height = H;
    const bCtx = bc.getContext('2d');

    ctx.fillStyle = '#336b3e';
    ctx.fillRect(0, 0, W, H);
    bCtx.fillStyle = '#808080';
    bCtx.fillRect(0, 0, W, H);

    let seed = 31415;
    const rand = () => { seed = (seed * 16807) % 2147483647; return (seed - 1) / 2147483646; };

    // Soft organic meadow color patches
    for (let i = 0; i < 90; i++) {
      const x = rand() * W, y = rand() * H, r = 24 + rand() * 58;
      const g = ctx.createRadialGradient(x, y, 2, x, y, r);
      const col = i % 3 === 0 ? 'rgba(84, 145, 76, 0.28)' : i % 3 === 1 ? 'rgba(38, 86, 48, 0.28)' : 'rgba(104, 150, 74, 0.18)';
      g.addColorStop(0, col);
      g.addColorStop(1, 'rgba(0,0,0,0)');
      ctx.fillStyle = g;
      ctx.fillRect(x - r, y - r, r * 2, r * 2);
    }
    // Fine grass blade strokes & bump speckles
    for (let i = 0; i < 6500; i++) {
      const x = rand() * W, y = rand() * H;
      const shade = rand();
      ctx.fillStyle = shade < 0.35 ? '#4c8c4d' : shade < 0.7 ? '#2c5e36' : '#6ea35a';
      ctx.fillRect(x, y, 2, 5 + rand() * 5);
      const bv = Math.floor(90 + shade * 130);
      bCtx.fillStyle = `rgb(${bv},${bv},${bv})`;
      bCtx.fillRect(x, y, 2, 4);
    }
    const mk = (cv, isCol) => {
      const t = new THREE.CanvasTexture(cv);
      t.wrapS = THREE.RepeatWrapping; t.wrapT = THREE.RepeatWrapping;
      t.repeat.set(16, 16);
      if (isCol && THREE.SRGBColorSpace) t.colorSpace = THREE.SRGBColorSpace;
      t.anisotropy = 4;
      return t;
    };
    return { map: mk(c, true), bumpMap: mk(bc, false) };
  }

  // Procedural 512x512 textured asphalt pavement (aggregate grain + wear + bump)
  function buildAsphaltTexture() {
    const W = 256, H = 256;
    const c = document.createElement('canvas'); c.width = W; c.height = H;
    const ctx = c.getContext('2d');
    const bc = document.createElement('canvas'); bc.width = W; bc.height = H;
    const bCtx = bc.getContext('2d');

    ctx.fillStyle = '#363c42';
    ctx.fillRect(0, 0, W, H);
    bCtx.fillStyle = '#808080';
    bCtx.fillRect(0, 0, W, H);

    let seed = 27182;
    const rand = () => { seed = (seed * 16807) % 2147483647; return (seed - 1) / 2147483646; };
    for (let i = 0; i < 5200; i++) {
      const x = rand() * W, y = rand() * H;
      const v = Math.floor(42 + rand() * 44);
      ctx.fillStyle = `rgb(${v},${v + 2},${v + 5})`;
      ctx.fillRect(x, y, 2, 2);
      const bv = Math.floor(80 + rand() * 110);
      bCtx.fillStyle = `rgb(${bv},${bv},${bv})`;
      bCtx.fillRect(x, y, 2, 2);
    }
    const mk = (cv, isCol) => {
      const t = new THREE.CanvasTexture(cv);
      t.wrapS = THREE.RepeatWrapping; t.wrapT = THREE.RepeatWrapping;
      t.repeat.set(8, 8);
      if (isCol && THREE.SRGBColorSpace) t.colorSpace = THREE.SRGBColorSpace;
      t.anisotropy = 4;
      return t;
    };
    return { map: mk(c, true), bumpMap: mk(bc, false) };
  }

  // Procedural roof shingle/tile texture + bump for crisp detailed rooftops
  function buildRoofTexture() {
    const W = 256, H = 256;
    const c = document.createElement('canvas'); c.width = W; c.height = H;
    const ctx = c.getContext('2d');
    const bc = document.createElement('canvas'); bc.width = W; bc.height = H;
    const bCtx = bc.getContext('2d');

    ctx.fillStyle = '#d4d4d4';
    ctx.fillRect(0, 0, W, H);
    bCtx.fillStyle = '#909090';
    bCtx.fillRect(0, 0, W, H);

    for (let y = 0; y < H; y += 16) {
      ctx.fillStyle = 'rgba(0,0,0,0.16)';
      ctx.fillRect(0, y, W, 3);
      bCtx.fillStyle = '#383838';
      bCtx.fillRect(0, y, W, 3);
      for (let x = (y % 32 === 0 ? 0 : 12); x < W; x += 24) {
        ctx.fillStyle = 'rgba(255,255,255,0.08)';
        ctx.fillRect(x, y + 3, 2, 13);
        bCtx.fillStyle = '#c8c8c8';
        bCtx.fillRect(x, y + 3, 10, 12);
      }
    }
    const mk = (cv, isCol) => {
      const t = new THREE.CanvasTexture(cv);
      t.wrapS = THREE.RepeatWrapping; t.wrapT = THREE.RepeatWrapping;
      t.repeat.set(1.8, 1.8);
      if (isCol && THREE.SRGBColorSpace) t.colorSpace = THREE.SRGBColorSpace;
      return t;
    };
    return { map: mk(c, true), bumpMap: mk(bc, false) };
  }

  // Soft radial light-bloom sprite for streetlamps, headlights & lanterns at dusk/night
  function buildGlowTexture() {
    const S = 128;
    const c = document.createElement('canvas'); c.width = S; c.height = S;
    const ctx = c.getContext('2d');
    const g = ctx.createRadialGradient(S / 2, S / 2, 2, S / 2, S / 2, S / 2);
    g.addColorStop(0, 'rgba(255, 245, 210, 1.0)');
    g.addColorStop(0.25, 'rgba(255, 205, 115, 0.55)');
    g.addColorStop(0.65, 'rgba(242, 169, 59, 0.14)');
    g.addColorStop(1, 'rgba(242, 169, 59, 0.0)');
    ctx.fillStyle = g;
    ctx.fillRect(0, 0, S, S);
    const t = new THREE.CanvasTexture(c);
    if (THREE.SRGBColorSpace) t.colorSpace = THREE.SRGBColorSpace;
    return t;
  }

  // Local high-res CC0 & NASA photo texture loader (cached once)
  const photoCache = {};
  function loadPhotoTex(file, opts) {
    const key = file + (opts && opts.repeat ? `_${opts.repeat.join('x')}` : '');
    if (photoCache[key]) return photoCache[key];
    const loader = new THREE.TextureLoader();
    const tex = loader.load(`textures/${file}`);
    tex.wrapS = THREE.RepeatWrapping;
    tex.wrapT = THREE.RepeatWrapping;
    if (opts && opts.repeat) tex.repeat.set(opts.repeat[0], opts.repeat[1]);
    if (opts && opts.srgb && THREE.SRGBColorSpace) tex.colorSpace = THREE.SRGBColorSpace;
    tex.anisotropy = 4;
    photoCache[key] = tex;
    return tex;
  }

  // Alpha-cutout realistic Pine Bough & Leafy Oak Branch textures (replaces blocky cones & cloud-like spheres!)
  function buildFoliageTextures() {
    const makeTex = (drawFn) => {
      const S = 256;
      const c = document.createElement('canvas'); c.width = S; c.height = S;
      const ctx = c.getContext('2d');
      ctx.clearRect(0, 0, S, S);
      drawFn(ctx, S);
      const t = new THREE.CanvasTexture(c);
      if (THREE.SRGBColorSpace) t.colorSpace = THREE.SRGBColorSpace;
      t.anisotropy = 4;
      return t;
    };

    // 1. Halo-style serrated pine tree silhouette (layered drooping pine boughs & needles)
    const pine = makeTex((ctx, S) => {
      let seed = 7711;
      const rand = () => { seed = (seed * 16807) % 2147483647; return (seed - 1) / 2147483646; };
      // Central woody trunk
      ctx.fillStyle = '#3b281c';
      ctx.fillRect(S * 0.47, S * 0.14, S * 0.06, S * 0.86);

      // 11 tiers of drooping jagged pine branches from top to bottom
      for (let tier = 0; tier < 11; tier++) {
        const y = S * (0.08 + tier * 0.072);
        const span = S * (0.08 + (tier / 10) * 0.38);
        for (let side of [-1, 1]) {
          const steps = 14 + tier * 2;
          for (let j = 0; j < steps; j++) {
            const frac = j / steps;
            const bx = S * 0.5 + side * frac * span;
            const by = y + frac * (10 + tier * 1.4) + (rand() - 0.5) * 6;
            const len = 8 + rand() * 14;
            const ang = (side > 0 ? 0.45 : Math.PI - 0.45) + (rand() - 0.5) * 0.9;
            const g = Math.floor(68 + (1 - tier / 14) * 42 + rand() * 30);
            const r = Math.floor(g * 0.44);
            const b = Math.floor(g * 0.48);
            ctx.strokeStyle = `rgb(${r},${g},${b})`;
            ctx.lineWidth = 2.4 + rand() * 2.2;
            ctx.beginPath();
            ctx.moveTo(bx, by);
            ctx.lineTo(bx + Math.cos(ang) * len, by + Math.sin(ang) * len);
            ctx.stroke();
          }
        }
      }
    });

    // 2. Realistic deciduous oak/maple tree silhouette (forking branches + hundreds of individual leaves)
    const oak = makeTex((ctx, S) => {
      let seed = 8821;
      const rand = () => { seed = (seed * 16807) % 2147483647; return (seed - 1) / 2147483646; };
      // Trunk + forking limbs
      ctx.strokeStyle = '#473224';
      ctx.lineCap = 'round';
      ctx.lineWidth = 13;
      ctx.beginPath(); ctx.moveTo(S * 0.5, S); ctx.lineTo(S * 0.5, S * 0.46); ctx.stroke();
      ctx.lineWidth = 7;
      [[-0.2, 0.28], [0.22, 0.3], [-0.14, 0.22], [0.12, 0.2]].forEach(([dx, ty]) => {
        ctx.beginPath();
        ctx.moveTo(S * 0.5, S * 0.54);
        ctx.lineTo(S * (0.5 + dx), S * ty);
        ctx.stroke();
      });

      // Hundreds of crisp individual leaves clustered around the crown
      for (let i = 0; i < 420; i++) {
        const a = rand() * Math.PI * 2;
        const rad = Math.sqrt(rand()) * S * 0.36;
        const lx = S * 0.5 + Math.cos(a) * rad * 1.12;
        const ly = S * 0.38 + Math.sin(a) * rad * 0.85;
        const shade = (1 - (ly / (S * 0.78))) * 0.5 + rand() * 0.5;
        const g = Math.floor(72 + shade * 82);
        const r = Math.floor(g * (0.52 + rand() * 0.14));
        const b = Math.floor(g * 0.42);
        ctx.fillStyle = `rgb(${r},${g},${b})`;
        ctx.save();
        ctx.translate(lx, ly);
        ctx.rotate(rand() * Math.PI);
        ctx.beginPath();
        ctx.ellipse(0, 0, 5 + rand() * 5, 2.8 + rand() * 3, 0, 0, Math.PI * 2);
        ctx.fill();
        ctx.restore();
      }
    });

    return { pine, oak };
  }

  // Soft wispy painted cloud billboard texture for Transit & City skies (replaces blocky grey dodecahedrons!)
  function buildSoftCloudSprite() {
    const W = 512, H = 256;
    const c = document.createElement('canvas'); c.width = W; c.height = H;
    const ctx = c.getContext('2d');
    ctx.clearRect(0, 0, W, H);
    let seed = 6023;
    const rand = () => { seed = (seed * 16807) % 2147483647; return (seed - 1) / 2147483646; };
    for (let i = 0; i < 28; i++) {
      const cx = W * (0.18 + rand() * 0.64);
      const cy = H * (0.34 + rand() * 0.34);
      const rx = 45 + rand() * 85;
      const ry = 24 + rand() * 44;
      const g = ctx.createRadialGradient(cx, cy - ry * 0.15, 4, cx, cy, rx);
      g.addColorStop(0, 'rgba(255, 255, 255, 0.42)');
      g.addColorStop(0.55, 'rgba(235, 244, 250, 0.22)');
      g.addColorStop(1, 'rgba(220, 235, 245, 0.0)');
      ctx.save();
      ctx.translate(cx, cy);
      ctx.scale(1, ry / rx);
      ctx.translate(-cx, -cy);
      ctx.fillStyle = g;
      ctx.beginPath();
      ctx.arc(cx, cy, rx, 0, Math.PI * 2);
      ctx.fill();
      ctx.restore();
    }
    const t = new THREE.CanvasTexture(c);
    if (THREE.SRGBColorSpace) t.colorSpace = THREE.SRGBColorSpace;
    return t;
  }

  // Photorealistic NASA Blue Marble (Day) + Black Marble (Night City Lights) + Smooth Clouds + Atmospheric Rim Shader
  function createNasaEarthMaterial() {
    const dayTex = loadPhotoTex('earth_day.jpg', { srgb: true });
    const nightTex = loadPhotoTex('earth_night.jpg', { srgb: true });
    const specTex = loadPhotoTex('earth_spec.png', { srgb: false });
    // Use our smooth alpha-gradient cloud texture (avoids indexed 8-bit PNG artifacts in earth_clouds.png!)
    const cloudTex = buildCloudTexture();
    return new THREE.ShaderMaterial({
      uniforms: {
        uDayMap: { value: dayTex },
        uNightMap: { value: nightTex },
        uSpecMap: { value: specTex },
        uCloudMap: { value: cloudTex },
        uCloudShift: { value: 0.0 },
        uSunDirLocal: { value: new THREE.Vector3(1, 0, 0) },
      },
      vertexShader: `
        uniform vec3 uSunDirLocal;
        varying vec2 vUv;
        varying vec3 vNormalLocal;
        varying vec3 vWorldNormal;
        varying vec3 vWorldSunDir;
        varying vec3 vWorldPos;
        void main() {
          vUv = uv;
          vNormalLocal = normalize(normal);
          vWorldNormal = normalize(mat3(modelMatrix) * normal);
          vWorldSunDir = normalize(mat3(modelMatrix) * uSunDirLocal);
          vec4 wp = modelMatrix * vec4(position, 1.0);
          vWorldPos = wp.xyz;
          gl_Position = projectionMatrix * viewMatrix * wp;
        }
      `,
      fragmentShader: `
        uniform sampler2D uDayMap;
        uniform sampler2D uNightMap;
        uniform sampler2D uSpecMap;
        uniform sampler2D uCloudMap;
        uniform float uCloudShift;
        uniform vec3 uSunDirLocal;
        varying vec2 vUv;
        varying vec3 vNormalLocal;
        varying vec3 vWorldNormal;
        varying vec3 vWorldSunDir;
        varying vec3 vWorldPos;
        void main() {
          vec3 N = normalize(vNormalLocal);
          vec3 L = normalize(uSunDirLocal);
          float ndotl = dot(N, L);

          vec3 dayCol = texture2D(uDayMap, vUv).rgb;
          vec3 nightCol = texture2D(uNightMap, vUv).rgb;
          float oceanMask = texture2D(uSpecMap, vUv).r;
          vec2 cUv = vec2(fract(vUv.x + uCloudShift), vUv.y);
          float clouds = texture2D(uCloudMap, cUv).a;

          // Lift NASA Blue Marble midtones & saturation so forests are vivid lush green & oceans rich sapphire blue
          float dayFactor = smoothstep(-0.15, 0.20, ndotl);
          float diffuse = max(0.0, ndotl) * 1.18 + 0.22;
          vec3 geo = pow(max(dayCol, vec3(0.001)), vec3(0.72));
          float lum = dot(geo, vec3(0.299, 0.587, 0.114));
          geo = clamp(mix(vec3(lum), geo, 1.32), 0.0, 1.0);
          vec3 litDay = mix(geo, vec3(0.98, 0.99, 1.0), clouds * 0.42) * diffuse;

          // Specular ocean sun glint on clear water
          vec3 V = normalize(cameraPosition - vWorldPos);
          vec3 H = normalize(normalize(vWorldSunDir) + V);
          float spec = pow(max(dot(normalize(vWorldNormal), H), 0.0), 48.0) * oceanMask * (1.0 - clouds * 0.7) * dayFactor * 0.55;

          // Night hemisphere: deep midnight earth + glowing golden NASA Black Marble city lights!
          float nightFactor = 1.0 - smoothstep(-0.08, 0.16, ndotl);
          vec3 darkSide = geo * 0.14 + nightCol * vec3(1.2, 0.95, 0.65) * 3.0 * nightFactor;

          // Warm golden-orange atmospheric sunset band along the terminator
          float twilight = exp(-pow((ndotl - 0.02) * 5.0, 2.0));
          vec3 sunsetGlow = vec3(1.0, 0.48, 0.18) * twilight * 0.28;

          // Blue atmospheric Fresnel limb glow
          float rim = pow(1.0 - max(dot(normalize(vWorldNormal), V), 0.0), 3.0);
          vec3 atmo = vec3(0.28, 0.74, 0.98) * rim * (0.40 + 0.55 * dayFactor);

          vec3 col = mix(darkSide, litDay, dayFactor) + sunsetGlow + vec3(1.0, 0.96, 0.88) * spec + atmo;
          gl_FragColor = vec4(col, 1.0);
        }
      `,
    });
  }

  // Halo-style Slope-Blended Photo Terrain Shader with Crevice Ambient Occlusion (AO)
  function createSlopeTerrainMaterial() {
    const grassTex = loadPhotoTex('grass.jpg', { srgb: true });
    const rockTex = loadPhotoTex('rock.jpg', { srgb: true });
    return new THREE.ShaderMaterial({
      uniforms: {
        uGrassMap: { value: grassTex },
        uRockMap: { value: rockTex },
        uSunDir: { value: new THREE.Vector3(0.4, 0.7, -0.4).normalize() },
        uSunColor: { value: new THREE.Color(0xffebd0) },
        uAmbientColor: { value: new THREE.Color(0x4a6b78) },
        uFogColor: { value: new THREE.Color(0x0b2a38) },
        uFogDensity: { value: 0.014 },
      },
      vertexShader: `
        varying vec3 vLocalPos;
        varying vec3 vWorldPos;
        varying vec3 vWorldNormal;
        void main() {
          vLocalPos = position;
          vec4 wp = modelMatrix * vec4(position, 1.0);
          vWorldPos = wp.xyz;
          vWorldNormal = normalize(mat3(modelMatrix) * normal);
          gl_Position = projectionMatrix * viewMatrix * wp;
        }
      `,
      fragmentShader: `
        uniform sampler2D uGrassMap;
        uniform sampler2D uRockMap;
        uniform vec3 uSunDir;
        uniform vec3 uSunColor;
        uniform vec3 uAmbientColor;
        uniform vec3 uFogColor;
        uniform float uFogDensity;
        varying vec3 vLocalPos;
        varying vec3 vWorldPos;
        varying vec3 vWorldNormal;
        void main() {
          vec3 N = normalize(vWorldNormal);
          vec2 uvGrass = vLocalPos.xz * 0.16;
          vec2 uvRock = vec2((vLocalPos.x + vLocalPos.z) * 0.14, vLocalPos.y * 0.22);

          vec3 gCol = texture2D(uGrassMap, uvGrass).rgb;
          vec3 rCol = texture2D(uRockMap, uvRock).rgb;

          // Slope blending: steep cliffs show rugged 1K granite rock, flat tops & meadows show mossy grass
          float grassMask = smoothstep(0.56, 0.80, N.y);
          vec3 albedo = mix(rCol * 0.92, gCol * 0.96, grassMask);

          // Baked Crevice & Base Ambient Occlusion (AO): darkens cliff bases & gullies for realistic 3D depth
          float heightAO = smoothstep(-0.3, 3.8, vLocalPos.y) * 0.42 + 0.58;
          float slopeAO = mix(0.76, 1.0, N.y);
          float ao = heightAO * slopeAO;

          float ndotl = max(dot(N, normalize(uSunDir)), 0.0);
          vec3 lit = albedo * ao * (uAmbientColor * 0.65 + uSunColor * ndotl * 1.2);

          float dist = length(cameraPosition - vWorldPos);
          float fogFactor = 1.0 - exp(-pow(dist * uFogDensity, 2.0));
          vec3 col = mix(lit, uFogColor, clamp(fogFactor, 0.0, 1.0));
          gl_FragColor = vec4(col, 1.0);
        }
      `,
    });
  }

  // Real-time 3D Vertex-Wave + Scrolling + Shoreline-Foam Photo Normal-Mapped Water Shader!
  function createWaterMaterial(opts) {
    const waterNm = loadPhotoTex('water_nm.jpg', { srgb: false });
    const hasWaves = Boolean(opts && opts.waves);
    return new THREE.ShaderMaterial({
      side: THREE.DoubleSide,
      uniforms: {
        uTime: { value: 0 },
        uScrollZ: { value: 0 },
        uWaveAmp: { value: hasWaves ? 0.32 : 0.0 },
        uShoreX: { value: hasWaves ? 4.2 : -9999.0 },
        uNormalMap: { value: waterNm },
        uDeepColor: { value: new THREE.Color(0x06273b) },
        uShallowColor: { value: new THREE.Color(0x136080) },
        uSkyColor: { value: new THREE.Color(0x67b7d1) },
        uSunDir: { value: new THREE.Vector3(0.4, 0.6, -0.5).normalize() },
        uSunColor: { value: new THREE.Color(0xffebd0) },
        uFogColor: { value: new THREE.Color(0x0b2a38) },
        uFogDensity: { value: hasWaves ? 0.014 : 0.022 },
      },
      vertexShader: `
        uniform float uTime;
        uniform float uScrollZ;
        uniform float uWaveAmp;
        varying vec3 vWorldPos;
        varying float vWaveH;
        void main() {
          vec4 wp = modelMatrix * vec4(position, 1.0);
          float wz = wp.z - uScrollZ;
          float wave = 0.0;
          if (uWaveAmp > 0.001) {
            wave = (sin(wp.x * 0.45 + uTime * 1.9) * cos(wz * 0.28 + uTime * 1.2)
                  + sin(wp.x * 0.9 - wz * 0.55 + uTime * 2.6) * 0.45) * uWaveAmp;
            wp.y += wave;
          }
          vWaveH = wave;
          vWorldPos = wp.xyz;
          gl_Position = projectionMatrix * viewMatrix * wp;
        }
      `,
      fragmentShader: `
        uniform float uTime;
        uniform float uScrollZ;
        uniform float uShoreX;
        uniform sampler2D uNormalMap;
        uniform vec3 uDeepColor;
        uniform vec3 uShallowColor;
        uniform vec3 uSkyColor;
        uniform vec3 uSunDir;
        uniform vec3 uSunColor;
        uniform vec3 uFogColor;
        uniform float uFogDensity;
        varying vec3 vWorldPos;
        varying float vWaveH;
        void main() {
          vec2 p = vec2(vWorldPos.x, vWorldPos.z - uScrollZ);
          vec2 uv1 = p * 0.09 + vec2(uTime * 0.03, uTime * 0.02);
          vec2 uv2 = p * 0.15 - vec2(uTime * 0.024, -uTime * 0.032);
          vec3 n1 = texture2D(uNormalMap, uv1).rgb * 2.0 - 1.0;
          vec3 n2 = texture2D(uNormalMap, uv2).rgb * 2.0 - 1.0;
          vec3 N = normalize(vec3((n1.x + n2.x) * 0.36, 1.0, (n1.y + n2.y) * 0.36));

          vec3 V = normalize(cameraPosition - vWorldPos);
          vec3 L = normalize(uSunDir);
          float fresnel = pow(1.0 - max(dot(N, V), 0.0), 3.0);
          vec3 waterBase = mix(uDeepColor, uShallowColor, clamp(0.45 + vWaveH * 1.4 + n1.x * 0.25, 0.0, 1.0));
          vec3 col = mix(waterBase, uSkyColor, clamp(fresnel * 0.9, 0.1, 0.86));

          // Sun specular sparkle + animated whitecaps/shoreline surf foam!
          vec3 H = normalize(L + V);
          float spec = pow(max(dot(N, H), 0.0), 140.0) * 1.9 + pow(max(dot(N, H), 0.0), 22.0) * 0.25;
          col += uSunColor * spec;

          if (uShoreX > -1000.0) {
            float shoreDist = max(0.0, vWorldPos.x - uShoreX);
            float foamWave = sin(shoreDist * 2.8 - uTime * 3.0 + n1.x * 3.0);
            float foam = smoothstep(2.6, 0.0, shoreDist) * smoothstep(0.0, 0.65, foamWave + 0.55);
            float crestFoam = smoothstep(0.24, 0.42, vWaveH + n2.x * 0.12) * 0.45;
            col = mix(col, vec3(0.90, 0.96, 1.0), clamp(foam * 0.72 + crestFoam, 0.0, 0.85));
          }

          float dist = length(cameraPosition - vWorldPos);
          float fogFactor = 1.0 - exp(-pow(dist * uFogDensity, 2.0));
          col = mix(col, uFogColor, clamp(fogFactor, 0.0, 1.0));
          gl_FragColor = vec4(col, 1.0);
        }
      `,
    });
  }

  // Smooth gradient Sky Dome driven continuously by solar elevation
  function createSkyDome() {
    const geo = new THREE.SphereGeometry(95, 32, 20);
    const mat = new THREE.ShaderMaterial({
      side: THREE.BackSide,
      depthWrite: false,
      uniforms: {
        topColor: { value: new THREE.Color(0x04131c) },
        horizonColor: { value: new THREE.Color(0x0b2a38) },
        sunDir: { value: new THREE.Vector3(0, 1, 0) },
        sunColor: { value: new THREE.Color(0xffd28a) },
        sunStrength: { value: 0.0 },
        moonStrength: { value: 0.0 },
      },
      vertexShader: `
        varying vec3 vWorldDir;
        void main() {
          vWorldDir = normalize(position);
          gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0);
        }
      `,
      fragmentShader: `
        uniform vec3 topColor;
        uniform vec3 horizonColor;
        uniform vec3 sunDir;
        uniform vec3 sunColor;
        uniform float sunStrength;
        uniform float moonStrength;
        varying vec3 vWorldDir;
        void main() {
          float h = clamp(vWorldDir.y, 0.0, 1.0);
          vec3 col = mix(horizonColor, topColor, pow(h, 0.52));
          vec3 dir = normalize(vWorldDir);
          vec3 sDir = normalize(sunDir);
          float sDot = max(0.0, dot(dir, sDir));
          float halo = pow(sDot, 12.0) * 0.45 * sunStrength;
          float disc = smoothstep(0.996, 0.9992, sDot) * 1.15 * sunStrength;
          col += sunColor * (halo + disc);
          // Visible luminous Moon & soft silver moon-halo in the night sky!
          float mHalo = pow(sDot, 18.0) * 0.35 * moonStrength;
          float mDisc = smoothstep(0.9972, 0.9993, sDot) * 1.1 * moonStrength;
          col += vec3(0.84, 0.93, 1.0) * (mHalo + mDisc);
          gl_FragColor = vec4(col, 1.0);
        }
      `,
    });
    return new THREE.Mesh(geo, mat);
  }

  root.ItineraryBgTextures = {
    computeSubsolarPoint,
    computeLocalSolar,
    getRegionalPalette,
    parseOsmColor,
    loadPhotoTex,
    buildFoliageTextures,
    buildSoftCloudSprite,
    createNasaEarthMaterial,
    createSlopeTerrainMaterial,
    buildEarthTexture,
    buildCloudTexture,
    buildWindowTextures,
    buildGrassTexture,
    buildAsphaltTexture,
    buildRoofTexture,
    buildGlowTexture,
    createWaterMaterial,
    createSkyDome,
  };
})(window);
