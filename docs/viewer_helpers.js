// Pure helpers for the family viewer (docs/index.html), testable in Node
// without a browser via tests/js/viewer_helpers.test.cjs.
//
// Loaded by docs/index.html as window.ItineraryViewerHelpers and by
// tests/js/viewer_helpers.test.cjs through module.exports.
(function (root, factory) {
  'use strict';
  const api = factory();
  if (typeof module === 'object' && module.exports) {
    module.exports = api;
  } else {
    root.ItineraryViewerHelpers = api;
  }
})(typeof self !== 'undefined' ? self : this, function () {
  'use strict';

  function localDateParts(isoString, timeZone) {
    if (!isoString) return null;
    const dt = new Date(isoString);
    if (Number.isNaN(dt.getTime())) return null;
    try {
      const fmt = new Intl.DateTimeFormat('en-US', {
        timeZone: timeZone || 'UTC',
        year: 'numeric',
        month: 'numeric',
        day: 'numeric'
      });
      const parts = Object.fromEntries(fmt.formatToParts(dt).map(p => [p.type, p.value]));
      if (parts.year && parts.month && parts.day) {
        return { year: parts.year, month: parts.month, day: parts.day };
      }
    } catch (_) {}
    return {
      year: String(dt.getUTCFullYear()),
      month: String(dt.getUTCMonth() + 1),
      day: String(dt.getUTCDate())
    };
  }

  // Build a date-scoped FlightStats URL for a flight with a 2-letter airline
  // code + flight number so recurring daily flights open the exact date.
  function buildDateScopedFlightLink(ev) {
    const trackingNum = (ev.tracking_number || '').trim();
    const combined = `${trackingNum} ${ev.provider || ''} ${ev.who || ''} ${ev.title || ''} ${ev.details || ''}`;
    const m = combined.match(/\b([A-Z]{2})\s?(\d{1,4})\b/);
    const depParts = localDateParts(ev.start_time, ev.timezone);
    if (m) {
      const carrier = m[1];
      const num = m[2];
      const display = `${carrier} ${num}`;
      if (depParts) {
        return {
          url: `https://www.flightstats.com/v2/flight-tracker/${encodeURIComponent(carrier)}/${encodeURIComponent(num)}?year=${encodeURIComponent(depParts.year)}&month=${encodeURIComponent(depParts.month)}&date=${encodeURIComponent(depParts.day)}`,
          label: `Track Flight ${display} Live ↗`
        };
      }
      return {
        url: `https://www.flightaware.com/live/flight/${encodeURIComponent(carrier + num)}`,
        label: `Track Flight ${display} Live ↗`
      };
    }
    const dateHint = depParts ? `${depParts.year}-${depParts.month}-${depParts.day}` : '';
    const query = `${ev.provider || ''} ${trackingNum} ${ev.title || ''} ${dateHint} flight status`.trim();
    return {
      url: `https://www.google.com/search?q=${encodeURIComponent(query)}`,
      label: 'Track Flight Status ↗'
    };
  }

  function tzOffsetMinutesAt(date, timeZone) {
    const fmt = new Intl.DateTimeFormat('en-US', {
      timeZone,
      year: 'numeric',
      month: '2-digit',
      day: '2-digit',
      hour: '2-digit',
      minute: '2-digit',
      second: '2-digit',
      hour12: false
    });
    const p = Object.fromEntries(fmt.formatToParts(date).map(x => [x.type, x.value]));
    const h = p.hour === '24' ? 0 : Number(p.hour);
    const asUtc = Date.UTC(
      Number(p.year),
      Number(p.month) - 1,
      Number(p.day),
      h,
      Number(p.minute),
      Number(p.second)
    );
    return Math.round((asUtc - date.getTime()) / 60000);
  }

  function formatRelativeOffset(now, travelerTz, viewerTz) {
    if (!travelerTz || !viewerTz) return '';
    try {
      const diffMins = tzOffsetMinutesAt(now, travelerTz) - tzOffsetMinutesAt(now, viewerTz);
      if (Math.abs(diffMins) < 15) return 'Same time as you';
      const hrs = Math.round((Math.abs(diffMins) / 60) * 10) / 10;
      const unit = hrs === 1 ? 'hr' : 'hrs';
      return diffMins > 0 ? `${hrs} ${unit} ahead of you` : `${hrs} ${unit} behind you`;
    } catch (_) {
      return '';
    }
  }

  function extractEventIdFromUrl(urlStr, origin) {
    try {
      const u = new URL(urlStr || '/', origin || 'https://itinerary.zachary-ernst.dev');
      const id = u.searchParams.get('event');
      return id && id.trim() ? id.trim() : null;
    } catch (_) {
      return null;
    }
  }

  function countUnreadNotices(notices, readIds) {
    if (!Array.isArray(notices)) return 0;
    const read = readIds instanceof Set ? readIds : new Set(Array.isArray(readIds) ? readIds : []);
    return notices.filter(n => n && n.id && !read.has(n.id)).length;
  }

  // Build a zero-API-key Google Maps embed URL for the Right Now card:
  // uses live coordinates (e.g. in-flight aircraft lat/lon) when available,
  // otherwise falls back to the event's street address / venue / city.
  function buildEmbeddedMapUrl(ev, liveCoords) {
    if (
      liveCoords &&
      typeof liveCoords.lat === 'number' &&
      typeof liveCoords.lon === 'number' &&
      Number.isFinite(liveCoords.lat) &&
      Number.isFinite(liveCoords.lon)
    ) {
      const q = `${liveCoords.lat.toFixed(4)},${liveCoords.lon.toFixed(4)}`;
      return `https://maps.google.com/maps?q=${encodeURIComponent(q)}&z=7&output=embed`;
    }
    if (!ev) return null;
    const raw = (ev.address || '').trim() || [ev.location_name, ev.city].filter(Boolean).join(', ').trim();
    if (!raw) return null;
    const isTransport = ['flight', 'train', 'car', 'transit'].includes((ev.event_type || '').toLowerCase());
    const zoom = isTransport ? 11 : 14;
    return `https://maps.google.com/maps?q=${encodeURIComponent(raw)}&z=${zoom}&output=embed`;
  }

  // Convert any legacy saved UTC timestamps in status_note (e.g.
  // "Arrived / checked in (17:20 UTC)") into the event's local timezone (or
  // America/New_York fallback) so end users never see raw UTC.
  function formatStatusNoteForViewer(note, ev) {
    if (!note) return '';
    let out = String(note).replace(/^Arrived\s*\/\s*checked in\b/i, 'Arrived');
    const tz = (ev && (ev.end_timezone || ev.timezone)) || 'America/New_York';
    const refIso = (ev && (ev.end_time || ev.start_time)) || new Date().toISOString();
    const refDate = new Date(refIso);
    if (Number.isNaN(refDate.getTime())) return out;
    out = out.replace(/\b(\d{1,2}):(\d{2})\s*UTC\b/g, (_m, hh, mm) => {
      const dt = new Date(
        Date.UTC(
          refDate.getUTCFullYear(),
          refDate.getUTCMonth(),
          refDate.getUTCDate(),
          Number(hh),
          Number(mm),
          0
        )
      );
      try {
        return new Intl.DateTimeFormat('en-US', {
          timeZone: tz,
          hour: 'numeric',
          minute: '2-digit',
          timeZoneName: 'short'
        }).format(dt);
      } catch (_) {
        return new Intl.DateTimeFormat('en-US', {
          timeZone: 'America/New_York',
          hour: 'numeric',
          minute: '2-digit',
          timeZoneName: 'short'
        }).format(dt);
      }
    });
    return out;
  }

  const AIRPORT_COORDS = {
    JFK: { lat: 40.6413, lon: -73.7781, label: 'NYC (JFK)' },
    LGA: { lat: 40.7769, lon: -73.8740, label: 'NYC (LGA)' },
    EWR: { lat: 40.6895, lon: -74.1745, label: 'Newark (EWR)' },
    CHS: { lat: 32.8986, lon: -80.0405, label: 'Charleston (CHS)' },
    FCO: { lat: 41.8003, lon: 12.2389, label: 'Rome (FCO)' },
    RIX: { lat: 56.9236, lon: 23.9711, label: 'Riga (RIX)' },
    AMS: { lat: 52.3105, lon: 4.7683, label: 'Amsterdam (AMS)' },
    WAW: { lat: 52.1657, lon: 20.9671, label: 'Warsaw (WAW)' },
    TLL: { lat: 59.4133, lon: 24.8328, label: 'Tallinn (TLL)' },
    KIX: { lat: 34.4347, lon: 135.2441, label: 'Osaka/Kyoto (KIX)' },
    HND: { lat: 35.5494, lon: 139.7798, label: 'Tokyo (HND)' },
    NRT: { lat: 35.7720, lon: 140.3929, label: 'Tokyo (NRT)' },
    DCA: { lat: 38.8512, lon: -77.0402, label: 'Washington (DCA)' },
    IAD: { lat: 38.9531, lon: -77.4565, label: 'Washington (IAD)' },
    BOS: { lat: 42.3656, lon: -71.0096, label: 'Boston (BOS)' },
    ORD: { lat: 41.9742, lon: -87.9073, label: 'Chicago (ORD)' },
    ATL: { lat: 33.6407, lon: -84.4277, label: 'Atlanta (ATL)' },
    MIA: { lat: 25.7959, lon: -80.2870, label: 'Miami (MIA)' },
    LAX: { lat: 33.9416, lon: -118.4085, label: 'Los Angeles (LAX)' },
    SFO: { lat: 37.6213, lon: -122.3790, label: 'San Francisco (SFO)' },
    LHR: { lat: 51.4700, lon: -0.4543, label: 'London (LHR)' },
    CDG: { lat: 49.0097, lon: 2.5479, label: 'Paris (CDG)' },
    FRA: { lat: 50.0379, lon: 8.5622, label: 'Frankfurt (FRA)' },
    MUC: { lat: 48.3537, lon: 11.7750, label: 'Munich (MUC)' },
    DUB: { lat: 53.4264, lon: -6.2499, label: 'Dublin (DUB)' },
    ZRH: { lat: 47.4647, lon: 8.5492, label: 'Zurich (ZRH)' },
    VIE: { lat: 48.1103, lon: 16.5697, label: 'Vienna (VIE)' },
    CPH: { lat: 55.6180, lon: 12.6508, label: 'Copenhagen (CPH)' },
    ARN: { lat: 59.6519, lon: 17.9186, label: 'Stockholm (ARN)' },
    HEL: { lat: 60.3172, lon: 24.9633, label: 'Helsinki (HEL)' },
    LIS: { lat: 38.7756, lon: -9.1354, label: 'Lisbon (LIS)' },
    MAD: { lat: 40.4983, lon: -3.5676, label: 'Madrid (MAD)' },
    BCN: { lat: 41.2974, lon: 2.0833, label: 'Barcelona (BCN)' }
  };

  function lookupAirportCoords(code) {
    if (!code) return null;
    return AIRPORT_COORDS[String(code).trim().toUpperCase()] || null;
  }

  function haversineKm(lat1, lon1, lat2, lon2) {
    const toRad = d => (d * Math.PI) / 180;
    const dLat = toRad(lat2 - lat1);
    const dLon = toRad(lon2 - lon1);
    const a =
      Math.sin(dLat / 2) * Math.sin(dLat / 2) +
      Math.cos(toRad(lat1)) * Math.cos(toRad(lat2)) * Math.sin(dLon / 2) * Math.sin(dLon / 2);
    return 6371 * 2 * Math.atan2(Math.sqrt(a), Math.sqrt(Math.max(0, 1 - a)));
  }

  // Compute the aircraft's live position and progress from FlightAware telemetry,
  // smoothly drifting forward from the latest ADS-B ping toward the destination
  // using live ETA so the 3D globe and map never lag behind the real flight.
  function computeLiveFlightPosition(from, to, ev, liveSnap, nowMs) {
    const now = Number.isFinite(nowMs) ? nowMs : Date.now();
    const schedStartMs = ev && ev.start_time ? Date.parse(ev.start_time) : NaN;
    const schedEndMs = ev && ev.end_time ? Date.parse(ev.end_time) : NaN;
    const actualDepMs = liveSnap && liveSnap.actual_departure ? Date.parse(liveSnap.actual_departure) : NaN;
    const estArrMs = liveSnap && (liveSnap.actual_arrival || liveSnap.estimated_arrival)
      ? Date.parse(liveSnap.actual_arrival || liveSnap.estimated_arrival)
      : NaN;
    const startMs = Number.isFinite(actualDepMs) ? actualDepMs : schedStartMs;
    const endMs = Number.isFinite(estArrMs) ? estArrMs : schedEndMs;

    let schedProgress = 0.45;
    if (Number.isFinite(startMs) && Number.isFinite(endMs) && endMs > startMs) {
      schedProgress = Math.max(0.02, Math.min(0.98, (now - startMs) / (endMs - startMs)));
    }

    const trackPoints = liveSnap && Array.isArray(liveSnap.track_points)
      ? liveSnap.track_points.filter(p => p && Number.isFinite(p.lat) && Number.isFinite(p.lon))
      : [];

    if (liveSnap && Number.isFinite(liveSnap.latitude) && Number.isFinite(liveSnap.longitude)) {
      let curLat = liveSnap.latitude;
      let curLon = liveSnap.longitude;
      const status = String(liveSnap.status || '').toLowerCase();
      const posMs = Date.parse(liveSnap.position_timestamp || liveSnap.fetched_at || '');
      const ageMs = Number.isFinite(posMs) ? Math.max(0, now - posMs) : 0;

      // Gently drift forward toward destination between 2-min tracker polls (never overshoot, cap at 25 min stale).
      if (status !== 'landed' && status !== 'arrived' && ageMs > 0 && ageMs <= 25 * 60000 && Number.isFinite(endMs) && Number.isFinite(posMs) && endMs > posMs && to) {
        const driftFrac = Math.max(0, Math.min(0.85, (now - posMs) / (endMs - posMs)));
        curLat = curLat + (to.lat - curLat) * driftFrac;
        curLon = curLon + (to.lon - curLon) * driftFrac;
      }

      let progress = schedProgress;
      if (from && to) {
        const totalKm = haversineKm(from.lat, from.lon, to.lat, to.lon);
        const remKm = haversineKm(curLat, curLon, to.lat, to.lon);
        if (totalKm > 10) {
          progress = Math.max(0.02, Math.min(0.98, 1 - remKm / totalKm));
        }
      }
      if (Number.isFinite(liveSnap.progress_percent)) {
        const pct = Math.max(0.02, Math.min(0.98, liveSnap.progress_percent / 100));
        // If live distance calculation is available, prefer the further-along of live-coords vs drifted progress_percent.
        progress = Math.max(progress, pct);
      }

      return {
        source: 'live_coords',
        progress,
        liveLat: curLat,
        liveLon: curLon,
        heading: Number.isFinite(liveSnap.heading) ? liveSnap.heading : null,
        trackPoints,
        etaMs: Number.isFinite(endMs) ? endMs : null,
      };
    }

    if (liveSnap && (Number.isFinite(liveSnap.progress_percent) || Number.isFinite(estArrMs) || Number.isFinite(actualDepMs))) {
      const pct = Number.isFinite(liveSnap.progress_percent)
        ? Math.max(0.02, Math.min(0.98, liveSnap.progress_percent / 100))
        : schedProgress;
      const progress = Number.isFinite(estArrMs) ? Math.max(pct, schedProgress) : pct;
      return {
        source: 'live_eta',
        progress,
        liveLat: null,
        liveLon: null,
        heading: null,
        trackPoints,
        etaMs: Number.isFinite(endMs) ? endMs : null,
      };
    }

    return {
      source: 'schedule',
      progress: schedProgress,
      liveLat: null,
      liveLon: null,
      heading: null,
      trackPoints: [],
      etaMs: Number.isFinite(schedEndMs) ? schedEndMs : null,
    };
  }

  // Format a human-readable early / on-time / delayed status badge from a LiveFlightSnapshot.
  function formatLiveFlightTimingBadge(liveSnap) {
    if (!liveSnap) return '';
    const status = String(liveSnap.status || '').toLowerCase();
    const statusLabel = status === 'en_route'
      ? 'En Route'
      : status === 'landed' || status === 'arrived'
        ? 'Landed'
        : status === 'diverted'
          ? (liveSnap.diverted_to ? `Diverted to ${liveSnap.diverted_to}` : 'Diverted')
          : status === 'canceled' || status === 'cancelled'
            ? 'Canceled'
            : 'Scheduled';
    if (Number.isFinite(liveSnap.arrival_delay_secs)) {
      const mins = Math.round(liveSnap.arrival_delay_secs / 60);
      if (mins <= -3) return `${statusLabel} · ${Math.abs(mins)} min early`;
      if (mins >= 3) return `${statusLabel} · ${mins} min delayed`;
      return `${statusLabel} · On time`;
    }
    return statusLabel;
  }

  // Map the active itinerary event to the Three.js 3D background mode & parameters.
  function resolveBackgroundModeForEvent(activeEvent, nowMs, homeConfig, liveFlightSnap) {
    const home = homeConfig || { lat: 40.7128, lon: -74.006, label: 'NYC' };
    if (!activeEvent) {
      return { mode: 'idle', lat: home.lat, lon: home.lon, label: home.label };
    }
    const kind = String(activeEvent.event_type || '').toLowerCase();
    const title = String(activeEvent.title || '');

    if (kind === 'flight') {
      const m = title.match(/\b([A-Z]{3})\s*(?:->|→|to|-)\s*([A-Z]{3})\b/i);
      const from = (m && lookupAirportCoords(m[1])) || home;
      const to = (m && lookupAirportCoords(m[2])) || { lat: 41.8003, lon: 12.2389, label: 'Destination' };
      const livePos = computeLiveFlightPosition(from, to, activeEvent, liveFlightSnap, nowMs);
      return {
        mode: 'flight',
        from,
        to,
        progress: livePos.progress,
        lockProgress: true,
        liveTelemetry: livePos,
      };
    }

    if (kind === 'train' || kind === 'rail' || kind === 'transit' || kind === 'bus' || kind === 'car' || kind === 'drive' || kind === 'ferry') {
      const vehicle = (kind === 'train' || kind === 'rail' || kind === 'transit') ? 'train' : 'road';
      const routeMatch = title.match(/([^→>-]+?)\s*(?:->|→|\bto\b)\s*([^(\n]+?)(?:\s*\(|$)/i);
      const rawFrom = routeMatch ? routeMatch[1].replace(/^[^:·]+[:·]\s*/, '') : '';
      const fromQuery = String(activeEvent.origin || rawFrom || '').trim();
      const toQuery = String(activeEvent.destination || (routeMatch ? routeMatch[2] : '') || activeEvent.city || activeEvent.location_name || activeEvent.location || '').trim();
      const sMs = activeEvent.start_time ? Date.parse(activeEvent.start_time) : NaN;
      const eMs = activeEvent.end_time ? Date.parse(activeEvent.end_time) : NaN;
      let progress = 0.42;
      if (Number.isFinite(sMs) && Number.isFinite(eMs) && eMs > sMs) {
        progress = Math.max(0.02, Math.min(0.98, ((nowMs || Date.now()) - sMs) / (eMs - sMs)));
      }
      return {
        mode: 'transit',
        vehicle,
        fromQuery,
        toQuery,
        progress,
        endMs: Number.isFinite(eMs) ? eMs : null,
        locationQuery: activeEvent.city || activeEvent.location_name || activeEvent.location || toQuery || '',
      };
    }

    const addr = String(activeEvent.address || '').trim();
    const locName = String(activeEvent.location_name || activeEvent.location || '').trim();
    const city = String(activeEvent.city || '').trim();
    const locationQueries = [];
    // 1. Clean street address alone (never concatenate personal house/host names onto it!)
    if (addr) locationQueries.push(addr);
    // 2. Venue/hotel name + city (for named landmarks without a street address)
    if (locName && city && !locName.toLowerCase().includes(city.toLowerCase())) {
      locationQueries.push(`${locName}, ${city}`);
    } else if (locName) {
      locationQueries.push(locName);
    }
    // 3. City alone (guaranteed fallback if a brand-new subdivision street isn't indexed yet)
    if (city && !locationQueries.includes(city)) locationQueries.push(city);
    // Also extract "City, ST" from address if city field was empty
    if (!city && addr) {
      const parts = addr.split(',').map(s => s.trim()).filter(Boolean);
      if (parts.length >= 2) {
        const tail = parts.slice(-2).join(', ');
        if (!locationQueries.includes(tail)) locationQueries.push(tail);
      }
    }

    const locQuery = locationQueries[0] || '';
    const label = city || locName || activeEvent.title || home.label;

    if (kind === 'accommodation' || kind === 'lodging' || kind === 'stay' || kind === 'hotel') {
      return { mode: 'lodging', locationQuery: locQuery, locationQueries, label };
    }
    return { mode: 'experience', locationQuery: locQuery, locationQueries, label };
  }

  // Anchors route interpolation to the most recent GPS ping (p_ping at t_ping)
  // and continues smoothly drifting forward toward the scheduled arrival (t_end).
  function computeAnchoredTransitProgress(pingProgress, pingMs, nowMs, endMs, fallbackProgress) {
    if (!Number.isFinite(pingProgress)) {
      return Number.isFinite(fallbackProgress) ? Math.max(0.02, Math.min(0.98, fallbackProgress)) : 0.42;
    }
    const base = Math.max(0.02, Math.min(0.98, pingProgress));
    if (Number.isFinite(pingMs) && Number.isFinite(endMs) && endMs > pingMs) {
      const now = Number.isFinite(nowMs) ? nowMs : Date.now();
      const frac = Math.max(0, Math.min(1, (now - pingMs) / (endMs - pingMs)));
      return Math.max(0.02, Math.min(0.98, base + (1 - base) * frac));
    }
    return base;
  }

  // Paginate & filter notifications for the fixed-size scrollable Notification Center
  // (filter: 'all' | 'unread', page size default 10, with "Show more" increments).
  function paginateNotifications(items, readSet, filter, limit) {
    const list = Array.isArray(items) ? items : [];
    const read = readSet instanceof Set ? readSet : new Set(Array.isArray(readSet) ? readSet : []);
    const unreadCount = countUnreadNotices(list, read);
    const filtered = filter === 'unread'
      ? list.filter(n => n && n.id && !read.has(n.id))
      : list;
    const cap = Math.max(1, Number(limit) || 10);
    const visible = filtered.slice(0, cap);
    const remaining = Math.max(0, filtered.length - visible.length);
    return {
      visible,
      total: filtered.length,
      unreadCount,
      hasMore: remaining > 0,
      remaining
    };
  }

  const CHECKIN_ARRIVAL_WINDOW_MS = 18 * 3600000;
  const CHECKOUT_DEPARTURE_WINDOW_MS = 12 * 3600000;
  const CHECKOUT_GUARD_WINDOW_MS = 6 * 3600000;

  function isTransportEvent(ev) {
    const t = ((ev && ev.event_type) || '').toLowerCase();
    return t === 'flight' || t === 'train' || t === 'car' || t === 'transit';
  }

  function eventEndMs(ev) {
    const start = Date.parse(ev.start_time);
    const baseEnd = ev.end_time ? Date.parse(ev.end_time) : (start + 7200000);
    if (ev.check_in_eta) {
      const eta = Date.parse(ev.check_in_eta);
      if (Number.isFinite(eta) && eta > baseEnd) return eta;
    }
    return baseEnd;
  }

  /**
   * Effective `{ start, end }` window for `ev` evaluated across `allEvents`
   * (including events from other trips!). Mirrors `effective_window` in
   * `src/frontend/timeline_rows.rs`.
   */
  function effectiveWindow(ev, allEvents) {
    const start = Date.parse(ev.start_time);
    const end = eventEndMs(ev);
    if (((ev && ev.event_type) || '').toLowerCase() !== 'accommodation') {
      return { start, end };
    }
    const ctx = Array.isArray(allEvents) ? allEvents : [];
    let effStart = start;
    for (const other of ctx) {
      if (!other || other.id === ev.id || !isTransportEvent(other) || !other.start_time) continue;
      const ts = Date.parse(other.start_time);
      const te = eventEndMs(other);
      if (te > effStart && te < end && (te - start) <= CHECKIN_ARRIVAL_WINDOW_MS && ts < (end - CHECKOUT_GUARD_WINDOW_MS)) {
        effStart = te;
      }
    }
    let effEnd = end;
    for (const other of ctx) {
      if (!other || other.id === ev.id || !isTransportEvent(other) || !other.start_time) continue;
      const ts = Date.parse(other.start_time);
      if (ts > effStart && ts < effEnd && (end - ts) <= CHECKOUT_DEPARTURE_WINDOW_MS) {
        effEnd = ts;
      }
    }
    return { start: effStart, end: effEnd };
  }

  /**
   * Every event in `events` active at `nowMs`, using `allEvents` (all trips)
   * to compute effective stay windows so a destination Airbnb never activates
   * before an inbound flight/train/bus lands — even across trips!
   */
  function ongoingStack(events, nowMs, allEvents) {
    const ctx = Array.isArray(allEvents) && allEvents.length ? allEvents : events;
    return (events || [])
      .map(e => ({ e, w: effectiveWindow(e, ctx) }))
      .filter(({ w }) => w.start <= nowMs && nowMs <= w.end)
      .sort((a, b) =>
        (Number(isTransportEvent(b.e)) - Number(isTransportEvent(a.e))) ||
        (b.w.start - a.w.start) ||
        (a.w.end - b.w.end) ||
        String(a.e.id).localeCompare(String(b.e.id)))
      .map(({ e }) => e);
  }

  /**
   * Extract a 64-hex-char capability share token from a `/trip/<token>` path.
   * Returns `null` for `/` or any malformed path.
   */
  function extractShareTokenFromPath(pathname) {
    if (!pathname || typeof pathname !== 'string') return null;
    const m = pathname.match(/^\/trip\/([0-9a-fA-F]{64})\/?$/);
    return m ? m[1] : null;
  }

  return {
    localDateParts,
    buildDateScopedFlightLink,
    tzOffsetMinutesAt,
    formatRelativeOffset,
    extractEventIdFromUrl,
    extractShareTokenFromPath,
    effectiveWindow,
    ongoingStack,
    countUnreadNotices,
    paginateNotifications,
    buildEmbeddedMapUrl,
    formatStatusNoteForViewer,
    lookupAirportCoords,
    computeLiveFlightPosition,
    formatLiveFlightTimingBadge,
    resolveBackgroundModeForEvent,
    computeAnchoredTransitProgress
  };
});
