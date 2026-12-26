SHELL := /bin/bash

VERSION ?= $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
BUILD ?= $(shell git rev-list --count HEAD 2>/dev/null || echo 1)

APP := build/LiveWall.app
CONTENTS := $(APP)/Contents
INSTALLED := /Applications/LiveWall.app
RUNNING = ps -axwwo comm= | grep -qxF '$(INSTALLED)/Contents/MacOS/LiveWall'
DEV = source scripts/dev-env.sh

.DEFAULT_GOAL := app
.PHONY: help app install check fmt lint test e2e fixtures dev dev-once dev-fresh dev-stop shot ctl clean

help:
	@echo 'make              build build/LiveWall.app (VERSION=2.1.0 BUILD=42 override Info.plist)'
	@echo 'make install      build, replace /Applications/LiveWall.app and launch it'
	@echo 'make check        format check, clippy and unit tests, as in CI'
	@echo 'make fmt          format the code'
	@echo 'make e2e          end-to-end tests; they change the real desktop picture while running'
	@echo 'make dev          isolated dev app, rebuilt and relaunched on every change'
	@echo 'make dev-once     isolated dev app, launched once and left running'
	@echo 'make dev-fresh    like dev-once, with a new library filled with fixtures'
	@echo 'make dev-stop     quit the dev app'
	@echo 'make shot         screenshot the dev app into target/dev/shot.png'
	@echo 'make ctl ARGS=…   run lwctl against the dev app'
	@echo 'make clean        remove target and build'

app:
	cargo build --release --locked --target-dir target --bin LiveWall --bin lwctl
	rm -rf $(APP)
	mkdir -p $(CONTENTS)/MacOS $(CONTENTS)/Resources
	cp target/release/LiveWall target/release/lwctl $(CONTENTS)/MacOS/
	cp resources/Info.plist $(CONTENTS)/Info.plist
	cp -R resources/en.lproj resources/ru.lproj $(CONTENTS)/Resources/
	iconutil -c icns resources/AppIcon.iconset -o $(CONTENTS)/Resources/AppIcon.icns
	plutil -replace CFBundleShortVersionString -string '$(VERSION)' $(CONTENTS)/Info.plist
	plutil -replace CFBundleVersion -string '$(BUILD)' $(CONTENTS)/Info.plist
	codesign --force --sign - $(CONTENTS)/MacOS/lwctl
	codesign --force --sign - $(APP)
	codesign --verify --strict $(APP)

install: app
	@if $(RUNNING); then env -u LIVEWALL_SOCKET $(INSTALLED)/Contents/MacOS/lwctl quit >/dev/null; fi
	@for _ in {1..40}; do $(RUNNING) || exit 0; sleep 0.25; done; \
		echo 'LiveWall is still running; quit it and try again.' >&2; exit 1
	rm -rf $(INSTALLED)
	ditto $(APP) $(INSTALLED)
	open $(INSTALLED)

check: lint test
	cargo fmt --all --check

fmt:
	cargo fmt --all

lint:
	cargo clippy --workspace --all-targets --locked -- -D warnings

test:
	cargo test --workspace --lib --bins --locked

e2e: target/fixtures/clip-h264-720p60.mp4
	for suite in desktop hotkeys ipc media; do \
		LW_E2E=1 cargo test -p livewall --locked --test e2e_$$suite || exit 1; \
	done

fixtures target/fixtures/clip-h264-720p60.mp4:
	scripts/fixtures.sh

dev:
	scripts/dev.sh

dev-once:
	scripts/dev.sh --once

dev-fresh:
	scripts/dev.sh --fresh --once

dev-stop:
	@$(DEV) && stop_app

shot:
	@$(DEV) && screencapture -x -o -l "$$(cat "$$WINDOW_FILE")" "$$SHOT" && echo "$$SHOT"

ctl:
	@$(DEV) && LIVEWALL_SOCKET="$$SOCKET" "$$CTL" $(ARGS)

clean:
	cargo clean
	rm -rf build
