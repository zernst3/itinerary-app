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
4. **Preview with time travel:** Click **Build Preview Snapshot**, then **Preview Live Page ↗** (opens `/preview/index.html?preview=1`). Use the **Preview Time Simulator** bar to scrub to any future travel day/time and see the exact **"Right Now"** banner and **"Up Next"** card your family will see.
5. **Publish to GitHub Pages:** Click **Publish & Push to GitHub** (or run `./scripts/publish.sh`). It encrypts dated events with AES-256-GCM + PBKDF2-SHA256 into `docs/itinerary.enc.json`, backs up `local_db.json` to `BACKUP_DIR`, commits, and pushes — triggering `.github/workflows/pages.yml` to redeploy automatically.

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
