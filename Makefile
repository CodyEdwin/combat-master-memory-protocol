PATH := $(HOME)/.cargo/bin:$(PATH)
CARGO ?= cargo
CHAMS_DIR := chams

.PHONY: all build test run clean fmt lint cmaim overlay

all: build

build:
	$(CARGO) build --release
	cd $(CHAMS_DIR) && $(CARGO) build --release
	cd overlay && $(CARGO) build --release
	cd cmaim && $(CARGO) build --release

cmaim: overlay
	cd cmaim && $(CARGO) build --release

overlay:
	cd overlay && $(CARGO) build --release

test:
	$(CARGO) test
	cd $(CHAMS_DIR) && $(CARGO) test
	cd overlay && $(CARGO) test
	cd cmaim && $(CARGO) test

run: build
	./target/release/cmread $(ARGS)

clean:
	$(CARGO) clean
	cd $(CHAMS_DIR) && $(CARGO) clean
	cd overlay && $(CARGO) clean
	cd cmaim && $(CARGO) clean

fmt:
	$(CARGO) fmt
	cd $(CHAMS_DIR) && $(CARGO) fmt
	cd overlay && $(CARGO) fmt
	cd cmaim && $(CARGO) fmt

lint:
	$(CARGO) clippy --all-targets -- -D warnings
	cd $(CHAMS_DIR) && $(CARGO) clippy --all-targets -- -D warnings
	cd overlay && $(CARGO) clippy --all-targets -- -D warnings
	cd cmaim && $(CARGO) clippy --all-targets -- -D warnings
