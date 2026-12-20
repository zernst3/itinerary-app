// "Add to calendar" for one itinerary event, built entirely in the browser.
//
// The family viewer decrypts the trip client-side, so the calendar file is
// made here from the event the viewer already sees: no extra sign-in, no
// server round trip, and nothing the viewer could not already read.
//
// - buildIcs(ev, opts): an RFC 5545 VCALENDAR with one VEVENT (Apple
//   Calendar, Outlook, most phone calendars).
// - googleCalendarUrl(ev, opts): a Google Calendar "add event" template link.
// - icsFilename(ev): a safe download name.
//
// Timed events are written as exact UTC instants (…Z), which every calendar
// converts to the viewer's own zone; the event's local start/end time and
// IANA zone are spelled out in the description. Events that run from local
// midnight to local midnight in their own zone (and are not transport)
// become all-day dates.
//
// Loaded by docs/index.html as window.ItineraryCalendar and by
// tests/js/calendar.test.cjs through module.exports.
(function (root, factory) {
  'use strict';
  const api = factory();
  if (typeof module === 'object' && module.exports) {
    module.exports = api;
  } else {
    root.ItineraryCalendar = api;
  }
})(typeof self !== 'undefined' ? self : this, function () {
  'use strict';

  const PRODID = '-//Cantus Works//Itinerary App//EN';
  const UID_DOMAIN = 'itinerary-app';
  const TRANSPORT_TYPES = ['flight', 'train', 'car', 'transit'];
  // Google's template link travels in a URL; keep it well under the limits
  // browsers and Google impose.
  const GOOGLE_DETAILS_MAX = 1500;

  function trimStr(v) {
    return String(v == null ? '' : v).trim();
  }

  function parseMs(iso) {
    if (!iso) return NaN;
    return Date.parse(iso);
  }

  function pad(n, width) {
    return String(n).padStart(width || 2, '0');
  }

  // RFC 5545 §3.3.11 TEXT escaping: backslash first, then ; , and newlines.
  function escapeText(value) {
    return String(value == null ? '' : value)
      .replace(/\\/g, '\\\\')
      .replace(/;/g, '\\;')
      .replace(/,/g, '\\,')
      .replace(/\r\n|\r|\n/g, '\\n');
  }

  function utf8Length(str) {
    let n = 0;
    for (const ch of str) {
      const cp = ch.codePointAt(0);
      n += cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
    }
    return n;
  }

  // RFC 5545 §3.1: lines longer than 75 octets are split with CRLF + space,
  // never inside a multi-byte UTF-8 character.
  function foldLine(line) {
    const parts = [];
    let current = '';
    let currentBytes = 0;
    let limit = 75;
    for (const ch of line) {
      const len = utf8Length(ch);
      if (currentBytes + len > limit) {
        parts.push(current);
        current = '';
        currentBytes = 0;
        limit = 74; // continuation lines start with one space
      }
      current += ch;
      currentBytes += len;
    }
    parts.push(current);
    return parts.join('\r\n ');
  }

  function utcStamp(ms) {
    const d = new Date(ms);
    return (
      d.getUTCFullYear() +
      pad(d.getUTCMonth() + 1) +
      pad(d.getUTCDate()) +
      'T' +
      pad(d.getUTCHours()) +
      pad(d.getUTCMinutes()) +
      pad(d.getUTCSeconds()) +
      'Z'
    );
  }

  // Wall-clock parts of an instant in an IANA zone, or null if the zone is
  // unknown to this browser.
  function localParts(ms, tz) {
    if (!tz) return null;
    try {
      const fmt = new Intl.DateTimeFormat('en-US', {
        timeZone: tz,
        hourCycle: 'h23',
        year: 'numeric',
        month: '2-digit',
        day: '2-digit',
        hour: '2-digit',
        minute: '2-digit',
        second: '2-digit',
      });
      const out = {};
      for (const p of fmt.formatToParts(new Date(ms))) {
        if (p.type !== 'literal') out[p.type] = Number(p.value);
      }
      if (out.hour === 24) out.hour = 0;
      return out;
    } catch (_) {
      return null;
    }
  }

  function dateValue(parts) {
    return pad(parts.year, 4) + pad(parts.month) + pad(parts.day);
  }

  function addDays(parts, days) {
    const d = new Date(Date.UTC(parts.year, parts.month - 1, parts.day + days));
    return { year: d.getUTCFullYear(), month: d.getUTCMonth() + 1, day: d.getUTCDate() };
  }

  function isMidnight(parts) {
    return Boolean(parts) && parts.hour === 0 && parts.minute === 0 && parts.second === 0;
  }

  function startTz(ev) {
    return trimStr(ev.timezone);
  }

  function endTz(ev) {
    return trimStr(ev.end_timezone) || trimStr(ev.timezone);
  }

  // The end instant, or NaN when missing or not after the start.
  function validEndMs(ev) {
    const start = parseMs(ev.start_time);
    const end = parseMs(ev.end_time);
    if (Number.isNaN(end) || Number.isNaN(start) || end <= start) return NaN;
    return end;
  }

  function isTransport(ev) {
    return TRANSPORT_TYPES.includes(trimStr(ev.event_type).toLowerCase());
  }

  // All-day: not transport, has a known zone, starts at local midnight, and
  // either has no end or also ends at a local midnight.
  function isAllDay(ev) {
    if (!ev || isTransport(ev)) return false;
    const start = parseMs(ev.start_time);
    if (Number.isNaN(start)) return false;
    if (!isMidnight(localParts(start, startTz(ev)))) return false;
    if (ev.end_time) {
      const end = validEndMs(ev);
      if (Number.isNaN(end)) return false;
      return isMidnight(localParts(end, endTz(ev)));
    }
    return true;
  }

  // { allDay, start, end } where start/end are iCalendar/Google date values;
  // end is null for a timed event with no (valid) end.
  function eventDates(ev) {
    const start = parseMs(ev.start_time);
    if (Number.isNaN(start)) return null;
    if (isAllDay(ev)) {
      const s = localParts(start, startTz(ev));
      const end = validEndMs(ev);
      const e = Number.isNaN(end) ? addDays(s, 1) : localParts(end, endTz(ev));
      return { allDay: true, start: dateValue(s), end: dateValue(e) };
    }
    const end = validEndMs(ev);
    return { allDay: false, start: utcStamp(start), end: Number.isNaN(end) ? null : utcStamp(end) };
  }

  function localLabel(iso, tz) {
    const ms = parseMs(iso);
    if (Number.isNaN(ms)) return '';
    const p = localParts(ms, tz);
    if (!p) {
      const u = new Date(ms);
      return `${u.getUTCFullYear()}-${pad(u.getUTCMonth() + 1)}-${pad(u.getUTCDate())} ${pad(u.getUTCHours())}:${pad(u.getUTCMinutes())} (UTC)`;
    }
    return `${pad(p.year, 4)}-${pad(p.month)}-${pad(p.day)} ${pad(p.hour)}:${pad(p.minute)} (${tz})`;
  }

  function locationText(ev) {
    const address = trimStr(ev.address);
    if (address) return address;
    const place = trimStr(ev.location_name);
    const city = trimStr(ev.city);
    if (place && city && !place.toLowerCase().includes(city.toLowerCase())) return `${place}, ${city}`;
    return place || city;
  }

  function summaryText(ev, opts) {
    const title = trimStr(ev.title) || 'Itinerary event';
    const traveler = trimStr(opts && opts.travelerName);
    return traveler ? `${traveler}: ${title}` : title;
  }

  // Plain-text description. booking_ref is deliberately never included.
  function descriptionText(ev) {
    const out = [];
    const note = trimStr(ev.status_note);
    if (note) out.push(`Status: ${note}`);
    const dates = eventDates(ev);
    if (dates && !dates.allDay) {
      const tz = startTz(ev);
      out.push(`Starts: ${localLabel(ev.start_time, tz)}`);
      if (!Number.isNaN(validEndMs(ev))) out.push(`Ends: ${localLabel(ev.end_time, endTz(ev))}`);
    }
    const fields = [
      ['Where', trimStr(ev.location_name)],
      ['Address', trimStr(ev.address)],
      ['Provider', trimStr(ev.provider)],
      ['With', trimStr(ev.who)],
      ['Tracking #', trimStr(ev.tracking_number)],
      ['Live status', trimStr(ev.tracking_url)],
    ];
    for (const [label, value] of fields) {
      if (value) out.push(`${label}: ${value}`);
    }
    const details = trimStr(ev.details);
    if (details) out.push('', details);
    return out.join('\n');
  }

  function uidFor(ev) {
    const safe = trimStr(ev.id).replace(/[^A-Za-z0-9._-]/g, '-') || 'event';
    return `${safe}@${UID_DOMAIN}`;
  }

  function buildIcs(ev, opts) {
    if (!ev) return null;
    const dates = eventDates(ev);
    if (!dates) return null;
    const now = opts && opts.now instanceof Date ? opts.now : new Date();
    const props = [
      'BEGIN:VCALENDAR',
      'VERSION:2.0',
      `PRODID:${PRODID}`,
      'CALSCALE:GREGORIAN',
      'METHOD:PUBLISH',
      'BEGIN:VEVENT',
      `UID:${uidFor(ev)}`,
      `DTSTAMP:${utcStamp(now.getTime())}`,
    ];
    if (dates.allDay) {
      props.push(`DTSTART;VALUE=DATE:${dates.start}`, `DTEND;VALUE=DATE:${dates.end}`);
    } else {
      props.push(`DTSTART:${dates.start}`);
      if (dates.end) props.push(`DTEND:${dates.end}`);
    }
    props.push(`SUMMARY:${escapeText(summaryText(ev, opts))}`);
    const loc = locationText(ev);
    if (loc) props.push(`LOCATION:${escapeText(loc)}`);
    const desc = descriptionText(ev);
    if (desc) props.push(`DESCRIPTION:${escapeText(desc)}`);
    // Someone else's travel should not mark the viewer as busy.
    props.push('TRANSP:TRANSPARENT', 'STATUS:CONFIRMED', 'END:VEVENT', 'END:VCALENDAR');
    return props.map(foldLine).join('\r\n') + '\r\n';
  }

  function googleCalendarUrl(ev, opts) {
    if (!ev) return null;
    const dates = eventDates(ev);
    if (!dates) return null;
    const end = dates.end || dates.start;
    let details = descriptionText(ev);
    if (details.length > GOOGLE_DETAILS_MAX) details = details.slice(0, GOOGLE_DETAILS_MAX - 1) + '…';
    // dates values are [0-9TZ] only, so the start/end separator stays a
    // literal slash, the form Google's own links use.
    const query = [
      'action=TEMPLATE',
      'text=' + encodeURIComponent(summaryText(ev, opts)),
      'dates=' + dates.start + '/' + end,
    ];
    if (details) query.push('details=' + encodeURIComponent(details));
    const loc = locationText(ev);
    if (loc) query.push('location=' + encodeURIComponent(loc));
    return 'https://calendar.google.com/calendar/render?' + query.join('&');
  }

  // Single-event add link for Outlook.com / Live.com / Hotmail web calendars.
  function outlookCalendarUrl(ev, opts) {
    if (!ev) return null;
    const startMs = parseMs(ev.start_time);
    if (Number.isNaN(startMs)) return null;
    const rawEndMs = parseMs(ev.end_time);
    const endMs = !Number.isNaN(rawEndMs) && rawEndMs > startMs ? rawEndMs : startMs + 3600000;
    let body = descriptionText(ev);
    if (body.length > GOOGLE_DETAILS_MAX) body = body.slice(0, GOOGLE_DETAILS_MAX - 1) + '…';
    const params = [
      'path=/calendar/action/compose',
      'rru=addevent',
      'subject=' + encodeURIComponent(summaryText(ev, opts)),
      'startdt=' + encodeURIComponent(new Date(startMs).toISOString()),
      'enddt=' + encodeURIComponent(new Date(endMs).toISOString()),
    ];
    const loc = locationText(ev);
    if (loc) params.push('location=' + encodeURIComponent(loc));
    if (body) params.push('body=' + encodeURIComponent(body));
    return 'https://outlook.live.com/calendar/0/deeplink/compose?' + params.join('&');
  }

  // Subscription URLs for live auto-updating calendar feeds across Apple,
  // Google, and Outlook/Live.com.
  function calendarSubscribeLinks(origin, token, travelerName) {
    const cleanToken = trimStr(token);
    if (!origin || !cleanToken) return null;
    const httpsUrl = `${origin.replace(/\/+$/, '')}/api/calendar/${encodeURIComponent(cleanToken)}.ics`;
    const webcalUrl = httpsUrl.replace(/^https?:\/\//i, 'webcal://');
    const name = `${trimStr(travelerName) || 'Zach'}'s Travel Itinerary`;
    return {
      httpsUrl,
      webcalUrl,
      googleUrl: `https://calendar.google.com/calendar/r?cid=${encodeURIComponent(webcalUrl)}`,
      outlookUrl: `https://outlook.live.com/calendar/0/addfromweb?url=${encodeURIComponent(httpsUrl)}&name=${encodeURIComponent(name)}`,
    };
  }

  function icsFilename(ev) {
    const slug = trimStr(ev && ev.title)
      .toLowerCase()
      .normalize('NFKD')
      .replace(/[̀-ͯ]/g, '')
      .replace(/[^a-z0-9]+/g, '-')
      .replace(/^-+|-+$/g, '')
      .slice(0, 60)
      .replace(/-+$/g, '');
    const ms = parseMs(ev && ev.start_time);
    let date = '';
    if (!Number.isNaN(ms)) {
      const p = localParts(ms, startTz(ev)) || localParts(ms, 'UTC');
      if (p) date = `${pad(p.year, 4)}-${pad(p.month)}-${pad(p.day)}`;
    }
    return [slug || 'event', date].filter(Boolean).join('-') + '.ics';
  }

  return {
    buildIcs,
    googleCalendarUrl,
    outlookCalendarUrl,
    calendarSubscribeLinks,
    icsFilename,
    isAllDay,
    escapeText,
    foldLine,
  };
});
