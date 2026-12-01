# GEMINI.md — Standing Development Practices (`itinerary-app`)

Mechanical enforcement beats convention: run `./scripts/gate.sh` before every merge.

## 1. Machine Protection (Second Priority to Business Work)
- Cap Cargo parallelism to `CARGO_BUILD_JOBS=2`.
- Run **one** build or test suite at a time. Never run browser tests while Cargo is compiling.

## 2. Token Efficiency
- Keep test output quiet: `CARGO_BUILD_JOBS=2 cargo test -q 2>&1 | tail -40`.
- Search first, then read only the lines needed. Never read a file >1,000 lines in full.
- Match model tier to the task (lightweight for mechanical work/tests; top-tier for design, security, review).

## 3. Testing
- Prove every bug exists first with a regression test that fails before the fix and passes after.
- Never skip or weaken a failing test to get green.
- Run `./scripts/gate.sh` before every merge.

## 4. UI & Privacy
- One Chorale table per panel; filter buttons instead of multiple tables.
- Verify responsive layouts at `1440px`, `768px`, and `375px` wide (no horizontal overflow).
- External links (e.g., Google Maps) always open in a new tab (`target="_blank" rel="noopener noreferrer"`).
- **Never commit `local_db.json`, `.env`, or plaintext personal travel data** — only encrypted `docs/itinerary.enc.json` enters git.

## 5. Git & Process
- Stage files **by name** (never `git add -A`). Never use `git reset --hard` on main.
- Update docs in the same branch as code.
