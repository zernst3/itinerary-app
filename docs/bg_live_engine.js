// Unified Event-Adaptive Live Background Engine for itinerary-app
// Orchestrates all 3 live background layers cleanly inside any host container:
//   1. Flight: 4K NASA Earth 3D Globe + 21 visited countries + real UTC sun/moon (via bg_scene.js)
//   2. Lodging / Dining / Experience / Home: Google Photorealistic 3D Tiles (LOD 90, 2.5px blur,
//      300m stays / 100m dining + 9-point rooftop clearance, single 3h session) + Live Open-Meteo Weather
//      (automatic fallback to OpenFreeMap 3D via bg_scene.js if no API key)
//   3. Train / Bus / Drive: Google Hybrid 2D Traced Route Map (0px blur, OSRM real route,
//      20-pass smoothed camera spline, symmetric Flight-style slowdown on arrow, 3s rest,
//      ~0.95s slot-machine whip-back, BigDataCloud "Passing through" town, Esri fallback)

export async function createLiveBackgroundEngine(container, opts = {}) {
  const THREE = await import('https://cdn.jsdelivr.net/npm/three@0.169.0/build/three.module.js');
  window.THREE = THREE;

  // Lazy-loaded Google 3D Tiles modules (loaded only when Google 3D is actually needed)
  let g3dModules = null;
  async function loadGoogle3dModules() {
    if (g3dModules) return g3dModules;
    const [{ TilesRenderer }, { GoogleCloudAuthPlugin, ReorientationPlugin, GLTFExtensionsPlugin }, { DRACOLoader }] =
      await Promise.all([
        import('https://esm.sh/3d-tiles-renderer@0.4.6?external=three'),
        import('https://esm.sh/3d-tiles-renderer@0.4.6/plugins?external=three'),
        import('https://cdn.jsdelivr.net/npm/three@0.169.0/examples/jsm/loaders/DRACOLoader.js'),
      ]);
    g3dModules = { TilesRenderer, GoogleCloudAuthPlugin, ReorientationPlugin, GLTFExtensionsPlugin, DRACOLoader };
    return g3dModules;
  }

  // Lazy-loaded fallback/globe engine (bg_textures.js + bg_scene.js)
  let legacyCtrl = null;
  async function ensureLegacyCtrl() {
    if (legacyCtrl) return legacyCtrl;
    const [vtMod, pbfMod] = await Promise.all([
      import('https://cdn.jsdelivr.net/npm/@mapbox/vector-tile@2.0.3/+esm'),
      import('https://cdn.jsdelivr.net/npm/pbf@4.0.1/+esm'),
    ]);
    window.VectorTile = vtMod.VectorTile;
    window.Pbf = pbfMod.default || pbfMod.Pbf;
    for (const src of ['/bg_textures.js', '/bg_scene.js']) {
      if (!document.querySelector(`script[src="${src}"]`)) {
        await new Promise((resolve, reject) => {
          const s = document.createElement('script');
          s.src = src;
          s.onload = resolve;
          s.onerror = reject;
          document.head.appendChild(s);
        });
      }
    }
    legacyCtrl = window.ItineraryBgScene.create(globeCanvas, {
      onStatus: (msg) => emitStatus(msg),
    });
    return legacyCtrl;
  }

  // Create the 4 stacked layers inside container (preserve CSS absolute/fixed positioning!)
  if (window.getComputedStyle(container).position === 'static') {
    container.style.position = 'relative';
  }
  const makeLayer = (tag, zIndex) => {
    const el = document.createElement(tag);
    el.style.position = 'absolute';
    el.style.inset = '0';
    el.style.width = '100%';
    el.style.height = '100%';
    el.style.pointerEvents = 'none';
    el.style.zIndex = String(zIndex);
    el.style.display = 'none';
    container.appendChild(el);
    return el;
  };

  const globeCanvas = makeLayer('canvas', 0);
  const g3dCanvas = makeLayer('canvas', 0);
  g3dCanvas.style.filter = 'blur(2.5px)';
  const weatherCanvas = makeLayer('canvas', 1);
  const transitCanvas = makeLayer('canvas', 0);
  transitCanvas.style.filter = 'blur(0px)';

  const g3dCreditEl = document.createElement('div');
  g3dCreditEl.style.cssText =
    'position:absolute;right:8px;bottom:6px;z-index:2;font-size:9px;color:rgba(244,251,252,0.72);' +
    'background:rgba(0,18,22,0.52);padding:2px 6px;border-radius:4px;pointer-events:none;display:none;max-width:75%;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;';
  container.appendChild(g3dCreditEl);

  const onStatus = typeof opts.onStatus === 'function' ? opts.onStatus : () => {};
  const onTransitTown = typeof opts.onTransitTown === 'function' ? opts.onTransitTown : () => {};
  const onStats = typeof opts.onStats === 'function' ? opts.onStats : () => {};

  let googleApiKey = (opts.googleMapsApiKey || '').trim();
  let homeCity = opts.homeCity || { lat: 40.7128, lon: -74.006, label: 'NYC' };
  let activeMode = 'idle'; // 'flight' | 'lodging' | 'experience' | 'idle' | 'transit'
  let activeLayer = 'none'; // 'legacy' | 'google3d' | 'transit'
  let currentDate = new Date();
  let statusText = 'Initializing live background…';
  const reducedMotion = window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;

  function emitStatus(msg) {
    statusText = msg;
    onStatus(msg);
  }

  // Fetch /api/viewer-config if key wasn't passed explicitly
  if (!googleApiKey) {
    try {
      const r = await fetch('/api/viewer-config', { cache: 'no-store' });
      if (r.ok) {
        const cfg = await r.json();
        if (cfg && cfg.google_maps_api_key) googleApiKey = String(cfg.google_maps_api_key).trim();
        if (cfg && cfg.home_city && Number.isFinite(cfg.home_city.lat)) homeCity = cfg.home_city;
      }
    } catch (_) {}
  }

  function getSize() {
    return {
      w: Math.max(1, container.clientWidth || window.innerWidth),
      h: Math.max(1, container.clientHeight || window.innerHeight),
    };
  }

  function showOnlyLayer(layer) {
    activeLayer = layer;
    globeCanvas.style.display = layer === 'legacy' ? 'block' : 'none';
    g3dCanvas.style.display = layer === 'google3d' ? 'block' : 'none';
    weatherCanvas.style.display = layer === 'google3d' ? 'block' : 'none';
    g3dCreditEl.style.display = layer === 'google3d' ? 'block' : 'none';
    transitCanvas.style.display = layer === 'transit' ? 'block' : 'none';
  }

  // =========================================================================
  // LAYER A: GOOGLE PHOTOREALISTIC 3D TILES + LIVE OPEN-METEO WEATHER OVERLAY
  // Adaptive LOD + frustum budget:
  //   City Stays (300m): errorTarget = 90, camera.far = 1600m (wide skyline, ~8-15 MB)
  //   Dining / Venue (100m): errorTarget = 32, camera.far = 700m (tight frustum -> sharper close-up for same MB!)
  // =========================================================================
  const G3D_LOD_STAY = 90;
  const G3D_LOD_DINING = 32;
  const G3D_FAR_STAY = 1600;
  const G3D_FAR_DINING = 700;
  let g3dActiveLod = G3D_LOD_STAY;
  let g3dActiveFar = G3D_FAR_STAY;
  let g3dRenderer = null;
  let g3dScene = null;
  let g3dCamera = null;
  let g3dTiles = null;
  let g3dReorient = null;
  let g3dSessionCount = 0;
  let g3dSessionStartedAt = 0;
  let g3dOrbitAngle = 0;
  let g3dTargetLat = 40.7128;
  let g3dTargetLon = -74.006;
  let g3dBaseAlt = 300;
  let g3dClearedAlt = 300;
  let g3dCurrentAlt = 300;
  let g3dOrbitRadius = 310;
  let g3dProbeTimer = 0;
  let g3dProbeDone = false;
  let g3dActiveLabel = 'NYC';
  const g3dRaycaster = new THREE.Raycaster();
  const g3dDown = new THREE.Vector3(0, -1, 0);

  // Weather overlay state
  let weatherOverride = 'auto'; // 'auto' | 'clear' | 'partly-cloudy' | 'overcast' | 'total-cloud' | 'rain' | 'heavy-rain' | 'snow'
  let weatherKind = 'clear';
  let weatherLabel = 'Clear';
  let weatherClouds = [];
  let weatherDrops = [];
  let weatherLastW = 0;
  let weatherLastH = 0;

  function mapOpenMeteoWmo(code, cloudCover) {
    if (code >= 71 && code <= 77 || code === 85 || code === 86) return { kind: 'snow', label: 'Light Snow' };
    if (code === 65 || code === 82 || code >= 95) return { kind: 'heavy-rain', label: 'Heavy Rain' };
    if ((code >= 51 && code <= 67) || (code >= 80 && code <= 81)) return { kind: 'rain', label: 'Light Rain' };
    if (code === 3 || cloudCover >= 88) return { kind: 'total-cloud', label: 'Total Cloud Cover' };
    if (code === 2 || cloudCover >= 55) return { kind: 'overcast', label: 'Overcast' };
    if (code === 1 || cloudCover >= 20) return { kind: 'partly-cloudy', label: 'Partly Cloudy' };
    return { kind: 'clear', label: 'Clear' };
  }

  function rebuildWeatherParticles(kind) {
    weatherKind = kind;
    const { w, h } = getSize();
    weatherLastW = w;
    weatherLastH = h;
    weatherClouds = [];
    weatherDrops = [];

    const cloudCounts = {
      clear: 0,
      'partly-cloudy': 5,
      overcast: 16,
      'total-cloud': 28,
      rain: 16,
      'heavy-rain': 26,
      snow: 14,
    };
    const nClouds = cloudCounts[kind] || 0;
    const isDark = kind === 'rain' || kind === 'heavy-rain' || kind === 'total-cloud';
    for (let i = 0; i < nClouds; i++) {
      const puffs = [];
      const puffCount = 5 + (i % 4);
      const baseW = (kind === 'partly-cloudy' ? 90 : 135) + Math.random() * 85;
      for (let p = 0; p < puffCount; p++) {
        puffs.push({
          ox: (p / (puffCount - 1) - 0.5) * baseW * 0.9,
          oy: (Math.random() - 0.5) * 26 - Math.sin((p / (puffCount - 1)) * Math.PI) * 18,
          r: 24 + Math.random() * 26,
        });
      }
      weatherClouds.push({
        x: Math.random() * (w + 260) - 130,
        y: kind === 'total-cloud' || kind === 'heavy-rain'
          ? Math.random() * h * 0.72
          : Math.random() * h * 0.42,
        speed: 6 + Math.random() * 11,
        alpha: kind === 'partly-cloudy' ? 0.17 : isDark ? 0.24 : 0.20,
        shade: isDark ? '186, 206, 218' : '236, 246, 252',
        puffs,
      });
    }

    const dropCount = kind === 'heavy-rain' ? 125 : kind === 'rain' ? 58 : kind === 'snow' ? 62 : 0;
    for (let i = 0; i < dropCount; i++) {
      weatherDrops.push({
        x: Math.random() * w,
        y: Math.random() * h,
        speed: kind === 'snow' ? 28 + Math.random() * 34 : kind === 'heavy-rain' ? 520 + Math.random() * 260 : 340 + Math.random() * 180,
        len: kind === 'heavy-rain' ? 18 + Math.random() * 12 : 11 + Math.random() * 8,
        r: 1.4 + Math.random() * 2.0,
        phase: Math.random() * Math.PI * 2,
      });
    }
  }

  async function fetchLiveWeather(lat, lon) {
    if (weatherOverride !== 'auto') {
      const labels = {
        clear: 'Clear', 'partly-cloudy': 'Partly Cloudy', overcast: 'Overcast',
        'total-cloud': 'Total Cloud Cover', rain: 'Light Rain', 'heavy-rain': 'Heavy Rain', snow: 'Light Snow',
      };
      weatherLabel = labels[weatherOverride] || weatherOverride;
      rebuildWeatherParticles(weatherOverride);
      return;
    }
    try {
      const url = `https://api.open-meteo.com/v1/forecast?latitude=${lat.toFixed(4)}&longitude=${lon.toFixed(4)}&current=weather_code,cloud_cover`;
      const res = await fetch(url);
      if (!res.ok) return;
      const data = await res.json();
      const cur = data && data.current;
      if (cur) {
        const mapped = mapOpenMeteoWmo(Number(cur.weather_code || 0), Number(cur.cloud_cover || 0));
        weatherLabel = `${mapped.label} (Live)`;
        rebuildWeatherParticles(mapped.kind);
        applyG3dTimeGrade();
      }
    } catch (_) {}
  }

  function renderWeatherOverlay(dt) {
    const { w, h } = getSize();
    if (weatherCanvas.width !== w || weatherCanvas.height !== h) {
      weatherCanvas.width = w;
      weatherCanvas.height = h;
      if (Math.abs(w - weatherLastW) > 20 || Math.abs(h - weatherLastH) > 20) {
        rebuildWeatherParticles(weatherKind);
      }
    }
    const ctx = weatherCanvas.getContext('2d');
    ctx.clearRect(0, 0, w, h);

    // Subtle multi-lobed volumetric cumulus clouds
    for (const c of weatherClouds) {
      if (!reducedMotion) {
        c.x += c.speed * dt;
        if (c.x > w + 180) c.x = -180;
      }
      for (const p of c.puffs) {
        const px = c.x + p.ox;
        const py = c.y + p.oy;
        const grad = ctx.createRadialGradient(px, py, p.r * 0.12, px, py, p.r);
        grad.addColorStop(0, `rgba(${c.shade}, ${c.alpha})`);
        grad.addColorStop(0.65, `rgba(${c.shade}, ${(c.alpha * 0.45).toFixed(3)})`);
        grad.addColorStop(1, `rgba(${c.shade}, 0)`);
        ctx.fillStyle = grad;
        ctx.beginPath();
        ctx.arc(px, py, p.r, 0, Math.PI * 2);
        ctx.fill();
      }
    }

    // Subtle rain or snow particles
    if (weatherKind === 'rain' || weatherKind === 'heavy-rain') {
      ctx.strokeStyle = weatherKind === 'heavy-rain' ? 'rgba(204, 232, 246, 0.34)' : 'rgba(204, 232, 246, 0.24)';
      ctx.lineWidth = weatherKind === 'heavy-rain' ? 1.35 : 1.05;
      ctx.beginPath();
      for (const d of weatherDrops) {
        if (!reducedMotion) {
          d.y += d.speed * dt;
          d.x -= d.speed * 0.14 * dt;
          if (d.y > h + 20) { d.y = -20; d.x = Math.random() * (w + 60); }
        }
        ctx.moveTo(d.x, d.y);
        ctx.lineTo(d.x - d.len * 0.16, d.y + d.len);
      }
      ctx.stroke();
    } else if (weatherKind === 'snow') {
      ctx.fillStyle = 'rgba(240, 249, 255, 0.45)';
      for (const d of weatherDrops) {
        if (!reducedMotion) {
          d.y += d.speed * dt;
          d.phase += dt * 1.4;
          d.x += Math.sin(d.phase) * 14 * dt;
          if (d.y > h + 10) { d.y = -10; d.x = Math.random() * w; }
        }
        ctx.beginPath();
        ctx.arc(d.x, d.y, d.r, 0, Math.PI * 2);
        ctx.fill();
      }
    }
  }

  let g3dSkyTex = null;
  let g3dSkyKey = '';

  function computeG3dSolarElevDeg(date, lat, lon) {
    const d = date instanceof Date ? date : new Date();
    const startOfYear = Date.UTC(d.getUTCFullYear(), 0, 1);
    const dayOfYear = Math.floor((d.getTime() - startOfYear) / 86400000) + 1;
    const sunLat = -23.44 * Math.cos(((2 * Math.PI) / 365) * (dayOfYear + 10));
    const utcHours = d.getUTCHours() + d.getUTCMinutes() / 60 + d.getUTCSeconds() / 3600;
    const sunLon = ((((12 - utcHours) * 15) + 540) % 360) - 180;
    const phi = (lat * Math.PI) / 180;
    const delta = (sunLat * Math.PI) / 180;
    const H = ((lon - sunLon) * Math.PI) / 180;
    const sinElev = Math.max(-1, Math.min(1, Math.sin(phi) * Math.sin(delta) + Math.cos(phi) * Math.cos(delta) * Math.cos(H)));
    return (Math.asin(sinElev) * 180) / Math.PI;
  }

  function makeSkyGradientTexture(topHex, midHex, horizonHex) {
    const c = document.createElement('canvas');
    c.width = 2;
    c.height = 256;
    const ctx = c.getContext('2d');
    const grad = ctx.createLinearGradient(0, 0, 0, 256);
    grad.addColorStop(0.0, topHex);
    grad.addColorStop(0.42, midHex);
    grad.addColorStop(0.68, horizonHex);
    grad.addColorStop(1.0, horizonHex);
    ctx.fillStyle = grad;
    ctx.fillRect(0, 0, 2, 256);
    const tex = new THREE.CanvasTexture(c);
    tex.colorSpace = THREE.SRGBColorSpace;
    tex.needsUpdate = true;
    return tex;
  }

  function applyG3dTimeGrade() {
    if (!g3dCanvas) return;
    const elevDeg = computeG3dSolarElevDeg(currentDate, g3dTargetLat, g3dTargetLon);
    const cloudy = weatherKind === 'overcast' || weatherKind === 'total-cloud' || weatherKind === 'rain' || weatherKind === 'heavy-rain';

    let grade = 'brightness(1.02) saturate(1.06)';
    let topHex = cloudy ? '#6b879e' : '#4a94d4';
    let midHex = cloudy ? '#92abbe' : '#7ebce8';
    let horizonHex = cloudy ? '#bccbd6' : '#c6e3f5';

    if (elevDeg <= -8) {
      // Deep moonlit night
      grade = 'brightness(0.76) contrast(1.06) saturate(0.90) hue-rotate(6deg)';
      topHex = '#071726';
      midHex = '#0e283b';
      horizonHex = '#173a50';
    } else if (elevDeg < 10) {
      // Sunrise / sunset / golden hour
      grade = 'brightness(0.92) sepia(0.12) saturate(1.14)';
      topHex = cloudy ? '#4c5f78' : '#2f5f94';
      midHex = cloudy ? '#858899' : '#7b91b0';
      horizonHex = cloudy ? '#b9b5ba' : '#e0a97e';
    }
    g3dCanvas.style.filter = `blur(2.5px) ${grade}`;

    if (g3dScene) {
      const fogNear = Math.round(g3dActiveFar * 0.28);
      const fogFar = Math.round(g3dActiveFar * 0.88);
      const skyKey = `${topHex}|${midHex}|${horizonHex}|${fogNear}|${fogFar}`;
      if (skyKey !== g3dSkyKey) {
        g3dSkyKey = skyKey;
        if (g3dSkyTex) g3dSkyTex.dispose();
        g3dSkyTex = makeSkyGradientTexture(topHex, midHex, horizonHex);
        g3dScene.background = g3dSkyTex;
        g3dScene.fog = new THREE.Fog(new THREE.Color(horizonHex), fogNear, fogFar);
      }
    }
  }

  function runRooftopClearanceProbe() {
    if (!g3dTiles || !g3dTiles.group) return;
    const r = g3dOrbitRadius;
    const samplePts = [
      [0, 0], [r, 0], [-r, 0], [0, r], [0, -r],
      [r * 0.7, r * 0.7], [-r * 0.7, r * 0.7], [r * 0.7, -r * 0.7], [-r * 0.7, -r * 0.7],
    ];
    let maxRoofY = -Infinity;
    for (const [sx, sz] of samplePts) {
      g3dRaycaster.set(new THREE.Vector3(sx, 1400, sz), g3dDown);
      const hits = g3dRaycaster.intersectObject(g3dTiles.group, true);
      if (hits.length > 0 && hits[0].point.y > maxRoofY) {
        maxRoofY = hits[0].point.y;
      }
    }
    if (Number.isFinite(maxRoofY)) {
      const margin = g3dBaseAlt <= 120 ? 65 : 95;
      g3dClearedAlt = Math.max(g3dBaseAlt, Math.min(680, maxRoofY + margin));
      g3dProbeDone = true;
    }
  }

  async function initGoogle3dSession(lat, lon, isDining, label) {
    const mods = await loadGoogle3dModules();
    g3dTargetLat = lat;
    g3dTargetLon = lon;
    g3dBaseAlt = isDining ? 100 : 300;
    g3dClearedAlt = g3dBaseAlt;
    g3dCurrentAlt = g3dBaseAlt;
    g3dOrbitRadius = isDining ? 165 : 310;
    g3dActiveLod = isDining ? G3D_LOD_DINING : G3D_LOD_STAY;
    g3dActiveFar = isDining ? G3D_FAR_DINING : G3D_FAR_STAY;
    g3dProbeTimer = 0;
    g3dProbeDone = false;
    g3dActiveLabel = label || 'Location';
    applyG3dTimeGrade();

    const { w, h } = getSize();
    if (!g3dRenderer) {
      g3dRenderer = new THREE.WebGLRenderer({ canvas: g3dCanvas, antialias: true, powerPreference: 'high-performance' });
      g3dRenderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
      g3dRenderer.setSize(w, h, false);
      g3dRenderer.outputColorSpace = THREE.SRGBColorSpace;
      g3dRenderer.toneMapping = THREE.ACESFilmicToneMapping;
      g3dRenderer.toneMappingExposure = 1.05;

      g3dScene = new THREE.Scene();
      g3dSkyKey = '';

      g3dCamera = new THREE.PerspectiveCamera(48, w / h, 2, g3dActiveFar);
      g3dCamera.up.set(0, 1, 0);
    } else {
      g3dCamera.far = g3dActiveFar;
      g3dCamera.updateProjectionMatrix();
    }
    applyG3dTimeGrade();

    const sessionAgeMs = Date.now() - g3dSessionStartedAt;
    const needNewSession = !g3dTiles || sessionAgeMs > 2.8 * 3600 * 1000;

    if (needNewSession) {
      if (g3dTiles) {
        g3dScene.remove(g3dTiles.group);
        g3dTiles.dispose();
        g3dTiles = null;
      }
      g3dTiles = new mods.TilesRenderer();
      g3dTiles.registerPlugin(new mods.GoogleCloudAuthPlugin({
        apiToken: googleApiKey,
        useRecommendedSettings: false,
      }));
      g3dTiles.parseQueue.maxJobs = 6;
      g3dTiles.downloadQueue.maxJobs = 12;

      const draco = new mods.DRACOLoader();
      draco.setDecoderPath('https://www.gstatic.com/draco/versioned/decoders/1.5.7/');
      g3dTiles.registerPlugin(new mods.GLTFExtensionsPlugin({ dracoLoader: draco }));

      g3dReorient = new mods.ReorientationPlugin({
        lat: THREE.MathUtils.degToRad(lat),
        lon: THREE.MathUtils.degToRad(lon),
        height: 30,
      });
      g3dTiles.registerPlugin(g3dReorient);

      g3dTiles.addEventListener('load-model', ({ scene }) => {
        if (!scene) return;
        scene.traverse((obj) => {
          if (obj.isMesh && obj.material) {
            const mats = Array.isArray(obj.material) ? obj.material : [obj.material];
            for (const m of mats) {
              if (m.fog !== true) {
                m.fog = true;
                m.needsUpdate = true;
              }
            }
          }
        });
      });

      g3dTiles.addEventListener('load-tile-set', () => {
        g3dTiles.errorTarget = g3dActiveLod;
        g3dTiles.loadSiblings = false;
        g3dCamera.far = g3dActiveFar;
        g3dCamera.updateProjectionMatrix();
        g3dTiles.setResolutionFromRenderer(g3dCamera, g3dRenderer);
      });

      g3dTiles.errorTarget = g3dActiveLod;
      g3dTiles.loadSiblings = false;
      g3dTiles.lruCache.minSize = 60;
      g3dTiles.lruCache.maxSize = 120;
      g3dTiles.setCamera(g3dCamera);
      g3dTiles.setResolutionFromRenderer(g3dCamera, g3dRenderer);
      g3dScene.add(g3dTiles.group);
      g3dSessionCount += 1;
      g3dSessionStartedAt = Date.now();
    } else if (g3dReorient) {
      g3dTiles.errorTarget = g3dActiveLod;
      g3dCamera.far = g3dActiveFar;
      g3dCamera.updateProjectionMatrix();
      g3dReorient.lat = THREE.MathUtils.degToRad(lat);
      g3dReorient.lon = THREE.MathUtils.degToRad(lon);
      g3dReorient.height = 30;
      g3dReorient.transformLatLonHeightToOrigin(g3dReorient.lat, g3dReorient.lon, g3dReorient.height);
      if (g3dTiles.lruCache) g3dTiles.lruCache.unloadUnusedContent();
    }

    fetchLiveWeather(lat, lon);
    emitStatus(`Google 3D Tiles (${g3dActiveLabel}) · LOD ${g3dActiveLod} · Far ${g3dActiveFar}m · Session #${g3dSessionCount}`);
  }

  function tickGoogle3d(dt) {
    if (!g3dRenderer || !g3dTiles || !g3dCamera) return;
    if (!reducedMotion) g3dOrbitAngle += dt * 0.055;

    g3dProbeTimer += dt;
    if (!g3dProbeDone && g3dProbeTimer > 1.8) {
      runRooftopClearanceProbe();
      if (!g3dProbeDone && g3dProbeTimer > 4.5) g3dProbeDone = true;
    }

    g3dCurrentAlt += (g3dClearedAlt - g3dCurrentAlt) * Math.min(1, dt * 1.8);
    const camX = Math.cos(g3dOrbitAngle) * g3dOrbitRadius;
    const camZ = Math.sin(g3dOrbitAngle) * g3dOrbitRadius;
    g3dCamera.up.set(0, 1, 0);
    g3dCamera.position.set(camX, g3dCurrentAlt, camZ);
    g3dCamera.lookAt(0, Math.max(0, g3dCurrentAlt - 125), 0);
    g3dCamera.updateMatrixWorld();

    g3dTiles.update();
    g3dRenderer.render(g3dScene, g3dCamera);
    renderWeatherOverlay(dt);

    const credits = g3dTiles.getAttributions ? g3dTiles.getAttributions() : [];
    const creditStr = credits.map(c => c.value).filter(Boolean).join(' · ') || 'Google 3D Tiles';
    g3dCreditEl.textContent = creditStr;
  }

  // =========================================================================
  // LAYER B: GOOGLE HYBRID 2D TRACED TRANSIT MAP (0px blur, smooth spline, whip-back)
  // =========================================================================
  let transitGoogleSession = null;
  let transitSessionChecked = false;
  const transitTileCache = new Map();
  let transitRoutePts = [];
  let transitCamTrackPts = [];
  let transitTotalLen = 1;
  let transitCamLen = 1;
  let transitFrom = { lat: 40.7506, lon: -73.9935, label: 'Origin' };
  let transitTo = { lat: 38.8971, lon: -77.0064, label: 'Destination' };
  let transitZoom = 10;
  let transitArrowProgress = 0.42;
  let transitAnchor = null; // { pingProgress, pingMs, endMs } for ping-anchored forward drift
  let transitLastTownProgress = -1;
  let transitTown = 'Resolving…';
  let transitTownTimer = null;
  let transitPhase = 'pan'; // 'pan' | 'rest' | 'whip'
  let transitCamProgress = 0;
  let transitRestTimer = 0;
  let transitWhipTimer = 0;
  let transitSmoothLat = null;
  let transitSmoothLon = null;
  let transitPhaseLabel = 'Panning';

  function latLonToWorldPx(lat, lon, z) {
    const n = Math.pow(2, z) * 256;
    const x = ((lon + 180) / 360) * n;
    const rad = (lat * Math.PI) / 180;
    const y = ((1 - Math.log(Math.tan(rad) + 1 / Math.cos(rad)) / Math.PI) / 2) * n;
    return { x, y };
  }

  async function ensureTransitGoogleSession() {
    if (transitSessionChecked || !googleApiKey) return;
    transitSessionChecked = true;
    try {
      const res = await fetch(`https://tile.googleapis.com/v1/createSession?key=${encodeURIComponent(googleApiKey)}`, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({
          mapType: 'satellite',
          layerTypes: ['layerRoadmap'],
          language: 'en-US',
          region: 'US',
          imageFormat: 'jpeg',
          scale: 'scaleFactor2x',
          highDpi: true,
        }),
      });
      if (res.ok) {
        const j = await res.json();
        if (j && j.session) {
          transitGoogleSession = j.session;
          transitTileCache.clear();
        }
      }
    } catch (_) {}
  }

  function getTransitTile(z, tx, ty) {
    const n = Math.pow(2, z);
    const wx = ((tx % n) + n) % n;
    if (ty < 0 || ty >= n) return null;
    const key = `${transitGoogleSession ? 'gh' : 'esri'}/${z}/${wx}/${ty}`;
    if (transitTileCache.has(key)) return transitTileCache.get(key);
    const img = new Image();
    img.crossOrigin = 'anonymous';
    if (transitGoogleSession && googleApiKey) {
      img.src = `https://tile.googleapis.com/v1/2dtiles/${z}/${wx}/${ty}?session=${encodeURIComponent(transitGoogleSession)}&key=${encodeURIComponent(googleApiKey)}`;
    } else {
      img.src = `https://server.arcgisonline.com/ArcGIS/rest/services/World_Street_Map/MapServer/tile/${z}/${ty}/${wx}`;
    }
    const entry = { img, loaded: false };
    img.onload = () => { entry.loaded = true; };
    transitTileCache.set(key, entry);
    return entry;
  }

  function samplePoly(pts, totalLen, p) {
    if (!pts.length) return { lat: transitFrom.lat, lon: transitFrom.lon, bearing: 0 };
    const clamped = Math.max(0, Math.min(1, p));
    const target = clamped * totalLen;
    let lo = 0, hi = pts.length - 1;
    while (lo < hi - 1) {
      const mid = (lo + hi) >> 1;
      if (pts[mid].cumDist <= target) lo = mid;
      else hi = mid;
    }
    const a = pts[lo];
    const b = pts[Math.min(pts.length - 1, lo + 1)];
    const seg = Math.max(1e-9, b.cumDist - a.cumDist);
    const frac = Math.max(0, Math.min(1, (target - a.cumDist) / seg));
    return {
      lat: a.lat + (b.lat - a.lat) * frac,
      lon: a.lon + (b.lon - a.lon) * frac,
      bearing: Math.atan2(b.lon - a.lon, -(b.lat - a.lat)),
    };
  }

  function buildSmoothedTransitTrack() {
    const SAMPLES = 80;
    let pts = [];
    for (let i = 0; i <= SAMPLES; i++) {
      const s = samplePoly(transitRoutePts, transitTotalLen, i / SAMPLES);
      pts.push({ lat: s.lat, lon: s.lon });
    }
    for (let pass = 0; pass < 20; pass++) {
      const next = [{ lat: pts[0].lat, lon: pts[0].lon }];
      for (let i = 1; i < pts.length - 1; i++) {
        next.push({
          lat: pts[i - 1].lat * 0.25 + pts[i].lat * 0.5 + pts[i + 1].lat * 0.25,
          lon: pts[i - 1].lon * 0.25 + pts[i].lon * 0.5 + pts[i + 1].lon * 0.25,
        });
      }
      next.push({ lat: pts[pts.length - 1].lat, lon: pts[pts.length - 1].lon });
      pts = next;
    }
    transitCamTrackPts = [];
    let acc = 0;
    for (let i = 0; i < pts.length; i++) {
      if (i > 0) acc += Math.hypot(pts[i].lon - pts[i - 1].lon, pts[i].lat - pts[i - 1].lat);
      transitCamTrackPts.push({ lat: pts[i].lat, lon: pts[i].lon, cumDist: acc });
    }
    transitCamLen = Math.max(1e-6, acc);
  }

  function scheduleTransitTownLookup() {
    clearTimeout(transitTownTimer);
    if (activeMode !== 'transit') return;
    transitTownTimer = setTimeout(async () => {
      if (activeMode !== 'transit') return;
      const pt = samplePoly(transitRoutePts, transitTotalLen, transitArrowProgress);
      try {
        const res = await fetch(`https://api.bigdatacloud.net/data/reverse-geocode-client?latitude=${pt.lat.toFixed(4)}&longitude=${pt.lon.toFixed(4)}&localityLanguage=en`);
        if (!res.ok || activeMode !== 'transit') return;
        const j = await res.json();
        if (activeMode !== 'transit') return;
        const city = j.city || j.locality || j.principalSubdivision || 'En route';
        const region = j.principalSubdivisionCode ? j.principalSubdivisionCode.split('-').pop() : (j.countryName || '');
        transitTown = region && region !== city ? `${city}, ${region}` : city;
        onTransitTown(transitTown);
      } catch (_) {}
    }, 260);
  }

  async function initTransitRoute(cfg) {
    await ensureTransitGoogleSession();
    transitFrom = cfg.from || homeCity;
    transitTo = cfg.to || { lat: transitFrom.lat + 0.3, lon: transitFrom.lon + 0.3, label: 'Destination' };
    transitArrowProgress = Number.isFinite(cfg.progress) ? Math.max(0.02, Math.min(0.98, cfg.progress)) : 0.42;

    const spanDeg = Math.hypot(transitTo.lat - transitFrom.lat, transitTo.lon - transitFrom.lon);
    transitZoom = cfg.zoom || (spanDeg < 0.45 ? 13 : spanDeg < 1.2 ? 11 : 10);

    let coords = null;
    try {
      const url = `https://router.project-osrm.org/route/v1/driving/${transitFrom.lon},${transitFrom.lat};${transitTo.lon},${transitTo.lat}?overview=full&geometries=geojson`;
      const res = await fetch(url);
      if (res.ok) {
        const j = await res.json();
        if (j && j.routes && j.routes[0] && j.routes[0].geometry && j.routes[0].geometry.coordinates) {
          coords = j.routes[0].geometry.coordinates;
        }
      }
    } catch (_) {}
    if (!coords || coords.length < 2) {
      coords = [];
      for (let i = 0; i <= 40; i++) {
        const f = i / 40;
        coords.push([transitFrom.lon + (transitTo.lon - transitFrom.lon) * f, transitFrom.lat + (transitTo.lat - transitFrom.lat) * f]);
      }
    }

    transitRoutePts = [];
    let acc = 0;
    for (let i = 0; i < coords.length; i++) {
      const [lon, lat] = coords[i];
      if (i > 0) acc += Math.hypot(lon - coords[i - 1][0], lat - coords[i - 1][1]);
      transitRoutePts.push({ lat, lon, cumDist: acc });
    }
    transitTotalLen = Math.max(1e-6, acc);
    buildSmoothedTransitTrack();

    // If live phone/carrier coordinates were provided, anchor interpolation to that real ping
    // so the arrow starts at the exact pinged location and continues smoothly drifting toward arrival!
    transitAnchor = null;
    transitLastTownProgress = transitArrowProgress;
    if (Number.isFinite(cfg.liveLat) && Number.isFinite(cfg.liveLon)) {
      snapTransitArrowToCoords(cfg.liveLat, cfg.liveLon, cfg.liveUpdatedAtMs, cfg.endMs);
    }

    transitPhase = 'rest_origin';
    transitCamProgress = 0;
    transitRestTimer = 3.0;
    transitWhipTimer = 0;
    const startPt = samplePoly(transitCamTrackPts, transitCamLen, 0);
    transitSmoothLat = startPt.lat;
    transitSmoothLon = startPt.lon;
    scheduleTransitTownLookup();

    const provider = transitGoogleSession ? 'Google Hybrid 2D' : 'Esri Fallback';
    emitStatus(`${provider} · Traced route (${transitRoutePts.length} pts) · ${transitFrom.label} → ${transitTo.label}`);
  }

  function snapTransitArrowToCoords(lat, lon, updatedAtMs, endMs) {
    if (!transitRoutePts.length) return;
    let bestIdx = 0;
    let bestD = Infinity;
    for (let i = 0; i < transitRoutePts.length; i++) {
      const d = Math.hypot(transitRoutePts[i].lat - lat, transitRoutePts[i].lon - lon);
      if (d < bestD) { bestD = d; bestIdx = i; }
    }
    const pingProgress = Math.max(0.02, Math.min(0.98, transitRoutePts[bestIdx].cumDist / transitTotalLen));
    const pingMs = Number.isFinite(updatedAtMs) ? updatedAtMs : Date.now();
    const effectiveEndMs = Number.isFinite(endMs) ? endMs : (transitAnchor ? transitAnchor.endMs : null);
    transitAnchor = { pingProgress, pingMs, endMs: effectiveEndMs };
    transitArrowProgress = computeAnchoredProgress(pingProgress, pingMs, Date.now(), effectiveEndMs);
    transitLastTownProgress = transitArrowProgress;
    scheduleTransitTownLookup();
  }

  function computeAnchoredProgress(pingProgress, pingMs, nowMs, endMs) {
    if (window.ItineraryViewerHelpers && typeof window.ItineraryViewerHelpers.computeAnchoredTransitProgress === 'function') {
      return window.ItineraryViewerHelpers.computeAnchoredTransitProgress(pingProgress, pingMs, nowMs, endMs, transitArrowProgress);
    }
    const base = Math.max(0.02, Math.min(0.98, pingProgress));
    if (Number.isFinite(pingMs) && Number.isFinite(endMs) && endMs > pingMs) {
      const frac = Math.max(0, Math.min(1, (nowMs - pingMs) / (endMs - pingMs)));
      return Math.max(0.02, Math.min(0.98, base + (1 - base) * frac));
    }
    return base;
  }

  function tickTransit(dt, now) {
    if (!transitRoutePts.length) return;
    const { w: W, h: H } = getSize();
    if (transitCanvas.width !== W || transitCanvas.height !== H) {
      transitCanvas.width = W;
      transitCanvas.height = H;
    }
    const ctx = transitCanvas.getContext('2d');
    const z = transitZoom;
    if (transitAnchor && Number.isFinite(transitAnchor.endMs)) {
      transitArrowProgress = computeAnchoredProgress(
        transitAnchor.pingProgress,
        transitAnchor.pingMs,
        Date.now(),
        transitAnchor.endMs
      );
      if (Math.abs(transitArrowProgress - transitLastTownProgress) >= 0.025) {
        transitLastTownProgress = transitArrowProgress;
        scheduleTransitTownLookup();
      }
    }
    const arrowGeo = samplePoly(transitRoutePts, transitTotalLen, transitArrowProgress);
    const arrowWorld = latLonToWorldPx(arrowGeo.lat, arrowGeo.lon, z);

    if (transitSmoothLat === null) {
      const s = samplePoly(transitCamTrackPts, transitCamLen, 0);
      transitSmoothLat = s.lat;
      transitSmoothLon = s.lon;
    }

    if (!reducedMotion) {
      if (transitPhase === 'rest_origin') {
        const startPt = samplePoly(transitCamTrackPts, transitCamLen, 0);
        const settle = 1 - Math.exp(-dt * 4.5);
        transitSmoothLat += (startPt.lat - transitSmoothLat) * settle;
        transitSmoothLon += (startPt.lon - transitSmoothLon) * settle;
        transitRestTimer -= dt;
        transitPhaseLabel = `Resting at origin (${Math.max(0, transitRestTimer).toFixed(1)}s)`;
        if (transitRestTimer <= 0) {
          transitCamProgress = 0;
          transitPhase = 'pan';
        }
      } else if (transitPhase === 'pan') {
        const camWorldNow = latLonToWorldPx(transitSmoothLat, transitSmoothLon, z);
        const dxNdc = Math.abs((arrowWorld.x - camWorldNow.x) / (W * 0.5));
        const dyNdc = Math.abs((arrowWorld.y - camWorldNow.y) / (H * 0.5));
        const distFromCenter = Math.min(1, Math.hypot(dxNdc, dyNdc));

        const slowSpeed = 0.018;
        const fastSpeed = 0.24;
        const curSpeed = slowSpeed + (fastSpeed - slowSpeed) * (distFromCenter * distFromCenter);
        transitCamProgress += dt * curSpeed;
        const target = samplePoly(transitCamTrackPts, transitCamLen, Math.min(1, transitCamProgress));
        const glide = 1 - Math.exp(-dt * 4.2);
        transitSmoothLat += (target.lat - transitSmoothLat) * glide;
        transitSmoothLon += (target.lon - transitSmoothLon) * glide;
        transitPhaseLabel = distFromCenter < 0.85 ? `Panning (SLOW on arrow · ${(curSpeed / slowSpeed).toFixed(1)}×)` : 'Panning (FAST off-screen)';
        if (transitCamProgress >= 1) {
          transitCamProgress = 1;
          transitPhase = 'rest';
          transitRestTimer = 3.0;
        }
      } else if (transitPhase === 'rest') {
        const endPt = samplePoly(transitCamTrackPts, transitCamLen, 1);
        const settle = 1 - Math.exp(-dt * 4.5);
        transitSmoothLat += (endPt.lat - transitSmoothLat) * settle;
        transitSmoothLon += (endPt.lon - transitSmoothLon) * settle;
        transitRestTimer -= dt;
        transitPhaseLabel = `Resting at destination (${Math.max(0, transitRestTimer).toFixed(1)}s)`;
        if (transitRestTimer <= 0) {
          transitPhase = 'whip';
          transitWhipTimer = 0;
        }
      } else if (transitPhase === 'whip') {
        transitWhipTimer += dt;
        const k = Math.min(1, transitWhipTimer / 0.95);
        const eased = k < 0.5 ? 4 * k * k * k : 1 - Math.pow(-2 * k + 2, 3) / 2;
        transitCamProgress = 1 - eased;
        const whipGeo = samplePoly(transitCamTrackPts, transitCamLen, transitCamProgress);
        transitSmoothLat = whipGeo.lat;
        transitSmoothLon = whipGeo.lon;
        transitPhaseLabel = `⚡ Slot-machine whip-back (${Math.round(k * 100)}%)`;
        if (k >= 1) {
          transitCamProgress = 0;
          transitPhase = 'rest_origin';
          transitRestTimer = 3.0;
        }
      }
    }

    const camWorld = latLonToWorldPx(transitSmoothLat, transitSmoothLon, z);
    ctx.fillStyle = '#071b24';
    ctx.fillRect(0, 0, W, H);

    const minTx = Math.floor((camWorld.x - W / 2) / 256);
    const maxTx = Math.floor((camWorld.x + W / 2) / 256);
    const minTy = Math.floor((camWorld.y - H / 2) / 256);
    const maxTy = Math.floor((camWorld.y + H / 2) / 256);
    for (let tx = minTx; tx <= maxTx; tx++) {
      for (let ty = minTy; ty <= maxTy; ty++) {
        const tile = getTransitTile(z, tx, ty);
        if (tile && tile.loaded) {
          ctx.drawImage(tile.img, tx * 256 - camWorld.x + W / 2, ty * 256 - camWorld.y + H / 2, 256, 256);
        }
      }
    }
    ctx.fillStyle = 'rgba(0, 24, 32, 0.22)';
    ctx.fillRect(0, 0, W, H);
    if (transitPhase === 'whip') {
      ctx.fillStyle = 'rgba(15, 164, 175, 0.10)';
      ctx.fillRect(0, 0, W, H);
    }

    const splitDist = transitArrowProgress * transitTotalLen;
    const drawPath = (pred, style, width, dash) => {
      ctx.save();
      ctx.strokeStyle = style;
      ctx.lineWidth = width;
      ctx.lineCap = 'round';
      ctx.lineJoin = 'round';
      ctx.setLineDash(dash || []);
      ctx.beginPath();
      let started = false;
      for (let i = 0; i < transitRoutePts.length; i++) {
        const pt = transitRoutePts[i];
        if (!pred(pt)) { started = false; continue; }
        const wp = latLonToWorldPx(pt.lat, pt.lon, z);
        const sx = wp.x - camWorld.x + W / 2;
        const sy = wp.y - camWorld.y + H / 2;
        if (!started) { ctx.moveTo(sx, sy); started = true; }
        else ctx.lineTo(sx, sy);
      }
      ctx.stroke();
      ctx.restore();
    };
    drawPath(() => true, 'rgba(6, 20, 28, 0.78)', 11, []);
    drawPath(pt => pt.cumDist >= splitDist, '#2dd4bf', 5, [11, 8]);
    drawPath(pt => pt.cumDist <= splitDist, '#fbbf24', 5.5, []);

    const drawBeacon = (pt, label, col) => {
      const wp = latLonToWorldPx(pt.lat, pt.lon, z);
      const sx = wp.x - camWorld.x + W / 2;
      const sy = wp.y - camWorld.y + H / 2;
      if (sx < -80 || sx > W + 80 || sy < -80 || sy > H + 80) return;
      ctx.beginPath(); ctx.arc(sx, sy, 14, 0, Math.PI * 2); ctx.fillStyle = 'rgba(72, 220, 230, 0.24)'; ctx.fill();
      ctx.beginPath(); ctx.arc(sx, sy, 6.5, 0, Math.PI * 2); ctx.fillStyle = col; ctx.fill();
      ctx.lineWidth = 2; ctx.strokeStyle = '#062028'; ctx.stroke();
      ctx.font = '600 13px "Space Grotesk", sans-serif';
      ctx.fillStyle = '#f4fbfc';
      ctx.textAlign = 'center';
      ctx.fillText(label, sx, sy - 16);
    };
    drawBeacon(transitFrom, transitFrom.label, '#48dce6');
    drawBeacon(transitTo, transitTo.label, '#f2a890');

    const ax = arrowWorld.x - camWorld.x + W / 2;
    const ay = arrowWorld.y - camWorld.y + H / 2;
    if (ax > -60 && ax < W + 60 && ay > -60 && ay < H + 60) {
      const pulse = 18 + Math.sin(now * 0.006) * 5;
      ctx.beginPath(); ctx.arc(ax, ay, pulse, 0, Math.PI * 2); ctx.fillStyle = 'rgba(245, 184, 65, 0.28)'; ctx.fill();
      ctx.save();
      ctx.translate(ax, ay);
      ctx.rotate(arrowGeo.bearing);
      ctx.beginPath();
      ctx.moveTo(0, -15); ctx.lineTo(11, 11); ctx.lineTo(0, 5); ctx.lineTo(-11, 11); ctx.closePath();
      ctx.fillStyle = '#ffe082'; ctx.fill();
      ctx.lineWidth = 2; ctx.strokeStyle = '#3b2400'; ctx.stroke();
      ctx.restore();
    }
  }

  // =========================================================================
  // MAIN RAF LOOP (only ticks the currently active layer)
  // =========================================================================
  let lastTs = performance.now();
  let statsAccum = 0;
  function mainLoop(now) {
    requestAnimationFrame(mainLoop);
    if (document.hidden) return;
    const dt = Math.min(0.05, (now - lastTs) / 1000);
    lastTs = now;

    if (activeLayer === 'google3d') {
      tickGoogle3d(dt);
    } else if (activeLayer === 'transit') {
      tickTransit(dt, now);
    }

    statsAccum += dt;
    if (statsAccum >= 0.25) {
      statsAccum = 0;
      onStats({
        mode: activeMode,
        layer: activeLayer,
        sessionsUsed: g3dSessionCount,
        cameraAlt: Math.round(g3dCurrentAlt),
        weatherLabel,
        town: transitTown,
        phase: transitPhaseLabel,
        status: statusText,
      });
    }
  }
  requestAnimationFrame(mainLoop);

  function handleResize() {
    const { w, h } = getSize();
    if (g3dRenderer && g3dCamera) {
      g3dRenderer.setSize(w, h, false);
      g3dCamera.aspect = w / h;
      g3dCamera.updateProjectionMatrix();
      if (g3dTiles) g3dTiles.setResolutionFromRenderer(g3dCamera, g3dRenderer);
    }
    if (legacyCtrl && typeof legacyCtrl.resize === 'function') {
      legacyCtrl.resize();
    }
  }
  window.addEventListener('resize', handleResize);

  // =========================================================================
  // PUBLIC CONTROLLER API
  // =========================================================================
  return {
    homeCity,
    hasGoogleKey: () => Boolean(googleApiKey),
    setDateTime(date) {
      currentDate = date instanceof Date ? date : new Date(date || Date.now());
      if (legacyCtrl) legacyCtrl.setDateTime(currentDate);
      if (activeLayer === 'google3d') applyG3dTimeGrade();
    },
    setWeatherOverride(kind) {
      weatherOverride = kind || 'auto';
      if (activeLayer === 'google3d') fetchLiveWeather(g3dTargetLat, g3dTargetLon);
    },
    setFlightProgress(p) {
      if (legacyCtrl && legacyCtrl.flightConfig) {
        legacyCtrl.flightConfig.progress = Math.max(0.02, Math.min(0.98, p));
        legacyCtrl.flightConfig.lockProgress = true;
      }
    },
    setFlightLiveTelemetry(telemetry) {
      if (legacyCtrl && typeof legacyCtrl.setFlightLiveTelemetry === 'function') {
        legacyCtrl.setFlightLiveTelemetry(telemetry);
      }
    },
    setTransitProgress(p) {
      transitArrowProgress = Math.max(0.02, Math.min(0.98, p));
      if (activeMode === 'transit') scheduleTransitTownLookup();
    },
    setTransitLiveCoords(lat, lon, updatedAtMs, endMs) {
      if (Number.isFinite(lat) && Number.isFinite(lon)) {
        snapTransitArrowToCoords(lat, lon, updatedAtMs, endMs);
      }
    },
    resize: handleResize,
    async setMode(mode, config = {}) {
      activeMode = mode;
      if (mode !== 'transit') {
        clearTimeout(transitTownTimer);
        onTransitTown(null);
      }
      if (mode === 'flight') {
        showOnlyLayer('legacy');
        const ctrl = await ensureLegacyCtrl();
        ctrl.setDateTime(currentDate);
        await ctrl.setMode('flight', config);
        return;
      }
      if (mode === 'transit') {
        showOnlyLayer('transit');
        await initTransitRoute(config);
        return;
      }
      // Lodging / Experience / Idle -> Google Photorealistic 3D Tiles (with OpenFreeMap 3D fallback)
      const lat = Number.isFinite(config.lat) ? config.lat : homeCity.lat;
      const lon = Number.isFinite(config.lon) ? config.lon : homeCity.lon;
      const label = config.label || homeCity.label;
      if (googleApiKey) {
        try {
          showOnlyLayer('google3d');
          await initGoogle3dSession(lat, lon, mode === 'experience', label);
          return;
        } catch (err) {
          emitStatus(`Google 3D fallback (${err.message})`);
        }
      }
      showOnlyLayer('legacy');
      const ctrl = await ensureLegacyCtrl();
      ctrl.setDateTime(currentDate);
      await ctrl.setMode(mode, { lat, lon, label });
    },
  };
}
