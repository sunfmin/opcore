//! The Copy (ADR 0002): the items a tool tags with its own name, sealed on
//! disk, answered with no network on demand (ADR 0005) or within its Life.
//! On demand, a read syncs only with no Copy, or at a `find` that misses
//! (once a process); its warning names the command that pushes what waits. A Sync is one `list` and
//! one `get_all` of what changed; a write keeps what the Client answered.
//! The vault's items without the tag that a Sync listed are kept in memory
//! only (`others`), never sealed: they are not the Copy's. The Copy keeps
//! its vault's id and signs in with it: a Sync makes no `VaultsList`.
//! A read past the Life whose Sync fails answers from a Copy that synced
//! before, with a warning, and tries no Sync again for one Life.
//!
//! A write that cannot reach the vault waits in the pending writes beside
//! it (ADR 0003, `pending`), and reads answer the Copy with them applied;
//! each Sync that reaches the vault pushes them, a round's creates and
//! deletes each one batch call. On demand every write is staged there,
//! calling nothing, and `push` sends them in one process, each item's
//! writes folded into one (ADR 0006).
use crate::change::{Change, created};
use crate::client::{Client, Error};
use crate::core::{Core, Wasm};
use crate::item::{Item, ItemParams, Listed};
use crate::pending::{Folded, Log, Op, Pending, Pushed, Reading, Stream, fold};
use crate::private;
use crate::sealed::{self, Sealer};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// What the file holds, sealed.
#[derive(Default, Serialize, Deserialize)]
struct Held {
    /// Seconds since the Unix epoch; 0, never.
    synced_at: u64,
    items: BTreeMap<String, Item>,
    /// The vault's id, as a `VaultsList` found it; absent in a file from
    /// before it was kept, and until the first sign-in.
    vault_id: Option<String>,
    /// The last Sync a read made, if it failed; gone at one that succeeds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failed: Option<Failed>,
    /// A pushed create's local id to its vault id, and back, kept from the
    /// pending writes, whose file goes once nothing waits in it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    ids: BTreeMap<String, String>,
}

/// A Sync that failed: when (seconds since the Unix epoch), and why, as the
/// `Error` says it (scrubbed of the token, holding no value).
#[derive(Serialize, Deserialize)]
struct Failed {
    at: u64,
    why: String,
}

/// Signs in, to the vault id given if any.
type SignIn<C> = Box<dyn FnOnce(Option<&str>) -> Result<Client<C>, Error>>;

/// This process's sign-in: not yet tried, signed in, or failed (and not
/// tried again: every call answers its error).
enum Session<C: Core> {
    Out(SignIn<C>),
    In(Client<C>),
    Refused(Error),
}

/// An item with a write that is not in the vault yet (ADR 0003): its id as
/// reads give it (a local id for a create not yet pushed), its title, and
/// the write: `create`, `edit`, `archive` or `delete`, and when it was
/// written (the Unix epoch for one recorded before this was kept).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingWrite {
    pub id: String,
    pub title: String,
    pub write: &'static str,
    pub at: SystemTime,
}

/// When the Copy's reads sync (ADR 0005), the tool's choice. A `Duration`
/// is a Life.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Syncs {
    /// Never because of age: only `sync`, with no Copy that opens, or at a
    /// `find` that misses, once a process. `push` is the tool's command that
    /// syncs (`optokens --fresh`), which a read's warning names while
    /// pending writes wait.
    OnDemand { push: String },
    /// Synced at a read past this long after the last Sync.
    Life(Duration),
}

impl From<Duration> for Syncs {
    fn from(life: Duration) -> Syncs {
        Syncs::Life(life)
    }
}

/// The Copy with its pending writes applied, as reads answer it.
struct View {
    items: BTreeMap<String, Item>,
    pending: Vec<PendingWrite>,
    /// A pushed create's local id to its vault id, and back.
    ids: BTreeMap<String, String>,
}

pub struct Copy<C: Core = Wasm> {
    path: PathBuf,
    sealer: Sealer,
    tag: String,
    syncs: Syncs,
    /// This process tried a Sync: on demand, a miss syncs no more.
    tried: bool,
    held: Held,
    /// The untagged items the last Sync of this process listed.
    others: Option<Vec<Listed>>,
    session: Session<C>,
    /// Why the last read answered from a Copy as held, or what waits.
    warning: Option<String>,
    /// The pending writes' file and key, and the log once opened.
    log_path: PathBuf,
    log_key: [u8; 32],
    log: Option<Log>,
    /// Built at a read, dropped at any change.
    view: Option<View>,
    /// The view left out pending writes another token sealed: why.
    left_out: Option<String>,
    /// What this process's writes and pushes warned.
    write_warnings: Vec<String>,
}

