SHELL := /bin/bash

VERSION ?= $(shell sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
BUILD ?= $(shell git rev-list --count HEAD 2>/dev/null || echo 1)

APP := build/LiveWall.app
CONTENTS := $(APP)/Contents
ADAPTER := vendor/mediaremote-adapter
FRAMEWORK := build/MediaRemoteAdapter.framework
ADAPTER_SOURCES := $(wildcard $(ADAPTER)/src/adapter/*.m $(ADAPTER)/src/private/*.m $(ADAPTER)/src/utility/*.m)
ADAPTER_HEADERS := $(wildcard $(ADAPTER)/include/*.h $(ADAPTER)/src/*/*.h)
INSTALLED := /Applications/LiveWall.app
RUNNING = ps -axwwo comm= | grep -qxF '$(INSTALLED)/Contents/MacOS/LiveWall'

.DEFAULT_GOAL := app
.PHONY: help app install check fmt lint test e2e fixtures dev ctl clean $(FRAMEWORK)/MediaRemoteAdapter

help:
	@echo 'make              build build/LiveWall.app (VERSION=2.1.0 BUILD=42 override Info.plist)'
	@echo 'make install      build, replace /Applications/LiveWall.app and launch it'
	@echo 'make check        format check, clippy and unit tests, as in CI'
	@echo 'make fmt          format the code'
	@echo 'make e2e          end-to-end tests; they change the real desktop picture while running'
	@echo 'make dev          isolated dev app, rebuilt and relaunched on every change'
	@echo 'make ctl ARGS=…   run lwctl against the dev app'
	@echo 'make clean        remove target and build'

$(FRAMEWORK)/MediaRemoteAdapter: $(ADAPTER_SOURCES) $(ADAPTER_HEADERS) $(ADAPTER)/Info.plist
	rm -rf $(FRAMEWORK)
	mkdir -p $(FRAMEWORK)/Resources $(FRAMEWORK)/Headers
	clang -dynamiclib -fobjc-arc -fvisibility=default -O2 -mmacosx-version-min=15.0 -arch arm64 -arch x86_64 -I $(ADAPTER)/include -I $(ADAPTER)/src -framework Foundation -framework AppKit -framework UniformTypeIdentifiers -install_name @rpath/MediaRemoteAdapter.framework/MediaRemoteAdapter -o $@ $(ADAPTER_SOURCES)
	cp $(ADAPTER)/include/MediaRemoteAdapter.h $(FRAMEWORK)/Headers/
	cp $(ADAPTER)/LICENSE $(FRAMEWORK)/Resources/LICENSE
	cp $(ADAPTER)/Info.plist $(FRAMEWORK)/Resources/Info.plist
	codesign --force --deep --sign - $(FRAMEWORK)

app: $(FRAMEWORK)/MediaRemoteAdapter
	cargo build --release --locked --target-dir target --bin LiveWall --bin lwctl
	rm -rf $(APP)
	mkdir -p $(CONTENTS)/MacOS $(CONTENTS)/Resources
	cp target/release/LiveWall target/release/lwctl $(CONTENTS)/MacOS/
	cp resources/Info.plist $(CONTENTS)/Info.plist
	cp -R LICENSE resources/THIRD-PARTY.txt resources/en.lproj resources/ru.lproj $(CONTENTS)/Resources/
	cp -R $(FRAMEWORK) $(CONTENTS)/Resources/MediaRemoteAdapter.framework
	cp $(ADAPTER)/bin/mediaremote-adapter.pl $(CONTENTS)/Resources/mediaremote-adapter.pl
	iconutil -c icns resources/AppIcon.iconset -o $(CONTENTS)/Resources/AppIcon.icns
	plutil -replace CFBundleShortVersionString -string '$(VERSION)' $(CONTENTS)/Info.plist
	plutil -replace CFBundleVersion -string '$(BUILD)' $(CONTENTS)/Info.plist
	codesign --force --sign - $(CONTENTS)/MacOS/lwctl
	codesign --force --sign - $(CONTENTS)/Resources/MediaRemoteAdapter.framework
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

e2e: target/fixtures/clip-vp9.webm
	cargo test -p livewall --locked --test e2e -- --ignored

fixtures target/fixtures/clip-vp9.webm:
	scripts/fixtures.sh

dev:
	scripts/dev.sh

ctl:
	@source scripts/dev-env.sh && LIVEWALL_SOCKET="$$SOCKET" "$$CTL" $(ARGS)

clean:
	cargo clean
	rm -rf build
