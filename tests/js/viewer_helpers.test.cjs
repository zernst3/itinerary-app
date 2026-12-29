const test = require('node:test');
const assert = require('node:assert/strict');
const H = require('../../docs/viewer_helpers.js');

test('buildDateScopedFlightLink uses FlightStats with local departure date', () => {
  // 2026-12-20T01:30:00Z is Dec 19 at 8:30 PM EST in America/New_York!
  const link = H.buildDateScopedFlightLink({
    event_type: 'flight',
    tracking_number: 'AA 4548',
    start_time: '2026-12-20T01:30:00Z',
    timezone: 'America/New_York',
    title: 'Flight LGA -> CHS'
  });
  assert.equal(
    link.url,
    'https://www.flightstats.com/v2/flight-tracker/AA/4548?year=2026&month=12&date=19'
  );
  assert.equal(link.label, 'Track Flight AA 4548 Live ↗');
});

test('buildDateScopedFlightLink falls back to FlightAware when start_time is absent', () => {
  const link = H.buildDateScopedFlightLink({
    event_type: 'flight',
    tracking_number: 'DL 182',
    start_time: null,
    timezone: 'America/New_York'
  });
  assert.equal(link.url, 'https://www.flightaware.com/live/flight/DL182');
});

test('buildDateScopedFlightLink includes date in Google Search fallback when flight code missing', () => {
  const link = H.buildDateScopedFlightLink({
    event_type: 'flight',
    provider: 'Delta',
    title: 'Charter Flight',
    start_time: '2026-12-29T15:00:00Z',
    timezone: 'America/New_York'
  });
  assert.ok(link.url.startsWith('https://www.google.com/search?q='));
  assert.ok(link.url.includes('2026-12-29'));
});

test('formatRelativeOffset reports same time, ahead, and behind accurately', () => {
  const winter = new Date('2026-12-19T18:00:00Z');
  assert.equal(
    H.formatRelativeOffset(winter, 'America/New_York', 'America/New_York'),
    'Same time as you'
  );
  assert.equal(
    H.formatRelativeOffset(winter, 'Europe/Rome', 'America/New_York'),
    '6 hrs ahead of you'
  );
  assert.equal(
    H.formatRelativeOffset(winter, 'America/Los_Angeles', 'America/New_York'),
    '3 hrs behind you'
  );
  assert.equal(
    H.formatRelativeOffset(winter, 'America/Chicago', 'America/New_York'),
    '1 hr behind you'
  );
});

test('extractEventIdFromUrl parses event query parameter cleanly', () => {
  assert.equal(H.extractEventIdFromUrl('/?event=ev-42'), 'ev-42');
  assert.equal(
    H.extractEventIdFromUrl('https://itinerary.zachary-ernst.dev/?event=abc-123&foo=1'),
    'abc-123'
  );
  assert.equal(H.extractEventIdFromUrl('/'), null);
  assert.equal(H.extractEventIdFromUrl('/?event=   '), null);
});

test('countUnreadNotices counts only unread items per device read set', () => {
  const notices = [{ id: 'a' }, { id: 'b' }, { id: 'c' }];
  assert.equal(H.countUnreadNotices(notices, new Set()), 3);
  assert.equal(H.countUnreadNotices(notices, new Set(['a', 'c'])), 1);
  assert.equal(H.countUnreadNotices(notices, ['a', 'b', 'c']), 0);
});

test('buildEmbeddedMapUrl uses live coordinates for active flight and address for lodging', () => {
  const liveUrl = H.buildEmbeddedMapUrl(
    { event_type: 'flight', location_name: 'CHS Airport' },
    { lat: 36.12346, lon: -77.98765 }
  );
  assert.equal(
    liveUrl,
    'https://maps.google.com/maps?q=36.1235%2C-77.9877&z=7&output=embed'
  );

  const stayUrl = H.buildEmbeddedMapUrl(
    { event_type: 'accommodation', address: '123 Main St, Rome, Italy' },
    null
  );
  assert.equal(
    stayUrl,
    'https://maps.google.com/maps?q=123%20Main%20St%2C%20Rome%2C%20Italy&z=14&output=embed'
  );

  assert.equal(H.buildEmbeddedMapUrl({ event_type: 'activity' }, null), null);
});

