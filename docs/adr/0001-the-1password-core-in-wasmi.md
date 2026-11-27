# Reach 1Password through the SDK's core WebAssembly in wasmi, not `op`

Felix, 2026-11-27, control session: one package for optokens and sesame, on the core WebAssembly, not `op` (「这个包用 core 的 WebAssembly 吧，不用 OP 了」), spending as few reads and writes as it can (「尽量的少使用读和写的次数」).

## Context

Through `op`, `optokens list` of the vault `devbox` (82 items) took over 60 s and 82 reads: `op item get` spends one read of the Budget per item. The Go SDK v0.4.1 is a shell over `core.wasm` (9.5 MB, MIT). Measured 2026-11-27, `op service-account ratelimit` before and after each call:

| Call | Reads | Writes | Time |
|---|---|---|---|
| `init_client` (sign-in) | 0 | 0 | 3216 ms |
| `ItemsList` | 0 | 0 | 1011 ms |
| `ItemsGetAll` | 0 | 0 | 779 ms |
| `ItemsGet` | 1 | 0 | 732 ms |
| `ItemsCreateAll` / `ItemsDeleteAll` (5) | 1 | 1 | |
| `ItemsPut`, `ItemsArchive` | 2 | 1 | |
| `VaultsList` | 1 | 0 | 551 ms |
| `ItemsDelete` (an archived item: `ItemsDeleteAll` refuses one) | 2 | 1 | |

Each sign-in's first vault call: 1 read, 1 of the account's 1000/day; the rows follow it.

On wasmi, through opcore (`contract.sh`, 2026-11-27): the same reads and writes; `init_client` 3217 to 3253 ms.

Batch limits, measured 2026-11-27 on `sesame-scratch`: `ItemsGetAll` and `ItemsDeleteAll` take at most 50 ids and refuse more whole, before any network call ("you can only retrieve up to 50 items at once"), spending nothing. `ItemsCreateAll` took 51 in one call (1 read, 1 write, 1983 ms): no limit at 51.

## Decision

- The Core runs in wasmi (pure Rust). opcore implements its imports: the 16 extism kernel functions it uses and the four 1Password ones. HTTP is rustls with graviola.
- No C. extism with `default-features = false` still builds zstd-sys and wasmtime's C; wasmi 2.0.3 builds all five targets with `CC=false` (measured 2026-11-27).
- `core.wasm` is embedded, uncompressed, pinned by sha256, with 1Password's notice in LICENSE-core-wasm. A binary is about 12 MB.
- The least Budget: lists are `ItemsList`, reads `ItemsGetAll`, several creates or removes one batch call (`ItemsGetAll` and `ItemsDeleteAll` one per 50 ids, the Core's most: `BATCH_MOST`), and what a write returns is kept, not read back.
- The host's `http_request` reaches only `https://*.1password.com`.
- A rate limit is not retried: the error names 1Password's answer.
- The Core's `invoke` JSON is SDK-internal and unversioned. An answer opcore cannot parse says the Core may be out of date and points at the upgrade steps. An upgrade re-ports against that release's generated Go and runs the contract script on the vault `sesame-scratch`; the gate runs no real 1Password.

## Considered options

- `op`: a read per item, a process per request.
- extism: C. wasmtime: 7 to 8 times faster than wasmi, but C on unix and a 2 s compile.

Each process signs in anew (no Client can be saved); above 6 s under wasmi the plan goes back to Felix. mytokens (Swift) keeps `op`.

Undo: optokens and sesame each keep one store seam; put `op` back behind it.
