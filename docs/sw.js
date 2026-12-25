const CACHE_NAME = 'itinerary-viewer-v19';
const ASSETS = [
  '/',
  '/manifest.json',
  '/calendar.js',
  '/viewer_helpers.js',
  '/bg_textures.js',
  '/bg_scene.js',
  '/bg_live_engine.js',
  '/icons/icon-192.png',
  '/icons/icon-512.png',
  '/icons/badge-96.png'
];

self.addEventListener('install', event => {
  event.waitUntil(
    caches.open(CACHE_NAME).then(cache => cache.addAll(ASSETS).catch(() => {}))
  );
  self.skipWaiting();
});

self.addEventListener('activate', event => {
  event.waitUntil(
    caches.keys().then(keys =>
      Promise.all(keys.map(k => (k !== CACHE_NAME ? caches.delete(k) : Promise.resolve())))
    )
  );
  self.clients.claim();
});

self.addEventListener('fetch', event => {
  const req = event.request;
  if (req.method !== 'GET') return;
  const url = new URL(req.url);
  if (url.origin !== self.location.origin) return;

  // Never cache API calls or dynamic encrypted snapshots.
  if (url.pathname.startsWith('/api/') || url.pathname.endsWith('itinerary.enc.json')) {
    event.respondWith(
      fetch(req).catch(() => caches.match(req))
    );
    return;
  }

  // Network-first for HTML navigations so fresh deployments appear immediately
  // without needing a manual hard refresh, falling back to cache offline.
  if (req.mode === 'navigate' || url.pathname === '/' || url.pathname === '/index.html') {
    event.respondWith(
      fetch(req)
        .then(resp => {
          if (resp && resp.ok && (url.pathname === '/' || url.pathname === '/index.html')) {
            const copy = resp.clone();
            caches.open(CACHE_NAME).then(c => c.put(req, copy)).catch(() => {});
          }
          return resp;
        })
        .catch(() => caches.match(req))
    );
    return;
  }

  event.respondWith(
    caches.match(req).then(cached => cached || fetch(req))
  );
});

self.addEventListener('push', event => {
  event.waitUntil((async () => {
    let payload = {
      title: 'Travel Itinerary Update',
      body: 'New live update posted on the itinerary. Tap to view.',
      url: '/',
      tag: 'itinerary-family-update'
    };
    if (event.data) {
      try {
        payload = Object.assign(payload, event.data.json());
      } catch (_) {
        const text = event.data.text();
        if (text) payload.body = text;
      }
    } else {
      // Payloadless VAPID wake push: pass this device's push endpoint so admin devices
      // receive admin-only notifications (like family 👍 check-in replies) while family
      // devices only ever see family notices.
      try {
        let epQuery = '';
        try {
          const sub = await self.registration.pushManager.getSubscription();
          if (sub && sub.endpoint) {
            epQuery = '?endpoint=' + encodeURIComponent(sub.endpoint);
          }
        } catch (_) {}
        const resp = await fetch('/api/push/latest' + epQuery, { cache: 'no-store' });
        if (resp.ok) {
          const latest = await resp.json();
          if (latest && latest.title && latest.body) {
            payload = Object.assign(payload, latest);
          }
        }
      } catch (_) {}
    }
    // If the app is currently open & visible on screen, deliver an in-app toast
    // instead of firing an OS notification banner on top of the open app.
    try {
      const openClients = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
      const visibleClients = openClients.filter(c => c.visibilityState === 'visible');
      if (visibleClients.length > 0) {
        for (const client of visibleClients) {
          client.postMessage({ type: 'ITINERARY_PUSH_TOAST', notice: payload });
        }
        return;
      }
    } catch (_) {}

    const notifOpts = {
      body: payload.body,
      icon: '/icons/icon-192.png',
      badge: '/icons/badge-96.png',
      vibrate: [200, 100, 200],
      silent: false,
      tag: payload.tag || 'itinerary-family-update',
      renotify: true,
      data: { url: payload.url || '/', tag: payload.tag || '' }
    };
    if (payload.image && typeof payload.image === 'string') {
      notifOpts.image = payload.image;
    }
    await self.registration.showNotification(payload.title, notifOpts);
  })());
});

self.addEventListener('notificationclick', event => {
  event.notification.close();
  const data = event.notification.data || {};
  const targetUrl = data.url || '/';
  const isUpdate = data.tag === 'app-updated';
  event.waitUntil((async () => {
    if (isUpdate) {
      const keys = await caches.keys();
      await Promise.all(keys.map(k => caches.delete(k)));
    }
    const resolved = new URL(targetUrl, self.location.origin).href;
    const clientList = await self.clients.matchAll({ type: 'window', includeUncontrolled: true });
    for (const client of clientList) {
      if (client.url && client.url.startsWith(self.location.origin) && 'focus' in client) {
        try {
          client.postMessage({ type: 'OPEN_EVENT', url: targetUrl, reload: isUpdate });
        } catch (_) {}
        if ('navigate' in client && targetUrl) {
          try { await client.navigate(resolved); } catch (_) {}
        }
        return client.focus();
      }
    }
    if (self.clients.openWindow) {
      return self.clients.openWindow(resolved);
    }
  })());
});
