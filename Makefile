# Use cargo from PATH, or from the default rustup location.
CARGO ?= $(shell command -v cargo 2>/dev/null || echo $(HOME)/.cargo/bin/cargo)
NPM ?= npm

FRONTEND_SRC := $(shell find frontend/src -type f) frontend/index.html frontend/vite.config.ts frontend/tsconfig.json
FRONTEND_DIST := frontend/dist/index.html
NODE_MODULES := frontend/node_modules/.package-lock.json

# Extra arguments for the binary, e.g. `make run ARGS="--port 9000 --no-browser"`.
ARGS ?=

.PHONY: run build frontend test clean

## run: build everything (if needed) and start ConceptForge
run: $(FRONTEND_DIST)
	$(CARGO) run --release -- $(ARGS)

## build: build the release binary (target/release/conceptforge)
build: $(FRONTEND_DIST)
	$(CARGO) build --release

## frontend: build the web UI
frontend: $(FRONTEND_DIST)

## test: run the Rust tests (also regenerates frontend/src/bindings) and type-check the frontend
test: $(NODE_MODULES)
	$(CARGO) test
	cd frontend && $(NPM) run typecheck

## clean: remove build output (keeps the database and your output directory)
clean:
	$(CARGO) clean
	rm -rf frontend/dist frontend/node_modules

$(NODE_MODULES): frontend/package.json frontend/package-lock.json
	cd frontend && $(NPM) ci
	@touch $@

$(FRONTEND_DIST): $(NODE_MODULES) $(FRONTEND_SRC)
	cd frontend && $(NPM) run build
