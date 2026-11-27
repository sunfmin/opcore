# Upgrading the Core

The Core's `invoke` JSON is internal to the SDK and unversioned (ADR 0001):
a new `core.wasm` can change any answer. Take it from one SDK release, and
port opcore to that release's Go.

1. Download the release: `go mod download github.com/1password/onepassword-sdk-go@vX.Y.Z`.
   Copy its `internal/wasm/core.wasm` over `core/core.wasm`, uncompressed.
2. Set `CORE_SHA256` (`src/core.rs`) to `shasum -a 256 core/core.wasm`, and
   `SDK_VERSION` and `SDK_BUILD` to the tag and to `internal/release/version-build`.
   Copy the release's `LICENSE` over `LICENSE-core-wasm` if it changed.
3. Re-port against the release's generated Go, by diff from the last one:
   - internal/imported.go and internal/extism_core.go: the imports the
     host gives (`src/core.rs`, `linker`) and the exports it calls. A
     missing import fails `the_host_answers_every_import_and_the_core_starts`.
   - internal/core.go: the `init_client` config (`Client::with_core`).
   - items.go, vaults.go: each method's name and parameters (`src/client.rs`).
   - types.go: `Item`, `ItemField`, `ItemSection`, `ItemCreateParams`,
     `ItemOverview` and the batch responses (`src/item.rs`, `src/client.rs`).
   - errors.go: the error names (`RateLimitExceeded`).
4. `./gate.sh`.
5. With the sesame-scratch service account's token,
   `OPCORE_FIXTURE=1 ./contract.sh`: every step's checks pass, the item reads
   in `op item get` as `op` writes it, its reads and writes match ADR 0001's
   table (or the ADR is corrected), and nothing is left in the vault. It
   rewrites `tests/fixtures/item.json` from the new Core's answer: run the
   tests again and commit it.
