// Tests for docs/calendar.js — the family viewer's per-event "Add to calendar"
// builder (RFC 5545 .ics + Google Calendar template link).
//
// Run with: node --test tests/js/
// (also step 5 of ./scripts/gate.sh)
//
// Fixtures use invented places only; never real personal addresses.
'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');

const cal = require(path.join(__dirname, '..', '..', 'docs', 'calendar.js'));

const NOW = new Date('2026-06-01T12:00:00Z');

function baseEvent(overrides) {
  return {
    id: 'evt-123',
    trip_id: 'trip-1',
    title: 'Dinner at Example Bistro',
    event_type: 'dining',
    start_time: '2026-07-04T22:00:00Z',
    end_time: '2026-07-05T00:00:00Z',
    timezone: 'America/New_York',
    end_timezone: '',
    location_name: 'Example Bistro',
    address: '1 Example Street, Sampletown',
    city: 'Sampletown',
    provider: '',
    who: '',
    booking_ref: '',
    tracking_number: '',
    tracking_url: '',
    details: '',
    status: 'scheduled',
    status_note: '',
    ...overrides,
  };
}

// Undo RFC 5545 line folding (CRLF followed by one space or tab).
function unfold(ics) {
  return ics.replace(/\r\n[ \t]/g, '');
}

function lines(ics) {
  return unfold(ics).split('\r\n').filter(l => l.length > 0);
}

function prop(ics, name) {
  const found = lines(ics).filter(l => l.startsWith(name + ':') || l.startsWith(name + ';'));
  return found;
}

test('wraps exactly one VEVENT in a VCALENDAR with CRLF line endings', () => {
  const ics = cal.buildIcs(baseEvent(), { now: NOW });
  assert.ok(ics.startsWith('BEGIN:VCALENDAR\r\n'));
  assert.ok(ics.endsWith('END:VCALENDAR\r\n'));
  assert.equal((ics.match(/BEGIN:VEVENT/g) || []).length, 1);
  assert.equal((ics.match(/END:VEVENT/g) || []).length, 1);
  assert.ok(!/[^\r]\n/.test(ics), 'every line break must be CRLF');
  assert.deepEqual(prop(ics, 'VERSION'), ['VERSION:2.0']);
  assert.equal(prop(ics, 'PRODID').length, 1);
  assert.deepEqual(prop(ics, 'METHOD'), ['METHOD:PUBLISH']);
});

test('timed events use exact UTC instants', () => {
  const ics = cal.buildIcs(baseEvent(), { now: NOW });
  assert.deepEqual(prop(ics, 'DTSTART'), ['DTSTART:20260704T220000Z']);
  assert.deepEqual(prop(ics, 'DTEND'), ['DTEND:20260705T000000Z']);
  assert.deepEqual(prop(ics, 'DTSTAMP'), ['DTSTAMP:20260601T120000Z']);
});

test('cross-time-zone flight keeps both instants and states each local time and zone', () => {
  const ev = baseEvent({
    title: 'Flight UA 104 New York to Rome',
    event_type: 'flight',
    start_time: '2026-07-04T22:00:00Z', // 18:00 EDT
    end_time: '2026-07-05T10:30:00Z', // 12:30 CEST
    timezone: 'America/New_York',
    end_timezone: 'Europe/Rome',
    location_name: 'Example International Airport',
    address: '',
  });
  const ics = cal.buildIcs(ev, { now: NOW });
  assert.deepEqual(prop(ics, 'DTSTART'), ['DTSTART:20260704T220000Z']);
  assert.deepEqual(prop(ics, 'DTEND'), ['DTEND:20260705T103000Z']);
  const desc = unfold(ics);
  assert.ok(desc.includes('Starts: 2026-07-04 18:00 (America/New_York)'), desc);
  assert.ok(desc.includes('Ends: 2026-07-05 12:30 (Europe/Rome)'), desc);
});

test('local time in the description follows daylight saving time', () => {
  // 17:00 UTC is 12:00 in New York in winter (EST, UTC-5)
  const ev = baseEvent({ start_time: '2026-01-15T17:00:00Z', end_time: '' });
  const ics = unfold(cal.buildIcs(ev, { now: NOW }));
  assert.ok(ics.includes('Starts: 2026-01-15 12:00 (America/New_York)'), ics);
});