test('formatStatusNoteForViewer converts legacy UTC status notes to local time', () => {
  const formatted = H.formatStatusNoteForViewer('Arrived / checked in (17:20 UTC)', {
    end_time: '2026-12-19T17:08:00Z',
    end_timezone: 'America/New_York'
  });
  assert.equal(formatted, 'Arrived (12:20 PM EST)');
  assert.ok(!formatted.includes('UTC'));
  assert.ok(!formatted.toLowerCase().includes('checked in'));
});

test('resolveBackgroundModeForEvent maps flight, transit, accommodation, experience, and idle accurately', () => {
  const flight = H.resolveBackgroundModeForEvent({
    event_type: 'flight',
    title: 'Flight JFK -> FCO',
    start_time: '2026-12-29T22:00:00Z',
    end_time: '2026-12-30T06:00:00Z'
  }, Date.parse('2026-12-30T02:00:00Z'));
  assert.equal(flight.mode, 'flight');
  assert.equal(flight.from.label, 'NYC (JFK)');
  assert.equal(flight.to.label, 'Rome (FCO)');
  assert.equal(flight.progress, 0.5);
  assert.equal(flight.lockProgress, true);

  const train = H.resolveBackgroundModeForEvent({ event_type: 'train', city: 'Warsaw' });
  assert.equal(train.mode, 'transit');
  assert.equal(train.vehicle, 'train');

  const stay = H.resolveBackgroundModeForEvent({
    event_type: 'accommodation',
    address: '100 Example Way, Suburbia, SC 29486',
    location_name: 'Family House',
    city: 'Suburbia, SC'
  });
  assert.equal(stay.mode, 'lodging');
  // Clean street address must be tried first without personal house name appended,
  // followed by broader city fallback so Nominatim never returns empty and falls back to NYC!
  assert.equal(stay.locationQueries[0], '100 Example Way, Suburbia, SC 29486');
  assert.equal(stay.locationQueries[stay.locationQueries.length - 1], 'Suburbia, SC');
  assert.ok(!stay.locationQueries[0].includes('Family House'));

  const dining = H.resolveBackgroundModeForEvent({
    event_type: 'activity',
    location_name: 'Trastevere Bistro',
    city: 'Rome'
  });
  assert.equal(dining.mode, 'experience');

  const idle = H.resolveBackgroundModeForEvent(null);
  assert.equal(idle.mode, 'idle');
  assert.equal(idle.label, 'NYC');

  const trainRoute = H.resolveBackgroundModeForEvent({
    event_type: 'train',
    title: 'Amtrak: New York Penn → Washington Union',
    start_time: '2026-12-25T10:00:00Z',
    end_time: '2026-12-25T14:00:00Z',
  }, Date.parse('2026-12-25T12:00:00Z'));
  assert.equal(trainRoute.mode, 'transit');
  assert.equal(trainRoute.vehicle, 'train');
  assert.equal(trainRoute.fromQuery, 'New York Penn');
  assert.equal(trainRoute.toQuery, 'Washington Union');
  assert.ok(Math.abs(trainRoute.progress - 0.5) < 0.01);

  const driveRoute = H.resolveBackgroundModeForEvent({
    event_type: 'drive',
    title: 'Drive: Charleston Airport -> Summerville, SC',
    start_time: '2026-12-25T10:00:00Z',
    end_time: '2026-12-25T11:00:00Z',
  }, Date.parse('2026-12-25T10:15:00Z'));
  assert.equal(driveRoute.mode, 'transit');
  assert.equal(driveRoute.vehicle, 'road');
  assert.equal(driveRoute.fromQuery, 'Charleston Airport');
  assert.equal(driveRoute.toQuery, 'Summerville, SC');
  assert.ok(Math.abs(driveRoute.progress - 0.25) < 0.01);
});

test('computeAnchoredTransitProgress drifts smoothly forward from a GPS ping toward arrival', () => {
  const tPing = Date.parse('2026-12-25T12:00:00Z');
  const tEnd = Date.parse('2026-12-25T14:00:00Z');
  // At ping time -> exact pinged progress (0.60)
  assert.ok(Math.abs(H.computeAnchoredTransitProgress(0.60, tPing, tPing, tEnd, 0.42) - 0.60) < 0.001);
  // Halfway between ping and arrival -> 0.60 + 0.40 * 0.5 = 0.80
  const tMid = Date.parse('2026-12-25T13:00:00Z');
  assert.ok(Math.abs(H.computeAnchoredTransitProgress(0.60, tPing, tMid, tEnd, 0.42) - 0.80) < 0.001);
  // Past arrival -> clamped cleanly to 0.98
  const tLate = Date.parse('2026-12-25T15:00:00Z');
  assert.equal(H.computeAnchoredTransitProgress(0.60, tPing, tLate, tEnd, 0.42), 0.98);
  // No ping -> falls back to schedule progress
  assert.equal(H.computeAnchoredTransitProgress(NaN, NaN, tMid, tEnd, 0.42), 0.42);
});

