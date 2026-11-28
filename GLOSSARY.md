# opcore

Reaches a 1Password vault through a service account, by running the 1Password SDK's core in-process.

## Language

**Core**:
The 1Password SDK's own WebAssembly module (`core.wasm`), pinned to one SDK release by its sha256. It speaks 1Password's protocol (sign-in, item crypto); opcore gives it its host functions and its HTTP.
_Avoid_: plugin, engine.

**Client**:
One signed-in session of the Core, for one service account token, living only in the Core instance's memory. Every process signs in anew: a Client cannot be saved or restored.
_Avoid_: session file, login.

**Budget**:
What a service account token may spend per hour on vault items: reads and writes, each counted by 1Password (`op service-account ratelimit`). Listing and batch-getting items spends no read.
_Avoid_: quota, rate (the account's daily request limit is separate).

**Copy**:
The sealed local copy of a vault's items, kept by item id with each item's version; derived from the vault, never its truth.
_Avoid_: cache (it answers whole commands, not single lookups), mirror.

**On demand**:
A Copy's reads sync only when the tool asks (`sync`), when there is no Copy, or when a `find` misses (once a process); never because of its age. The tool chooses it or a Life.
_Avoid_: lazy, manual sync.

**Life**:
How long a Copy answers without a sync, set by the tool that keeps it instead of On demand.
_Avoid_: TTL.

**Sync**:
Making the Copy the vault's again: one list of the vault, then one batch get of the items whose version changed.

**Pending write**:
A write the vault could not take (rate limit, network, 1Password unavailable), kept sealed beside the Copy until a Sync pushes it; reads show its result.
_Avoid_: queue, outbox (factum's word for actions).

**Staged write**:
A write a Copy on demand keeps as a pending write without trying 1Password, answered at once, until the tool pushes.
_Avoid_: draft, buffered write.

**Push**:
A Sync's replay of the pending writes on the vault's current items, in rounds: each round every item's first pending write, its creates and deletes batched; one item's writes in order. Staged writes go in one round, each item's folded into one.
_Avoid_: flush, upload.

**Fold**:
One item's staged writes made one operation before a push: a create and its edits one create, edits one put, any removal one removal, a create and its removal nothing.
_Avoid_: squash, merge (a merge is an edit's change made on the vault's current item).

**Local id**:
The id a pending create's item answers by until it is pushed; afterwards it names the vault's id.
_Avoid_: temp id.