test('midnight-to-midnight local events become all-day dates in the event time zone', () => {
  const ev = baseEvent({
    title: 'Museum day',
    event_type: 'experience',
    start_time: '2026-08-10T04:00:00Z', // 00:00 EDT Aug 10
    end_time: '2026-08-12T04:00:00Z', // 00:00 EDT Aug 12
  });
  assert.equal(cal.isAllDay(ev), true);
  const ics = cal.buildIcs(ev, { now: NOW });
  assert.deepEqual(prop(ics, 'DTSTART'), ['DTSTART;VALUE=DATE:20260810']);
  // DTEND of an all-day event is exclusive
  assert.deepEqual(prop(ics, 'DTEND'), ['DTEND;VALUE=DATE:20260812']);
});

test('an all-day event with no end lasts one day', () => {
  const ev = baseEvent({ start_time: '2026-08-10T04:00:00Z', end_time: null, event_type: 'activity' });
  const ics = cal.buildIcs(ev, { now: NOW });
  assert.deepEqual(prop(ics, 'DTSTART'), ['DTSTART;VALUE=DATE:20260810']);
  assert.deepEqual(prop(ics, 'DTEND'), ['DTEND;VALUE=DATE:20260811']);
});

test('all-day dates come from the event time zone, not UTC', () => {
  // 15:00 UTC Aug 9 is 00:00 Aug 10 in Tokyo; the UTC date would be wrong.
  const ev = baseEvent({
    start_time: '2026-08-09T15:00:00Z',
    end_time: null,
    timezone: 'Asia/Tokyo',
    event_type: 'experience',
  });
  const ics = cal.buildIcs(ev, { now: NOW });
  assert.deepEqual(prop(ics, 'DTSTART'), ['DTSTART;VALUE=DATE:20260810']);
  assert.deepEqual(prop(ics, 'DTEND'), ['DTEND;VALUE=DATE:20260811']);
});

test('all-day rolls the end date across month and year ends', () => {
  const ev = baseEvent({
    start_time: '2026-12-31T05:00:00Z', // 00:00 EST Dec 31
    end_time: null,
    event_type: 'activity',
  });
  const ics = cal.buildIcs(ev, { now: NOW });
  assert.deepEqual(prop(ics, 'DTEND'), ['DTEND;VALUE=DATE:20270101']);
});

test('transport departing at midnight stays a timed event', () => {
  const ev = baseEvent({
    event_type: 'flight',
    start_time: '2026-08-10T04:00:00Z',
    end_time: '2026-08-10T08:00:00Z',
  });
  assert.equal(cal.isAllDay(ev), false);
  assert.deepEqual(prop(cal.buildIcs(ev, { now: NOW }), 'DTSTART'), ['DTSTART:20260810T040000Z']);
});

test('events without a time zone, or not starting at local midnight, are timed', () => {
  assert.equal(cal.isAllDay(baseEvent({ timezone: '', start_time: '2026-08-10T00:00:00Z', end_time: null })), false);
  assert.equal(cal.isAllDay(baseEvent()), false);
  // starts at midnight but ends mid-afternoon
  assert.equal(
    cal.isAllDay(baseEvent({ start_time: '2026-08-10T04:00:00Z', end_time: '2026-08-10T19:00:00Z' })),
    false
  );
});

test('a missing end leaves DTEND out rather than inventing a duration', () => {
  const ics = cal.buildIcs(baseEvent({ end_time: null }), { now: NOW });
  assert.deepEqual(prop(ics, 'DTEND'), []);
});

test('an end before the start is ignored', () => {
  const ics = cal.buildIcs(baseEvent({ end_time: '2026-07-04T20:00:00Z' }), { now: NOW });
  assert.deepEqual(prop(ics, 'DTEND'), []);
});

