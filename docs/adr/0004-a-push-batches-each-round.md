# A push sends each round of pending writes in batches

Felix, 2026-11-28: 「往上面同步更新的时候，也是要用批量的操作，尽量使用少的限制」
and 「先用模拟的都测好，记录好使用了多少额度」.

## Context

A push of one Core call per pending write (ADR 0003) spent a write per
create and per delete, where `ItemsCreateAll` and `ItemsDeleteAll` of many
cost one read and one write, as of one (ADR 0001).

## Decision

- **Rounds**: each round replays every item's first pending write on the
  current item, so one item's writes reach the vault in order, each after
  the one before it; across items no order holds.
- **Batched**: a round's creates are one `ItemsCreateAll`, and its deletes
  one `ItemsDeleteAll` per `BATCH_MOST` ids, each item's outcome read from
  the batch's answer.
- One item the vault refuses leaves the others landed, and is dropped or
  waits as it would alone. Once the vault cannot be reached, the rest of
  the round waits, calling nothing.
- Edits and archives are one `ItemsPut` or `ItemsArchive` each: the Core
  v0.4.1 has no batch of them.
- An attempted create is looked for in the Sync's one list, whatever their
  number.
- **Counted**: the stand-in Core sums what each call spends, by ADR 0001's
  table (`tests/stand/mod.rs`, which `tests/budget.rs` checks against it);
  every test of the Client, the Copy and the pending writes asserts it,
  and `tests/budget.rs` writes each operation's to `docs/budget.md`,
  failing when the file is stale.

## Considered

- One call per write: a write of the Budget per item.
- An order across items: a round per write, nothing to batch.

Undo: `Copy::replay` sends each operation of a round alone.