impl Copy<Wasm> {
    /// `tool`'s Copy of the items it tags `tool` in `vault`, kept at `path`
    /// whose reads sync as `syncs` says (`Syncs`; a `Duration`, its Life).
    /// A file that does not open (another token, vault or tool, damage, an
    /// older format) is an empty Copy, which the first answer syncs. Signs
    /// in only when it syncs or writes. Its pending writes are kept at
    /// `path` + `.pending`.
    pub fn open(
        path: &Path,
        token: &str,
        vault: &str,
        tool: &str,
        syncs: impl Into<Syncs>,
    ) -> Copy<Wasm> {
        let (t, v) = (token.to_string(), vault.to_string());
        let sign_in = Box::new(move |known: Option<&str>| Client::sign_in_to(&t, &v, known));
        Copy::with(path, token, vault, tool, syncs.into(), sign_in)
    }
}

impl<C: Core + 'static> Copy<C> {
    /// As `open`, signing in on `core` (the real one, or a stand-in).
    pub fn with_core(
        core: C,
        path: &Path,
        token: &str,
        vault: &str,
        tool: &str,
        syncs: impl Into<Syncs>,
    ) -> Copy<C> {
        let (t, v) = (token.to_string(), vault.to_string());
        let sign_in =
            Box::new(move |known: Option<&str>| Client::with_core_to(core, &t, &v, known));
        Copy::with(path, token, vault, tool, syncs.into(), sign_in)
    }
}

impl<C: Core> Copy<C> {
    fn with(
        path: &Path,
        token: &str,
        vault: &str,
        tool: &str,
        syncs: Syncs,
        sign_in: SignIn<C>,
    ) -> Copy<C> {
        let sealer = Sealer::new(token, &format!("{tool}'s copy of 1Password vault {vault}"));
        let held = std::fs::read(path)
            .ok()
            .and_then(|b| sealer.open(&b))
            .and_then(|plain| serde_json::from_slice(&plain).ok())
            .unwrap_or_default();
        let mut log_path = path.as_os_str().to_os_string();
        log_path.push(".pending");
        let context = format!("{tool}'s pending writes to 1Password vault {vault}");
        Copy {
            path: path.to_path_buf(),
            sealer,
            tag: tool.to_string(),
            syncs,
            tried: false,
            held,
            others: None,
            session: Session::Out(sign_in),
            warning: None,
            log_path: log_path.into(),
            log_key: sealed::key(token, &context),
            log: None,
            view: None,
            left_out: None,
            write_warnings: Vec::new(),
        }
    }

    /// Every item of the Copy, by id, its pending writes applied; synced
    /// first if there is no Copy or it is past its Life, or as held if that
    /// Sync fails (`warning`).
    pub fn items(&mut self) -> Result<Vec<&Item>, Error> {
        self.current()?;
        Ok(self.answer()?.items.values().collect())
    }

    /// The item with id (a local id among them) or title `query`, if the
    /// Copy holds one, its pending writes applied; synced first as `items`
    /// is. On demand, a miss syncs once a process, then answers; as held,
    /// with a warning, if that Sync fails.
    pub fn find(&mut self, query: &str) -> Result<Option<&Item>, Error> {
        self.current()?;
        let on_demand = matches!(self.syncs, Syncs::OnDemand { .. });
        if on_demand
            && !self.tried
            && lookup(self.view()?, query).is_none()
            && let Err(e) = self.sync()
        {
            self.stale(&e.to_string());
        }
        Ok(lookup(self.answer()?, query))
    }

    /// The items with writes not in the vault yet, in the order they wait,
    /// so a tool can mark them. No Sync, no network.
    pub fn pending(&mut self) -> Result<Vec<PendingWrite>, Error> {
        Ok(self.view()?.pending.clone())
    }

    /// The vault's active items without the tool's tag (id, title, tags,
    /// `updatedAt`: no field) that the last Sync of this process listed;
    /// `None` when this process has not synced. Never on disk. A tool that
    /// must see them (a title another item holds) calls `sync` first.
    pub fn others(&self) -> Option<&[Listed]> {
        self.others.as_deref()
    }

