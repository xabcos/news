APP := news
IMAGE ?= proxyxai/news
# Deployment images are always linux/amd64, even when built on an arm64 Mac.
PLATFORM ?= linux/amd64
VERSION ?= rust

.PHONY: check test integration-test fmt fmt-check clippy audit js-check compose-check release-check run docker-build docker-up-local docker-down

check:
	cargo check --locked --all-targets

test:
	cargo test --locked --all-targets

integration-test:
	cargo test --locked postgres_ -- --ignored

fmt:
	cargo fmt --all

fmt-check:
	cargo fmt --all -- --check

clippy:
	cargo clippy --locked --all-targets -- -D warnings

# Not part of release-check: CI runs `make release-check` on a runner without cargo-audit.
# Run this locally, or install cargo-audit in the workflow before wiring it in.
audit:
	cargo audit

js-check:
	@node --test tests/feed.test.js
	@for file in pages/*.js pages/me/*.js; do node --check "$$file" || exit; done

compose-check:
	docker compose config >/dev/null
	docker compose -f docker-compose.yml -f docker-compose.local.yml config >/dev/null

release-check: fmt-check test clippy js-check compose-check
	@echo "OK: $(APP) release checks passed."

run:
	cargo run

docker-build:
	docker build --platform $(PLATFORM) -t $(IMAGE):$(VERSION) .

docker-up-local:
	docker compose -f docker-compose.yml -f docker-compose.local.yml up -d --build

docker-down:
	docker compose down
