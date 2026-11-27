# opcore

1Password access for Rust command-line tools, through a service account: the
1Password SDK's own core WebAssembly module, run in [wasmi](https://github.com/wasmi-labs/wasmi)
inside the process. No `op` CLI, no C toolchain, one static binary on macOS,
Linux and Windows. Used by [optokens](https://github.com/sunfmin/optokens) and
[sesame](https://github.com/sunfmin/sesame).

It also keeps a sealed local copy of a vault's items, so a tool reads from
disk and spends as little of the service account's read and write budget as
it can.

Why it is built this way: [docs/adr/](docs/adr/).

## Use

`Client::sign_in(token, vault)` signs in; `list`, `get_all`, `get`,
`create_all`, `edit`, `archive_all` and `delete_all` work on items, typed as
the SDK models them (`src/item.rs`, which also says how each reads in `op`).
`cargo test` runs with no network, on a stand-in Core. `./contract.sh`, run by
hand with the token of the `sesame-scratch` service account, checks opcore
against real 1Password; [UPGRADING.md](UPGRADING.md) moves it to a new Core.

## License

MIT (LICENSE). The embedded `core.wasm` is 1Password's, from
`github.com/1password/onepassword-sdk-go`, MIT (LICENSE-core-wasm).