    /// Why the last `items` or `find` answered from the Copy as held, which
    /// it also wrote to stderr: the Sync failed (now, or, with a Life,
    /// within one Life before, when it is not tried again). Names the
    /// failure and the Copy's age, never a value. Or, as well, that it left
    /// out the pending writes another token sealed, naming their file
    /// (`Error::OtherToken`); or, on demand, that pending writes wait, and
    /// the tool's command that pushes them. `None`, a current answer.
    pub fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }

    /// What this process's writes and pushes warned, each also on stderr:
    /// a write that waits for the vault, a pending write the vault refused
    /// (dropped), the fields a pushed edit overwrote that changed in the
    /// vault since it was made. Names items and fields, never a value.
    pub fn write_warnings(&self) -> &[String] {
        &self.write_warnings
    }

    /// A read's first step: its warning cleared, then a Sync if there is
    /// no Copy, or, with a Life, `within_life`.
    fn current(&mut self) -> Result<(), Error> {
        self.warning = None;
        match self.syncs {
            Syncs::Life(life) => self.within_life(life),
            Syncs::OnDemand { .. } if self.held.synced_at == 0 => self.sync(),
            Syncs::OnDemand { .. } => Ok(()),
        }
    }

    /// What a read answers: the view, warning (stderr and `warning`) if it
    /// left out another token's pending writes, and, on demand, while any
    /// wait, of the command that pushes them.
    fn answer(&mut self) -> Result<&View, Error> {
        let waiting = self.view()?.pending.len();
        if let Some(w) = self.left_out.clone() {
            self.warn(w);
        }
        if let (Syncs::OnDemand { push }, 1..) = (&self.syncs, waiting) {
            let w = format!(
                "{waiting} pending write(s) wait in `{}`; `{push}` pushes them",
                self.log_path.display()
            );
            self.warn(w);
        }
        self.view()
    }

    /// `w` on stderr, and in `warning` after what it holds.
    fn warn(&mut self, w: String) {
        eprintln!("warning: {w}");
        let both = |b| format!("{b}; {w}");
        self.warning = Some(self.warning.take().map_or_else(|| w.clone(), both));
    }

    /// The read answers from the Copy as held, the Sync having failed for `why`.
    fn stale(&mut self, why: &str) {
        let w = format!(
            "1Password could not be synced ({why}); answering from the local copy synced {} ago",
            age(now().saturating_sub(self.held.synced_at))
        );
        self.warn(w);
    }

    /// Past its Life, a Sync; one that fails leaves the Copy as held, with
    /// a warning, if it ever synced. No Sync within a Life of one failed.
    fn within_life(&mut self, life: Duration) -> Result<(), Error> {
        let now = now();
        let synced = self.held.synced_at;
        let within = |at: u64| Duration::from_secs(now.saturating_sub(at)) < life;
        if synced != 0 && within(synced) {
            return Ok(());
        }
        let why = match &self.held.failed {
            Some(f) if synced != 0 && within(f.at) => f.why.clone(),
            _ => match self.sync() {
                Err(e) if synced != 0 => {
                    let why = e.to_string();
                    self.held.failed = Some(Failed {
                        at: now,
                        why: why.clone(),
                    });
                    // Unsaved, the next process tries once more: no worse.
                    let _ = self.save();
                    why
                }
                done => return done,
            },
        };
        self.stale(&why);
        Ok(())
    }

    /// Makes the Copy the vault's again (a tool's `--fresh`): one `list` of
    /// the tag, one `get_all` of the items whose `updatedAt` is not the
    /// Copy's (none, no call), and the items the list lacks leave. The
    /// list's untagged items are `others`. Then the pending writes due are
    /// pushed, each replayed on the item as this Sync found it.
    pub fn sync(&mut self) -> Result<(), Error> {
        self.tried = true;
        let merged = self.staged()?.1;
        let (tag, held) = (&self.tag, &self.held.items);
        let (listed, others, got) = with_vault(&mut self.session, &mut self.held.vault_id, |c| {
            let (listed, others) = c.list_split(tag)?;
            let changed: Vec<&str> = listed
                .iter()
                .filter(|l| {
                    merged.contains(&l.id)
                        || held.get(&l.id).is_none_or(|i| i.updated_at != l.updated_at)
                })
                .map(|l| l.id.as_str())
                .collect();
            let got = c.get_all(&changed)?;
            Ok((listed, others, got))
        })?;
        let mut items: BTreeMap<String, Item> = listed
            .iter()
            .filter_map(|l| self.held.items.remove_entry(&l.id))
            .collect();
        items.extend(got.into_iter().map(|i| (i.id.clone(), i)));
        self.held.synced_at = now();
        self.held.failed = None;
        self.held.items = items;
        self.others = Some(others);
        self.view = None;
        let pushed = self.push_writes();
        self.save()?;
        pushed
    }

    /// Sends what is staged (ADR 0006): each item's writes folded into one,
    /// all in one Sync, so one sign-in: one
    /// `ItemsList`, one `ItemsGetAll` of what changed and of the items to
    /// edit, the creates in one `ItemsCreateAll`, one `ItemsPut` per item
    /// edited, the deletes in one `ItemsDeleteAll` per `BATCH_MOST`. When
    /// what is staged folds to nothing that reaches 1Password (a create and
    /// its removal), or nothing is staged, it is settled here with no call.
    /// With a Life, a Sync.
    pub fn push(&mut self) -> Result<(), Error> {
        if !self.staging() || self.staged()?.0 {
            return self.sync();
        }
        self.push_writes()
    }

    /// On demand, what is staged: whether any of it reaches 1Password
    /// folded (all but a create its removal undoes; an attempted create
    /// goes alone), and the vault ids of the items it edits, which a Sync
    /// gets with what changed, so each edit is merged on the item as
    /// 1Password holds it then.
    fn staged(&mut self) -> Result<(bool, BTreeSet<String>), Error> {
        let staging = self.staging();
        let reading = match self.log(false) {
            Ok(Some(log)) if staging => log.read()?,
            Ok(_) | Err(Error::OtherToken(_)) => return Ok((false, BTreeSet::new())),
            Err(e) => return Err(e),
        };
        let mut ids = reading.ids;
        ids.extend(self.held.ids.clone());
        let stream = |p: &Pending| Log::stream_of(&p.id, &ids);
        let (mut reaches, mut edited) = (false, BTreeSet::new());
        for ops in reading.ops.chunk_by(|a, b| stream(a) == stream(b)) {
            match (ops[0].attempted(), fold(ops)) {
                (false, Folded::Nothing) => {}
                (false, Folded::Edit { changes, .. }) if !changes.is_empty() => {
                    reaches = true;
                    edited.insert(Log::vault_id_of(&ops[0].id, &ids).to_string());
                }
                _ => reaches = true,
            }
        }
        Ok((reaches, edited))
    }

    /// `Client::create_all`; each item made is the Copy's. When the vault
    /// cannot be reached, or on demand (staged, no call: ADR 0006), each
    /// waits as a pending create and is answered at once with a local id.
    pub fn create_all(&mut self, templates: &[ItemParams]) -> Result<Vec<Item>, Error> {
        self.writable()?;
        let why = match self.staging() {
            true => None,
            false => match self.call(|c| c.create_all(templates)) {
                Ok(made) => {
                    self.keep(&made)?;
                    return Ok(made);
                }
                Err(e) if !e.is_transient() => return Err(e),
                Err(e) => Some(e),
            },
        };
        // Signed in, the call may have reached 1Password before it failed;
        // a rate limit made nothing.
        let attempted = matches!(self.session, Session::In(_))
            && why
                .as_ref()
                .is_some_and(|e| !matches!(e, Error::RateLimited(_)));
        let mut made = Vec::new();
        let mut writes = Vec::new();
        for t in templates {
            let id = Log::new_local();
            made.push(created(&id, t));
            let op = Op::Create {
                params: t.clone(),
                attempted,
            };
            writes.push((id, op, t.title.clone()));
        }
        self.queue(writes, why.as_ref())?;
        Ok(made)
    }

    /// `Client::edit`; the item the edit answered is the Copy's. When the
    /// vault cannot be reached, on demand, or the item has writes pending, the edit
    /// waits as what it changes of the item as read now, and is answered
    /// at once with that item as a read shows it.
    pub fn edit(&mut self, id: &str, template: &ItemParams) -> Result<Item, Error> {
        self.writable()?;
        let why = if self.staging() || self.waiting(id)? {
            None
        } else {
            match self.call(|c| c.edit(id, template)) {
                Ok(item) => {
                    self.keep(std::slice::from_ref(&item))?;
                    return Ok(item);
                }
                Err(e) if !e.is_transient() => return Err(e),
                Err(e) => Some(e),
            }
        };
        let base = self.base(id, why.as_ref())?;
        let change = Change::between(&base, template);
        let mut item = base.clone();
        change.apply(&mut item);
        let op = Op::Edit {
            change,
            base_version: base.version,
        };
        self.queue(vec![(id.to_string(), op, base.title)], why.as_ref())?;
        Ok(item)
    }

    /// `Client::archive_all`; each leaves the Copy, or waits as a pending
    /// archive as `edit` does.
    pub fn archive_all(&mut self, ids: &[&str]) -> Result<(), Error> {
        self.remove(ids, true)
    }

    /// `Client::delete_all`; each leaves the Copy, or waits as a pending
    /// delete as `edit` does.
    pub fn delete_all(&mut self, ids: &[&str]) -> Result<(), Error> {
        self.remove(ids, false)
    }

    fn remove(&mut self, ids: &[&str], archive: bool) -> Result<(), Error> {
        self.writable()?;
        let mut later = Vec::new();
        let mut now = Vec::new();
        for id in ids {
            if self.staging() || self.waiting(id)? {
                later.push(*id);
            } else {
                now.push(*id);
            }
        }
        let mut why = None;
        if !now.is_empty() {
            match self.call(|c| match archive {
                true => c.archive_all(&now),
                false => c.delete_all(&now),
            }) {
                Ok(()) => self.drop_ids(&now)?,
                Err(e) if !e.is_transient() => return Err(e),
                Err(e) => {
                    later.extend(now);
                    why = Some(e);
                }
            }
        }
        let bases: Vec<Item> = later
            .iter()
            .map(|id| self.base(id, why.as_ref()))
            .collect::<Result<_, _>>()?;
        let writes = later.iter().zip(bases).map(|(id, base)| {
            let base_version = base.version;
            let op = match archive {
                true => Op::Archive { base_version },
                false => Op::Delete { base_version },
            };
            (id.to_string(), op, base.title)
        });
        self.queue(writes.collect(), why.as_ref())
    }

    /// A write is refused, calling nothing, while pending writes another
    /// token sealed are beside the Copy (`Error::OtherToken`): it could
    /// not wait behind them, and their push would overwrite it.
    fn writable(&mut self) -> Result<(), Error> {
        self.log(false).map(drop)
    }

    /// Item `id` as a read shows it now, for a write to wait on; one the
    /// Copy does not hold cannot wait: the error the vault gave, else `NoItem`.
    fn base(&mut self, id: &str, why: Option<&Error>) -> Result<Item, Error> {
        let view = self.view()?;
        let id = Log::vault_id_of(id, &view.ids);
        let found = view.items.get(id).cloned();
        found.ok_or_else(|| why.cloned().unwrap_or_else(|| Error::NoItem(id.into())))
    }

    /// Whether item `id` has writes pending: a write on it waits behind them.
    fn waiting(&mut self, id: &str) -> Result<bool, Error> {
        if self.log.is_none() && !self.log_path.exists() {
            return Ok(false);
        }
        let view = self.view()?;
        let stream = Log::stream_of(id, &view.ids);
        Ok(view
            .pending
            .iter()
            .any(|p| Log::stream_of(&p.id, &view.ids) == stream))
    }

    /// Records each `(id, op, title)`, the operation on item `id` (titled
    /// `title`), as pending, in order.
    fn queue(
        &mut self,
        writes: Vec<(String, Op, String)>,
        why: Option<&Error>,
    ) -> Result<(), Error> {
        if writes.is_empty() {
            return Ok(());
        }
        let ids = self.view()?.ids.clone();
        let named: Vec<(&str, String)> = writes
            .iter()
            .map(|(_, op, t)| (op.name(), t.clone()))
            .collect();
        let log = self.log(true)?.expect("created");
        let written = log.write(
            writes
                .into_iter()
                .map(|(id, op, _)| (Log::stream_of(&id, &ids), id, op)),
        );
        self.view = None;
        written?;
        let file = self.log_path.display();
        for (name, title) in named {
            let w = match (&self.syncs, why) {
                (Syncs::OnDemand { push }, None) => {
                    format!("the {name} of `{title}` is staged in `{file}`; `{push}` pushes it")
                }
                (_, why) => {
                    let why =
                        why.map_or_else(|| "a write before it waits".into(), Error::to_string);
                    format!(
                        "1Password could not take the {name} of `{title}` now ({why}); it waits in `{file}` for the next Sync"
                    )
                }
            };
            warn(&mut self.write_warnings, w);
        }
        Ok(())
    }

    /// Writes are staged, not sent (ADR 0006): on demand.
    fn staging(&self) -> bool {
        matches!(self.syncs, Syncs::OnDemand { .. })
    }

    /// The pending writes, opened if their file is there, or if `create`.
    fn log(&mut self, create: bool) -> Result<Option<&Log>, Error> {
        if self.log.is_none() && (create || self.log_path.exists()) {
            self.log = Some(Log::open(&self.log_path, self.log_key)?);
        }
        Ok(self.log.as_ref())
    }

    /// The Copy with its pending writes applied.
    fn view(&mut self) -> Result<&View, Error> {
        if self.view.is_none() {
            self.left_out = None;
            let mut reading = match self.log(false) {
                Ok(Some(log)) => log.read()?,
                Ok(None) => Reading::default(),
                Err(e @ Error::OtherToken(_)) => {
                    self.left_out = Some(format!("{e}; this answer leaves them out"));
                    Reading::default()
                }
                Err(e) => return Err(e),
            };
            reading.ids.extend(self.held.ids.clone());
            self.view = Some(view(&self.held.items, reading));
        }
        Ok(self.view.as_ref().expect("built"))
    }

    /// Pushes the pending writes due, if there are any: a Sync's last step.
    /// Their file goes when none is left. Another token's are not pushed:
    /// reads warn of them.
    fn push_writes(&mut self) -> Result<(), Error> {
        let whole = self.staging();
        match self.log(false) {
            Err(Error::OtherToken(_)) => return Ok(()),
            opened => opened?,
        };
        // Out while it runs, so the replay may use the Copy whole.
        let Some(log) = self.log.take() else {
            return Ok(());
        };
        let pushed = log.read().and_then(|r| {
            let mut taken: BTreeSet<String> = r.ids.into_keys().collect();
            log.push(whole, |round| self.replay(round, &mut taken))
        });
        self.view = None;
        if let Err(e) = pushed {
            self.log = Some(log);
            return Err(e);
        }
        self.held.ids.extend(log.close(self.log_key)?);
        Ok(())
    }

    /// What a write answered, kept with no read back; an item without the
    /// tag is not the Copy's, as a Sync would find.
    fn keep(&mut self, written: &[Item]) -> Result<(), Error> {
        for i in written {
            keep(&mut self.held.items, &self.tag, i.clone());
        }
        self.view = None;
        self.save()
    }

    fn drop_ids(&mut self, ids: &[&str]) -> Result<(), Error> {
        for id in ids {
            self.held.items.remove(*id);
        }
        self.view = None;
        self.save()
    }

    /// `f` on the Client: `with_vault`.
    fn call<T>(&mut self, f: impl FnMut(&mut Client<C>) -> Result<T, Error>) -> Result<T, Error> {
        with_vault(&mut self.session, &mut self.held.vault_id, f)
    }

    /// Sealed to a file beside it, then renamed over it: whole, or not at
    /// all, whatever another process writes at once.
    fn save(&self) -> Result<(), Error> {
        let plain = serde_json::to_vec(&self.held).expect("a Copy serializes");
        let sealed = self.sealer.seal(&plain);
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".{}.tmp", std::process::id()));
        let temp = self.path.with_file_name(name);
        let written = self
            .path
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| {
                let _ = std::fs::remove_file(&temp);
                private::create(&temp, &sealed)
            })
            .and_then(|()| std::fs::rename(&temp, &self.path));
        written.map_err(|e| {
            let _ = std::fs::remove_file(&temp);
            Error::Failed(format!(
                "the Copy `{}` cannot be saved: {e}",
                self.path.display()
            ))
        })
    }
}

