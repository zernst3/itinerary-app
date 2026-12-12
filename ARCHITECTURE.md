# Architecture & Technical Reference

This document covers the complete technical design of **Itinerary App**: runtime topology, data model, AI extraction & trip-continuity logic, conversational email ingestion, Web Push check-in reminders, client-side encryption, configuration settings, and Azure/Terraform deployment.

---

## 1. System Topology (Single-Domain Architecture)

Everything is served from a single custom domain (e.g., `https://itinerary.yourdomain.dev`) backed by one **Azure Container App** running on the Consumption plan (`min_replicas = 0`, `max_replicas = 1`), keeping same-origin Web Push and API calls simple with zero CORS complexity.

```text
                       +-------------------------------------------+
                       |    https://itinerary.yourdomain.dev       |
                       |   Azure Container App (Managed TLS / SNI) |
                       +-------------------------------------------+
                                             |
         +-----------------------+-----------+-----------+------------------------+
         |                       |                       |                        |
         v                       v                       v                        v
  GET / & /sw.js        GET /login & /admin       POST /api/ingest       POST /api/cron/checkins
  Encrypted Family      Dioxus 0.7 Fullstack     Hardened Mailgun        15-min GitHub Actions
  Viewer PWA            Admin & Check-In PWA     Inbound Webhook         Check-In Reminder Cron
  (docs/index.html)     (OTP + JWT Auth)         (HMAC + DMARC)          (X-Cron-Secret)
         |                       |                       |                        |
         +-----------------------+-----------+-----------+------------------------+
                                             |
                   +-------------------------+-------------------------+
                   |                         |                         |
                   v                         v                         v
        Azure File Share (/data)      Azure Key Vault           External Services
        - /data/local_db.json         - GEMINI_API_KEY          - Gemini Developer API
        - /data/itinerary.enc.json    - MAILGUN_API_KEY         - Mailgun (OTP + Inbound)
        - /data/backups/*.json        - MAILGUN_WEBHOOK_*       - Web Push Endpoints
                                      - JWT_SECRET / CRON_*       (RFC 8292 VAPID ES256)
                                      - VAPID_PRIVATE_KEY
                                      - VIEWER_PASSPHRASE
```

---

## 2. Tech Stack & Repository Layout

- **Language & Frameworks:** Rust (`edition = 2021`, `unsafe_code = "forbid"`, Clippy `unwrap_used` / `expect_used` / `panic` denied in non-test code), **Dioxus 0.7** (fullstack SSR + WASM), **Axum 0.8**, **Chorale** (`chorale-dioxus` / `chorale-core`), **Tokio**, **ring** (VAPID ES256 & crypto), **reqwest** (`rustls-tls`).
- **Frontend Family Viewer:** Self-contained vanilla HTML/JS/CSS (`docs/index.html`) using the browser's native **Web Crypto API** (`PBKDF2` + `AES-GCM`) and a dedicated PWA manifest/service worker (`docs/manifest.json`, `docs/sw.js`).

