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

  return {
    localDateParts,
    buildDateScopedFlightLink,
    tzOffsetMinutesAt,
    formatRelativeOffset,
    extractEventIdFromUrl,
    countUnreadNotices,
    buildEmbeddedMapUrl,
    formatStatusNoteForViewer
  };
});
