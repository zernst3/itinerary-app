# itinerary-app build helpers

# Run quality gates
.PHONY: check
check:
	cargo fmt --all -- --check
	cargo clippy --all-targets --workspace -- -D warnings
	cargo check --workspace

# Serve the fullstack dev server via dx CLI.
# Automatically binds to localhost:8080.
# Runs in release to keep Wasm bundle size small for browser loading.
.PHONY: serve
serve:
	-pkill -9 -f "dx serve" 2>/dev/null; pkill -9 -f "target/dx" 2>/dev/null; pkill -9 -f "wasm-opt" 2>/dev/null; lsof -ti:8080 | xargs -r kill -9 2>/dev/null; sleep 1
	LOCAL_DEV=true dx serve --platform web --release

# Production bundle (what the Docker builder runs)
.PHONY: bundle
bundle:
	dx bundle --platform web --release