test('escapes backslashes, commas, semicolons and newlines in text values', () => {
  const ev = baseEvent({
    title: 'Dinner, drinks; dessert\\coffee',
    details: 'Line one\r\nLine two\nLine three\rEnd; ok, done',
    location_name: 'Example; Bistro',
    address: '1 Example Street, Sampletown',
  });
  const ics = cal.buildIcs(ev, { now: NOW });
  assert.deepEqual(prop(ics, 'SUMMARY'), ['SUMMARY:Dinner\\, drinks\\; dessert\\\\coffee']);
  assert.deepEqual(prop(ics, 'LOCATION'), ['LOCATION:1 Example Street\\, Sampletown']);
  const desc = prop(ics, 'DESCRIPTION')[0];
  assert.ok(desc.includes('Line one\\nLine two\\nLine three\\nEnd\\; ok\\, done'), desc);
  // no raw line breaks survive inside a property value
  for (const l of lines(ics)) assert.ok(/^[A-Z-]+[:;]/.test(l), `bad line: ${JSON.stringify(l)}`);
});

test('escaping helper on its own', () => {
  assert.equal(cal.escapeText('a,b;c\\d\ne'), 'a\\,b\\;c\\\\d\\ne');
  assert.equal(cal.escapeText(null), '');
});

test('folds lines at 75 octets without splitting multi-byte characters', () => {
  const ev = baseEvent({
    title: 'Café crawl — ' + 'é'.repeat(60) + ' 🍰🍰🍰',
    details: 'x'.repeat(400) + ' ü'.repeat(100),
  });
  const ics = cal.buildIcs(ev, { now: NOW });
  for (const raw of ics.split('\r\n')) {
    const bytes = Buffer.from(raw, 'utf8');
    assert.ok(bytes.length <= 75, `line over 75 octets (${bytes.length}): ${raw}`);
    // Each physical line must be valid UTF-8 on its own (no split code points).
    assert.equal(Buffer.from(bytes.toString('utf8'), 'utf8').length, bytes.length);
    assert.ok(!raw.includes('�'));
  }
  assert.deepEqual(prop(ics, 'SUMMARY'), ['SUMMARY:Café crawl — ' + 'é'.repeat(60) + ' 🍰🍰🍰']);
});

test('UID is stable per event so adding twice updates instead of duplicating', () => {
  const a = cal.buildIcs(baseEvent(), { now: NOW });
  const b = cal.buildIcs(baseEvent({ title: 'Renamed' }), { now: new Date('2026-06-02T00:00:00Z') });
  assert.equal(prop(a, 'UID').length, 1);
  assert.deepEqual(prop(a, 'UID'), prop(b, 'UID'));
  assert.notDeepEqual(prop(a, 'UID'), prop(cal.buildIcs(baseEvent({ id: 'evt-456' }), { now: NOW }), 'UID'));
  assert.match(prop(a, 'UID')[0], /^UID:evt-123@/);
});

test('UID stays a safe token even for odd ids', () => {
  const ics = cal.buildIcs(baseEvent({ id: 'a b,c;d\ne' }), { now: NOW });
  assert.match(prop(ics, 'UID')[0], /^UID:[A-Za-z0-9._-]+@[A-Za-z0-9.-]+$/);
});

test('travel events do not block the viewer\'s own free/busy time', () => {
  assert.deepEqual(prop(cal.buildIcs(baseEvent(), { now: NOW }), 'TRANSP'), ['TRANSP:TRANSPARENT']);
});

test('summary names the traveler when given', () => {
  const ics = cal.buildIcs(baseEvent(), { now: NOW, travelerName: 'Sam' });
  assert.deepEqual(prop(ics, 'SUMMARY'), ['SUMMARY:Sam: Dinner at Example Bistro']);
});

test('description carries the family-visible fields and never a booking reference', () => {
  const ev = baseEvent({
    provider: 'Example Air',
    who: 'Alex',
    tracking_number: 'EX 12',
    tracking_url: 'https://www.example-air.test/status/EX12',
    details: 'Seat 12A',
    status_note: 'Delayed 30 min',
    booking_ref: 'ABC123',
  });
  const ics = unfold(cal.buildIcs(ev, { now: NOW }));
  for (const want of ['Example Air', 'Alex', 'EX 12', 'Seat 12A', 'Delayed 30 min', 'https://www.example-air.test/status/EX12']) {
    assert.ok(ics.includes(want), `missing ${want}`);
  }
  assert.ok(!ics.includes('ABC123'), 'booking_ref must never be exported');
});

