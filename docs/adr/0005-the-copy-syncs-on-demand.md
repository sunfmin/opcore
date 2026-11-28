# The Copy syncs on demand

Felix, 2026-11-28: 「那个副本按需连接，不用固定时间连，用户想同步了再去连一下」.

## Context

The account's daily requests ran out on 2026-11-27: every process that
reaches 1Password spends one, and with a Life every read past it reached
1Password (ADR 0002, `docs/budget.md`).

## Decision

- **A tool chooses** how its Copy's reads sync (`Syncs`): **On demand**, or
  **a Life**, as ADR 0002 says. A `Duration` passed where `Syncs` is asked
  is a Life, so a tool that passes one is unchanged.
- **On demand**, `items` and `find` answer from the Copy with no sign-in,
  however old it is, except:
  - no Copy opens (first run, another token, damage): one Sync, which
    fails the read if it fails;
  - a `find` finds nothing: one Sync, then the answer, so a Secret made on
    another host is found without asking. A process that already tried a
    Sync (a miss, `sync`, a first run) makes no other. One that fails
    answers from the Copy with a warning naming the failure and the age.
- `sync` (a tool's `--fresh`) reaches 1Password as before; writes are
  staged and pushed together (ADR 0006).
- **Pending writes** are pushed by the next Sync: on demand, at `sync`, a
  miss or a first run (ADR 0003). While any wait, each read warns, on
  stderr and in `warning`, of their number, their file, and the command
  the tool gives (`OnDemand { push }`) that pushes them.
- The stale fallback (no Sync for one Life after one failed) is a Life's
  alone: on demand nothing is tried again because of age.

## Consequences

A read on demand spends nothing of the Budget or the account's requests; a
miss spends what a Sync does (`docs/budget.md`). An item changed on another
host reads as the Copy holds it until the person syncs: the tool's choice.

## Considered

- A longer Life: still one request per process past it, for no question
  the person asked.
- No Sync at a miss: an item made on another host reads as absent until
  the person thinks to sync.

Undo: a tool passes a Life again.
