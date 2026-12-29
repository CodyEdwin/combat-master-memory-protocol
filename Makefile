PATH := $(HOME)/.cargo/bin:$(PATH)
CARGO ?= cargo

.PHONY: all build test run clean fmt lint

all: build

build:
	$(CARGO) build --release

test:
	$(CARGO) test

run: build
	./target/release/cmread $(ARGS)

clean:
	$(CARGO) clean

fmt:
	$(CARGO) fmt

lint:
	$(CARGO) clippy --all-targets -- -D warnings