```text
src/
  main.rs                 # Native server entrypoint (tracing, dotenvy, Axum listener)
  lib.rs                  # Dioxus root App + Axum API/static/SSR router & handlers
  routes.rs               # Dioxus Router (/timeline, /login, /admin, NotFound fallback)
  models.rs               # Shared domain & DTO structs (Trip, ItineraryEvent, TripDecision, etc.)
  backend/
    config.rs             # Centralized AppConfig::from_env() for all operational thresholds
    database.rs           # ItineraryDb trait + LocalJsonDb (atomic writes, corrupt-JSON guard)
    ai.rs                 # Gemini structured-JSON client, lookback filter, carrier allow-list
    scrub.rs              # Mechanical PII scrubber (booking refs, cards, passports, loyalty IDs)
    merge.rs              # Deterministic fill-in-the-blanks merge & additive-only conflict checks
    mailgun.rs            # Hardened /api/ingest webhook + multi-turn email thread engine
    auth.rs               # Passwordless OTP store, HMAC-SHA256 JWTs, threaded Mailgun sender
    auth_handlers.rs      # /api/auth/login and /api/auth/verify endpoints
    publish.rs            # PBKDF2-HMAC-SHA256 + AES-256-GCM snapshot generator
    checkin_push.rs       # Deterministic check-in reminder state machine + RFC 8292 VAPID push
    backup.rs             # Change-detected periodic & manual JSON snapshot backups
    inbox.rs              # Local ./inbox/ drop-folder scanner (.eml, .txt, .html)
    github_sync.rs        # Optional GitHub Contents API encrypted snapshot sync
  frontend/
    admin.rs              # Admin Console (AI chat, pending drafts, Chorale table, backups, publish)
    checkin_panel.rs      # Traveler Quick Check-In panel (Arrived / Delayed / Changed / Canceled)
    trip_bar.rs           # Multi-trip selector & "+ New Trip" modal
    timeline.rs           # Dioxus timeline view with Trip Title Breaks and a trip drop-down
    timeline_rows.rs      # Pure timeline rules (unit tested): ongoing stack (transport first, then newest start),
                          # trips that interleave, gap notes measured from the latest end so far
                          # (docs/index.html mirrors the stack and overlap rules in JS)
    login.rs              # Email OTP login screen with one-tap link back to /
    api.rs                # Shared WASM HTTP client helpers
docs/
  index.html              # Encrypted family viewer PWA (served at /)
  calendar.js             # Per-event .ics + Google Calendar link builder (served at /calendar.js)
  manifest.json, sw.js    # Family PWA manifest & Web Push service worker
  robots.txt              # Disallow: / (search engine opt-out)
  icons/                  # 192x192, 512x512, maskable, and Apple Touch PNG icons
infrastructure/
  main.tf, variables.tf   # Self-contained Terraform for Azure RG, Key Vault, Storage, Container App
  outputs.tf, versions.tf # Outputs (FQDN, custom domain verification ID, Key Vault name)
scripts/
  gate.sh                 # Full mechanical quality gate (fmt, clippy, test, wasm32 check)
  backup.sh, publish.sh   # Local helper scripts
```

---

## 3. Data Model & Persistence (`src/models.rs`, `src/backend/database.rs`)

All application state persists in a single human-readable JSON file (`ITINERARY_DB_PATH`, `/data/local_db.json` in Azure) wrapped in an async `RwLock`:

- **`Trip`:** `{ id, name, start_date, end_date, notes }`. Legacy databases without trips automatically synthesize a default trip (`default-trip`) in memory without destructive disk rewrites.
- **`ItineraryEvent`:** Captures `trip_id`, `title`, `event_type` (`flight`, `train`, `car`, `transit`, `accommodation`, `dining`, `experience`, `activity`), `start_time` / `end_time` (UTC, optional for undated drafts), `timezone` & `end_timezone` (IANA — handles cross-timezone flights accurately), `location_name`, `address`, `city`, `provider`, `who` (personal companions only), `booking_ref`, `tracking_number`, `tracking_url`, `details`, `status` (`scheduled` | `canceled`), `status_note`, and check-in state (`check_in_status`, `check_in_eta`, `last_reminded_at`, `reminder_count`).
- **`EmailDraftThread`:** Tracks active multi-turn `"Needs Review"` inbound email clarifications (`id`, `sender_email`, `subject`, `trip_id`, `suggested_trip: Option<TripDecision>`, `history`, `pending_drafts`, `message_ids`, `updated_at`).
- **`PushSubscriptionRecord`:** Stores Web Push endpoints & P-256/auth keys tagged by `role` (`family` | `admin`).

### Data Safety Guarantees
- **Atomic Writes:** Every save serializes to `<db>.json.tmp`, calls `sync_all()`, and atomically renames over the target file.
- **Corrupt-JSON Guard:** If `local_db.json` is ever unparseable on startup, it is preserved verbatim as `local_db.corrupt-<timestamp>.json` before initializing cleanly — never silently overwritten.
- **Change-Detected Auto-Backups (`src/backend/backup.rs`):** A background Tokio task hashes the DB file every `BACKUP_INTERVAL_SECS` (default `300s`) and writes a dated snapshot to `BACKUP_DIR` only when the content digest changes, retaining `BACKUP_KEEP_COUNT` (default `30`) snapshots.

