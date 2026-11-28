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

`Copy::open(path, token, vault, tool, syncs)` keeps the items a tool tags
with its own name sealed at `path`: `items` and `find` answer from disk with
no sign-in, `Syncs::OnDemand` however old the Copy is (a Sync only with no
Copy, at `sync`, or at a `find` that misses, once a process), a Life (a
`Duration`) within it. A Sync is one list and one batch
get of what changed, signed in to the vault id the Copy keeps (no vault
lookup), and its writes keep what the vault answered.

On demand, while pending writes wait, each read's warning names the tool's
command that pushes them (`OnDemand { push }`). Past its Life, a read whose Sync fails answers from the Copy with a warning on stderr
(`warning`), trying no Sync for one Life; `sync` fails. `others`
answers the vault's items without the tag that this process's last Sync
listed (no field), kept in memory only, never on disk. `Sealer` is
its seal (sesame's format), for a tool's own state.

A write the vault cannot take (rate limit, network, 1Password unavailable)
waits, sealed in `<path>.pending` (a [factum](https://github.com/sunfmin/factum)
log), and is answered at once: reads show it, `pending` lists the items
waiting, and the next Sync that reaches the vault pushes it, each edit
replayed on the current item, the creates and deletes in batch calls
(ADR 0004; what each operation spends is `docs/budget.md`).
`write_warnings` names what waited, what the vault refused and the fields
a push overwrote.

On demand, every write is staged that way, reaching no 1Password (ADR 0006):
`pending` lists each staged write (title, kind, when), and `push` sends them
all in one process, one of the account's requests, each item's writes folded
into one (a create and its removal send nothing).

The file goes once a push leaves nothing in it. One another token sealed
is left out of reads, with a `warning` naming it, and refuses writes with
`Error::OtherToken`.

`cargo test` runs with no network, on a stand-in Core. `./contract.sh`, run by
hand with the token of the `sesame-scratch` service account, checks opcore
against real 1Password; [UPGRADING.md](UPGRADING.md) moves it to a new Core.

## License

MIT (LICENSE). The embedded `core.wasm` is 1Password's, from
`github.com/1password/onepassword-sdk-go`, MIT (LICENSE-core-wasm).
