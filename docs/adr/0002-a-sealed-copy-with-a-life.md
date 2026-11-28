# A sealed Copy of a vault's items, answered within its Life

ADR 0005 makes the Life a tool's choice beside On demand; what this one says
of the Life holds for a tool that chooses one.

Felix, 2026-11-27, control session, on this repo's plan.

## Decision

- **The Copy** is each item of the vault a tool asks for (by tag), as the
  Core gives it, keyed by id, with its version, and when it last synced.
  The vault is the truth; the Copy is derived and may be dropped at any time.
- **Within its Life**, the Copy answers with no network and no sign-in. Past
  it, or when the tool asks for a fresh answer, a Sync: one `ItemsList`, then
  one `ItemsGetAll` of the items whose `updatedAt` is not the Copy's (a listing carries no version); items the
  list lacks leave the Copy. Neither spends a read past the sign-in's.
- **The Copy keeps its vault's id** in the sealed file and signs in with it,
  so a Sync makes no `VaultsList` once the Copy knows the vault: a round
  trip saved (~551 ms per Sync), not the read, which the sign-in's first
  vault call spends whichever it is (ADR 0001). A call on the kept id that fails finds the
  vault again by one `VaultsList`: a changed id retries that call once; a
  vault no longer listed is `NoVault`. A file without the id opens, and
  learns it at its first sign-in.
- **A write** goes to the vault, and what it returns becomes the Copy's
  entry, version included: no read back.
- **Sealed at rest**: one file, XChaCha20-Poly1305 with a random nonce, its
  key HKDF-SHA256 of the service account token with the vault's name and the
  tool's name as context; written beside and renamed over; owner-only. A
  Copy that does not open (another token, another vault, damage, an older
  format) is dropped and rebuilt by a Sync. The same seal is offered to
  tools for their own state (sesame's copy).
- **A read past the Life whose Sync fails** answers from the Copy as held,
  if it ever synced, with one stderr line naming the failure and the age.
  The failure is sealed with the Copy: no read syncs again for one Life.
  No bound on the age yet.
- **Each tool sets its Life**: optokens 5 minutes with `--fresh`; sesame its
  own rules (sesame ADR 0002).

## Consequences

A stale answer is preferred to none for reads: a tool that cannot read its
token cannot start. An asked-for Sync (`sync`, `--fresh`) still fails. A write that cannot
reach the vault waits, and lands on the current item (ADR 0003).

## Considered options

- A failed Sync fails the read; or answers stale up to a maximum age (a
  second knob, no case yet).
- Sync on every command: always current, but a sign-in and a list each time
  (about 4.2 s per command, ADR 0001).
- SQLite or SQLCipher: C (ADR 0001), and nothing here needs SQL.

Undo: a tool passes a Life of zero. A failed Sync failing the read again:
`within_life` returns the Sync's error.