---

## 4. AI Extraction, PII Scrubbing & Trip Continuity (`src/backend/ai.rs`, `scrub.rs`, `merge.rs`)

- **Structured Extraction:** Calls Gemini (`generativelanguage.googleapis.com/v1beta/models/{model}:generateContent`) with `responseMimeType: "application/json"` and a strict `responseSchema` returning `{ confidence, questions, trip_decision, events }`. Automatically ignores `{"thought": true}` parts on reasoning models.
- **PII Scrubbing (`scrub.rs`):** Strips sensitive numbers (credit cards, passport/frequent-flyer tokens, phone/SSN-like patterns) before text is sent to Gemini.
- **Configurable Lookback Window (`filter_context_by_lookback`):** Filters events and trips older than `AI_CONTEXT_LOOKBACK_DAYS` (default `180` days; `0` disables pruning) out of Gemini's prompt context so years-old trips never cause false matches or prompt bloat, while always retaining undated drafts and keeping full history archived in `local_db.json`.
- **Smart Trip Continuity & `TripDecision`:**
  - Gemini receives all trips (IDs, names, date ranges) and recent/upcoming events (with trip IDs, cities, start/end timestamps).
  - **Bridged continuity:** If existing stays/accommodations or transit already connect an earlier leg and an incoming booking (e.g., hotels bridging an outbound flight to Rome and a return flight from Warsaw), Gemini assigns the same trip with `confidence: "high"`.
  - **Ambiguous gap or new trip:** If dates have an unbridged gap, fall outside existing trips, or only the empty placeholder `"Upcoming Trip"` exists, Gemini sets `confidence: "medium"` and populates `trip_decision` with its `#1` recommendation (`action: "existing"` or `"create_new"`), `reason`, and runner-up `alternatives`.
  - **Clean first-trip rename:** When creating a trip while only the empty default `"Upcoming Trip"` exists, `default-trip` is renamed in place instead of leaving an orphan empty tab.
- **Additive-Only Safety & Soft-Cancel (`merge.rs`):**
  - By default (`allow_edit_cancel = false`), AI calls only add new events or fill blank fields on existing events. Any proposed overwrite or cancellation triggers a policy conflict pause.
  - In `/admin`, checking **Allow AI to edit or cancel existing events** permits field updates and soft-cancels (`Scheduled -> Canceled` with `cancel_reason`), never hard deletes.
- **Carrier URL Allow-List:** `sanitize_tracking_url` rejects non-HTTPS URLs, embedded credentials, and any host outside an explicit list of trusted airline/rail/bus trackers (`flightaware.com`, `flightradar24.com`, `flixbus.com`, `amtrak.com`, `portalpasazera.pl`, `intercity.pl`, `luxexpress.eu`, `oebb.at`, `sbb.ch`, `eurostar.com`, `bahn.de`, `trenitalia.com`, `italotreno.it`, `renfe.com`, `sncf-connect.com`, `cp.pt`, `ns.nl`, `nationalrail.co.uk`, `gobrightline.com`, `google.com`).

---

## 5. Inbound Email & Conversational Threading (`src/backend/mailgun.rs`)

Inbound mail forwarded to `trips@<MAILGUN_DOMAIN>` is routed by Mailgun to `POST /api/ingest`.