test('paginateNotifications filters unread/all and paginates in chunks of 10', () => {
  const items = Array.from({ length: 24 }, (_, i) => ({ id: `n-${i + 1}`, title: `Update ${i + 1}` }));
  const read = new Set(['n-1', 'n-2', 'n-3', 'n-4']);

  const page1 = H.paginateNotifications(items, read, 'all', 10);
  assert.equal(page1.visible.length, 10);
  assert.equal(page1.total, 24);
  assert.equal(page1.unreadCount, 20);
  assert.equal(page1.hasMore, true);
  assert.equal(page1.remaining, 14);

  const page2 = H.paginateNotifications(items, read, 'all', 20);
  assert.equal(page2.visible.length, 20);
  assert.equal(page2.remaining, 4);

  const unreadOnly = H.paginateNotifications(items, read, 'unread', 10);
  assert.equal(unreadOnly.visible.length, 10);
  assert.equal(unreadOnly.visible[0].id, 'n-5');
  assert.equal(unreadOnly.total, 20);
  assert.equal(unreadOnly.hasMore, true);

  // Exact page boundary -> hasMore is false, remaining is 0
  const exact = H.paginateNotifications(items.slice(0, 20), read, 'all', 20);
  assert.equal(exact.visible.length, 20);
  assert.equal(exact.hasMore, false);
  assert.equal(exact.remaining, 0);

  // All read -> unread filter returns empty cleanly
  const allRead = new Set(items.map(x => x.id));
  const emptyUnread = H.paginateNotifications(items, allRead, 'unread', 10);
  assert.equal(emptyUnread.visible.length, 0);
  assert.equal(emptyUnread.unreadCount, 0);
  assert.equal(emptyUnread.hasMore, false);
});

test('computeAnchoredTransitProgress handles pre-ping, missing endMs, and clamping edge cases', () => {
  const tPing = Date.parse('2026-12-25T12:00:00Z');
  const tEnd = Date.parse('2026-12-25T14:00:00Z');
  // Clock slightly before ping timestamp -> does not move backwards
  assert.ok(Math.abs(H.computeAnchoredTransitProgress(0.55, tPing, tPing - 60000, tEnd, 0.30) - 0.55) < 0.001);
  // Missing endMs -> holds pinged progress cleanly
  assert.ok(Math.abs(H.computeAnchoredTransitProgress(0.55, tPing, tPing + 600000, null, 0.30) - 0.55) < 0.001);
  // Very low ping progress clamps to >= 0.02
  assert.equal(H.computeAnchoredTransitProgress(0.0, tPing, tPing, tEnd, 0.30), 0.02);
});

test('resolveBackgroundModeForEvent handles bus/train/drive variants and custom homeConfig', () => {
  const bus = H.resolveBackgroundModeForEvent({
    event_type: 'bus',
    title: 'FlixBus · Amsterdam to Brussels',
    start_time: '2026-12-25T08:00:00Z',
    end_time: '2026-12-25T12:00:00Z',
  }, Date.parse('2026-12-25T11:00:00Z'));
  assert.equal(bus.mode, 'transit');
  assert.equal(bus.vehicle, 'road');
  assert.equal(bus.fromQuery, 'Amsterdam');
  assert.equal(bus.toQuery, 'Brussels');
  assert.ok(Math.abs(bus.progress - 0.75) < 0.01);
  assert.equal(bus.endMs, Date.parse('2026-12-25T12:00:00Z'));

  const customHome = H.resolveBackgroundModeForEvent(null, Date.now(), { lat: 56.9496, lon: 24.1052, label: 'Riga' });
  assert.equal(customHome.mode, 'idle');
  assert.equal(customHome.label, 'Riga');
  assert.equal(customHome.lat, 56.9496);
});

