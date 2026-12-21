HRNS_BIN := $(PWD)/target/$(if $(TARGET),$(TARGET)/)release/hrns

# TARGET selects a cross-compilation triple; unset builds for the host.
CARGO_TARGET := $(if $(TARGET),--target $(TARGET))
# LEVEL selects the default semver bump for `make bump` (patch|minor|major).
LEVEL ?= minor

# what `make clean-build` takes: cargo's output, dist/, and test scratch.
# no clean-deps: crates live in ~/.cargo, shared with other repos.
CLEAN_BUILD := target dist tests/.artifacts tests/__pycache__ scripts/__pycache__
# `make clean-intermediates`: target less the top-level binaries in release/,
# stripping debug builds, heavy intermediates, and python/test scratch.
CLEAN_INTERMEDIATES := target
CLEAN_SCRATCH := tests/.artifacts tests/__pycache__ scripts/__pycache__

build: build-release
.PHONY: build

build-release:
	RUSTFLAGS="$(strip $(RUSTFLAGS) --remap-path-prefix=$(CURDIR)=/src --remap-path-prefix=$(HOME)=/build)" \
		cargo build --workspace --release --locked $(CARGO_TARGET)
.PHONY: build-release

test: test-release
	cargo test --workspace
.PHONY: test

test-release:
	python3 ./tests/release_workflow_test.py
.PHONY: test-release

test-integration: build
	HRNS_BIN=$(HRNS_BIN) python3 ./tests/hrns_integration_test.py
.PHONY: test-integration

test-e2e: test-integration
.PHONY: test-e2e

lint:
	cargo check --workspace
	cargo clippy --workspace
.PHONY: lint

format:
	cargo fmt
.PHONY: format

bump:
	python3 ./scripts/bump.py --level "$(LEVEL)" $(if $(VERSION),--version "$(VERSION)")
.PHONY: bump

media: build
	HRNS_BIN=$(HRNS_BIN) python3 ./scripts/capture_media.py
.PHONY: media

release: build
	@ver="$$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["package"]["version"])')"; \
	triple="$(or $(TARGET),$$(rustc -vV | awk '/^host:/ { print $$2 }'))"; \
	name="hrns-v$${ver}-$${triple}"; \
	mkdir -p "dist/$${name}"; \
	cp "$(HRNS_BIN)" "dist/$${name}/"; \
	for f in LICENSE README.md hrns.example.toml; do [ -f "$$f" ] && cp "$$f" "dist/$${name}/"; done; \
	tar -C dist -czf "dist/$${name}.tar.gz" "$${name}"; \
	rm -rf "dist/$${name}"; \
	(cd dist && LC_ALL=C sha256sum hrns-*.tar.gz > SHA256SUMS)
.PHONY: release

precommit: lint build test test-e2e
.PHONY: precommit

clean-build:
	rm -rf $(CLEAN_BUILD)
.PHONY: clean-build

clean-intermediates:
	for t in $(CLEAN_INTERMEDIATES); do [ ! -d $$t ] || { \
		find $$t -regextype posix-extended ! -type d ! -name CACHEDIR.TAG \
			\( -name '*.d' -o -name '*.rlib' -o -name '.cargo*' -o ! -regex "$$t/([^/]+/)?release/[^/]+" \) -delete && \
		find $$t -mindepth 1 -type d -empty -delete; } || exit 1; done
	rm -rf $(CLEAN_SCRATCH)
.PHONY: clean-intermediates

clean-deps:
.PHONY: clean-deps

clean: clean-build clean-deps
.PHONY: clean
