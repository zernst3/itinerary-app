# Itinerary App

A simple, local-first travel itinerary manager powered by **Gemini Free Tier** (`gemini-3.5-flash-lite`), **Dioxus 0.7**, and **Chorale** tables — with a **$0/month passphrase-encrypted static GitHub Pages viewer** (`docs/index.html`) so whitelisted family & friends can always see *"Right now, Zach is at ..."* even while your laptop is shut off on a plane.

## Quick Start (Local, $0)

1. Copy `.env.example` to `.env` (gitignored):
   - Set `GEMINI_API_KEY` from https://aistudio.google.com/apikey (or `AI_MODE=mock` for offline testing).
   - Set `ITINERARY_VIEWER_PASSPHRASE` (shared passphrase for family/friends).
   - Optionally set `BACKUP_DIR` to your macOS Google Drive sync folder for automatic backups.
2. Run the local app:
   ```bash
   dx serve --platform web
   ```
   Open `http://localhost:8080/admin`.
3. Add travel items in any of three ways:
   - **Paste confirmations** into the Admin AI chat (incomplete info like missing addresses or TBD dates is accepted; missing critical fields like dates are flagged at the top; later follow-up emails automatically merge and fill in blanks).
   - **Drop `.eml`, `.txt`, or `.html` files** from Gmail or live.com into `./inbox/` and click **Scan `./inbox/` Folder** (processed files move to `./inbox/processed/`).
   - **Add Manual Event** for friends' apartments, dinners, or anything not in email.
4. **Preview with time travel:** Click **Build & Open Preview ↗** (opens `/preview/index.html?preview=1`). Use the **Preview Time Simulator** bar (localhost-only — never visible to family) to scrub to any future travel day/time and see the exact **"Right Now"** banner and **"Up Next"** card your family will see.
5. **Multi-Trip, Soft-Cancel & AI Safety:**
   - Create and switch trips in the **Active Trip** bar (scopes Gemini context and the Admin Chorale table; family sees one seamless timeline with clean Trip Title Breaks).
   - Gemini flags low/medium confidence or cross-trip pastes into a **Pending AI Draft** review card where you can reply to clarify, **Save Anyway (Override)**, or **Discard**.
   - Overwriting existing events or soft-canceling them requires explicitly checking **Allow AI to edit or cancel existing events** (events are soft-canceled with a 1-click **Restore Event** option, never hard-deleted).
   - Booking confirmation codes (`booking_ref`) and frequent-flyer/card/passport tokens are scrubbed before Gemini calls and excluded from the published family snapshot. Live tracking URLs are restricted to an allow-list of trusted carrier domains.
6. **Automatic Change-Detected Backups:** While open, the server checks `local_db.json` every `BACKUP_INTERVAL_SECS` (default 300s) and writes a dated backup to `BACKUP_DIR` (e.g., Google Drive) only when content changes (retaining `BACKUP_KEEP_COUNT=30`). Use the **Automatic Backups** card in `/admin` for on-demand backups.
7. **Publish to GitHub Pages:** Click **Publish & Push to GitHub** (or run `./scripts/publish.sh`). It encrypts dated scheduled events with AES-256-GCM + PBKDF2-SHA256 into `docs/itinerary.enc.json` and pushes via GitHub Contents API (when `GITHUB_REPO` + `GITHUB_TOKEN` are set, ideal for Azure) or local `git push`.

## Mobile PWA, Quick Check-In & Azure Container Apps ($0 Scale-to-Zero)

Both `/admin` (traveler) and `docs/index.html` (family) are installable PWAs with home-screen icons and service workers.

- **Traveler Quick Check-In (`/admin#checkin`):** One-tap **Arrived**, **Delayed** (optional revised ETA + family note; indefinite delays re-ping every 30 min), **Changed** (family note or optional Gemini itinerary adjustment), or **Canceled** — auto-republishes the encrypted snapshot and notifies subscribed family devices via Web Push.
- **Azure Container Apps CI/CD (`.github/workflows/deploy-azure.yml`):** Builds the multi-stage `Dockerfile`, publishes to `ghcr.io`, and deploys with `--min-replicas 0` (Azure Consumption plan free monthly grant).
- **15-Minute Check-In Reminder Cron (`.github/workflows/checkin-cron.yml`):** Calls `POST $AZURE_APP_URL/api/cron/checkins` with `X-Cron-Secret: $CRON_SECRET`.
- **Required GitHub / Azure Secrets (when deploying to Azure):**
  - GitHub Actions: `AZURE_CREDENTIALS`, `AZURE_RESOURCE_GROUP`, `AZURE_CONTAINER_APP_NAME`, `AZURE_APP_URL`, `CRON_SECRET`.
  - Container App env: `GEMINI_API_KEY`, `ITINERARY_VIEWER_PASSPHRASE`, `GITHUB_REPO`, `GITHUB_TOKEN` (fine-grained `Contents: Read & Write` on this repo only), `VAPID_PUBLIC_KEY`, `VAPID_PRIVATE_KEY`, `VAPID_SUBJECT`, `CRON_SECRET`.
  - Generate VAPID keys once with `npx web-push generate-vapid-keys`.

## GitHub Pages Setup (One-Time)

In your GitHub repo **Settings → Pages**:
- Source: **GitHub Actions** (uses [.github/workflows/pages.yml](.github/workflows/pages.yml) to auto-deploy `docs/` on every push to `main`).

Share your GitHub Pages URL + passphrase (or a 1-tap `#pass=<passphrase>` link) with family/friends. Plaintext trip data (`local_db.json`, `.env`, `inbox/`) is gitignored and never leaves your laptop unencrypted. `docs/robots.txt` + `<meta name="robots" content="noindex, nofollow">` keep the page off search engines.

## Quality Gate

```bash
./scripts/gate.sh
```

## License

Copyright (c) 2026 Cantus Works (Zachary Ernst). All rights reserved. See [LICENSE](LICENSE).
