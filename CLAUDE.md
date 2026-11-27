# opcore

`./gate.sh` is done. Decisions are in `docs/adr/`; the words in `GLOSSARY.md`.

## Invariants

- No C: every dependency builds with no C compiler on the five targets of `rust-toolchain.toml` (ADR 0001). The gate checks it.
- Spend the least of the service account's budget: never a read where a list or a batch answers the same, never a read back of what was just written (ADR 0001).
- The host's `http_request` reaches only `*.1password.com` over HTTPS; any other URL is refused (ADR 0001).
- No secret (token, value, session key) is on disk in plaintext or in any process's command line (ADR 0002).