test('extractShareTokenFromPath extracts valid 64-hex share tokens and rejects others', () => {
  const tok = 'a'.repeat(64);
  assert.equal(H.extractShareTokenFromPath('/trip/' + tok), tok);
  assert.equal(H.extractShareTokenFromPath('/trip/' + tok + '/'), tok);
  assert.equal(H.extractShareTokenFromPath('/'), null);
  assert.equal(H.extractShareTokenFromPath('/admin'), null);
  assert.equal(H.extractShareTokenFromPath('/trip/too-short'), null);
  assert.equal(H.extractShareTokenFromPath('/trip/' + 'z'.repeat(64)), null);
});

test('ongoingStack never activates destination stay before inbound flight lands, including across trips and delays', () => {
  const originStay = {
    id: 'stay-chs',
    trip_id: 'trip-a',
    event_type: 'accommodation',
    start_time: '2026-12-24T20:00:00Z',
    end_time: '2026-12-28T22:24:00Z',
  };
  const flight = {
    id: 'flight-chs-lga',
    trip_id: 'trip-a',
    event_type: 'flight',
    start_time: '2026-12-28T22:24:00Z',
    end_time: '2026-12-29T00:30:00Z',
  };
  const destStay = {
    id: 'stay-bk',
    trip_id: 'trip-b',
    event_type: 'accommodation',
    start_time: '2026-12-28T20:00:00Z', // 3:00 PM ET check-in (before 5:24 PM ET flight!)
    end_time: '2026-12-29T16:00:00Z',
  };
  const allEvents = [originStay, flight, destStay];

  // 1. At 5:21 PM ET (3 min before takeoff): ONLY origin stay is active; Brooklyn Airbnb must NOT show
  const before = H.ongoingStack(allEvents, Date.parse('2026-12-28T22:21:00Z'), allEvents).map(e => e.id);
  assert.deepEqual(before, ['stay-chs']);

  // 2. Even when viewing ONLY Trip B, cross-trip allEvents keeps Brooklyn Airbnb hidden before landing!
  const tripBOnly = H.ongoingStack([destStay], Date.parse('2026-12-28T23:00:00Z'), allEvents).map(e => e.id);
  assert.deepEqual(tripBOnly, []);

  // 3. Mid-flight (6:02 PM ET): ONLY the flight is active
  const mid = H.ongoingStack(allEvents, Date.parse('2026-12-28T23:02:00Z'), allEvents).map(e => e.id);
  assert.deepEqual(mid, ['flight-chs-lga']);

  // 4. Delayed flight (check_in_eta = 01:15Z): at 00:45Z flight is STILL active and Airbnb STILL waits
  const delayedAll = [originStay, { ...flight, check_in_eta: '2026-12-29T01:15:00Z' }, destStay];
  const delayed = H.ongoingStack(delayedAll, Date.parse('2026-12-29T00:45:00Z'), delayedAll).map(e => e.id);
  assert.deepEqual(delayed, ['flight-chs-lga']);

  // 5. After landing (01:20Z): Brooklyn Airbnb is now active
  const after = H.ongoingStack(delayedAll, Date.parse('2026-12-29T01:20:00Z'), delayedAll).map(e => e.id);
  assert.deepEqual(after, ['stay-bk']);
});

test('docs/index.html uses window.ItineraryViewerHelpers (never broken window.ViewerHelpers) and wires Background Only toggle', () => {
  const fs = require('node:fs');
  const path = require('node:path');
  const html = fs.readFileSync(path.join(__dirname, '../../docs/index.html'), 'utf8');
  assert.ok(!html.includes('window.ViewerHelpers'), 'docs/index.html must reference window.ItineraryViewerHelpers, never window.ViewerHelpers');
  assert.ok(html.includes('extractShareTokenFromPath'), 'docs/index.html must extract share tokens on /trip/{token}');
  assert.ok(html.includes('ItineraryViewerHelpers.ongoingStack'), 'docs/index.html must delegate ongoingStack to ItineraryViewerHelpers');
  assert.ok(html.includes('Background Only') && html.includes('Show Itinerary'), 'docs/index.html must include Background Only / Show Itinerary toggle');
  assert.ok(html.includes('setFlightLiveTelemetry'), 'docs/index.html must wire live flight telemetry into the 3D globe');
});

