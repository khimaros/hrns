HRNS_BIN := $(PWD)/target/debug/hrns

# TARGET selects a cross-compilation triple; unset builds for the host.
CARGO_TARGET := $(if $(TARGET),--target $(TARGET))
# LEVEL selects the default semver bump for `make bump` (patch|minor|major).
LEVEL ?= minor

# what `make clean-build` takes: cargo's output and the last integration run's
# request and log dumps. `make build` and `make test-integration` make them
# again offline. no clean-deps: crates live in ~/.cargo, shared with other repos.
CLEAN_BUILD := target dist tests/.artifacts tests/__pycache__ scripts/__pycache__
# `make clean-intermediates`: target less the top-level binaries in debug/ and
# release/, plus python and test scratch. the next build compiles crates again.
CLEAN_INTERMEDIATES := target
CLEAN_SCRATCH := tests/.artifacts tests/__pycache__ scripts/__pycache__

build:
	cargo build --workspace
.PHONY: build

build-release:
	RUSTFLAGS="$(strip $(RUSTFLAGS) --remap-path-prefix=$(CURDIR)=/src --remap-path-prefix=$(HOME)=/build)" \
		cargo build --workspace --release --locked $(CARGO_TARGET)
.PHONY: build-release

test:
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

precommit: lint test test-release build test-e2e
.PHONY: precommit

clean-build:
	rm -rf $(CLEAN_BUILD)
.PHONY: clean-build

clean-intermediates:
	for t in $(CLEAN_INTERMEDIATES); do [ ! -d $$t ] || { \
		find $$t -regextype posix-extended ! -type d ! -name CACHEDIR.TAG \
			\( -name '*.d' -o -name '*.rlib' -o ! -regex "$$t/([^/]+/)?(debug|release)/[^/]+" \) -delete && \
		find $$t -mindepth 1 -type d -empty -delete; } || exit 1; done
	rm -rf $(CLEAN_SCRATCH)
.PHONY: clean-intermediates

clean-deps:
.PHONY: clean-deps

clean: clean-build clean-deps
.PHONY: clean
