# On demand, writes are staged and pushed together

Felix, 2026-11-28: 「用户积累了一定的更改之后，一定要用批量处理更新上去，尽量减少使用次数」.

## Context

Each process that reaches 1Password signs in and spends a read, and each
write is a call of its own (`docs/budget.md`): ten `put`s of a tool are ten
processes, ten writes, and the account's daily requests count each read and
write (ADR 0007).

## Decision

- **On demand stages** (ADR 0005): `create_all`, `edit`, `archive_all` and
  `delete_all` reach no 1Password. Each is a pending write (ADR 0003,
  sealed, owner-only), answered at once as a read shows it, its write
  warning saying it is staged and naming the tool's push command. On demand
  the person chose when 1Password is reached; a write is no exception.
- **A Life writes through**, as before: its tool chose to be current.
- **`pending`** lists each staged write: the item's title, the kind, when.
- **`push`** sends them all in one process:
  one sign-in, one `ItemsList`, one `ItemsGetAll` of what changed and of
  the items to edit, so each is merged on the item as 1Password holds it
  then (ADR 0003), the creates in one `ItemsCreateAll`, one `ItemsPut` per
  item edited (the Core v0.4.1 has no batch put or archive), the deletes in
  one `ItemsDeleteAll` per `BATCH_MOST`, then the pull of a Sync from the
  same list. Any Sync on demand (`sync`, a miss) is a push when anything is
  staged.
- **Folded**: one item's staged writes are one operation, in one round: a
  create and its edits one create of the final fields; edits one put; edits
  and a delete one delete; edits and an archive a put, then the archive, so
  a restore shows them; a create and its removal nothing, no call at all.
  An attempted create (ADR 0003) is sent alone, as it was, the rest after.

## Considered

- Folding a Life's pending writes too: they are rare, and their pushes
  keep ADR 0004's rounds unchanged.
- A write through on demand when 1Password answers: one request a write,
  the cost this ADR removes.

Undo: `Copy::staging` answers false; writes then go through on demand too.