### Security Pipeline (Strict Order)
1. **Payload Extraction:** Accepts both `application/x-www-form-urlencoded` (Mailgun's format for emails without attachments) and `multipart/form-data` (emails with attachments), bounded by `EMAIL_INGEST_MAX_BODY_MB` (default `10 MiB`). Falls back cleanly from `body-plain` → `stripped-text` → HTML-stripped `body-html` / `stripped-html`.
2. **Webhook Signature Verification:** Constant-time HMAC-SHA256 verification (`timestamp + token`) against `MAILGUN_WEBHOOK_SIGNING_KEY`. Rejected before touching the database if invalid.
3. **DMARC Guard:** Rejects messages with `dmarc=fail` or `dmarc=temperror` in `Authentication-Results` / `X-Mailgun-Dmarc` / `message-headers`.
4. **Verified Sender Whitelist:** Only senders matching an `"admin"` entry (bootstrapped from `ADMIN_EMAILS` env var or DB whitelist) are accepted.
5. **Fast Async Acknowledgement:** Once signature, DMARC, sender whitelist, `Message-Id` dedup, and non-empty body checks pass (<5 ms), `/api/ingest` immediately returns `200 OK` to Mailgun (staying safely under Mailgun's 10-second webhook timeout even from a scale-to-zero cold start) and runs Gemini extraction, DB persistence, encrypted publish, and the outbound Mailgun reply asynchronously in a background Tokio task.
6. **Additive-Only Policy:** Emailed instructions can never overwrite/cancel existing events or alter access permissions.

### Multi-Turn `"Needs Review"` Email Threading
- When Gemini returns `confidence != "high"`, clarifying `questions`, or policy conflicts, the server saves an `EmailDraftThread` (strictly scoped to that verified sender, expiring after `EMAIL_THREAD_TTL_HOURS`) and sends a threaded reply with:
  - `Subject: Re: Itinerary Needs Review [ref:<8-char-id>]: <base subject>`
  - `Reply-To: trips@<MAILGUN_DOMAIN>`
  - `In-Reply-To`, `References`, and a unique `Message-Id`
  - Clear `#1` recommendation, reasoning, and runner-up possibilities
- When the traveler replies in the same Gmail/Outlook thread:
  - Thread is matched strictly for the same sender by `[ref:...]` OR `In-Reply-To` / `References` `Message-Id`s.
  - Uses Mailgun's quote-stripped `stripped-text` so Gemini reads only the fresh reply.
  - **Quick replies:**
    - `yes` / `1` / `ok` / `sounds good` / `save anyway` → immediately applies Gemini's `#1` recommendation (attaching or auto-creating the trip), publishes the encrypted snapshot, and replies **`Re: Itinerary Updated`**.
    - `new trip: <Name>` → creates that named trip and files the pending draft under it.
    - `discard` / `nevermind` → drops the pending thread without touching the itinerary.
    - **Any other free text** → continues the multi-turn Gemini conversation with full prior history and pending drafts until resolved.

---

## 6. Client-Side Encryption & Family Viewer (`src/backend/publish.rs`, `docs/index.html`)

- **Encryption Algorithm:** PBKDF2-HMAC-SHA256 (`100,000` iterations, random 16-byte salt) derives a 256-bit key for **AES-256-GCM** (random 12-byte IV).
- **Published Snapshot (`/itinerary.enc.json`):** Contains only dated, scheduled events (excluding `booking_ref` confirmation codes and undated drafts), trips, trip notes, and metadata (`updated_at`, `traveler_name`). Served dynamically from `ITINERARY_PUBLISH_PATH` with `Cache-Control: no-store`.
- **Browser Decryption (`docs/index.html`):** Family enters the shared passphrase once (cached in `localStorage` or unlocked via `#pass=<passphrase>`). Decryption happens entirely client-side via `window.crypto.subtle`.
- **Unified Navigation:** `/` provides a one-tap **Traveler Admin Sign In →** (auto-upgrading to **Open Admin Console →** when a JWT is present) on the unlock screen, an **Admin** button in the unlocked header, and `/login` links back to `/`.
- **Preview Time Simulator:** Enabled exclusively on `localhost` / `127.0.0.1` so family never sees simulator controls.
- **Add to Calendar (`docs/calendar.js`):** Every event card offers **Apple / Outlook (.ics)** and **Google Calendar ↗**. Both are built in the browser from the event the viewer already decrypted, so they need no sign-in and can expose nothing the viewer could not already see; the server never sees which events are added. The `.ics` is one RFC 5545 `VEVENT` with a stable `UID` (`<event id>@itinerary-app`, so adding an event again updates it), `TRANSP:TRANSPARENT` (the traveler's plans never block the viewer's free/busy), and never the `booking_ref`. Timed events are exact UTC instants that each calendar shows in the viewer's own zone; the event's local start/end time and IANA zone are written into the description. An event that is not transport and runs from local midnight to local midnight in its own zone (or starts at local midnight with no end) becomes an all-day date. Tested by `node --test tests/js/*.test.cjs` (gate step 5).

---

## 7. Web Push & Check-In Reminder State Machine (`src/backend/checkin_push.rs`)

- **Protocol:** Standards-compliant Web Push with RFC 8292 VAPID ES256 JWT signing via `ring` (supports PKCS#8 DER/base64url and raw 32-byte P-256 scalars). Works on Android Chrome and iOS Home Screen PWAs even when the browser is closed.
- **Privacy:** Push payloads carry only generic status updates (e.g., *"Zach just arrived in Rome!"* or *"Zach's itinerary was updated — tap to view"*) — never street addresses, lockbox codes, or confirmation numbers.
- **Reminder State Machine (`evaluate_checkin_reminders`):**
  - Triggered every 15 minutes by `.github/workflows/checkin-cron.yml` (`POST /api/cron/checkins` with `X-Cron-Secret`).
  - **Pending Arrival:** After an event's `end_time` (or `start_time` for stays) passes, pings admin devices every `CHECKIN_ARRIVAL_INTERVAL_MINS` (default `15`) up to `CHECKIN_WINDOW_HOURS` (default `6h`) and `CHECKIN_MAX_REMINDERS` (default `8`).
  - **Delayed with Revised ETA:** Pauses quietly until `check_in_eta` passes, then resumes arrival pings.
  - **Delayed Indefinitely (no ETA):** Re-pings admin devices every `CHECKIN_DELAY_INTERVAL_MINS` (default `30`) until resolved or capped.
  - **Arrived / Changed / Canceled:** Stops pings immediately, updates live event status/notes, re-encrypts the family snapshot, and notifies subscribed family devices.

---

## 8. HTTP API Reference (`src/lib.rs`)

| Method & Path | Auth | Purpose |
| :--- | :--- | :--- |
| `GET /healthz` | Public | Container liveness probe (`200 ok`) |
| `GET /`, `/manifest.json`, `/sw.js`, `/calendar.js`, `/robots.txt`, `/favicon.ico` | Public | Encrypted family viewer PWA & static assets |
| `GET /itinerary.enc.json` | Public (ciphertext) | Latest AES-256-GCM encrypted itinerary snapshot (`no-store`) |
| `GET /login`, `/admin`, `/timeline` | Public SSR / Client JWT | Dioxus 0.7 fullstack UI routes |
| `GET /api/auth/mode` | Public | Reports whether `LOCAL_DEV=true` |
| `POST /api/auth/login`, `POST /api/auth/verify` | Public (whitelisted email) | Passwordless 6-digit email OTP → HMAC-SHA256 JWT |
| `GET /api/trips`, `POST /api/trips` | Viewer / Admin JWT | List or create/update trips |
| `GET /api/events`, `POST /api/events` | Viewer / Admin JWT | List or upsert itinerary events |
| `DELETE /api/events/{id}` | Admin JWT | Hard-delete an event manually |
| `POST /api/events/{id}/status` | Admin JWT | Soft-cancel or restore an event (`scheduled` / `canceled`) |
| `GET /api/notes`, `POST /api/notes` | Viewer / Admin JWT | Read or save trip notes |
| `POST /api/chat` | Admin JWT | Multi-turn Gemini extraction, clarification, and Override save |
| `POST /api/inbox/scan` | Admin JWT | Scan local `./inbox/` `.eml`/`.txt`/`.html` files |
| `POST /api/publish`, `POST /api/publish/push` | Admin JWT | Re-encrypt snapshot (+ optional GitHub push) |
| `GET /api/backup/status`, `POST /api/backup/now` | Admin JWT | Inspect or trigger atomic JSON backups |
| `GET /api/push/vapid-key` | Public | Returns VAPID public key for browser subscription |
| `POST /api/push/subscribe` | Public (`family`) / Admin JWT (`admin`) | Register a Web Push subscription |
| `POST /api/checkin/{id}` | Admin JWT | Submit Arrived / Delayed / Changed / Canceled check-in |
| `POST /api/cron/checkins` | `X-Cron-Secret` header | Evaluate and send due admin check-in reminders |
| `POST /api/ingest` | Mailgun HMAC + DMARC + Whitelist | Inbound email parsing & conversational thread handler |

---

## 9. Configuration Reference (`src/backend/config.rs`, `.env.example`)

### Core & Secret Variables

| Variable | Default | Description |
| :--- | :--- | :--- |
| `PORT` | `8080` | HTTP bind port |
| `LOCAL_DEV` | `true` | Skips OTP/JWT gate locally; **must be `false` in production** |
| `ITINERARY_DB_PATH` | `local_db.json` | Path to JSON database (`/data/local_db.json` in Azure) |
| `ITINERARY_PUBLISH_PATH` | `docs/itinerary.enc.json` | Encrypted snapshot output (`/data/itinerary.enc.json` in Azure) |
| `PUBLIC_APP_URL` | `https://itinerary.zachary-ernst.dev` | Canonical app URL used in email reply links |
| `ADMIN_EMAILS` | *(empty)* | Comma-separated verified admin emails allowed to log in and forward mail |
| `ITINERARY_TRAVELER_NAME` | `Zach` | Traveler display name in the family viewer & push alerts |
| `ITINERARY_VIEWER_PASSPHRASE` | *(required to publish)* | Shared family encryption passphrase (min 6 chars) |
| `GEMINI_API_KEY` | *(required unless mock)* | Gemini Developer API key |
| `GEMINI_MODEL` | `gemini-flash-lite-latest` | Evergreen Gemini Flash-Lite alias (auto-tracks newest Flash-Lite) |
| `AI_MODE` | *(unset)* | Set `mock` for offline testing with zero API calls |
| `JWT_SECRET` | *(required in prod)* | 32+ char HMAC-SHA256 signing secret for admin JWTs |
| `MAILGUN_DOMAIN` | *(unset)* | Verified Mailgun sending/receiving domain (e.g., `mg.yourdomain.dev`) |
| `MAILGUN_INBOUND_EMAIL` | `trips@<MAILGUN_DOMAIN>` | `Reply-To` address for conversational email threads |
| `MAILGUN_API_KEY` | *(unset)* | Mailgun sending API key (OTP + auto-replies) |
| `MAILGUN_WEBHOOK_SIGNING_KEY` | *(required in prod)* | Mailgun HTTP webhook signing key for `/api/ingest` |
| `VAPID_PUBLIC_KEY` / `VAPID_PRIVATE_KEY` / `VAPID_SUBJECT` | *(unset)* | Web Push VAPID keypair (`npx web-push generate-vapid-keys`) |
| `CRON_SECRET` | *(required for cron)* | Shared secret header (`X-Cron-Secret`) for `/api/cron/checkins` |
| `PUSH_MODE` | *(unset)* | Set `mock` to log push deliveries locally without hitting push relays |
| `BACKUP_DIR` / `BACKUP_INTERVAL_SECS` / `BACKUP_KEEP_COUNT` | `./backups` / `300` / `30` | Change-detected backup directory, polling interval, and retention |

### Tunable Operational Limits (`AppConfig::from_env()`)

| Variable | Default | Description |
| :--- | :--- | :--- |
| `AI_CONTEXT_LOOKBACK_DAYS` | `180` | Days of past trips/events included in Gemini's prompt (`0` = all history) |
| `AI_CHAT_HISTORY_LIMIT` | `6` | Max prior chat turns sent to Gemini |
| `EMAIL_THREAD_TTL_HOURS` | `72` | Expiration lifetime (hours) for `"Needs Review"` email threads |
| `EMAIL_THREAD_MAX_ACTIVE` | `50` | Max active email clarification threads retained in DB |
| `EMAIL_THREAD_MAX_HISTORY` | `12` | Max Q&A turns stored per email thread |
| `EMAIL_DEDUP_MAX_IDS` | `200` | Max processed inbound email Message-IDs retained for duplicate refusal |
| `EMAIL_INGEST_MAX_BODY_MB` | `10` | Max inbound Mailgun webhook body size (MiB) |
| `OTP_TTL_SECS` | `600` | Admin login OTP code lifetime (seconds) |
| `CHECKIN_ARRIVAL_INTERVAL_MINS` | `15` | Minutes between arrival check-in reminders |
| `CHECKIN_DELAY_INTERVAL_MINS` | `30` | Minutes between indefinite-delay reminders |
| `CHECKIN_MAX_REMINDERS` | `8` | Max reminder pings per event phase |
| `CHECKIN_WINDOW_HOURS` | `6` | Hours after trigger during which reminders stay active |
| `GEMINI_FALLBACK_MODELS` | `gemini-3.1-flash-lite` | Comma-separated lower-tier fallback models tried if primary hits 503/429 (`none` disables) |
| `GEMINI_MAX_RETRIES` | `2` | Exponential-backoff retries per model on transient 429/5xx errors |
| `GEMINI_RETRY_BASE_SECS` | `2` | Base delay (seconds) between transient Gemini retries |
| `GEMINI_TIMEOUT_SECS` | `60` | Per-attempt HTTP timeout (seconds) for Gemini requests |

---

## 10. Infrastructure, CI/CD & Deployment

### Container Build (`Dockerfile`)
Multi-stage build using `rust:trixie` + `cargo-binstall dioxus-cli@0.7.9` (`dx bundle --platform web --release`) copied onto a minimal `debian:trixie-slim` runtime running under `tini` as non-root user `app` with `/data` mounted as persistent storage.

### Terraform (`infrastructure/`)
Self-contained Azure provisioning (`terraform init && terraform apply`) creates:
- Dedicated Resource Group (`ItineraryApp`)
- Azure Key Vault (RBAC-enabled, storing all 7 runtime secrets via versionless secret references)
- Storage Account + 1 GiB Azure File Share (`itinerarydata`) mounted read-write at `/data`
- User-Assigned Managed Identity with `Key Vault Secrets User` role
- Container Apps Environment + Container App (`ca-itinerary-prod`, `0.25 vCPU`, `0.5 GiB`, `min_replicas = 0`, `max_replicas = 1`)

### Custom Domain & Mailgun Setup
1. **DNS Records:**
   - `CNAME` `itinerary` → `<container-app-fqdn>`
   - `TXT` `asuid.itinerary` → `<custom_domain_verification_id>` (from `terraform output`)
   - `MX` `mg` (Priority `10`) → `mxa.mailgun.org` and `mxb.mailgun.org` (alongside Mailgun SPF/DKIM records)
2. **Azure Managed TLS:** Bind free SNI-enabled Managed Certificate via `az containerapp hostname add` + `az containerapp hostname bind --validation-method CNAME`.
3. **Mailgun Inbound Route (Priority `0`):** `match_recipient("trips@mg.yourdomain.dev")` → `forward("https://itinerary.yourdomain.dev/api/ingest")` + `stop()`.
4. **GitHub Actions OIDC (`deploy-azure.yml`):** Pushes to `main` build and push `ghcr.io/<owner>/itinerary-app/itinerary:latest` + `:<sha>`, authenticate to Azure via OIDC federated identity credentials, and update the Container App image automatically.

---

## 11. Development & Quality Gate

```bash
CARGO_BUILD_JOBS=2 ./scripts/gate.sh
```

`./scripts/gate.sh` enforces five checks before every merge:
1. `cargo fmt --all -- --check`
2. `cargo clippy --all-targets -- -D warnings`
3. `cargo test -q` (unit & router integration tests covering encryption, scrubbing, merge policies, Mailgun HMAC/DMARC/urlencoded/multipart/HTML parsing, multi-turn email threads, trip-decision resolution, lookback filtering, check-in reminder state machine, and backups)
4. `cargo check --target wasm32-unknown-unknown --no-default-features --features web`
5. `node --test tests/js/*.test.cjs` (family viewer JavaScript: the `.ics` / Google Calendar builder; needs Node.js)
