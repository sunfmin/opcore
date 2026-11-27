# Writes that cannot reach the vault wait in a factum log

Felix, 2026-11-27, the day the account's daily requests ran out:
「写入，应该让他能写，之后有额度了，同步上去就行了」.

## Decision

- **Beside the Copy**, `<copy>.pending` holds the writes the vault has not
  taken: a factum log on `factum-sealed`, keyed by HKDF-SHA256 of the token
  with its own context. The Copy stays droppable; this file never is: one
  that will not open is an error naming it, never rebuilt over.
- **A write waits** only when the vault cannot be reached (rate limit,
  network, 1Password unavailable), or behind writes waiting on its item. It
  is answered at once, with a warning. Any other refusal is its error.
- **Recorded** as an event in the item's stream: a create's params; an
  edit's change (fields set or removed by section and title, notes, tags,
  title), each with what it was; an archive or delete; the base version.
- **Read**: `items` and `find` apply the pending operations (a create has a
  local id until pushed, a removal hides its item); `pending` lists them.
- **Pushed** by each Sync that reaches the vault, after its list: one item
  at a time, in order, each replayed on the current item. The answer
  replaces the Copy's entry, no read back. A push the vault cannot take
  waits on factum's backoff; one it refuses is dropped with a warning.
- **A create at most once**: marked attempted before its call; an attempted
  create is looked for by title and tag in the Sync's items, and taken if
  there, made again if not. Edits and removals are safe to repeat.
- **Gone when empty**: a push that leaves nothing pending removes the
  file (not if a process wrote to it meanwhile), its pushed creates'
  local ids kept in the Copy. A new token then meets nothing to open.
- **Another token's** file, holding writes, does not fail reads: `items`
  and `find` answer the Copy without them, warning with its name; a Sync
  does not push them. A write is refused, calling nothing, as
  `Error::OtherToken` (fix: that token, or the file moved aside, losing
  what waits). A wrong key is told from damage (still an error) by
  factum-sealed's refusal.
- **The local write wins** a conflict; the warning names each part it
  overwrote that changed since the edit (field, title, notes, tags).

## Why a task, not an action

A factum action runs from the tick with a `Send` closure; the Client's Core
is not `Send`, and the push needs the Sync's items. A task is pulled by the
Sync on its own thread, and carries the ordering key. factum's `Unknown` is
held by the attempted mark, written before the call, so a lost answer is
reconciled whatever ended the attempt.

## Considered

- The queued whole item overwrites: loses another host's other fields.
- A conflict waits for a person: stuck, with no command to settle it.
- Every write through the log: one more list per write while online.

Undo: a conflicting push answers `Waits` in `Copy::replay`, and stays.