/// The item of `view` with id (a local id among them) or title `query`.
fn lookup<'v>(view: &'v View, query: &str) -> Option<&'v Item> {
    let items = &view.items;
    let mapped = items.get(Log::vault_id_of(query, &view.ids));
    items
        .get(query)
        .or(mapped)
        .or_else(|| items.values().find(|i| i.title == query))
}

/// `item` in `items` if it carries `tag`; else out of them.
fn keep(items: &mut BTreeMap<String, Item>, tag: &str, item: Item) {
    if item.tags.iter().any(|t| t == tag) {
        items.insert(item.id.clone(), item);
    } else {
        items.remove(&item.id);
    }
}

fn warn(warnings: &mut Vec<String>, w: String) {
    eprintln!("warning: {w}");
    warnings.push(w);
}

/// `held` with the pending operations of `reading` applied, in order.
fn view(held: &BTreeMap<String, Item>, reading: Reading) -> View {
    let mut items = held.clone();
    let mut pending = Vec::new();
    for p in reading.ops {
        let id = Log::vault_id_of(&p.id, &reading.ids).to_string();
        let title = |items: &BTreeMap<String, Item>| {
            items
                .get(&id)
                .map_or_else(|| id.clone(), |i| i.title.clone())
        };
        let before = title(&items);
        match &p.op {
            Op::Create { params, .. } => {
                items.insert(id.clone(), created(&id, params));
            }
            Op::Edit { change, .. } => {
                if let Some(i) = items.get_mut(&id) {
                    change.apply(i);
                }
            }
            Op::Archive { .. } | Op::Delete { .. } => {
                items.remove(&id);
            }
        }
        pending.push(PendingWrite {
            title: items.get(&id).map_or(before, |i| i.title.clone()),
            id,
            write: p.op.name(),
            at: UNIX_EPOCH + Duration::from_millis(u64::try_from(p.at).unwrap_or(0)),
        });
    }
    View {
        items,
        pending,
        ids: reading.ids,
    }
}