test('location falls back to place name and city when there is no address', () => {
  const ics = cal.buildIcs(baseEvent({ address: '', location_name: 'Example Hall', city: 'Sampletown' }), { now: NOW });
  assert.deepEqual(prop(ics, 'LOCATION'), ['LOCATION:Example Hall\\, Sampletown']);
});

test('refuses events without a start time', () => {
  assert.equal(cal.buildIcs(baseEvent({ start_time: null }), { now: NOW }), null);
  assert.equal(cal.googleCalendarUrl(baseEvent({ start_time: null })), null);
});

test('Google Calendar link: timed event in UTC', () => {
  const url = new URL(cal.googleCalendarUrl(baseEvent({ details: 'Table for 4; window, please' }), { travelerName: 'Sam' }));
  assert.equal(url.origin, 'https://calendar.google.com');
  assert.equal(url.pathname, '/calendar/render');
  assert.equal(url.searchParams.get('action'), 'TEMPLATE');
  assert.equal(url.searchParams.get('text'), 'Sam: Dinner at Example Bistro');
  assert.equal(url.searchParams.get('dates'), '20260704T220000Z/20260705T000000Z');
  assert.equal(url.searchParams.get('location'), '1 Example Street, Sampletown');
  // details are plain text here (no iCalendar escaping)
  assert.ok(url.searchParams.get('details').includes('Table for 4; window, please'));
});

test('Google Calendar link: all-day and missing-end events', () => {
  const allDay = new URL(cal.googleCalendarUrl(baseEvent({
    start_time: '2026-08-10T04:00:00Z', end_time: '2026-08-12T04:00:00Z', event_type: 'experience',
  })));
  assert.equal(allDay.searchParams.get('dates'), '20260810/20260812');
  const noEnd = new URL(cal.googleCalendarUrl(baseEvent({ end_time: null })));
  assert.equal(noEnd.searchParams.get('dates'), '20260704T220000Z/20260704T220000Z');
});

test('Google Calendar link keeps the URL a sane length for long notes', () => {
  const url = cal.googleCalendarUrl(baseEvent({ details: 'y'.repeat(10000) }));
  assert.ok(url.length < 4000, `url length ${url.length}`);
});

test('download file name is a safe slug with the local date', () => {
  assert.equal(cal.icsFilename(baseEvent({ title: 'Flight: NYC → Rome / UA 104' })), 'flight-nyc-rome-ua-104-2026-07-04.ics');
  assert.equal(cal.icsFilename(baseEvent({ title: '' })), 'event-2026-07-04.ics');
});

test('Outlook / Live.com link encodes subject, ISO start/end, and location', () => {
  const url = new URL(cal.outlookCalendarUrl(baseEvent(), { travelerName: 'Zach' }));
  assert.equal(url.origin, 'https://outlook.live.com');
  assert.equal(url.searchParams.get('subject'), 'Zach: Dinner at Example Bistro');
  assert.equal(url.searchParams.get('startdt'), '2026-07-04T22:00:00.000Z');
  assert.equal(url.searchParams.get('enddt'), '2026-07-05T00:00:00.000Z');
  assert.equal(url.searchParams.get('location'), '1 Example Street, Sampletown');
});

test('calendarSubscribeLinks builds Apple webcal, Google, and Outlook/Live.com subscribe URLs', () => {
  const links = cal.calendarSubscribeLinks('https://itinerary.zachary-ernst.dev', 'tok123', 'Zach');
  assert.equal(links.httpsUrl, 'https://itinerary.zachary-ernst.dev/api/calendar/tok123.ics');
  assert.equal(links.webcalUrl, 'webcal://itinerary.zachary-ernst.dev/api/calendar/tok123.ics');
  assert.ok(links.googleUrl.startsWith('https://calendar.google.com/calendar/r?cid=webcal'));
  assert.ok(links.outlookUrl.startsWith('https://outlook.live.com/calendar/0/addfromweb?url=https'));
});
