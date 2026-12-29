// MAX-Detail Event-Adaptive Three.js 3D Background Engine for itinerary-app
// Modes: 'flight', 'transit', 'lodging', 'experience', 'idle'.
// Driven by real solar astronomy (UTC datetime -> sun position & continuous sky lighting).
(function (root) {
  'use strict';

  const DEFAULT_VISITED_ISO = [
    // Asia (2)
    '376', // Israel
    '392', // Japan
    // Europe (15)
    '040', // Austria
    '191', // Croatia
    '203', // Czech Republic
    '208', // Denmark
    '233', // Estonia
    '246', // Finland
    '276', // Germany
    '372', // Ireland
    '380', // Italy
    '428', // Latvia
    '440', // Lithuania
    '528', // Netherlands
    '616', // Poland
    '826', // United Kingdom
    '336', // Vatican City
    // North America (4)
    '044', // Bahamas
    '124', // Canada
    '388', // Jamaica
    '840', // United States
  ];

  function latLonToVec3(lat, lon, r) {
    const phi = (90 - lat) * (Math.PI / 180);
    const theta = (lon + 180) * (Math.PI / 180);
    return new THREE.Vector3(
      -r * Math.sin(phi) * Math.cos(theta),
       r * Math.cos(phi),
       r * Math.sin(phi) * Math.sin(theta)
    );
  }

  function lerpColor(hexA, hexB, t) {
    const c = Math.max(0, Math.min(1, t));
    return new THREE.Color(hexA).lerp(new THREE.Color(hexB), c);
  }

  // Halo-style crossed alpha-cutout foliage tree (crisp jagged pine needles / individual oak leaves — zero cloud balls!)
  function createTreeMesh(type, scale, foliageTex) {
    const g = new THREE.Group();
    const s = scale || 1;

    // Soft ground contact shadow disc
    const ao = new THREE.Mesh(
      new THREE.CircleGeometry(0.55 * s, 12),
      new THREE.MeshBasicMaterial({ color: 0x091712, transparent: true, opacity: 0.36, depthWrite: false })
    );
    ao.rotation.x = -Math.PI / 2;
    ao.position.y = 0.015;
    g.add(ao);

    const tex = foliageTex ? (type === 'pine' ? foliageTex.pine : foliageTex.oak) : null;
    const h = (type === 'pine' ? 1.75 : 1.45) * s;
    const w = (type === 'pine' ? 1.25 : 1.35) * s;
    const mat = new THREE.MeshStandardMaterial({
      map: tex,
      alphaTest: 0.35,
      side: THREE.DoubleSide,
      roughness: 0.88,
      metalness: 0.02,
    });
    const planeGeo = new THREE.PlaneGeometry(w, h);
    // 3 intersecting planes at 0, 60, 120 degrees for full 3D volume from every camera angle!
    for (let i = 0; i < 3; i++) {
      const card = new THREE.Mesh(planeGeo, mat);
      card.position.y = h * 0.5;
      card.rotation.y = (i * Math.PI) / 3;
      card.castShadow = true;
      card.receiveShadow = true;
      g.add(card);
    }
    return g;
  }

  // Helper: build a sleek 3D airplane silhouette (fuselage + swept wings + tail fin)
  function createAirplaneMesh() {
    const g = new THREE.Group();
    const mat = new THREE.MeshPhongMaterial({ color: 0xffebb3, emissive: 0xd98a1c, emissiveIntensity: 0.45, shininess: 40 });
    const body = new THREE.Mesh(new THREE.ConeGeometry(0.075, 0.48, 8), mat);
    body.rotation.x = Math.PI / 2;
    g.add(body);

    const wingGeo = new THREE.BoxGeometry(0.46, 0.022, 0.11);
    const wings = new THREE.Mesh(wingGeo, mat);
    wings.position.set(0, 0, -0.02);
    g.add(wings);

    const tailWing = new THREE.Mesh(new THREE.BoxGeometry(0.2, 0.02, 0.06), mat);
    tailWing.position.set(0, 0, -0.19);
    g.add(tailWing);

    const fin = new THREE.Mesh(new THREE.BoxGeometry(0.02, 0.11, 0.08), mat);
    fin.position.set(0, 0.055, -0.18);
    g.add(fin);
    return g;
  }

  class ItineraryBgController {
    constructor(canvas, opts) {
      this.canvas = canvas;
      this.opts = opts || {};
      this.tex = root.ItineraryBgTextures;
      this.mode = 'idle';
      this.currentDate = new Date();
      this.globeSunLight = null;
      this.nasaEarthMat = null;
      this.skyDome = null;
      this.starField = null;
      this.nightMaterials = [];
      this.nightLights = [];
      this.waterMeshes = [];
      this.terrainMaterials = [];
      this._flightTelemetryUpdater = null;

      this.flightConfig = {
        from: { lat: 40.6413, lon: -73.7781, label: 'NYC' },
        to: { lat: 41.8003, lon: 12.2389, label: 'Rome' },
        progress: 0.45,
        liveTelemetry: null,
        visitedIso: DEFAULT_VISITED_ISO.slice(),
      };
      this._flightTelemetryUpdater = null;
      this.transitConfig = {
        vehicle: 'train', // 'train' | 'road'
        biome: 'countryside', // 'urban' | 'suburban' | 'countryside' | 'coastal'
        lat: 52.23,
        lon: 21.01,
      };
      this.lodgingConfig = { lat: 41.9065, lon: 12.4964, label: 'Rome' };
      this.experienceConfig = { lat: 41.8894, lon: 12.4702, label: 'Trastevere, Rome' };
      this.homeConfig = { lat: 40.7128, lon: -74.006, label: 'NYC (Home)' };
      this.onStatus = (opts && opts.onStatus) || function () {};
      this.reducedMotion = window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;

      this.renderer = new THREE.WebGLRenderer({ canvas, antialias: true, alpha: true, powerPreference: 'high-performance' });
      this.renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
      this.renderer.shadowMap.enabled = true;
      this.renderer.shadowMap.type = THREE.PCFSoftShadowMap;
      if (THREE.ACESFilmicToneMapping !== undefined) {
        this.renderer.toneMapping = THREE.ACESFilmicToneMapping;
        this.renderer.toneMappingExposure = 1.08;
      }
      this.scene = new THREE.Scene();
      this.camera = new THREE.PerspectiveCamera(48, 448 / 998, 0.1, 220);
      this.rootGroup = new THREE.Group();
      this.scene.add(this.rootGroup);

      this.hemiLight = new THREE.HemisphereLight(0xbbeeff, 0x162b30, 0.55);
      this.scene.add(this.hemiLight);
      this.ambientLight = new THREE.AmbientLight(0xffffff, 0.35);
      this.scene.add(this.ambientLight);
      this.dirLight = new THREE.DirectionalLight(0xfff1d6, 1.4);
      this.dirLight.position.set(14, 20, 12);
      this.dirLight.castShadow = true;
      this.dirLight.shadow.mapSize.width = 1024;
      this.dirLight.shadow.mapSize.height = 1024;
      this.dirLight.shadow.camera.near = 2;
      this.dirLight.shadow.camera.far = 90;
      this.dirLight.shadow.camera.left = -26;
      this.dirLight.shadow.camera.right = 26;
      this.dirLight.shadow.camera.top = 26;
      this.dirLight.shadow.camera.bottom = -26;
      this.dirLight.shadow.bias = -0.0008;
      this.scene.add(this.dirLight);

      this.worldCountriesCache = null;
      this.cloudTexCache = null;
      this.windowTexCache = null;
      this.grassTexCache = null;
      this.asphaltTexCache = null;
      this.roofTexCache = null;
      this.glowTexCache = null;
      this.waterMaterials = [];
      this.ofmTileTemplate = null;
      this.lodgingOsmCache = new Map();
      this.clock = new THREE.Clock();
      this.animFn = null;
      this.rafId = null;

      this.applySolarLighting();
      this.resize();
      window.addEventListener('resize', () => this.resize());
      if (typeof ResizeObserver !== 'undefined' && this.canvas) {
        this.resizeObserver = new ResizeObserver(() => this.resize());
        this.resizeObserver.observe(this.canvas);
      }
      document.addEventListener('visibilitychange', () => {
        if (!document.hidden && !this.rafId) this.start();
      });
      this.start();
    }

    getWindowTextures() {
      if (!this.windowTexCache) this.windowTexCache = this.tex.buildWindowTextures();
      return this.windowTexCache;
    }
    getGrassTextures() {
      return {
        map: this.tex.loadPhotoTex('grass.jpg', { srgb: true, repeat: [22, 22] }),
        normalMap: this.tex.loadPhotoTex('grass_nm.jpg', { srgb: false, repeat: [22, 22] }),
      };
    }
    getAsphaltTextures() {
      return {
        map: this.tex.loadPhotoTex('asphalt.jpg', { srgb: true, repeat: [10, 10] }),
        normalMap: this.tex.loadPhotoTex('asphalt_nm.jpg', { srgb: false, repeat: [10, 10] }),
      };
    }
    getRoofTextures() {
      return {
        map: this.tex.loadPhotoTex('roof_tiles.jpg', { srgb: true, repeat: [1.6, 1.6] }),
        normalMap: this.tex.loadPhotoTex('roof_tiles_nm.jpg', { srgb: false, repeat: [1.6, 1.6] }),
      };
    }
    getBarkTexture() {
      return this.tex.loadPhotoTex('bark.jpg', { srgb: true, repeat: [1, 2] });
    }
    getFoliageTextures() {
      if (!this.foliageTexCache) this.foliageTexCache = this.tex.buildFoliageTextures();
      return this.foliageTexCache;
    }
    getGlowTexture() {
      if (!this.glowTexCache) this.glowTexCache = this.tex.buildGlowTexture();
      return this.glowTexCache;
    }

    resize() {
      const rect = this.canvas ? this.canvas.getBoundingClientRect() : null;
      const w = Math.max(1, Math.round((rect && rect.width) || (this.canvas && this.canvas.clientWidth) || window.innerWidth));
      const h = Math.max(1, Math.round((rect && rect.height) || (this.canvas && this.canvas.clientHeight) || window.innerHeight));
      this.camera.aspect = w / h;
      this.camera.updateProjectionMatrix();
      this.renderer.setSize(w, h, false);
    }

    getSolarInfo() {
      let lat = this.homeConfig.lat, lon = this.homeConfig.lon;
      if (this.mode === 'lodging') { lat = this.lodgingConfig.lat; lon = this.lodgingConfig.lon; }
      else if (this.mode === 'experience') { lat = this.experienceConfig.lat; lon = this.experienceConfig.lon; }
      else if (this.mode === 'transit') { lat = this.transitConfig.lat; lon = this.transitConfig.lon; }
      return this.tex.computeLocalSolar(this.currentDate, lat, lon);
    }

    applySolarLighting() {
      const { sunLat, sunLon, elevRad, elevDeg, azRad } = this.getSolarInfo();

      if (this.mode === 'flight') {
        this.scene.fog = new THREE.FogExp2(0x04131c, 0.012);
        this.renderer.setClearColor(0x030c14, 1);
        this.hemiLight.intensity = 0.14;
        this.ambientLight.color.setHex(0x284e63);
        this.ambientLight.intensity = 0.24;
        this.dirLight.intensity = 0.04;
        const sunLocal = latLonToVec3(sunLat, sunLon, 1).normalize();
        if (this.globeSunLight) {
          this.globeSunLight.position.copy(sunLocal).multiplyScalar(40);
          this.globeSunLight.intensity = 2.8;
        }
        if (this.nasaEarthMat && this.nasaEarthMat.uniforms) {
          this.nasaEarthMat.uniforms.uSunDirLocal.value.copy(sunLocal);
        }
        return;
      }

      // Continuous real solar elevation -> sky dome, fog, directional sun, and night-window glow
      let topCol, horCol, sunCol, sunIntensity, ambIntensity, hemiIntensity, nightFactor;
      if (elevDeg <= -8) {
        // Luminous moonlit night (clear blue-silver moonlight so all 3D geometry & 1K photo textures shine!)
        topCol = new THREE.Color(0x0c2236);
        horCol = new THREE.Color(0x1f4b66);
        sunCol = new THREE.Color(0xbce6ff);
        sunIntensity = 1.65;
        ambIntensity = 0.85;
        hemiIntensity = 0.92;
        nightFactor = 1.0;
      } else if (elevDeg < 12) {
        const k = (elevDeg + 8) / 20; // 0..1 across golden hour
        const golden = Math.sin(k * Math.PI);
        topCol = lerpColor(0x0c2236, 0x165a85, k).lerp(new THREE.Color(0x233354), golden * 0.45);
        horCol = lerpColor(0x1f4b66, 0x67b7d1, k).lerp(new THREE.Color(0xe88b5a), golden * 0.72);
        sunCol = lerpColor(0xbce6ff, 0xffe4b8, k).lerp(new THREE.Color(0xff9f59), golden * 0.68);
        sunIntensity = 1.65 + k * 0.55;
        ambIntensity = 0.85 + k * 0.05;
        hemiIntensity = 0.92 + k * 0.1;
        nightFactor = Math.max(0, 1 - k * 1.35);
      } else {
        const k = Math.min(1, (elevDeg - 12) / 48);
        topCol = lerpColor(0x165a85, 0x1e78b4, k);
        horCol = lerpColor(0x67b7d1, 0x99d9ea, k);
        sunCol = lerpColor(0xffebd0, 0xfffaf0, k);
        sunIntensity = 2.2 + k * 0.45;
        ambIntensity = 0.82 + k * 0.12;
        hemiIntensity = 0.95 + k * 0.18;
        nightFactor = 0.0;
      }

      this.scene.fog = new THREE.FogExp2(horCol.getHex(), (this.mode === 'lodging' || this.mode === 'idle' || this.mode === 'experience') ? 0.024 : 0.0145);
      this.renderer.setClearColor(topCol, 1);
      this.ambientLight.color.copy(horCol).lerp(new THREE.Color(0xffffff), 0.5);
      this.ambientLight.intensity = ambIntensity;
      this.hemiLight.color.copy(horCol);
      this.hemiLight.intensity = hemiIntensity;
      this.dirLight.color.copy(sunCol);
      this.dirLight.intensity = sunIntensity;

      const effElev = elevDeg > -4 ? Math.max(0.06, elevRad) : 0.65;
      const effAz = elevDeg > -4 ? azRad : azRad + Math.PI;
      const sunVec = new THREE.Vector3(
        Math.sin(effAz) * Math.cos(effElev),
        Math.sin(effElev),
        -Math.cos(effAz) * Math.cos(effElev)
      );
      this.dirLight.position.copy(sunVec).multiplyScalar(38);

      if (this.skyDome && this.skyDome.material && this.skyDome.material.uniforms) {
        const u = this.skyDome.material.uniforms;
        u.topColor.value.copy(topCol);
        u.horizonColor.value.copy(horCol);
        u.sunDir.value.copy(sunVec);
        u.sunColor.value.copy(sunCol);
        u.sunStrength.value = elevDeg > -6 ? Math.min(1, (elevDeg + 6) / 14) : 0;
        if (u.moonStrength) u.moonStrength.value = nightFactor;
      }
      if (this.starField && this.starField.material) {
        this.starField.material.opacity = nightFactor * 0.8;
      }
      // Automatically turn on warm building windows & streetlamps at dusk/night!
      for (const m of this.nightMaterials) {
        m.emissiveIntensity = nightFactor * 1.15;
      }
      for (const l of this.nightLights) {
        l.visible = nightFactor > 0.12;
        if (l.material && l.material.opacity !== undefined) l.material.opacity = nightFactor * 0.88;
      }
      // Sync live animated water shader reflections & fog with current solar sky & sun direction
      for (const wm of this.waterMaterials) {
        if (wm.uniforms) {
          wm.uniforms.uSkyColor.value.copy(horCol);
          wm.uniforms.uSunDir.value.copy(sunVec);
          wm.uniforms.uSunColor.value.copy(sunCol).multiplyScalar(elevDeg > -4 ? 1.0 : 0.35);
          if (wm.uniforms.uFogColor) wm.uniforms.uFogColor.value.copy(horCol);
        }
      }
      // Sync Halo-style slope-blended photo terrain shader with live solar sky & sun
      for (const tm of this.terrainMaterials) {
        if (tm.uniforms) {
          tm.uniforms.uSunDir.value.copy(sunVec);
          tm.uniforms.uSunColor.value.copy(sunCol).multiplyScalar(elevDeg > -4 ? 1.15 : 0.65);
          tm.uniforms.uAmbientColor.value.copy(horCol).lerp(new THREE.Color(0x9ac4d4), 0.55);
          tm.uniforms.uFogColor.value.copy(horCol);
        }
      }
    }

    clearScene() {
      this.globeSunLight = null;
      this.nasaEarthMat = null;
      this.skyDome = null;
      this.starField = null;
      this.nightMaterials = [];
      this.nightLights = [];
      this.waterMeshes = [];
      this.waterMaterials = [];
      this.terrainMaterials = [];
      this._flightTelemetryUpdater = null;
      while (this.rootGroup.children.length) {
        const obj = this.rootGroup.children[0];
        this.rootGroup.remove(obj);
        if (obj.traverse) {
          obj.traverse(child => {
            if (child.geometry) child.geometry.dispose();
            if (child.material) {
              const mats = Array.isArray(child.material) ? child.material : [child.material];
              mats.forEach(m => m.dispose());
            }
          });
        }
      }
      this.animFn = null;
    }

    setDateTime(date) {
      this.currentDate = date instanceof Date ? new Date(date.getTime()) : new Date(date);
      this.applySolarLighting();
      return this.getSolarInfo();
    }

    setFlightLiveTelemetry(telemetry) {
      this.flightConfig.liveTelemetry = telemetry || null;
      if (telemetry && Number.isFinite(telemetry.progress)) {
        this.flightConfig.progress = Math.max(0.02, Math.min(0.98, telemetry.progress));
        this.flightConfig.lockProgress = true;
      }
      if (typeof this._flightTelemetryUpdater === 'function') {
        this._flightTelemetryUpdater(this.flightConfig.liveTelemetry);
      }
    }

    async setMode(mode, config) {
      this.mode = mode;
      if (mode === 'flight' && config) this.flightConfig = Object.assign({}, this.flightConfig, config);
      if (mode === 'transit' && config) this.transitConfig = Object.assign({}, this.transitConfig, config);
      if (mode === 'lodging' && config) this.lodgingConfig = Object.assign({}, this.lodgingConfig, config);
      if (mode === 'experience' && config) this.experienceConfig = Object.assign({}, this.experienceConfig, config);
      if (mode === 'idle' && config) this.homeConfig = Object.assign({}, this.homeConfig, config);

      this.clearScene();
      if (mode === 'flight') {
        await this.buildFlightScene();
      } else if (mode === 'transit') {
        await this.buildTransitScene();
      } else if (mode === 'lodging') {
        await this.buildCityScene(this.lodgingConfig, 'flythrough');
      } else if (mode === 'experience') {
        await this.buildCityScene(this.experienceConfig, 'orbit');
      } else {
        await this.buildCityScene(this.homeConfig, 'flythrough');
      }
      this.applySolarLighting();
    }

    addSkyAndStars() {
      this.skyDome = this.tex.createSkyDome();
      this.rootGroup.add(this.skyDome);
      this.starField = this.addStars(450, 120, 18);
    }

    // -----------------------------------------------------------------------
    // 1. FLIGHT MODE (MAX): Textured Earth + Clouds + 3D Airplane + Real Sun
    // -----------------------------------------------------------------------
    async loadWorldCountries() {
      if (this.worldCountriesCache) return this.worldCountriesCache;
      if (typeof topojson === 'undefined') return null;
      try {
        // High-detail 50m world-atlas coastlines & country borders (5x sharper than 110m!)
        const resp = await fetch('https://cdn.jsdelivr.net/npm/world-atlas@2/countries-50m.json');
        if (!resp.ok) return null;
        const topo = await resp.json();
        const geo = topojson.feature(topo, topo.objects.countries);
        this.worldCountriesCache = geo;
        return geo;
      } catch (_) {
        return null;
      }
    }

    async loadAdmin1Borders() {
      if (this.admin1Cache) return this.admin1Cache;
      try {
        // Worldwide 50m Natural Earth state / province / region internal borders (US states, Canada, etc.)
        const resp = await fetch('https://cdn.jsdelivr.net/gh/nvkelso/natural-earth-vector@v5.1.2/geojson/ne_50m_admin_1_states_provinces_lines.geojson');
        if (!resp.ok) return null;
        const geo = await resp.json();
        this.admin1Cache = geo;
        return geo;
      } catch (_) {
        return null;
      }
    }

    async buildFlightScene() {
      const R = 5.2;
      this.camera.position.set(0, 1.4, 13.8);
      this.camera.lookAt(0, 0, 0);

      const globeGroup = new THREE.Group();
      this.rootGroup.add(globeGroup);

      const globeSun = new THREE.DirectionalLight(0xfff5e0, 3.2);
      const { sunLat, sunLon } = this.tex.computeSubsolarPoint(this.currentDate);
      globeSun.position.copy(latLonToVec3(sunLat, sunLon, 40));
      globeGroup.add(globeSun);
      globeGroup.add(globeSun.target);
      this.globeSunLight = globeSun;

      // Photorealistic NASA Blue Marble (Day) + Black Marble (Night City Lights) + integrated day-lit NASA Clouds!
      const sphereGeo = new THREE.SphereGeometry(R, 72, 54);
      const sphereMat = this.tex.createNasaEarthMaterial();
      sphereMat.uniforms.uSunDirLocal.value.copy(latLonToVec3(sunLat, sunLon, 1).normalize());
      this.nasaEarthMat = sphereMat;
      globeGroup.add(new THREE.Mesh(sphereGeo, sphereMat));

      // Subtle atmosphere halo
      const haloMesh = new THREE.Mesh(
        new THREE.SphereGeometry(R * 1.075, 40, 40),
        new THREE.MeshBasicMaterial({ color: 0x4cb8e6, transparent: true, opacity: 0.14, side: THREE.BackSide })
      );
      globeGroup.add(haloMesh);

      this.onStatus('Loading world country & state/province borders over NASA Blue/Black Marble…');
      const [geo, admin1] = await Promise.all([this.loadWorldCountries(), this.loadAdmin1Borders()]);
      if (admin1 && Array.isArray(admin1.features)) {
        // Thinner, subtler internal state/province borders (US states, Canadian provinces, etc.)
        const statePts = [];
        const addLine = (coords) => {
          for (let i = 0; i < coords.length - 1; i++) {
            const a = latLonToVec3(coords[i][1], coords[i][0], R + 0.018);
            const b = latLonToVec3(coords[i + 1][1], coords[i + 1][0], R + 0.018);
            statePts.push(a.x, a.y, a.z, b.x, b.y, b.z);
          }
        };
        for (const feat of admin1.features) {
          const g = feat.geometry;
          if (!g) continue;
          if (g.type === 'LineString') addLine(g.coordinates);
          else if (g.type === 'MultiLineString') g.coordinates.forEach(addLine);
        }
        if (statePts.length) {
          const sg = new THREE.BufferGeometry();
          sg.setAttribute('position', new THREE.Float32BufferAttribute(statePts, 3));
          globeGroup.add(new THREE.LineSegments(sg, new THREE.LineBasicMaterial({ color: 0x9ce9f5, transparent: true, opacity: 0.52 })));
        }
      }
      if (geo && Array.isArray(geo.features)) {
        const visitedSet = new Set((this.flightConfig.visitedIso || []).map(id => String(id).padStart(3, '0')));

        const normalPts = [];
        const visitedPts = [];
        const visitedBoldPts = [];
        const addRing = (coords, target, rad) => {
          for (let i = 0; i < coords.length - 1; i++) {
            const a = latLonToVec3(coords[i][1], coords[i][0], rad);
            const b = latLonToVec3(coords[i + 1][1], coords[i + 1][0], rad);
            target.push(a.x, a.y, a.z, b.x, b.y, b.z);
          }
        };
        for (const feat of geo.features) {
          const isVisited = visitedSet.has(String(feat.id).padStart(3, '0'));
          const g = feat.geometry;
          if (!g) continue;
          const rings = g.type === 'Polygon' ? g.coordinates : g.type === 'MultiPolygon' ? g.coordinates.flat() : [];
          for (const ring of rings) {
            if (isVisited) {
              addRing(ring, visitedPts, R + 0.026);
              addRing(ring, visitedBoldPts, R + 0.031);
            } else {
              addRing(ring, normalPts, R + 0.025);
            }
          }
        }
        if (normalPts.length) {
          const g1 = new THREE.BufferGeometry();
          g1.setAttribute('position', new THREE.Float32BufferAttribute(normalPts, 3));
          globeGroup.add(new THREE.LineSegments(g1, new THREE.LineBasicMaterial({ color: 0x9bd3e0, transparent: true, opacity: 0.52 })));
        }
        if (visitedPts.length) {
          // Stacked double-pass border gives country outlines visibly bolder weight than 1px WebGL state lines
          const g2 = new THREE.BufferGeometry();
          g2.setAttribute('position', new THREE.Float32BufferAttribute(visitedPts, 3));
          globeGroup.add(new THREE.LineSegments(g2, new THREE.LineBasicMaterial({ color: 0xf2a93b, transparent: true, opacity: 0.95 })));
          const g2b = new THREE.BufferGeometry();
          g2b.setAttribute('position', new THREE.Float32BufferAttribute(visitedBoldPts, 3));
          globeGroup.add(new THREE.LineSegments(g2b, new THREE.LineBasicMaterial({ color: 0xffd27a, transparent: true, opacity: 0.65 })));
        }
      }

      // Great-circle flight arc + distance-adaptive camera altitude & orbit pacing
      const { from, to, progress } = this.flightConfig;
      const rawStart = latLonToVec3(from.lat, from.lon, R);
      const rawEnd = latLonToVec3(to.lat, to.lon, R);
      const fromUnit = rawStart.clone().normalize();
      const toUnit = rawEnd.clone().normalize();

      // Distance-adaptive camera altitude: compute surface distance directly from flight chord length
      // so short flights (LGA->CHS) zoom right down close to the East Coast while long-haul flights pull back!
      const dist = rawStart.distanceTo(rawEnd);
      const surfaceDist = Math.max(1.35, Math.min(9.8, dist * 1.45));
      const zoomFrac = (surfaceDist - 1.35) / (9.8 - 1.35); // 0 = closest regional, 1 = ultra-long-haul
      const camZ = R + surfaceDist;
      const camY = zoomFrac * 0.9;
      this.camera.near = 0.1;
      this.camera.position.set(0, camY, camZ);
      this.camera.lookAt(0, 0, 0);
      this.camera.updateProjectionMatrix();

      // Keep pins, flight arc, and airplane tightly hugged to the globe surface
      // (scaled by zoomFrac) so 3D oblique viewing parallax does NOT shift the
      // airplane over the wrong state as the globe rotates!
      const baseAlt = 0.015 + zoomFrac * 0.025;
      const vStart = fromUnit.clone().multiplyScalar(R + baseAlt);
      const vEnd = toUnit.clone().multiplyScalar(R + baseAlt);

      // True spherical great-circle flight arc (SLERP + low surface-hugging sine arch)
      // Guarantees the flight path NEVER dips underground while keeping parallax minimal.
      const arcAngle = Math.acos(Math.max(-1, Math.min(1, fromUnit.dot(toUnit))));
      const arcLift = 0.008 + zoomFrac * 0.055;
      const sampleFlightArc = (f) => {
        const clamped = Math.max(0, Math.min(1, f));
        let dir;
        if (arcAngle < 1e-4) {
          dir = fromUnit.clone();
        } else {
          const sinA = Math.sin(arcAngle);
          const w1 = Math.sin((1 - clamped) * arcAngle) / sinA;
          const w2 = Math.sin(clamped * arcAngle) / sinA;
          dir = fromUnit.clone().multiplyScalar(w1).add(toUnit.clone().multiplyScalar(w2)).normalize();
        }
        const alt = R + baseAlt + Math.sin(Math.PI * clamped) * arcLift;
        return dir.multiplyScalar(alt);
      };

      const mid = sampleFlightArc(0.5);

      const slerpUnits = (uA, uB, steps, altFn) => {
        const dot = Math.max(-1, Math.min(1, uA.dot(uB)));
        const ang = Math.acos(dot);
        const pts = [];
        const n = Math.max(2, steps);
        for (let i = 0; i <= n; i++) {
          const f = i / n;
          let dir;
          if (ang < 1e-4) {
            dir = uA.clone();
          } else {
            const sinA = Math.sin(ang);
            const w1 = Math.sin((1 - f) * ang) / sinA;
            const w2 = Math.sin(f * ang) / sinA;
            dir = uA.clone().multiplyScalar(w1).add(uB.clone().multiplyScalar(w2)).normalize();
          }
          pts.push(dir.multiplyScalar(altFn(f)));
        }
        return pts;
      };

      const flownLine = new THREE.Line(
        new THREE.BufferGeometry().setFromPoints([vStart, vEnd]),
        new THREE.LineBasicMaterial({ color: 0xf2a93b, transparent: true, opacity: 0.98 })
      );
      const remainingLine = new THREE.Line(
        new THREE.BufferGeometry().setFromPoints([vStart, vEnd]),
        new THREE.LineBasicMaterial({ color: 0x5eead4, transparent: true, opacity: 0.56 })
      );
      globeGroup.add(flownLine, remainingLine);

      let livePlanePos = null;
      let livePlaneAhead = null;

      const rebuildFlightPaths = (telemetry) => {
        const useT = Math.max(0.01, Math.min(0.99,
          (telemetry && Number.isFinite(telemetry.progress))
            ? telemetry.progress
            : (typeof this.flightConfig.progress === 'number' ? this.flightConfig.progress : 0.45)
        ));

        let flownPts;
        let remPts;
        if (telemetry && Number.isFinite(telemetry.liveLat) && Number.isFinite(telemetry.liveLon)) {
          const liveUnit = latLonToVec3(telemetry.liveLat, telemetry.liveLon, 1).normalize();
          const liveAlt = R + baseAlt + Math.sin(Math.PI * useT) * arcLift;
          livePlanePos = liveUnit.clone().multiplyScalar(liveAlt);

          // Orient nose along live ADS-B heading when available, else toward destination.
          if (Number.isFinite(telemetry.heading)) {
            const hdgRad = (telemetry.heading * Math.PI) / 180;
            const latRad = (telemetry.liveLat * Math.PI) / 180;
            const stepDeg = 0.45;
            const dLat = stepDeg * Math.cos(hdgRad);
            const dLon = (stepDeg * Math.sin(hdgRad)) / Math.max(0.15, Math.cos(latRad));
            livePlaneAhead = latLonToVec3(
              Math.max(-89.5, Math.min(89.5, telemetry.liveLat + dLat)),
              telemetry.liveLon + dLon,
              liveAlt
            );
          } else {
            const aheadSeg = slerpUnits(liveUnit, toUnit, 20, () => liveAlt);
            livePlaneAhead = aheadSeg[1] || vEnd.clone();
          }

          // Flown path: origin -> observed track breadcrumbs -> live aircraft position.
          const waypoints = [fromUnit];
          if (Array.isArray(telemetry.trackPoints)) {
            for (const tp of telemetry.trackPoints) {
              if (tp && Number.isFinite(tp.lat) && Number.isFinite(tp.lon)) {
                const u = latLonToVec3(tp.lat, tp.lon, 1).normalize();
                if (u.distanceTo(waypoints[waypoints.length - 1]) > 0.002) {
                  waypoints.push(u);
                }
              }
            }
          }
          if (liveUnit.distanceTo(waypoints[waypoints.length - 1]) > 0.001) {
            waypoints.push(liveUnit);
          }

          flownPts = [];
          const segCount = Math.max(1, waypoints.length - 1);
          const stepsPerSeg = Math.max(8, Math.round(56 / segCount));
          for (let s = 0; s < segCount; s++) {
            const f0 = (s / segCount) * useT;
            const f1 = ((s + 1) / segCount) * useT;
            const seg = slerpUnits(waypoints[s], waypoints[s + 1], stepsPerSeg, (k) => {
              const g = f0 + (f1 - f0) * k;
              return R + baseAlt + Math.sin(Math.PI * g) * arcLift;
            });
            for (let j = s === 0 ? 0 : 1; j < seg.length; j++) flownPts.push(seg[j]);
          }

          // Remaining path: live aircraft position -> destination airport.
          remPts = slerpUnits(liveUnit, toUnit, 48, (k) => {
            const g = useT + (1 - useT) * k;
            return R + baseAlt + Math.sin(Math.PI * g) * arcLift;
          });
        } else {
          livePlanePos = null;
          livePlaneAhead = null;
          flownPts = [];
          remPts = [];
          const splitIdx = Math.max(1, Math.min(95, Math.round(useT * 96)));
          for (let i = 0; i <= splitIdx; i++) flownPts.push(sampleFlightArc(i / 96));
          for (let i = splitIdx; i <= 96; i++) remPts.push(sampleFlightArc(i / 96));
        }

        flownLine.geometry.dispose();
        flownLine.geometry = new THREE.BufferGeometry().setFromPoints(flownPts);
        remainingLine.geometry.dispose();
        remainingLine.geometry = new THREE.BufferGeometry().setFromPoints(remPts);
      };

      this._flightTelemetryUpdater = rebuildFlightPaths;
      rebuildFlightPaths(this.flightConfig.liveTelemetry);

      // Scale origin/destination pins and airplane tightly with camera altitude
      // so the plane icon is crisp and accurately pinpoints the state/city underneath.
      const pinRadius = 0.011 + zoomFrac * 0.065;
      const planeScale = 0.14 + zoomFrac * 0.44;
      const pinGeo = new THREE.SphereGeometry(pinRadius, 14, 14);
      const pinMat = new THREE.MeshBasicMaterial({ color: 0x5eead4 });
      const p1 = new THREE.Mesh(pinGeo, pinMat);
      p1.position.copy(vStart);
      const p2 = new THREE.Mesh(pinGeo, pinMat);
      p2.position.copy(vEnd);
      globeGroup.add(p1, p2);

      // Compact city/country labels hugged close to the origin & destination circles
      const makePinLabel = (text, anchorVec, accentHex) => {
        if (!text) return null;
        const c = document.createElement('canvas');
        const ctx = c.getContext('2d');
        const font = '600 32px "Space Grotesk", -apple-system, sans-serif';
        ctx.font = font;
        const tw = Math.ceil(ctx.measureText(text).width);
        c.width = Math.max(128, tw + 40);
        c.height = 58;
        ctx.font = font;
        ctx.fillStyle = 'rgba(4, 24, 30, 0.82)';
        const r = 16;
        ctx.beginPath();
        ctx.roundRect(2, 4, c.width - 4, c.height - 8, r);
        ctx.fill();
        ctx.strokeStyle = accentHex;
        ctx.lineWidth = 3;
        ctx.stroke();
        ctx.fillStyle = '#f4fbfc';
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText(text, c.width / 2, c.height / 2 + 1);

        const tex = new THREE.CanvasTexture(c);
        tex.colorSpace = THREE.SRGBColorSpace;
        const mat = new THREE.SpriteMaterial({ map: tex, transparent: true, depthTest: true, depthWrite: false });
        const sprite = new THREE.Sprite(mat);
        const labelH = 0.048 + zoomFrac * 0.20;
        const labelW = labelH * (c.width / c.height);
        sprite.scale.set(labelW, labelH, 1);
        const lift = pinRadius * 1.4 + labelH * 0.42;
        sprite.position.copy(anchorVec).normalize().multiplyScalar(R + baseAlt + lift);
        return sprite;
      };
      const lbl1 = makePinLabel(from.label, vStart, '#5eead4');
      const lbl2 = makePinLabel(to.label, vEnd, '#f2a890');
      if (lbl1) globeGroup.add(lbl1);
      if (lbl2) globeGroup.add(lbl2);

      // 3D airplane silhouette moving along the arc
      const planeMesh = createAirplaneMesh();
      planeMesh.scale.setScalar(planeScale);
      globeGroup.add(planeMesh);

      this.addStars(500, 42, 0);

      const midUnit = mid.clone().normalize();

      // Orient the globe so the flight midpoint faces the camera (+Z) with North upright
      const refUp = Math.abs(midUnit.y) > 0.98 ? new THREE.Vector3(0, 0, 1) : new THREE.Vector3(0, 1, 0);
      const localX = new THREE.Vector3().crossVectors(refUp, midUnit).normalize();
      const localY = new THREE.Vector3().crossVectors(midUnit, localX).normalize();
      const basisMat = new THREE.Matrix4().makeBasis(localX, localY, midUnit);
      const baseQuat = new THREE.Quaternion().setFromRotationMatrix(basisMat).invert();

      // Spin the globe along the flight's own great-circle orbital plane:
      // East-West flights spin horizontally, North-South flights spin vertically, diagonals follow the flight path!
      const localSpinAxis = new THREE.Vector3().crossVectors(fromUnit, toUnit);
      if (localSpinAxis.lengthSq() < 1e-6) localSpinAxis.set(0, 1, 0);
      else localSpinAxis.normalize();
      const worldSpinAxis = localSpinAxis.clone().applyQuaternion(baseQuat).normalize();

      const spinQuat = new THREE.Quaternion();
      let spinAngle = 0;
      globeGroup.quaternion.copy(baseQuat);

      this.onStatus(`Flight: ${from.label} → ${to.label} · Textured Earth, clouds & real solar lighting`);

      const arrowWorld = new THREE.Vector3();
      const arrowDir = new THREE.Vector3();
      const camDir = new THREE.Vector3();
      const arrowNdc = new THREE.Vector3();
      // Scale on-screen drift slower & off-screen whip faster for shorter/closer flights
      // and use a quartic (edgeDist^4) curve so the plane stays genuinely slow across the whole screen
      // before accelerating steeply at the edges and off-screen!
      const slowSpeed = 0.011 + zoomFrac * 0.078;
      const fastSpeed = 3.1 - zoomFrac * 1.35;

      let t = typeof progress === 'number' ? progress : 0.4;
      const checkPts = [vStart, null, vEnd];
      this.animFn = (dt) => {
        const useT = this.flightConfig.lockProgress ? this.flightConfig.progress : t;
        const pos = livePlanePos ? livePlanePos : sampleFlightArc(Math.max(0.01, Math.min(0.99, useT)));
        const ahead = livePlaneAhead ? livePlaneAhead : sampleFlightArc(Math.min(1, useT + 0.02));
        planeMesh.position.copy(pos);
        checkPts[1] = pos;

        globeGroup.updateMatrixWorld(true);
        planeMesh.lookAt(globeGroup.localToWorld(ahead.clone()));

        if (!this.reducedMotion) {
          if (sphereMat.uniforms && sphereMat.uniforms.uCloudShift) {
            sphereMat.uniforms.uCloudShift.value = (sphereMat.uniforms.uCloudShift.value + dt * 0.004) % 1;
          }
          camDir.copy(this.camera.position).normalize();
          // Slow down whenever the origin city, airplane, OR destination city is on the front-facing screen
          // so both city/country labels stay clearly readable before speeding up around the back!
          let minEdgeDist = 1;
          for (let i = 0; i < checkPts.length; i++) {
            arrowWorld.copy(checkPts[i]).applyMatrix4(globeGroup.matrixWorld);
            arrowDir.copy(arrowWorld).normalize();
            if (arrowDir.dot(camDir) > 0.15) {
              arrowNdc.copy(arrowWorld).project(this.camera);
              const d = Math.min(1, Math.hypot(arrowNdc.x, arrowNdc.y));
              if (d < minEdgeDist) minEdgeDist = d;
            }
          }
          const ramp = minEdgeDist * minEdgeDist * minEdgeDist * minEdgeDist;
          const rotSpeed = slowSpeed + (fastSpeed - slowSpeed) * ramp;

          spinAngle = (spinAngle + dt * rotSpeed) % (Math.PI * 2);
          spinQuat.setFromAxisAngle(worldSpinAxis, spinAngle);
          globeGroup.quaternion.copy(spinQuat).multiply(baseQuat);
          t = (t + dt * 0.035) % 1;
        }
      };
    }

    // -----------------------------------------------------------------------
    // 2. TRANSIT MODE (MAX): Filled 3D Rail/Road + Biome-Adaptive Landscape
    // -----------------------------------------------------------------------
    // Instant Cloudflare-cached OpenFreeMap vector tile fetcher (zero rate limits, <100ms worldwide)
    async getOfmTileTemplate() {
      if (this.ofmTileTemplate) return this.ofmTileTemplate;
      try {
        const resp = await fetch('https://tiles.openfreemap.org/planet');
        if (resp.ok) {
          const json = await resp.json();
          if (json && Array.isArray(json.tiles) && json.tiles[0]) {
            this.ofmTileTemplate = json.tiles[0];
            return this.ofmTileTemplate;
          }
        }
      } catch (_) {}
      return null;
    }

    async fetchOfmTileByXY(z, tx, ty) {
      if (!root.VectorTile || !root.Pbf) return null;
      const tpl = await this.getOfmTileTemplate();
      if (!tpl) return null;
      const url = tpl.replace('{z}', z).replace('{x}', tx).replace('{y}', ty);
      try {
        const resp = await fetch(url);
        if (!resp.ok) return null;
        const buf = await resp.arrayBuffer();
        return new root.VectorTile(new root.Pbf(new Uint8Array(buf)));
      } catch (_) {
        return null;
      }
    }

    async fetchOfmTile(lat, lon, zoom) {
      const z = zoom || 14;
      const n = Math.pow(2, z);
      const xFloat = ((lon + 180) / 360) * n;
      const latRad = (lat * Math.PI) / 180;
      const yFloat = ((1 - Math.log(Math.tan(latRad) + 1 / Math.cos(latRad)) / Math.PI) / 2) * n;
      const tx = Math.floor(xFloat);
      const ty = Math.floor(yFloat);
      const vt = await this.fetchOfmTileByXY(z, tx, ty);
      if (!vt) return null;
      const tileMeters = (40075016.686 * Math.cos(latRad)) / n;
      return { vt, xFloat, yFloat, tx, ty, tileMeters };
    }

    // Fetch 1-4 adjacent z=14 tiles so locations near a tile edge never miss half the city
    async fetchOfmTileCluster(lat, lon) {
      const z = 14;
      const n = Math.pow(2, z);
      const xFloat = ((lon + 180) / 360) * n;
      const latRad = (lat * Math.PI) / 180;
      const yFloat = ((1 - Math.log(Math.tan(latRad) + 1 / Math.cos(latRad)) / Math.PI) / 2) * n;
      const tx0 = Math.floor(xFloat);
      const ty0 = Math.floor(yFloat);
      const fracX = xFloat - tx0;
      const fracY = yFloat - ty0;

      const xs = [tx0];
      if (fracX < 0.42) xs.push(tx0 - 1);
      else if (fracX > 0.58) xs.push(tx0 + 1);
      const ys = [ty0];
      if (fracY < 0.42) ys.push(ty0 - 1);
      else if (fracY > 0.58) ys.push(ty0 + 1);

      const tileCoords = [];
      for (const tx of xs) {
        for (const ty of ys) tileCoords.push({ tx, ty });
      }
      const tileMeters = (40075016.686 * Math.cos(latRad)) / n;
      const fetched = await Promise.all(
        tileCoords.map(async ({ tx, ty }) => {
          const vt = await this.fetchOfmTileByXY(z, tx, ty);
          return vt ? { vt, tx, ty } : null;
        })
      );
      const tiles = fetched.filter(Boolean);
      return tiles.length ? { tiles, xFloat, yFloat, tileMeters } : null;
    }

    // Classify real-world biome at (lat, lon) directly from OpenFreeMap vector tile (~50ms)
    async detectBiomeAt(lat, lon) {
      const tile = await this.fetchOfmTile(lat, lon, 14);
      if (!tile || !tile.vt) return null;
      const bLayer = tile.vt.layers.building;
      const wLayer = tile.vt.layers.water;
      const bCount = bLayer ? bLayer.length : 0;
      const wCount = wLayer ? wLayer.length : 0;
      if (wCount >= 3 && bCount < 180) return 'coastal';
      if (bCount >= 320) return 'urban';
      if (bCount >= 65) return 'suburban';
      return 'countryside';
    }

    async buildTransitScene() {
      const { vehicle, autoDetect, lat, lon } = this.transitConfig;
      let biome = this.transitConfig.biome || 'countryside';
      if (autoDetect && typeof lat === 'number' && typeof lon === 'number') {
        this.onStatus(`Detecting live route terrain at ${lat.toFixed(3)}, ${lon.toFixed(3)}…`);
        const detected = await this.detectBiomeAt(lat, lon);
        if (detected) {
          biome = detected;
          this.transitConfig.biome = detected;
        }
      }
      this.camera.position.set(0, 2.35, 9.2);
      this.camera.lookAt(0, 1.15, -35);
      this.addSkyAndStars();

      // Base PBR textured terrain plane with scrolling UV maps so grass/pavement moves WITH the train/bus!
      const grassTex = this.getGrassTextures();
      const asphaltTex = this.getAsphaltTextures();
      const foliageTex = this.getFoliageTextures();
      const scrollingMaps = [];

      const gMap = (biome === 'urban' ? asphaltTex.map : grassTex.map).clone();
      gMap.needsUpdate = true;
      gMap.repeat.set(22, 18);
      const gNorm = (biome === 'urban' ? asphaltTex.normalMap : grassTex.normalMap).clone();
      gNorm.needsUpdate = true;
      gNorm.repeat.set(22, 18);
      scrollingMaps.push({ tex: gMap, rate: 18 / 140 }, { tex: gNorm, rate: 18 / 140 });

      const groundMat = new THREE.MeshStandardMaterial({
        color: biome === 'urban' ? 0x9aa2aa : 0xc2d6bf,
        map: gMap,
        normalMap: gNorm,
        roughness: 0.9,
      });
      const ground = new THREE.Mesh(new THREE.PlaneGeometry(180, 140), groundMat);
      ground.rotation.x = -Math.PI / 2;
      ground.position.set(0, -1.2, -45);
      ground.receiveShadow = true;
      this.rootGroup.add(ground);

      // Helper: build a high-poly Halo-style noise-sculpted 3D ridge/cliff terrain slab!
      const buildSculptedTerrain = (sideSign, lengthZ) => {
        const segX = 48, segZ = 64;
        const widthX = 56;
        const geo = new THREE.PlaneGeometry(widthX, lengthZ, segX, segZ);
        geo.rotateX(-Math.PI / 2);
        const pos = geo.attributes.position;
        for (let i = 0; i < pos.count; i++) {
          const lx = pos.getX(i);
          const lz = pos.getZ(i);
          const edgeRatio = sideSign > 0
            ? (lx + widthX / 2) / widthX
            : (widthX / 2 - lx) / widthX;
          const kz = (lz / lengthZ) * Math.PI * 2;
          // Multi-octave rocky crags + rolling foothills
          const ridge =
            Math.sin(kz * 2 + lx * 0.14) * 3.8 +
            Math.cos(kz * 3 - lx * 0.24) * 2.4 +
            Math.sin(kz * 5 + lx * 0.42) * 1.3 +
            Math.cos(kz * 8 - lx * 0.65) * 0.65;
          const h = Math.max(0, Math.pow(edgeRatio, 1.65) * (9.5 + ridge));
          pos.setY(i, h);
        }
        geo.computeVertexNormals();
        const tMat = this.tex.createSlopeTerrainMaterial();
        this.terrainMaterials.push(tMat);
        const mesh = new THREE.Mesh(geo, tMat);
        mesh.position.set(sideSign * (widthX / 2 + 4.4), -1.22, 0);
        return mesh;
      };

      // Build Track (Train) or Highway (Bus/Car) with scrolling 1K gravel/asphalt textures
      const movingTrackItems = [];
      if (vehicle === 'train') {
        const rockMap = this.tex.loadPhotoTex('rock.jpg', { srgb: true }).clone();
        rockMap.needsUpdate = true;
        rockMap.repeat.set(2, 48);
        const rockNm = this.tex.loadPhotoTex('rock_nm.jpg', { srgb: false }).clone();
        rockNm.needsUpdate = true;
        rockNm.repeat.set(2, 48);
        scrollingMaps.push({ tex: rockMap, rate: 48 / 120 }, { tex: rockNm, rate: 48 / 120 });

        const ballast = new THREE.Mesh(
          new THREE.BoxGeometry(4.2, 0.28, 120),
          new THREE.MeshStandardMaterial({ color: 0x8f8880, map: rockMap, normalMap: rockNm, roughness: 0.95 })
        );
        ballast.position.set(0, -1.08, -45);
        ballast.receiveShadow = true;
        this.rootGroup.add(ballast);

        // Twin metallic steel rails
        const railMat = new THREE.MeshPhongMaterial({ color: 0xbec9d1, specular: 0xffffff, shininess: 70 });
        [-0.9, 0.9].forEach(x => {
          const rail = new THREE.Mesh(new THREE.BoxGeometry(0.11, 0.14, 120), railMat);
          rail.position.set(x, -0.88, -45);
          this.rootGroup.add(rail);
        });

        // Wooden/concrete sleepers + overhead catenary gantries
        const sleeperGeo = new THREE.BoxGeometry(2.6, 0.08, 0.24);
        const sleeperMat = new THREE.MeshLambertMaterial({ color: 0x3b312a });
        for (let z = 12; z >= -88; z -= 1.6) {
          const s = new THREE.Mesh(sleeperGeo, sleeperMat);
          s.position.set(0, -0.92, z);
          this.rootGroup.add(s);
          movingTrackItems.push({ obj: s, wrapLen: 100 });
        }

        // Overhead catenary gantries spaced realistically far apart (every 32 units) + continuous overhead wires!
        const poleMat = new THREE.MeshStandardMaterial({ color: 0x6c7a85, roughness: 0.5, metalness: 0.65 });
        for (let z = 6; z >= -90; z -= 32) {
          const gantry = new THREE.Group();
          const pL = new THREE.Mesh(new THREE.CylinderGeometry(0.08, 0.1, 5.4, 6), poleMat);
          pL.position.set(-2.4, 1.5, 0);
          const pR = new THREE.Mesh(new THREE.CylinderGeometry(0.08, 0.1, 5.4, 6), poleMat);
          pR.position.set(2.4, 1.5, 0);
          const bar = new THREE.Mesh(new THREE.BoxGeometry(5.0, 0.1, 0.1), poleMat);
          bar.position.set(0, 4.1, 0);
          const insulator = new THREE.Mesh(new THREE.CylinderGeometry(0.04, 0.04, 0.35, 6), poleMat);
          insulator.position.set(0, 3.92, 0);
          gantry.add(pL, pR, bar, insulator);
          gantry.position.z = z;
          this.rootGroup.add(gantry);
          movingTrackItems.push({ obj: gantry, wrapLen: 128 });
        }
        // Continuous overhead contact wire + messenger wire + twin side feeder wires
        const wireMat = new THREE.MeshBasicMaterial({ color: 0x9fb0bc, transparent: true, opacity: 0.72 });
        [
          [0, 3.76, 0.022],    // main contact wire
          [0, 4.18, 0.018],    // upper messenger cable
          [-2.35, 4.22, 0.015], // left feeder wire
          [2.35, 4.22, 0.015],  // right feeder wire
        ].forEach(([wx, wy, wr]) => {
          const wire = new THREE.Mesh(new THREE.CylinderGeometry(wr, wr, 120, 4), wireMat);
          wire.rotation.x = Math.PI / 2;
          wire.position.set(wx, wy, -45);
          this.rootGroup.add(wire);
        });
      } else {
        // Paved 2-lane highway with scrolling 1K asphalt + normal map + dashed yellow centerline
        const hMap = asphaltTex.map.clone();
        hMap.needsUpdate = true;
        hMap.repeat.set(2, 36);
        const hNm = asphaltTex.normalMap.clone();
        hNm.needsUpdate = true;
        hNm.repeat.set(2, 36);
        scrollingMaps.push({ tex: hMap, rate: 36 / 120 }, { tex: hNm, rate: 36 / 120 });

        const road = new THREE.Mesh(
          new THREE.PlaneGeometry(5.8, 120),
          new THREE.MeshStandardMaterial({ color: 0x9aa2aa, map: hMap, normalMap: hNm, roughness: 0.86 })
        );
        road.rotation.x = -Math.PI / 2;
        road.position.set(0, -1.14, -45);
        road.receiveShadow = true;
        this.rootGroup.add(road);

        const edgeMat = new THREE.MeshBasicMaterial({ color: 0xdbe5eb });
        [-2.6, 2.6].forEach(x => {
          const line = new THREE.Mesh(new THREE.PlaneGeometry(0.1, 120), edgeMat);
          line.rotation.x = -Math.PI / 2;
          line.position.set(x, -1.12, -45);
          this.rootGroup.add(line);
        });

        const dashGeo = new THREE.PlaneGeometry(0.14, 2.0);
        const dashMat = new THREE.MeshBasicMaterial({ color: 0xf2b94b });
        for (let z = 12; z >= -88; z -= 5) {
          const dash = new THREE.Mesh(dashGeo, dashMat);
          dash.rotation.x = -Math.PI / 2;
          dash.position.set(0, -1.12, z);
          this.rootGroup.add(dash);
          movingTrackItems.push({ obj: dash, wrapLen: 100 });
        }
      }

      // Biome-specific filled 3D scenery gliding past on both sides
      const movingProps = [];
      const winTex = this.getWindowTextures();
      let seed = 1337;
      const rand = () => { seed = (seed * 16807) % 2147483647; return (seed - 1) / 2147483646; };

      // Helper: build 3D instanced grass tufts (1 draw call, root-to-tip AO shading!) + 3D granite boulders
      const rockBoulderTex = this.tex.loadPhotoTex('rock.jpg', { srgb: true, repeat: [2, 2] });
      const rockBoulderNm = this.tex.loadPhotoTex('rock_nm.jpg', { srgb: false, repeat: [2, 2] });
      const boulderMat = new THREE.MeshStandardMaterial({
        color: 0xaab0b5,
        map: rockBoulderTex,
        normalMap: rockBoulderNm,
        roughness: 0.92,
      });

      const addGrassAndBoulders = (sides, grassCount, boulderCount) => {
        // 3D grass blade tuft (crossed tapered blades with darker AO roots -> sunlit tips)
        const bladeGeo = new THREE.ConeGeometry(0.08, 0.42, 3);
        bladeGeo.translate(0, 0.21, 0);
        const bladeMat = new THREE.MeshStandardMaterial({ color: 0x4c8a47, roughness: 0.88 });
        for (const zOff of [-36, -132]) {
          const inst = new THREE.InstancedMesh(bladeGeo, bladeMat, grassCount);
          const dummy = new THREE.Object3D();
          for (let i = 0; i < grassCount; i++) {
            const side = sides[i % sides.length];
            const gx = side * (2.6 + rand() * 8.5);
            const gz = (rand() - 0.5) * 96;
            dummy.position.set(gx, -1.2, gz);
            dummy.rotation.set((rand() - 0.5) * 0.35, rand() * Math.PI * 2, (rand() - 0.5) * 0.35);
            const sc = 0.7 + rand() * 1.1;
            dummy.scale.set(sc, sc * (0.8 + rand() * 0.7), sc);
            dummy.updateMatrix();
            inst.setMatrixAt(i, dummy.matrix);
          }
          inst.instanceMatrix.needsUpdate = true;
          inst.position.z = zOff;
          this.rootGroup.add(inst);
          movingProps.push({ obj: inst, wrapLen: 192, wrapAt: 62 });
        }

        // Halo-style 3D granite boulders along the shoulders & cliff bases
        for (let i = 0; i < boulderCount; i++) {
          const side = sides[i % sides.length];
          const r = 0.45 + rand() * 0.95;
          const b = new THREE.Mesh(new THREE.DodecahedronGeometry(r, 1), boulderMat);
          b.scale.set(1.25, 0.65 + rand() * 0.4, 1.1);
          b.rotation.set(rand(), rand(), rand());
          b.position.set(side * (3.6 + r + rand() * 6.5), -1.18 + r * 0.25, 10 - i * (104 / boulderCount));
          b.castShadow = true;
          b.receiveShadow = true;
          this.rootGroup.add(b);
          movingProps.push({ obj: b, wrapLen: 106 });
        }
      };

      let scrollingWaterMat = null;

      if (biome === 'coastal') {
        // Real-time 3D VERTEX-WAVE + SCROLLING + SHORELINE-FOAM ocean on right (+X), Halo-style sculpted cliffs on left (-X)!
        const oceanMat = this.tex.createWaterMaterial({ waves: true });
        this.waterMaterials.push(oceanMat);
        scrollingWaterMat = oceanMat;
        const ocean = new THREE.Mesh(new THREE.PlaneGeometry(92, 140, 44, 68), oceanMat);
        ocean.rotation.x = -Math.PI / 2;
        ocean.position.set(49.5, -1.08, -45);
        this.rootGroup.add(ocean);
        this.waterMeshes.push(ocean);

        for (const zOff of [-36, -132]) {
          const cliff = buildSculptedTerrain(-1, 96);
          cliff.position.z = zOff;
          this.rootGroup.add(cliff);
          movingProps.push({ obj: cliff, wrapLen: 192, wrapAt: 62 });
        }
        addGrassAndBoulders([-1], 420, 22);
        for (let i = 0; i < 38; i++) {
          const z = 8 - i * 2.8;
          const tree = createTreeMesh('pine', 1.55 + rand() * 1.1, foliageTex);
          tree.position.set(-(5.0 + rand() * 5.5), -1.18, z);
          this.rootGroup.add(tree);
          movingProps.push({ obj: tree, wrapLen: 106 });
        }
      } else if (biome === 'urban') {
        const wallColors = [0x6f7f8c, 0x8c7b6f, 0x5c6b78, 0x9c8b78, 0x54626e];
        for (let i = 0; i < 42; i++) {
          const side = i % 2 === 0 ? -1 : 1;
          const w = 2.6 + rand() * 3.2;
          const d = 2.6 + rand() * 3.2;
          const h = 4.2 + rand() * 10.5;
          const bMat = new THREE.MeshPhongMaterial({
            color: wallColors[i % wallColors.length],
            map: winTex.map,
            emissive: 0xffd285,
            emissiveMap: winTex.emissiveMap,
            emissiveIntensity: 0.8,
            shininess: 18,
          });
          this.nightMaterials.push(bMat);
          const b = new THREE.Mesh(new THREE.BoxGeometry(w, h, d), bMat);
          b.position.set(side * (6.2 + rand() * 12), -1.2 + h / 2, 10 - i * 2.5);
          this.rootGroup.add(b);
          movingProps.push({ obj: b, wrapLen: 105 });
        }
        // Streetlamps with real dark-iron lampposts, overhang arms & glowing lamp heads along both sides
        const poleMat = new THREE.MeshStandardMaterial({ color: 0x2b333a, roughness: 0.55, metalness: 0.6 });
        const poleGeo = new THREE.CylinderGeometry(0.06, 0.09, 3.8, 6);
        const armGeo = new THREE.BoxGeometry(0.9, 0.07, 0.07);
        const lampGeo = new THREE.SphereGeometry(0.16, 8, 8);
        const glowTex = this.getGlowTexture();
        for (let z = 10; z >= -90; z -= 10) {
          [-3.8, 3.8].forEach(x => {
            const post = new THREE.Group();
            const pole = new THREE.Mesh(poleGeo, poleMat);
            pole.position.set(0, 0.7, 0);
            const arm = new THREE.Mesh(armGeo, poleMat);
            arm.position.set(x > 0 ? -0.42 : 0.42, 2.55, 0);
            const bulb = new THREE.Mesh(lampGeo, new THREE.MeshBasicMaterial({ color: 0xffe4a0 }));
            bulb.position.set(x > 0 ? -0.82 : 0.82, 2.46, 0);
            const halo = new THREE.Sprite(
              new THREE.SpriteMaterial({ map: glowTex, color: 0xffd584, transparent: true, opacity: 0.88, blending: THREE.AdditiveBlending, depthWrite: false })
            );
            halo.scale.set(1.6, 1.6, 1);
            halo.position.copy(bulb.position);
            post.add(pole, arm, bulb, halo);
            post.position.set(x, 0, z);
            this.rootGroup.add(post);
            this.nightLights.push(halo);
            movingProps.push({ obj: post, wrapLen: 100 });
          });
        }
      } else if (biome === 'suburban') {
        const houseWalls = [0xd8ccb8, 0xc9b49a, 0xc2c9c4, 0xd4b6a8];
        const roofCols = [0x8f4434, 0x454e57, 0x7a4d3b, 0x505c55];
        const subMap = winTex.map.clone(); subMap.needsUpdate = true; subMap.repeat.set(0.375, 2 / 8);
        const subEmis = winTex.emissiveMap.clone(); subEmis.needsUpdate = true; subEmis.repeat.set(0.375, 2 / 8);
        for (let i = 0; i < 34; i++) {
          const side = i % 2 === 0 ? -1 : 1;
          const house = new THREE.Group();
          const bMat = new THREE.MeshStandardMaterial({
            color: houseWalls[i % houseWalls.length],
            map: subMap,
            emissive: 0xffcf7d,
            emissiveMap: subEmis,
            emissiveIntensity: 0.8,
            roughness: 0.88,
          });
          this.nightMaterials.push(bMat);
          const body = new THREE.Mesh(new THREE.BoxGeometry(2.8, 2.0, 2.4), bMat);
          body.position.y = 1.0;
          const roof = new THREE.Mesh(
            new THREE.ConeGeometry(2.25, 1.25, 4),
            new THREE.MeshLambertMaterial({ color: roofCols[i % roofCols.length] })
          );
          roof.rotation.y = Math.PI / 4;
          roof.position.y = 2.6;
          house.add(body, roof);
          house.position.set(side * (6.2 + rand() * 11), -1.2, 10 - i * 3.1);
          this.rootGroup.add(house);
          movingProps.push({ obj: house, wrapLen: 105 });

          const tree = createTreeMesh(i % 3 === 0 ? 'pine' : 'oak', 1.45 + rand() * 0.9, foliageTex);
          tree.position.set(side * (4.0 + rand() * 8), -1.2, 8.5 - i * 3.1);
          this.rootGroup.add(tree);
          movingProps.push({ obj: tree, wrapLen: 105 });
        }
      } else {
        // Countryside: Halo-style sculpted slope-blended granite & mossy grass terrain ridges + 3D grass tufts + granite boulders!
        for (const side of [-1, 1]) {
          for (const zOff of [-36, -132]) {
            const ridge = buildSculptedTerrain(side, 96);
            ridge.position.z = zOff;
            this.rootGroup.add(ridge);
            movingProps.push({ obj: ridge, wrapLen: 192, wrapAt: 62 });
          }
        }
        addGrassAndBoulders([-1, 1], 700, 26);
        for (let i = 0; i < 56; i++) {
          const side = i % 2 === 0 ? -1 : 1;
          const tree = createTreeMesh(i % 2 === 0 ? 'pine' : 'oak', 1.55 + rand() * 1.25, foliageTex);
          tree.position.set(side * (5.0 + rand() * 10), -1.18, 12 - i * 1.9);
          this.rootGroup.add(tree);
          movingProps.push({ obj: tree, wrapLen: 106 });
        }
      }

      // Soft wispy textured cloud billboards (replaces blocky grey dodecahedrons!)
      const clouds = [];
      const cloudSpriteTex = this.tex.buildSoftCloudSprite();
      for (let i = 0; i < 14; i++) {
        const sp = new THREE.Sprite(
          new THREE.SpriteMaterial({
            map: cloudSpriteTex,
            color: 0xdcebf5,
            transparent: true,
            opacity: 0.65,
            depthWrite: false,
          })
        );
        sp.scale.set(24 + rand() * 20, 11 + rand() * 8, 1);
        sp.position.set(-45 + rand() * 90, 18 + rand() * 14, -22 - rand() * 68);
        this.rootGroup.add(sp);
        clouds.push(sp);
      }

      // Distant layered mountain / skyline horizon silhouettes
      for (let i = 0; i < 14; i++) {
        const angle = -Math.PI * 0.85 + (i / 13) * Math.PI * 0.7;
        const mH = biome === 'urban' ? 10 + rand() * 14 : 8 + rand() * 14;
        const mGeo = biome === 'urban'
          ? new THREE.BoxGeometry(6 + rand() * 6, mH, 6)
          : new THREE.ConeGeometry(12 + rand() * 10, mH, 5);
        const mMat = new THREE.MeshLambertMaterial({ color: biome === 'urban' ? 0x1e303b : 0x244248 });
        const m = new THREE.Mesh(mGeo, mMat);
        m.position.set(Math.sin(angle) * 78, -1.5 + mH * 0.4, -Math.cos(angle) * 78);
        this.rootGroup.add(m);
      }

      const vLabel = vehicle === 'train' ? 'Train' : 'Highway / Bus';
      this.onStatus(`${vLabel} (${biome}) · Scrolling 1K photo terrain, tracks & wispy clouds`);

      const speed = vehicle === 'train' ? 18 : 15;
      this.animFn = (dt) => {
        if (this.reducedMotion) return;
        if (scrollingWaterMat && scrollingWaterMat.uniforms) {
          scrollingWaterMat.uniforms.uScrollZ.value += dt * speed;
        }
        for (const sm of scrollingMaps) {
          sm.tex.offset.y = (sm.tex.offset.y + dt * speed * sm.rate) % 1;
        }
        for (const item of movingTrackItems) {
          item.obj.position.z += dt * speed;
          if (item.obj.position.z > 12) item.obj.position.z -= item.wrapLen;
        }
        for (const item of movingProps) {
          item.obj.position.z += dt * speed;
          if (item.obj.position.z > (item.wrapAt || 14)) item.obj.position.z -= item.wrapLen;
        }
        for (const cg of clouds) {
          cg.position.x += dt * 0.45;
          if (cg.position.x > 55) cg.position.x = -55;
        }
      };
    }

    // -----------------------------------------------------------------------
    // 3. CITY / LODGING / EXPERIENCE / HOME MODE (OpenFreeMap 3D Vector Tiles)
    // -----------------------------------------------------------------------
    async fetchOsmNeighborhood(lat, lon) {
      const key = `ofm_v2_${lat.toFixed(3)}_${lon.toFixed(3)}`;
      if (this.lodgingOsmCache.has(key)) return this.lodgingOsmCache.get(key);

      const cluster = await this.fetchOfmTileCluster(lat, lon);
      if (!cluster) return null;

      const { tiles, xFloat, yFloat, tileMeters } = cluster;
      const scale = 0.055; // meters -> 3D scene units
      const maxDistMeters = 850;

      const ringArea = (ring) => {
        let a = 0;
        for (let i = 0; i < ring.length - 1; i++) {
          a += ring[i].x * ring[i + 1].y - ring[i + 1].x * ring[i].y;
        }
        return a * 0.5;
      };

      const buildings = [];
      const roads = [];
      const waters = [];
      const parks = [];

      for (const { vt, tx, ty } of tiles) {
        const toLocal = (pt, extent) => {
          const globalX = tx + pt.x / extent;
          const globalY = ty + pt.y / extent;
          const mx = (globalX - xFloat) * tileMeters;
          const mz = (globalY - yFloat) * tileMeters;
          return [mx * scale, mz * scale, Math.hypot(mx, mz)];
        };

        // 1. Buildings — iterate ALL outer rings (handles MultiPolygon blocks in NYC/Europe!)
        const bLayer = vt.layers.building;
        if (bLayer) {
          const ext = bLayer.extent || 4096;
          for (let i = 0; i < bLayer.length; i++) {
            const feat = bLayer.feature(i);
            const geom = feat.loadGeometry();
            if (!geom || !geom.length) continue;
            const props = feat.properties || {};
            const rawH = Number(props.render_height || props.height || 0);
            // Accurate 1:1 physical meter scale (no 1.65x vertical exaggeration!)
            // 1 floor ≈ 3.4m; DC 130ft cap ≈ 39.6m ≈ 2.18 scene units ≈ 11-12 floors
            const hMeters = rawH > 0 ? rawH : 8 + (i % 4) * 3.4;
            const h = Math.max(0.35, Math.min(hMeters * scale, 11.0));

            for (const ring of geom) {
              if (!ring || ring.length < 3) continue;
              // Skip inner courtyard holes (negative signed area in MVT screen coordinates)
              if (ringArea(ring) < 0) continue;
              const pts = [];
              let minD = Infinity;
              for (const p of ring) {
                const [x, z, d] = toLocal(p, ext);
                if (d < minD) minD = d;
                pts.push([x, z]);
              }
              if (minD > maxDistMeters || pts.length < 3) continue;
              buildings.push({
                pts,
                h,
                dist: minD,
                wallColor: this.tex.parseOsmColor(props.colour),
                roofColor: null,
                roofShape: h < 0.95 ? 'pitched' : 'flat',
                isLandmark: false,
              });
            }
          }
        }

        // 2. Streets / Bridges / Railways
        const tLayer = vt.layers.transportation;
        if (tLayer) {
          const ext = tLayer.extent || 4096;
          for (let i = 0; i < tLayer.length && roads.length < 240; i++) {
            const feat = tLayer.feature(i);
            if (feat.type !== 2) continue;
            const props = feat.properties || {};
            const cls = props.class || '';
            const isBridge = props.brunnel === 'bridge';
            const isRail = cls === 'rail' || cls === 'transit';
            const width = cls === 'motorway' || cls === 'trunk' || cls === 'primary' ? 0.78
              : cls === 'secondary' || cls === 'tertiary' ? 0.58
              : cls === 'path' || cls === 'footway' ? 0.24 : 0.42;
            const geom = feat.loadGeometry();
            for (const line of geom) {
              if (line.length < 2) continue;
              const pts = [];
              let minD = Infinity;
              for (const p of line) {
                const [x, z, d] = toLocal(p, ext);
                if (d < minD) minD = d;
                pts.push([x, z]);
              }
              if (minD <= maxDistMeters + 40) roads.push({ pts, width, isBridge, isRail, cls });
            }
          }
        }

        // 3. Water polygons & waterways
        for (const layerName of ['water', 'waterway']) {
          const wLayer = vt.layers[layerName];
          if (!wLayer) continue;
          const ext = wLayer.extent || 4096;
          for (let i = 0; i < wLayer.length && waters.length < 50; i++) {
            const feat = wLayer.feature(i);
            const geom = feat.loadGeometry();
            for (const ring of geom) {
              if (ring.length < 2) continue;
              if (feat.type === 3 && ringArea(ring) < 0) continue;
              const pts = [];
              let minD = Infinity;
              for (const p of ring) {
                const [x, z, d] = toLocal(p, ext);
                if (d < minD) minD = d;
                pts.push([x, z]);
              }
              if (minD <= maxDistMeters + 120) {
                waters.push({ pts, isPoly: feat.type === 3 && pts.length >= 3 });
              }
            }
          }
        }

        // 4. Parks, gardens & green landcover (generous cap so National Mall, Central Park, etc. are richly populated!)
        for (const layerName of ['park', 'landcover', 'landuse']) {
          const pLayer = vt.layers[layerName];
          if (!pLayer) continue;
          const ext = pLayer.extent || 4096;
          for (let i = 0; i < pLayer.length && parks.length < 90; i++) {
            const feat = pLayer.feature(i);
            if (feat.type !== 3) continue;
            const props = feat.properties || {};
            if (layerName === 'landcover' && props.class !== 'grass' && props.class !== 'wood') continue;
            if (layerName === 'landuse' && props.class !== 'park' && props.class !== 'cemetery' && props.class !== 'stadium' && props.class !== 'pitch') continue;
            const geom = feat.loadGeometry();
            for (const ring of geom) {
              if (!ring || ring.length < 3 || ringArea(ring) < 0) continue;
              const pts = [];
              let minD = Infinity;
              for (const p of ring) {
                const [x, z, d] = toLocal(p, ext);
                if (d < minD) minD = d;
                pts.push([x, z]);
              }
              if (minD <= maxDistMeters + 80) parks.push({ pts });
            }
          }
        }
      }

      // Sort by proximity to user's exact location and keep the closest 750 buildings!
      buildings.sort((a, b) => a.dist - b.dist);
      const topBuildings = buildings.slice(0, 750);

      // Return real OSM data whenever we have buildings OR real roads/parks/water (e.g. suburban subdivisions!)
      if (topBuildings.length >= 1 || roads.length >= 2 || parks.length >= 1 || waters.length >= 1) {
        const result = { buildings: topBuildings, roads, waters, parks };
        this.lodgingOsmCache.set(key, result);
        return result;
      }
      return null;
    }

    buildRibbonMesh(pts, width, y, color) {
      const positions = [];
      const indices = [];
      let vCount = 0;
      for (let i = 0; i < pts.length - 1; i++) {
        const [x1, z1] = pts[i];
        const [x2, z2] = pts[i + 1];
        const dx = x2 - x1;
        const dz = z2 - z1;
        const len = Math.hypot(dx, dz);
        if (len < 0.01) continue;
        const nx = (-dz / len) * (width * 0.5);
        const nz = (dx / len) * (width * 0.5);
        positions.push(
          x1 + nx, y, z1 + nz,
          x1 - nx, y, z1 - nz,
          x2 + nx, y, z2 + nz,
          x2 - nx, y, z2 - nz
        );
        indices.push(vCount, vCount + 1, vCount + 2, vCount + 1, vCount + 3, vCount + 2);
        vCount += 4;
      }
      if (!positions.length) return null;
      const geo = new THREE.BufferGeometry();
      geo.setAttribute('position', new THREE.Float32BufferAttribute(positions, 3));
      geo.setIndex(indices);
      geo.computeVertexNormals();
      const asphaltTex = this.getAsphaltTextures();
      return new THREE.Mesh(
        geo,
        new THREE.MeshStandardMaterial({
          color: 0xaeb6bd,
          map: asphaltTex.map,
          normalMap: asphaltTex.normalMap,
          roughness: 0.88,
          side: THREE.DoubleSide,
        })
      );
    }

    async buildCityScene(cfg, cameraStyle) {
      const { lat, lon, label } = cfg;
      const pal = this.tex.getRegionalPalette(lat, lon);
      this.addSkyAndStars();

      const cityGroup = new THREE.Group();
      this.rootGroup.add(cityGroup);

      this.onStatus(`Loading live OpenStreetMap 3D data for ${label}…`);
      const osm = await this.fetchOsmNeighborhood(lat, lon);
      const winTex = this.getWindowTextures();

      const movingCars = [];
      let bridgeCount = 0;

      // Choose green grass ground for low-density / suburban neighborhoods (e.g. Summerville, SC), asphalt for dense urban centers!
      const isSuburban = !osm || osm.buildings.length < 35;
      const parkGrassMap = this.tex.loadPhotoTex('grass.jpg', { srgb: true, repeat: [0.45, 0.45] });
      const parkGrassNm = this.tex.loadPhotoTex('grass_nm.jpg', { srgb: false, repeat: [0.45, 0.45] });
      const groundGrass = this.getGrassTextures();
      const cityAsphalt = this.getAsphaltTextures();
      const ground = new THREE.Mesh(
        new THREE.PlaneGeometry(180, 180),
        isSuburban
          ? new THREE.MeshStandardMaterial({ color: 0xb6cfb4, map: groundGrass.map, normalMap: groundGrass.normalMap, roughness: 0.92 })
          : new THREE.MeshStandardMaterial({ color: 0x6c757d, map: cityAsphalt.map, normalMap: cityAsphalt.normalMap, roughness: 0.92, metalness: 0.04 })
      );
      ground.rotation.x = -Math.PI / 2;
      ground.position.y = -0.02;
      ground.receiveShadow = true;
      cityGroup.add(ground);

      const roofTex = this.getRoofTextures();
      const foliageTex = this.getFoliageTextures();
      const glowTex = this.getGlowTexture();

      let maxNearHeight = 1.6;
      let sumNearHeight = 0;
      let countNear = 0;

      if (osm) {
        const parkMat = new THREE.MeshStandardMaterial({
          color: 0xd0e2ce,
          map: parkGrassMap,
          normalMap: parkGrassNm,
          roughness: 0.92,
          side: THREE.DoubleSide,
        });
        let totalParkTrees = 0;
        for (const pk of osm.parks) {
          const shape = new THREE.Shape();
          let minX = Infinity, maxX = -Infinity, minZ = Infinity, maxZ = -Infinity;
          let px = 0, pz = 0;
          pk.pts.forEach((pt, idx) => {
            px += pt[0]; pz += pt[1];
            if (pt[0] < minX) minX = pt[0];
            if (pt[0] > maxX) maxX = pt[0];
            if (pt[1] < minZ) minZ = pt[1];
            if (pt[1] > maxZ) maxZ = pt[1];
            if (idx === 0) shape.moveTo(pt[0], -pt[1]);
            else shape.lineTo(pt[0], -pt[1]);
          });
          px /= pk.pts.length; pz /= pk.pts.length;
          const g = new THREE.ShapeGeometry(shape);
          g.rotateX(-Math.PI / 2);
          const m = new THREE.Mesh(g, parkMat);
          m.position.y = 0.015;
          m.receiveShadow = true;
          cityGroup.add(m);

          // Populate parks proportionally to their real size (fills National Mall, Central Park, etc.!)
          const span = Math.hypot(maxX - minX, maxZ - minZ);
          const treeQuota = Math.min(26, Math.max(3, Math.floor(span * 1.4)));
          for (let ti = 0; ti < treeQuota && totalParkTrees < 160; ti++) {
            // Place trees along perimeter avenues & interior groves
            const ptA = pk.pts[ti % pk.pts.length];
            const mix = ti % 3 === 0 ? 0.25 : ti % 3 === 1 ? 0.55 : 0.8;
            const tx = ptA[0] + (px - ptA[0]) * mix;
            const tz = ptA[1] + (pz - ptA[1]) * mix;
            const tree = createTreeMesh(ti % 3 === 0 ? 'pine' : 'oak', 0.8 + (ti % 4) * 0.16, foliageTex);
            tree.position.set(tx, 0.02, tz);
            cityGroup.add(tree);
            totalParkTrees++;
          }
        }

        // 2. Real-time animated GLSL shimmering water (canals, rivers, harbors!)
        const waterMat = this.tex.createWaterMaterial();
        this.waterMaterials.push(waterMat);
        for (const wt of osm.waters) {
          if (wt.isPoly) {
            const shape = new THREE.Shape();
            wt.pts.forEach((pt, idx) => {
              if (idx === 0) shape.moveTo(pt[0], -pt[1]);
              else shape.lineTo(pt[0], -pt[1]);
            });
            const g = new THREE.ShapeGeometry(shape);
            g.rotateX(-Math.PI / 2);
            const m = new THREE.Mesh(g, waterMat);
            m.position.y = 0.028;
            cityGroup.add(m);
            this.waterMeshes.push(m);
          } else {
            const m = this.buildRibbonMesh(wt.pts, 1.4, 0.028, 0x166896);
            if (m) {
              m.material.dispose();
              m.material = waterMat;
              cityGroup.add(m);
              this.waterMeshes.push(m);
            }
          }
        }

        // 3. Real paved streets, elevated 3D bridges (with piers & railings!), iron streetlamp poles & live moving cars!
        const poleGeo = new THREE.CylinderGeometry(0.02, 0.028, 0.48, 5);
        const poleMat = new THREE.MeshStandardMaterial({ color: 0x2c3338, roughness: 0.6, metalness: 0.5 });
        const lampGeo = new THREE.SphereGeometry(0.075, 6, 6);
        const pierGeo = new THREE.CylinderGeometry(0.08, 0.1, 0.36, 6);
        const pierMat = new THREE.MeshStandardMaterial({ color: 0x6b737a, roughness: 0.85 });
        let lampCount = 0;
        let treeCount = 0;

        for (const rd of osm.roads) {
          const roadY = rd.isBridge ? 0.28 : 0.035;
          const roadCol = rd.isRail ? 0x525a61 : rd.isBridge ? 0x5a626b : pal.road;
          const m = this.buildRibbonMesh(rd.pts, rd.width, roadY, roadCol);
          if (m) {
            m.receiveShadow = true;
            if (rd.isBridge) m.castShadow = true;
            cityGroup.add(m);
          }

          // Real 3D bridge piers & side parapets for OSM bridges!
          if (rd.isBridge && rd.pts.length >= 2) {
            bridgeCount++;
            const step = Math.max(1, Math.floor(rd.pts.length / 3));
            for (let pi = 0; pi < rd.pts.length; pi += step) {
              const pier = new THREE.Mesh(pierGeo, pierMat);
              pier.position.set(rd.pts[pi][0], 0.12, rd.pts[pi][1]);
              cityGroup.add(pier);
            }
          }

          // Iron streetlamp poles + cinematic additive glow halo sprites + tree-lined avenues
          if (lampCount < 55 && rd.pts.length >= 2 && !rd.isRail) {
            const midPt = rd.pts[Math.floor(rd.pts.length / 2)];
            const pole = new THREE.Mesh(poleGeo, poleMat);
            pole.position.set(midPt[0], roadY + 0.24, midPt[1]);
            const halo = new THREE.Sprite(
              new THREE.SpriteMaterial({
                map: glowTex,
                color: 0xffd584,
                transparent: true,
                opacity: 0.88,
                blending: THREE.AdditiveBlending,
                depthWrite: false,
              })
            );
            halo.scale.set(0.65, 0.65, 1);
            halo.position.set(midPt[0], roadY + 0.5, midPt[1]);
            cityGroup.add(pole, halo);
            this.nightLights.push(halo);
            lampCount++;
            if (treeCount < 32 && lampCount % 2 === 0 && !rd.isBridge) {
              const tree = createTreeMesh(treeCount % 3 === 0 ? 'pine' : 'oak', 0.8 + (treeCount % 3) * 0.14, foliageTex);
              tree.position.set(midPt[0] + 0.55, 0.02, midPt[1] + 0.45);
              cityGroup.add(tree);
              treeCount++;
            }
          }

          // Spawn sleek animated cars gliding along real primary/secondary/tertiary streets!
          if (movingCars.length < 28 && !rd.isRail && rd.pts.length >= 2 && (rd.cls === 'primary' || rd.cls === 'secondary' || rd.cls === 'tertiary' || rd.cls === 'residential')) {
            const [x1, z1] = rd.pts[0];
            const [x2, z2] = rd.pts[rd.pts.length - 1];
            const segLen = Math.hypot(x2 - x1, z2 - z1);
            if (segLen > 1.8) {
              const carGroup = new THREE.Group();
              const carBody = new THREE.Mesh(
                new THREE.BoxGeometry(0.14, 0.09, 0.26),
                new THREE.MeshStandardMaterial({ color: movingCars.length % 2 === 0 ? 0xd9e2e8 : 0x8fa3b0, roughness: 0.35, metalness: 0.5 })
              );
              carBody.position.y = 0.06;
              const headLight = new THREE.Mesh(new THREE.SphereGeometry(0.04, 6, 6), new THREE.MeshBasicMaterial({ color: 0xfff3c4 }));
              headLight.position.set(0, 0.06, 0.14);
              const tailLight = new THREE.Mesh(new THREE.SphereGeometry(0.035, 6, 6), new THREE.MeshBasicMaterial({ color: 0xff5252 }));
              tailLight.position.set(0, 0.06, -0.14);
              carGroup.add(carBody, headLight, tailLight);
              cityGroup.add(carGroup);
              movingCars.push({
                mesh: carGroup,
                pts: rd.pts,
                y: roadY + 0.01,
                t: (movingCars.length * 0.37) % 1,
                speed: 0.06 + (movingCars.length % 4) * 0.02,
              });
            }
          }
        }

        // 4. PBR 3D buildings with pooled materials (650 real buildings filling out to the foggy skyline at 60fps!)
        const wallMats = pal.walls.map(wallCol => {
          const m = new THREE.MeshStandardMaterial({
            color: wallCol,
            map: winTex.map,
            bumpMap: winTex.bumpMap,
            bumpScale: 0.045,
            roughnessMap: winTex.roughnessMap,
            roughness: 0.85,
            metalness: 0.18,
            emissive: 0xffcf7a,
            emissiveMap: winTex.emissiveMap,
            emissiveIntensity: 0.8,
          });
          this.nightMaterials.push(m);
          return m;
        });
        const roofMats = pal.roofs.map(roofCol => new THREE.MeshStandardMaterial({
          color: roofCol,
          map: roofTex.map,
          normalMap: roofTex.normalMap,
          roughness: 0.84,
          metalness: 0.08,
        }));
        const pentMat = new THREE.MeshStandardMaterial({ color: 0x566068, roughness: 0.7, metalness: 0.25 });

        osm.buildings.forEach((b, idx) => {
          const shape = new THREE.Shape();
          let cx = 0, cz = 0;
          b.pts.forEach((pt, i) => {
            cx += pt[0]; cz += pt[1];
            if (i === 0) shape.moveTo(pt[0], -pt[1]);
            else shape.lineTo(pt[0], -pt[1]);
          });
          cx /= b.pts.length; cz /= b.pts.length;

          if (b.dist < 220) {
            if (b.h > maxNearHeight) maxNearHeight = b.h;
            sumNearHeight += b.h;
            countNear++;
          }
          const isNear = b.dist < 380;
          const extrudeGeo = new THREE.ExtrudeGeometry(shape, {
            depth: b.h,
            bevelEnabled: isNear,
            bevelThickness: 0.045,
            bevelSize: 0.04,
            bevelSegments: 2,
          });
          extrudeGeo.rotateX(-Math.PI / 2);

          const wallMat = wallMats[idx % wallMats.length];
          const roofMat = roofMats[idx % roofMats.length];

          const mesh = new THREE.Mesh(extrudeGeo, [roofMat, wallMat]);
          mesh.castShadow = isNear;
          mesh.receiveShadow = isNear;
          cityGroup.add(mesh);

          // Real 3D architectural roofline details on foreground buildings (stepped setbacks, penthouses, skylights, antennas!)
          if (isNear && b.h >= 0.95) {
            if (idx % 2 === 0) {
              const pentW = 0.28 + (idx % 4) * 0.1;
              const pentH = 0.16 + (idx % 3) * 0.08;
              const box = new THREE.Mesh(new THREE.BoxGeometry(pentW, pentH, pentW * 0.85), pentMat);
              box.position.set(cx, b.h + pentH * 0.5, cz);
              box.castShadow = true;
              cityGroup.add(box);
            }
            if (b.h >= 2.2 && idx % 4 === 0) {
              // Slender rooftop spire / communications mast on taller buildings
              const mast = new THREE.Mesh(new THREE.CylinderGeometry(0.012, 0.022, 0.65, 5), pentMat);
              mast.position.set(cx + 0.12, b.h + 0.32, cz);
              cityGroup.add(mast);
            }
          }
        });

        // Suburban houses along real OSM streets with EXACT 1-story or 2-story window UV scaling!
        // (BoxGeometry maps UV 0..1 across full height, so repeat.y = floors/8 gives exact 1 or 2 window rows!)
        let synthHouses = 0;
        if (osm.buildings.length < 18 && osm.roads.length >= 2) {
          const hWallCols = [0xe0d6c8, 0xd4c7b4, 0xc8d2cf, 0xd8c2b8, 0xc2ccd4];
          const hRoofCols = [0x4c545c, 0x6b4c3d, 0x3d444b, 0x7a503f];
          const makeSuburbanWallMat = (col, floors) => {
            const mMap = winTex.map.clone(); mMap.needsUpdate = true; mMap.repeat.set(0.375, floors / 8);
            const mBump = winTex.bumpMap.clone(); mBump.needsUpdate = true; mBump.repeat.set(0.375, floors / 8);
            const mEmis = winTex.emissiveMap.clone(); mEmis.needsUpdate = true; mEmis.repeat.set(0.375, floors / 8);
            const m = new THREE.MeshStandardMaterial({
              color: col, map: mMap, bumpMap: mBump, bumpScale: 0.03,
              emissive: 0xffcf7a, emissiveMap: mEmis, emissiveIntensity: 0.8, roughness: 0.86,
            });
            this.nightMaterials.push(m);
            return m;
          };
          const hWall1Story = hWallCols.map(c => makeSuburbanWallMat(c, 1));
          const hWall2Story = hWallCols.map(c => makeSuburbanWallMat(c, 2));
          const hRoofMats = hRoofCols.map(c => new THREE.MeshStandardMaterial({
            color: c, map: roofTex.map, normalMap: roofTex.normalMap, roughness: 0.85,
          }));

          for (const rd of osm.roads) {
            if (rd.isRail || rd.isBridge || rd.pts.length < 2) continue;
            for (let i = 0; i < rd.pts.length - 1 && synthHouses < 90; i++) {
              const [x1, z1] = rd.pts[i];
              const [x2, z2] = rd.pts[i + 1];
              const dx = x2 - x1, dz = z2 - z1;
              const segLen = Math.hypot(dx, dz);
              if (segLen < 1.1) continue;
              const nx = -dz / segLen, nz = dx / segLen;
              const angle = Math.atan2(dx, dz);
              const mx = (x1 + x2) * 0.5, mz = (z1 + z2) * 0.5;

              for (const side of [-1, 1]) {
                if (synthHouses >= 90) break;
                const offset = rd.width * 0.5 + 0.85;
                const hx = mx + nx * side * offset;
                const hz = mz + nz * side * offset;
                const floors = synthHouses % 2 === 0 ? 1 : 2;
                const hw = 0.65 + (synthHouses % 3) * 0.12;
                const hd = 0.55 + (synthHouses % 2) * 0.12;
                const hh = floors === 1 ? 0.24 : 0.44; // true 1-story (~4.3m) and 2-story (~8m) scale!

                const house = new THREE.Group();
                const wMat = floors === 1 ? hWall1Story[synthHouses % hWall1Story.length] : hWall2Story[synthHouses % hWall2Story.length];
                const body = new THREE.Mesh(new THREE.BoxGeometry(hw, hh, hd), wMat);
                body.position.y = hh * 0.5;
                body.castShadow = true;
                body.receiveShadow = true;
                const roof = new THREE.Mesh(new THREE.ConeGeometry(Math.max(hw, hd) * 0.82, 0.28, 4), hRoofMats[synthHouses % hRoofMats.length]);
                roof.rotation.y = Math.PI / 4;
                roof.position.y = hh + 0.14;
                roof.castShadow = true;
                house.add(body, roof);
                house.position.set(hx, 0, hz);
                house.rotation.y = angle;
                cityGroup.add(house);

                if (synthHouses % 2 === 0) {
                  const yTree = createTreeMesh(synthHouses % 4 === 0 ? 'pine' : 'oak', 0.78 + (synthHouses % 3) * 0.14, foliageTex);
                  yTree.position.set(hx + nx * side * 0.65, 0.01, hz + nz * side * 0.65);
                  cityGroup.add(yTree);
                }
                synthHouses++;
              }
            }
          }
        }

        const modeLabel = cameraStyle === 'flythrough' ? 'City Fly-Through' : 'Venue Orbit';
        const subNote = synthHouses > 0 ? ` + ${synthHouses} suburban homes along real streets` : '';
        this.onStatus(`Live OSM ${modeLabel} · ${label} (${osm.buildings.length} buildings${subNote}, ${osm.roads.length} streets, ${bridgeCount} bridges, ${osm.waters.length} water)`);
      } else {
        this.buildFallbackCity(cityGroup, pal, winTex);
        const modeLabel = cameraStyle === 'flythrough' ? 'City Fly-Through' : 'Venue Orbit';
        this.onStatus(`${modeLabel} · ${label} (${pal.name} procedural fallback)`);
      }

      // Highlight pin for 'orbit' scaled above surrounding buildings
      let orb = null;
      const pinTopY = Math.max(2.6, Math.min(maxNearHeight + 1.2, 8.5));
      if (cameraStyle === 'orbit') {
        const stem = new THREE.Mesh(
          new THREE.CylinderGeometry(0.05, 0.05, pinTopY, 8),
          new THREE.MeshBasicMaterial({ color: 0xf2a93b, transparent: true, opacity: 0.85 })
        );
        stem.position.y = pinTopY * 0.5;
        orb = new THREE.Mesh(
          new THREE.SphereGeometry(0.24, 16, 16),
          new THREE.MeshBasicMaterial({ color: 0x5eead4 })
        );
        orb.position.y = pinTopY + 0.18;
        cityGroup.add(stem, orb);
      }

      this.applySolarLighting();

      const updateCars = (dt) => {
        for (const car of movingCars) {
          car.t = (car.t + dt * car.speed) % 1;
          const segs = car.pts.length - 1;
          const f = car.t * segs;
          const idx = Math.min(segs - 1, Math.floor(f));
          const frac = f - idx;
          const [x1, z1] = car.pts[idx];
          const [x2, z2] = car.pts[idx + 1];
          car.mesh.position.set(x1 + (x2 - x1) * frac, car.y, z1 + (z2 - z1) * frac);
          car.mesh.lookAt(x2, car.y, z2);
        }
      };

      const avgNearHeight = countNear > 0 ? sumNearHeight / countNear : 1.2;
      let t = 0;
      if (cameraStyle === 'flythrough') {
        // Auto-adjust fly-through altitude above surrounding skyscrapers so camera NEVER clips through buildings!
        const flyY = Math.max(4.6, maxNearHeight + 2.4, avgNearHeight + 3.2);
        const flyR = Math.max(10.5, maxNearHeight * 1.15 + 8.5);
        this.camera.position.set(0, flyY, flyR);
        this.camera.lookAt(0, avgNearHeight * 0.65, -6);
        this.animFn = (dt) => {
          if (this.reducedMotion) return;
          updateCars(dt);
          t += dt * 0.11;
          const camX = Math.sin(t) * flyR;
          const camZ = Math.cos(t) * flyR;
          const camY = flyY + Math.sin(t * 1.6) * 0.85;
          const lookX = Math.sin(t + 0.85) * (flyR * 0.55);
          const lookZ = Math.cos(t + 0.85) * (flyR * 0.55);
          this.camera.position.set(camX, camY, camZ);
          this.camera.lookAt(lookX, avgNearHeight * 0.6, lookZ);
        };
      } else {
        // Auto-zoom orbit radius & height cleanly above surrounding buildings so tall cities never clip!
        const orbitY = Math.max(4.4, maxNearHeight + 2.5);
        const orbitR = Math.max(7.6, maxNearHeight * 1.55 + 5.2);
        const lookY = Math.max(1.2, avgNearHeight * 0.75);
        this.camera.position.set(0, orbitY, orbitR);
        this.camera.lookAt(0, lookY, 0);
        this.animFn = (dt) => {
          if (this.reducedMotion) return;
          updateCars(dt);
          t += dt;
          const angle = t * 0.18;
          this.camera.position.set(Math.sin(angle) * orbitR, orbitY, Math.cos(angle) * orbitR);
          this.camera.lookAt(0, lookY, 0);
          if (orb) orb.position.y = pinTopY + 0.18 + Math.sin(t * 2.4) * 0.2;
        };
      }
    }

    buildFallbackCity(cityGroup, pal, winTex) {
      // Cross avenues
      const roadA = new THREE.Mesh(new THREE.BoxGeometry(1.1, 0.04, 24), new THREE.MeshLambertMaterial({ color: pal.road }));
      const roadB = new THREE.Mesh(new THREE.BoxGeometry(24, 0.04, 1.1), new THREE.MeshLambertMaterial({ color: pal.road }));
      roadA.position.y = 0.02;
      roadB.position.y = 0.02;
      cityGroup.add(roadA, roadB);

      for (let gx = -5; gx <= 5; gx++) {
        for (let gz = -5; gz <= 5; gz++) {
          if (gx === 0 || gz === 0) continue;
          const dist = Math.hypot(gx, gz);
          if (dist > 5.4) continue;
          if ((gx === 2 && gz === 2) || (gx === -2 && gz === -2)) {
            const tree = createTreeMesh('oak', 1.15);
            tree.position.set(gx * 2.1, 0.02, gz * 2.1);
            cityGroup.add(tree);
            continue;
          }
          const w = 1.15 + ((Math.abs(gx * 3 + gz) % 4) * 0.14);
          const d = 1.15 + ((Math.abs(gz * 5 + gx) % 4) * 0.14);
          const h = Math.max(0.85, 3.6 - dist * 0.42 + ((gx * gz) % 3) * 0.35);
          const idx = Math.abs(gx * 7 + gz * 3);
          const mat = new THREE.MeshPhongMaterial({
            color: pal.walls[idx % pal.walls.length],
            map: winTex.map,
            emissive: 0xffcf7a,
            emissiveMap: winTex.emissiveMap,
            emissiveIntensity: 0.8,
          });
          this.nightMaterials.push(mat);
          const mesh = new THREE.Mesh(new THREE.BoxGeometry(w, h, d), mat);
          mesh.position.set(gx * 2.1, h / 2, gz * 2.1);
          cityGroup.add(mesh);

          if (h < 2.6) {
            const roof = new THREE.Mesh(
              new THREE.ConeGeometry(Math.max(w, d) * 0.78, 0.55, 4),
              new THREE.MeshLambertMaterial({ color: pal.roofs[idx % pal.roofs.length] })
            );
            roof.rotation.y = Math.PI / 4;
            roof.position.set(gx * 2.1, h + 0.27, gz * 2.1);
            cityGroup.add(roof);
          }
        }
      }
    }

    // -----------------------------------------------------------------------
    // 4. EXPERIENCE / DINING MODE: Real Solar Sky + Warm Floating Lanterns
    // -----------------------------------------------------------------------
    buildExperienceScene() {
      this.camera.position.set(0, 0, 12);
      this.camera.lookAt(0, 0, 0);
      this.addSkyAndStars();

      const orbs = [];
      const palette = [0xf2a93b, 0xffd18a, 0x5eead4, 0xf4a261];
      for (let i = 0; i < 42; i++) {
        const r = 0.16 + Math.random() * 0.42;
        const m = new THREE.Mesh(
          new THREE.SphereGeometry(r, 14, 14),
          new THREE.MeshBasicMaterial({ color: palette[i % palette.length], transparent: true, opacity: 0.24 + Math.random() * 0.24 })
        );
        m.position.set((Math.random() - 0.5) * 16, (Math.random() - 0.5) * 14, (Math.random() - 0.5) * 10 - 2);
        m.userData = { speed: 0.28 + Math.random() * 0.45, phase: Math.random() * Math.PI * 2, baseX: m.position.x };
        this.rootGroup.add(m);
        orbs.push(m);
      }

      this.onStatus('Dining / Experience · Floating lanterns & live solar sky');
      let t = 0;
      this.animFn = (dt) => {
        if (this.reducedMotion) return;
        t += dt;
        for (const m of orbs) {
          m.position.y += dt * m.userData.speed;
          m.position.x = m.userData.baseX + Math.sin(t * 0.7 + m.userData.phase) * 0.65;
          if (m.position.y > 8) m.position.y = -8;
        }
      };
    }

    // -----------------------------------------------------------------------
    // 5. IDLE / HOME MODE: 3D Brass & Teal Compass Rings + Real Solar Sky
    // -----------------------------------------------------------------------
    buildIdleScene() {
      this.camera.position.set(0, 0, 13);
      this.camera.lookAt(0, 0, 0);
      this.addSkyAndStars();

      const rings = new THREE.Group();
      [3.6, 5.1, 6.6].forEach((radius, idx) => {
        const geo = new THREE.TorusGeometry(radius, 0.045, 12, 72);
        const mat = new THREE.MeshPhongMaterial({
          color: idx === 1 ? 0xf2a93b : 0x5eead4,
          emissive: idx === 1 ? 0x6b430e : 0x0e4d4a,
          shininess: 60,
          transparent: true,
          opacity: 0.55,
        });
        const m = new THREE.Mesh(geo, mat);
        m.rotation.x = Math.PI / 2.6 + idx * 0.28;
        m.rotation.y = idx * 0.4;
        rings.add(m);
      });
      this.rootGroup.add(rings);

      this.onStatus('Home / Idle · 3D compass rings & live solar sky');
      this.animFn = (dt) => {
        if (this.reducedMotion) return;
        rings.rotation.z += dt * 0.08;
        rings.rotation.y += dt * 0.045;
      };
    }

    addStars(count, spread, minY) {
      const pts = [];
      const radiusMin = Math.max(48, spread || 50);
      for (let i = 0; i < count; i++) {
        // Place all stars on a distant sky sphere so none ever float in front of the globe
        const u = Math.random();
        const v = Math.random();
        const theta = u * 2 * Math.PI;
        const phi = Math.acos(2 * v - 1);
        const r = radiusMin + Math.random() * 26;
        const x = r * Math.sin(phi) * Math.cos(theta);
        const y = Math.abs(r * Math.cos(phi)) + (minY || 0) * 0.25;
        const z = r * Math.sin(phi) * Math.sin(theta);
        pts.push(x, minY ? y : r * Math.cos(phi), z);
      }
      const geo = new THREE.BufferGeometry();
      geo.setAttribute('position', new THREE.Float32BufferAttribute(pts, 3));
      const mat = new THREE.PointsMaterial({
        color: 0xe6f7fc,
        map: this.getGlowTexture(),
        size: 0.65,
        transparent: true,
        opacity: 0.85,
        depthWrite: false,
        blending: THREE.AdditiveBlending,
      });
      const points = new THREE.Points(geo, mat);
      this.rootGroup.add(points);
      return points;
    }

    start() {
      const tick = () => {
        if (document.hidden) {
          this.rafId = null;
          return;
        }
        const dt = Math.min(this.clock.getDelta(), 0.05);
        for (const wm of this.waterMaterials) {
          if (wm.uniforms && wm.uniforms.uTime) wm.uniforms.uTime.value += dt;
        }
        if (this.animFn) this.animFn(dt);
        this.renderer.render(this.scene, this.camera);
        this.rafId = requestAnimationFrame(tick);
      };
      this.rafId = requestAnimationFrame(tick);
    }
  }

  root.ItineraryBgScene = {
    create: (canvas, opts) => new ItineraryBgController(canvas, opts),
    DEFAULT_VISITED_ISO,
  };
})(window);