test('computeLiveFlightPosition anchors 3D globe to real FlightAware coordinates & early ETA instead of lagging on schedule', () => {
  const chs = H.lookupAirportCoords('CHS');
  const lga = H.lookupAirportCoords('LGA');
  // Scheduled 5:26 PM - 7:30 PM EST (22:26Z - 00:30Z), but flight is 20 min early (ETA 00:10Z)!
  const flightEv = {
    event_type: 'flight',
    title: 'Flight CHS -> LGA',
    start_time: '2026-12-28T22:26:00Z',
    end_time: '2026-12-29T00:30:00Z',
  };
  const nowMs = Date.parse('2026-12-28T23:45:00Z'); // 4 min after last ADS-B ping

  // Without live telemetry: schedule-only progress lags at ~63%.
  const schedOnly = H.resolveBackgroundModeForEvent(flightEv, nowMs, null, null);
  assert.equal(schedOnly.liveTelemetry.source, 'schedule');
  assert.ok(schedOnly.progress < 0.66, `expected schedule-only progress < 0.66, got ${schedOnly.progress}`);

  // With live FlightAware snapshot: anchors directly to real lat/lon over DE/NJ and drifts forward cleanly!
  const liveSnap = {
    status: 'en_route',
    actual_departure: '2026-12-28T22:26:00Z',
    estimated_arrival: '2026-12-29T00:10:00Z',
    arrival_delay_secs: -1200,
    progress_percent: 83,
    latitude: 39.25,
    longitude: -75.40,
    heading: 32.0,
    position_timestamp: '2026-12-28T23:41:00Z',
    track_points: [
      { lat: 35.8, lon: -78.7, timestamp: '2026-12-28T23:05:00Z' },
      { lat: 37.5, lon: -77.3, timestamp: '2026-12-28T23:25:00Z' },
      { lat: 39.25, lon: -75.4, timestamp: '2026-12-28T23:41:00Z' },
    ],
  };
  const liveSpec = H.resolveBackgroundModeForEvent(flightEv, nowMs, null, liveSnap);
  assert.equal(liveSpec.liveTelemetry.source, 'live_coords');
  assert.ok(liveSpec.progress >= 0.83, `expected live progress >= 0.83, got ${liveSpec.progress}`);
  assert.ok(liveSpec.liveTelemetry.liveLat > 39.25 && liveSpec.liveTelemetry.liveLat < lga.lat, 'drifts smoothly toward LGA between polls');
  assert.ok(liveSpec.liveTelemetry.liveLon > -75.40 && liveSpec.liveTelemetry.liveLon < lga.lon, 'drifts smoothly toward LGA longitude');
  assert.equal(liveSpec.liveTelemetry.heading, 32.0);
  assert.equal(liveSpec.liveTelemetry.trackPoints.length, 3);

  // When landed, stops drifting forward.
  const landedPos = H.computeLiveFlightPosition(chs, lga, flightEv, { ...liveSnap, status: 'landed' }, nowMs);
  assert.equal(landedPos.liveLat, 39.25);
  assert.equal(landedPos.liveLon, -75.40);

  // Even without lat/lon, live ETA / progress_percent still beats stale scheduled progress.
  const etaOnly = H.computeLiveFlightPosition(chs, lga, flightEv, {
    status: 'en_route',
    actual_departure: '2026-12-28T22:26:00Z',
    estimated_arrival: '2026-12-29T00:10:00Z',
    progress_percent: 83,
  }, nowMs);
  assert.equal(etaOnly.source, 'live_eta');
  assert.ok(etaOnly.progress >= 0.83);
});

test('formatLiveFlightTimingBadge renders early, on-time, delayed, landed, and diverted badges clearly', () => {
  assert.equal(
    H.formatLiveFlightTimingBadge({ status: 'en_route', arrival_delay_secs: -1200 }),
    'En Route · 20 min early'
  );
  assert.equal(
    H.formatLiveFlightTimingBadge({ status: 'en_route', arrival_delay_secs: 60 }),
    'En Route · On time'
  );
  assert.equal(
    H.formatLiveFlightTimingBadge({ status: 'en_route', arrival_delay_secs: 1080 }),
    'En Route · 18 min delayed'
  );
  assert.equal(
    H.formatLiveFlightTimingBadge({ status: 'diverted', diverted_to: 'SAV' }),
    'Diverted to SAV'
  );
  assert.equal(
    H.formatLiveFlightTimingBadge({ status: 'landed' }),
    'Landed'
  );
});
