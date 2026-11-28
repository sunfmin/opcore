# The account's daily requests count each read and write

Measured 2026-11-28. Supersedes ADR 0001's "each sign-in's first vault call: 1 read, 1 of the account's 1000/day", and its 1 read of `VaultsList`.

## Context

On the vault `sesame-scratch`, `op service-account ratelimit` read before and after each step (6 s settle; a ratelimit query alone moves nothing):

| Step | Reads | Writes | Account |
|---|---|---|---|
| `contract.sh`, all of it | 12 | 5 | +17 |
| optokens' end-to-end script | 47 | 12 | +59 |
| optokens `put --now` of a new Secret | 2 | 1 | +3 |
| a push of 3 creates, 1 edit, 2 deletes | 5 | 3 | +8 |
| a push of one edit | 3 | 1 | +4 |
| a push of 4 deletes | 2 | 1 | +3 |
| `get --fresh` | 1 | 0 | +1 |
| the first Sync on a new host (sign-in, `VaultsList`, `ItemsList`) | 1 | 0 | +1 |

Each step is one process, one sign-in, except the scripts.

## Decision

- The account's 1000 requests a day count every read and every write the token spends, not one per sign-in. The stand-in Core (`tests/stand/mod.rs`) derives a call's account cost from its reads and writes, and `tests/budget.rs` checks the steps above on it.
- `VaultsList` spends no read of its own: the first Sync's 1 read, and `contract.sh`'s `sign_in` 1 read and `list` 0, are the sign-in's first vault call.
- Spending the least of the Budget is spending the least of the account: ADR 0001's rule, and ADR 0006's staging, stand; a push's batch calls save the account a request for each read and write they fold.

## Considered

- One account request per process, as ADR 0001 said: each step above spent more than one.

Undo: give `stand::Budget` its own account count again.