/// A Sync's push of the pending operations, a round at a time (`Log::push`),
/// on the items it found.
impl<C: Core> Copy<C> {
    /// Replays one round, each stream's first pending operation, on the
    /// vault's current items, answering what each came to, in order. Its
    /// creates are one `ItemsCreateAll` and its deletes one `ItemsDeleteAll`
    /// per `BATCH_MOST` ids; each item's outcome is read from the answer,
    /// so one refused leaves the others landed. Once the vault cannot be
    /// reached, the rest of the round waits, calling nothing.
    fn replay(
        &mut self,
        round: &[(&Stream, &[Pending])],
        taken: &mut BTreeSet<String>,
    ) -> Vec<Pushed> {
        let mut answers: Vec<Option<Pushed>> = round.iter().map(|_| None).collect();
        let mut creates = Vec::new();
        let mut deletes = Vec::new();
        let mut each = Vec::new();
        for (k, (s, ops)) in round.iter().enumerate() {
            let p = &ops[0];
            let folded = fold(ops);
            let Some(id) = &s.vault_id else {
                answers[k] = match folded {
                    Folded::Nothing => Some(Pushed::Done(None)),
                    Folded::Create(params) => match self.made_before(p, &params, s, taken) {
                        Some(id) => Some(Pushed::Done(Some(id))),
                        None => {
                            creates.push((k, params));
                            None
                        }
                    },
                    _ => Some(self.refused(p, &p.id, "its create was refused".into())),
                };
                continue;
            };
            let Some(current) = self.held.items.get(id).cloned() else {
                answers[k] = Some(match folded {
                    // Gone already: what a removal asks.
                    Folded::Edit { archive: false, .. } => {
                        self.refused(p, id, Error::NoItem(id.clone()).to_string())
                    }
                    _ => Pushed::Done(None),
                });
                continue;
            };
            match folded {
                Folded::Delete => deletes.push((k, current)),
                Folded::Edit { changes, archive } => each.push((k, current, changes, archive)),
                Folded::Create(_) | Folded::Nothing => answers[k] = Some(Pushed::Done(None)),
            }
        }
        let mut unreached: Option<String> = None;
        if !creates.is_empty() {
            let params: Vec<ItemParams> = creates.iter().map(|(_, p)| p.clone()).collect();
            let made = match self.call(|c| c.create_each(&params)) {
                Ok(made) => made,
                Err(e) => params.iter().map(|_| Err(e.clone())).collect(),
            };
            for ((k, params), made) in creates.into_iter().zip(made) {
                let answer = match made {
                    Ok(item) => {
                        let id = item.id.clone();
                        taken.insert(id.clone());
                        keep(&mut self.held.items, &self.tag, item);
                        Pushed::Done(Some(id))
                    }
                    Err(e) => self.verdict(&round[k].1[0], &params.title, e),
                };
                answers[k] = Some(waits(answer, &mut unreached));
            }
        }
        // The Core v0.4.1 has no batch of edits or archives (ADR 0001): one
        // `ItemsPut` or `ItemsArchive` each changed item.
        for (k, current, changes, archive) in each {
            let p = &round[k].1[0];
            let answer = match &unreached {
                Some(why) => Pushed::Waits(why.clone()),
                None => self.put_or_archive(p, current, &changes, archive),
            };
            answers[k] = Some(waits(answer, &mut unreached));
        }
        if let Some(why) = &unreached {
            for (k, _) in &deletes {
                answers[*k] = Some(Pushed::Waits(why.clone()));
            }
        } else if !deletes.is_empty() {
            let ids: Vec<&str> = deletes.iter().map(|(_, i)| i.id.as_str()).collect();
            let deleted = match self.call(|c| Ok(c.delete_each(&ids))) {
                Ok(deleted) => deleted,
                Err(e) => ids.iter().map(|_| Err(e.clone())).collect(),
            };
            for ((k, item), deleted) in deletes.iter().zip(deleted) {
                answers[*k] = Some(match deleted {
                    Ok(()) => {
                        self.held.items.remove(&item.id);
                        Pushed::Done(None)
                    }
                    Err(e) => self.verdict(&round[*k].1[0], &item.title, e),
                });
            }
        }
        answers
            .into_iter()
            .map(|a| a.expect("each answered"))
            .collect()
    }

