.PHONY: build-ui build release check check-templates dev-ui

build-ui:
	cd ui && npm ci && npm run build

build: build-ui
	cargo build --release

# Release binary with embedded UI. Built for the current host target; CI
# verifies the supported Linux/glibc release artefact.
release: build-ui
	cargo build --release -p kaien-core
	strip target/release/kaien
	@echo "Binary size: $$(du -sh target/release/kaien)"

# Fast local dev check (no UI build, no full compile)
check: check-templates
	cargo check
	cargo clippy -- -D warnings

check-templates:
	python3 -B scripts/validate-templates.py
	python3 -B scripts/test-templates.py
	python3 -B -m unittest discover -s examples/deployment-status

# Watch UI for dev
dev-ui:
	cd ui && npm run dev

install: release
	sudo cp target/release/kaien /usr/local/bin/
	@echo "Installed to /usr/local/bin/kaien"
