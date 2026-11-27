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

## License

MIT (LICENSE). The embedded `core.wasm` is 1Password's, from
`github.com/1password/onepassword-sdk-go`, MIT (LICENSE-core-wasm).