    /// An attempted create's item, if the Sync found one (title and tag, an
    /// item no other create took, ids in `taken`): taken, never made twice.
    /// The Sync's one `ItemsList` answers for every create of the round. Its
    /// title is the create's, or, as a fold of stream `s` sent it with its
    /// edits (ADR 0006), theirs.
    fn made_before(
        &self,
        p: &Pending,
        params: &ItemParams,
        s: &Stream,
        taken: &mut BTreeSet<String>,
    ) -> Option<String> {
        if !p.attempted() {
            return None;
        }
        let folded = match fold(&s.pending) {
            Folded::Create(f) => f.title,
            _ => params.title.clone(),
        };
        let tag = &self.tag;
        let found = self.held.items.values().find(|i| {
            (i.title == params.title || i.title == folded)
                && i.tags.iter().any(|t| t == tag)
                && !taken.contains(&i.id)
        })?;
        taken.insert(found.id.clone());
        Some(found.id.clone())
    }

    /// Pending edits (`changes` made in order on `current`, one `ItemsPut`)
    /// of the item `current`, then, if `archive`, its archive (one
    /// `ItemsArchive`).
    fn put_or_archive(
        &mut self,
        p: &Pending,
        current: Item,
        changes: &[&Change],
        archive: bool,
    ) -> Pushed {
        let (id, title) = (current.id.clone(), current.title.clone());
        let mut answer = Ok(());
        if !changes.is_empty() {
            let mut item = current;
            let mut overwrote: Vec<String> = Vec::new();
            for change in changes {
                for name in change.apply(&mut item) {
                    if !overwrote.contains(&name) {
                        overwrote.push(name);
                    }
                }
            }
            answer = self.call(|c| c.put(&item)).map(|put| {
                if !overwrote.is_empty() {
                    let w = format!(
                        "the pending edit of `{title}` overwrote {} changed in 1Password since it was made",
                        overwrote.join(", ")
                    );
                    warn(&mut self.write_warnings, w);
                }
                keep(&mut self.held.items, &self.tag, put);
            });
        }
        if archive && answer.is_ok() {
            answer = self.call(|c| c.archive_all(&[&id])).map(|()| {
                self.held.items.remove(&id);
            });
        }
        match answer {
            Ok(()) => Pushed::Done(None),
            Err(e) => self.verdict(p, &title, e),
        }
    }

