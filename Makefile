# Makefile for the Elide toolkit workspace.

ifneq (,$(wildcard ./.env))
    include .env
    export
endif

define log
printf "[%s] [MAKE] [$(MAKECMDGOALS)] %s\n" "$$(date '+%Y-%m-%d %H:%M:%S')" "$(1)"
endef

.PHONY: install-deps
install-deps: ## Installs system build dependencies (C toolchain for the mp3 codec).
	@$(call log,Installing build-essential autoconf automake...)
	@sudo apt-get update && sudo apt-get install -y build-essential autoconf automake
	@$(call log,Build dependencies installed.)

.PHONY: install-pdfium
install-pdfium: ## Installs the shared libraries
	@$(call log,Installing PDFium shared library...)
	@chmod +x scripts/install/*.sh
	@./scripts/install/pdfium.sh
	@$(call log,PDFium installed.)

.PHONY: install-tools
install-tools: ## Installs CLI tools required for development.
	@$(call log,Checking cargo-watch...)
	@if ! command -v cargo-watch >/dev/null 2>&1; then \
		$(call log,Installing cargo-watch...); \
		cargo install cargo-watch --locked; \
		$(call log,cargo-watch installed.); \
	else \
		$(call log,cargo-watch already installed.); \
	fi

.PHONY: wasm-tools
wasm-tools: ## Installs the wasm32 target and wasm-pack.
	@$(call log,Adding wasm32 target...)
	@rustup target add wasm32-unknown-unknown
	@$(call log,Ensuring wasm-pack is installed...)
	@command -v wasm-pack >/dev/null 2>&1 || \
		cargo binstall wasm-pack --no-confirm || \
		cargo install wasm-pack --locked

.PHONY: wasm-pkg
wasm-pkg: wasm-tools ## Builds @nvisy/elide into packages/wasm/dist via wasm-pack.
	@$(call log,Building @nvisy/elide (release)...)
	@# wasm-pack reads the wasm-bindgen version from Cargo.lock and fetches a
	@# matching CLI itself; --no-pack skips its package.json so the hand-authored
	@# packages/wasm/package.json (with exports + publishConfig) is authoritative.
	@# --out-dir is relative to the crate manifest.
	@wasm-pack build crates/elide-wasm --release --target bundler --no-pack \
		--out-dir ../../packages/wasm/dist --out-name elide_wasm
	@# wasm-pack drops a `.gitignore` of `*` into the out-dir. npm honors nested
	@# .gitignore files, so leaving it makes `npm publish` exclude all of dist/
	@# (the wasm + bindings) despite the package's `files` allowlist. Remove it;
	@# dist/ is already ignored by the repo-root .gitignore.
	@rm -f packages/wasm/dist/.gitignore
	@$(call log,Generating Label constants from the builtin catalog...)
	@# Emits packages/wasm/label.{js,d.ts} from `cargo run --example labels`,
	@# so the JS `Label` set stays in sync with the Rust label catalog.
	@node scripts/wasm/gen-labels.mjs
	@$(call log,Copying logos from the master assets...)
	@mkdir -p packages/demo/public
	@cp .github/assets/logo.svg .github/assets/logo-text.svg .github/assets/logo-text-dark.svg packages/demo/public/
	@$(call log,Package built to packages/wasm/dist.)

.PHONY: wasm-demo
wasm-demo: wasm-pkg ## Builds the full browser demo (Vite app + wasm package).
	@$(call log,Building demo (Vite)...)
	@npm ci --prefer-offline && npm run build -w @nvisy/elide-demo
	@$(call log,Demo built to packages/demo/dist.)
	@$(call log,Preview it with: npm run preview -w @nvisy/elide-demo)

.PHONY: wasm-test
wasm-test: wasm-tools ## Runs the elide-wasm tests under Node via wasm-pack.
	@$(call log,Running elide-wasm tests...)
	@wasm-pack test --node crates/elide-wasm

.PHONY: wasm-dev
wasm-dev: wasm-pkg ## Runs the demo dev server with hot reload.
	@npm install && npm run dev -w @nvisy/elide-demo

.PHONY: lint
lint: ## Runs clippy and format check.
	@$(call log,Running format check...)
	@cargo fmt --all -- --check
	@$(call log,Running clippy...)
	@cargo clippy --workspace -- -D warnings
	@$(call log,Lint passed.)

.PHONY: doc
doc: ## Builds the API docs with all features (docsrs cfg, no deps).
	@$(call log,Building docs...)
	@RUSTDOCFLAGS="--cfg docsrs" cargo +nightly doc --all-features --no-deps
	@$(call log,Docs built.)

.PHONY: ci
ci: lint ## Runs all CI checks locally.
	@cargo check --workspace
	@cargo test --workspace
	@cargo build --workspace --release
	@$(call log,All CI checks passed!)

PDF_CORPUS ?= $(CURDIR)/target/pdf-corpus

.PHONY: test-pdf-placement
test-pdf-placement: ## Compares elide-pdf's glyph placement with PDFium's (needs PDFium).
	@$(call log,Fetching the PDF corpus into $(PDF_CORPUS)...)
	@uv run --quiet --script scripts/pdf/fetch-corpus.py "$(PDF_CORPUS)"
	@$(call log,Comparing glyph placement with PDFium...)
	@ELIDE_PDF_CORPUS="$(PDF_CORPUS)" cargo test -p elide-pdf --features render --lib render::differential -- --ignored
	@$(call log,Glyph placement matches PDFium.)

.PHONY: test-pdf-closing
test-pdf-closing: ## Removes values from the PDF corpus and checks the text closes up after each.
	@$(call log,Fetching the PDF corpus into $(PDF_CORPUS)...)
	@uv run --quiet --script scripts/pdf/fetch-corpus.py "$(PDF_CORPUS)"
	@$(call log,Removing values from the PDF corpus...)
	@ELIDE_PDF_CORPUS="$(PDF_CORPUS)" cargo test -p elide-pdf --lib content::text::corpus -- --ignored
	@$(call log,Every removal closes up.)

.PHONY: test-pdf-e2e
test-pdf-e2e: export ELIDE_E2E_PDF := $(ELIDE_E2E_PDF)
test-pdf-e2e: ## Redacts the PDF ELIDE_E2E_PDF names end to end (outputs in testdata/pdf).
	@test -f "$$ELIDE_E2E_PDF" || { echo "set ELIDE_E2E_PDF to the PDF to run"; exit 1; }
	@$(call log,Redacting the PDF ELIDE_E2E_PDF names...)
	@ELIDE_E2E_PDF="$$(cd "$$(dirname "$$ELIDE_E2E_PDF")" && pwd)/$$(basename "$$ELIDE_E2E_PDF")" cargo test -p elide --features codec-pdf-render,mocks --test format_pdf external -- --ignored --nocapture
	@$(call log,Redacted; outputs in crates/elide/tests/testdata/pdf.)

OOXML_SCHEMAS ?= $(CURDIR)/target/ooxml-schemas

.PHONY: gen-office-schema
gen-office-schema: ## Regenerates elide-office's schema allowlist from the pinned OOXML schemas.
	@$(call log,Fetching the OOXML schemas into $(OOXML_SCHEMAS)...)
	@uv run --quiet --script scripts/office/fetch-ooxml-schemas.py "$(OOXML_SCHEMAS)"
	@$(call log,Generating the schema allowlist...)
	@python3 scripts/office/gen-ooxml-schema.py "$(OOXML_SCHEMAS)"
	@$(call log,Schema allowlist generated.)

.PHONY: clean-testdata
clean-testdata: ## Removes generated e2e artifacts (testdata/audits, testdata/results).
	@$(call log,Cleaning generated e2e test artifacts...)
	@find . -type d -path '*/testdata/*' \( -name audits -o -name results \) | while read -r dir; do \
		find "$$dir" -type f ! -name .gitkeep -delete; \
	done
	@$(call log,Test artifacts cleaned.)

# `help` parses the `## …` doc comment after each target name and
# prints `target — description`. Keeping help auto-generated from
# the targets themselves means new targets don't need a manual
# entry to show up.
.PHONY: help
help:  ## Show this help.
	@awk 'BEGIN { FS = ":.*## " } /^[a-zA-Z0-9_.-]+:.*## / { printf "  %-14s  %s\n", $$1, $$2 }' $(MAKEFILE_LIST)
