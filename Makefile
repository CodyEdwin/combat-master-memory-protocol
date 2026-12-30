PATH := $(HOME)/.cargo/bin:$(PATH)
CARGO ?= cargo
CHAMS_DIR := chams

.PHONY: all build test run clean fmt lint

all: build

build:
	$(CARGO) build --release
	cd $(CHAMS_DIR) && $(CARGO) build --release

test:
	$(CARGO) test
	cd $(CHAMS_DIR) && $(CARGO) test

run: build
	./target/release/cmread $(ARGS)

clean:
	$(CARGO) clean
	cd $(CHAMS_DIR) && $(CARGO) clean

fmt:
	$(CARGO) fmt
	cd $(CHAMS_DIR) && $(CARGO) fmt

lint:
	$(CARGO) clippy --all-targets -- -D warnings
	cd $(CHAMS_DIR) && $(CARGO) clippy --all-targets -- -D warnings