    /// A failed push: it waits while the vault cannot be reached; any other
    /// answer is the vault's no, and drops it with a warning.
    fn verdict(&mut self, p: &Pending, title: &str, e: Error) -> Pushed {
        if e.is_transient() {
            return Pushed::Waits(e.to_string());
        }
        self.refused(p, title, e.to_string())
    }

    fn refused(&mut self, p: &Pending, title: &str, why: String) -> Pushed {
        let w = format!(
            "1Password refused the pending {} of `{title}`, which is dropped: {why}",
            p.op.name()
        );
        warn(&mut self.write_warnings, w);
        Pushed::Refused(why)
    }
}

/// `answer`, keeping in `unreached` why the vault could not be reached if
/// it `Waits`: the rest of the round then calls nothing.
fn waits(answer: Pushed, unreached: &mut Option<String>) -> Pushed {
    if let Pushed::Waits(why) = &answer {
        unreached.get_or_insert_with(|| why.clone());
    }
    answer
}

/// Seconds since the Unix epoch; 0 before it.
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `secs` as a person reads an age: 45s, 4m, 2h13m, 3d2h.
fn age(secs: u64) -> String {
    let (m, h, d) = (secs / 60, secs / 3600, secs / 86400);
    match () {
        _ if d > 0 => format!("{d}d{}h", h % 24),
        _ if h > 0 => format!("{h}h{}m", m % 60),
        _ if m > 0 => format!("{m}m"),
        _ => format!("{secs}s"),
    }
}

