# Itinerary App

A personal travel itinerary manager and live family companion built in **Rust** (**Dioxus 0.7**, **Axum 0.8**, **Chorale**) and powered by **Gemini**.

It gives family and friends a single passphrase-protected live page showing **"Right now, they're at..."** and **"Up next..."** — updated effortlessly by forwarding booking confirmation emails or tapping one-button mobile check-ins, while running at **~$0/month** on scale-to-zero cloud hosting.

---

## Highlights

- **End-to-End Encrypted Family Viewer (`/`):** Unlocked in the browser with a shared passphrase (AES-256-GCM + PBKDF2-SHA256) — no accounts required for family. Shows live **"Right Now"** and **"Up Next"** cards (events that overlap stack, transport in progress first, then the most recently started: a weekend trip above the long stay it sits inside, under "Also ongoing"), a trip drop-down (all trips or one), multi-trip chronological timeline breaks (when trips interleave, e.g. a separate weekend trip inside a long stay, each card gets a trip label instead), local timezones, map links, one-tap **Add to calendar** on every event (`.ics` for Apple/Outlook/phone calendars, or Google Calendar; built in the browser, no sign-in), and optional one-tap push notifications.
- **Event-Adaptive Live Background:** Renders a unified live backdrop behind the family viewer (`docs/bg_live_engine.js`, `docs/bg_scene.js`, `docs/bg_textures.js`, `docs/textures/`) driven by real solar/lunar astronomy and live Open-Meteo weather:
  - **Flights:** 4K NASA Blue/Black Marble 3D Earth with high-detail 50m country & worldwide state/province borders, 21 visited countries highlighted in gold, spherical SLERP great-circle flight arcs, origin/destination city labels, flight-aligned quaternion globe rotation (vertical for North–South flights, horizontal for East–West), and distance-adaptive camera altitude & pacing.
  - **Lodging, Dining, Experiences & Home:** Google Photorealistic 3D Tiles (`GOOGLE_MAPS_API_KEY` via `/api/viewer-config`, single 3-hour reused session, adaptive `LOD 90 / 1600m` for city stays at `300m` and `LOD 32 / 700m` for close-up dining/experiences at `100m`, 9-point downward rooftop clearance, and automatic fallback to OpenFreeMap 3D cities if unset) topped with live Open-Meteo weather (volumetric cumulus clouds, light/heavy rain, light snow).
  - **Trains, Buses & Drives:** Google Hybrid 2D Traced Route Map (`0px` blur, Esri Street Map fallback) with real OSRM road/corridor routes, 20-pass smoothed camera spline, 3s origin & destination pauses, symmetric live-arrow slowdown, ~1s slot-machine whip-back, reverse-geocoded *"Passing through"* town pill, and an optional **Silent Transit Location** setting in `/admin` (On/Off toggle, configurable 5–30 min interval, one-tap **Ping now**, plus an optional personal Capacitor Android `.apk` wrapper in `capacitor-android/` built via `.github/workflows/build-android-apk.yml` and downloadable from `/admin` for true background GPS while driving with Google Maps open — never sending push notifications).
- **Forward-to-Add AI Email Inbox:** Forward flight, train, bus, or hotel confirmations (or email free-text travel notes) to your private ingest address. Gemini extracts **WHO / WHAT / WHERE / WHEN**, checks continuity across your recent trips, and either auto-publishes with an **"Itinerary Updated"** reply or replies right in the same email thread with **"Needs Review"**, a `#1` recommendation, and runner-up options — just reply **`yes`**, **`new trip: <name>`**, or free text.
- **Mobile PWA, Live Postcards & Traveler Quick Check-In (`/admin`):** Installable on Android/iOS home screens with one-tap access between the family view and the passwordless OTP-protected Admin Console. Automated arrival reminders prompt **"Have you landed yet?"** with four one-tap responses (**Arrived**, **Delayed** with optional ETA/note, **Changed**, or **Canceled**) that immediately update the live itinerary and notify subscribed family devices (or show an in-app top toast if the app is already open). Family can quickly tap **👍 Acknowledge** or send a short reply right from the toast, Updates drawer, or live card (notifying only the traveler's Admin device). App updates show a quiet in-app **Refresh** toast instead of OS push notifications. You can also attach an optional **4K Live Postcard** (1 candid photo + caption per event, stored on the existing `/data/postcards/` volume behind an unguessable 256-bit token with zero blob storage) that renders right on the family viewer with tap-to-expand zoom and appears as a rich image banner inside arrival/postcard push notifications.
- **Privacy & Security by Design:**
  - Zero plaintext trip data or secrets in git — all live data lives encrypted at rest on mounted cloud storage and in Key Vault.
  - Sensitive tokens (booking codes, card/passport/loyalty numbers) are scrubbed before AI calls and excluded from the family snapshot.
  - Inbound emails enforce Mailgun HMAC-SHA256 signatures, DMARC checks, whitelisted traveler senders, and additive-only guardrails (emails can never silently overwrite/cancel existing events or alter access).
  - Live tracking links are restricted to a strict allow-list of official carrier domains.
- **Scale-to-Zero Cloud Architecture:** Single-domain Azure Container App (`min_replicas = 0`) provisioned with Terraform, serving the encrypted family viewer, Admin PWA, and webhook APIs together with automated change-detected backups.

---

## Quick Start (Local Development)

1. Copy `.env.example` to `.env` (gitignored):
   ```bash
   cp .env.example .env
   ```
   - Set `GEMINI_API_KEY` from Google AI Studio — or set `AI_MODE=mock` for offline development with zero API calls.
   - Set `ITINERARY_VIEWER_PASSPHRASE` (shared passphrase used to encrypt/unlock the family viewer).
   - Keep `LOCAL_DEV=true` locally to skip email OTP sign-in.
2. Start the fullstack app:
   ```bash
   dx serve --platform web
   ```
   - Family viewer: `http://localhost:8080/`
   - Admin console: `http://localhost:8080/admin`
   - Local time-travel preview: `http://localhost:8080/?preview=1` (includes a localhost-only **Preview Time Simulator** to scrub to any future travel day/time)
3. Run the full quality gate (`fmt`, `clippy -D warnings`, unit/integration tests, `wasm32` build check, and the family viewer's Node.js tests):
   ```bash
   ./scripts/gate.sh
   ```

---

## Technical Documentation

For the full system architecture, security model, AI extraction & trip-continuity rules, conversational email threading, Web Push check-in state machine, API reference, environment configuration, and Azure/Terraform/Mailgun deployment guide, see **[ARCHITECTURE.md](ARCHITECTURE.md)**.

---

## License

Copyright (c) 2026 Cantus Works (Zachary Ernst). All rights reserved. See [LICENSE](LICENSE).