/// `f` on the Client, signed in on first need to the vault id the Copy
/// remembers (`vault_id`), which then names the vault the Client is on. A
/// sign-in that failed is not tried again: each call answers its error. A
/// failure of `f` on a remembered id finds the vault again (one
/// `VaultsList`): an id that changed retries `f` once, an unchanged one
/// leaves the failure as it was. A rate limit is not a reason to look.
/// Free of `Copy` so `f` may borrow the Copy's items while the Client is.
fn with_vault<C: Core, T>(
    session: &mut Session<C>,
    vault_id: &mut Option<String>,
    mut f: impl FnMut(&mut Client<C>) -> Result<T, Error>,
) -> Result<T, Error> {
    if matches!(session, Session::Out(_)) {
        let placeholder = Session::Refused(Error::Failed(String::new()));
        let Session::Out(sign_in) = std::mem::replace(session, placeholder) else {
            unreachable!("matched above")
        };
        *session = match sign_in(vault_id.as_deref()) {
            Ok(c) => Session::In(c),
            Err(e) => Session::Refused(e),
        };
    }
    let c = match session {
        Session::In(c) => c,
        Session::Refused(e) => return Err(e.clone()),
        Session::Out(_) => unreachable!("signed in above"),
    };
    let answer = match f(c) {
        Err(Error::Failed(_)) if !c.found && c.find_vault()? => f(c),
        answer => answer,
    };
    *vault_id = Some(c.vault_id().to_string());
    answer
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_age_reads_in_its_two_largest_units() {
        let read: Vec<String> = [45, 4 * 60 + 59, 2 * 3600 + 13 * 60 + 5, 3 * 86400 + 7200]
            .into_iter()
            .map(super::age)
            .collect();
        assert_eq!(read, ["45s", "4m", "2h13m", "3d2h"]);
    }
}
