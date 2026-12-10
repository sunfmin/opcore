//! The pending writes (ADR 0003): each write that could not reach the vault,
//! kept in a factum log on one sealed file beside the Copy, until a Sync
//! that reaches the vault pushes it.
//!
//! In factum's words: a write is a command (`item.write`) that records an
//! operation in its item's stream, `item/<uuid>`; each operation starts a
//! process that queues a `push` task, ordered by its stream, so one item's
//! operations are pushed one at a time, in order. A Sync is the worker: it
//! claims every due task, one per stream, and pushes their streams in
//! rounds, each round every stream's first pending operation, so the Copy
//! can batch them; it marks each `Pushed` or `Refused` (`item.mark`), and
//! lets a stream's task go once nothing of it is pending. A task that meets
//! a vault it cannot reach is retried on factum's backoff. A create is marked `Attempted` before its call: one attempted is
//! looked for in the vault before it is made again, so it is made at most
//! once. The `pending` projection is the read model: each pending operation,
//! and each local id a pushed create mapped to its vault id.
use crate::change::{Change, edited};
use crate::client::Error;
use crate::item::ItemParams;
use crate::private;
use factum::{
    Aggregate, By, ClaimedTask, Clock, Command, Decision, Engine, Event, Instant, Model, Next,
    Process, Progress, Projection, Rejection, RetryPolicy, RowOp, StreamId, SystemClock, Table,
    TaskType, Uuid, Value,
};
use factum_sealed::SealedStore;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const AGGREGATE: &str = "item";
const TASK: &str = "push";
const PROJECTION: &str = "pending";
/// How a pending create names its item until it is pushed.
const LOCAL: &str = "local-";
/// How long a push holds its task before another process may take it over.
const LEASE_MS: i64 = 300_000;
/// How long a push goes on before it renews the leases it holds.
const RENEW_MS: i64 = 100_000;
/// How factum-sealed refuses a key that did not seal its file.
const WRONG_KEY: &str = "the key does not open this file";
/// The streams of vault ids: `UUIDv5(NAMESPACE, id)`.
const NAMESPACE: Uuid = Uuid::from_u128(0x6f70_636f_7265_4974_656d_5374_7265_616d);

/// One operation of a write, as it is recorded and pushed.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum Op {
    /// `attempted`: a call that may have made it was sent already.
    Create {
        params: ItemParams,
        attempted: bool,
    },
    Edit {
        change: Change,
        base_version: u32,
    },
    Archive {
        base_version: u32,
    },
    Delete {
        base_version: u32,
    },
}

impl Op {
    /// The operation's name, as a warning and `Copy::pending` give it.
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Op::Create { .. } => "create",
            Op::Edit { .. } => "edit",
            Op::Archive { .. } => "archive",
            Op::Delete { .. } => "delete",
        }
    }
}

/// One item's pending operations, in order, as one operation (ADR 0006).
pub(crate) enum Folded<'a> {
    /// A create its removal undoes: nothing reaches the vault.
    Nothing,
    /// A create of these params, its later edits made on them.
    Create(ItemParams),
    /// These changes, in order, on the item as the vault holds it (one
    /// `ItemsPut`, none when there are none), then archived if `archive`.
    Edit {
        changes: Vec<&'a Change>,
        archive: bool,
    },
    /// A delete, whatever edits were before it.
    Delete,
}

/// `ops`, one item's pending operations in order, folded into one. Nothing
/// follows a removal: a write to an item a read no longer shows is refused.
pub(crate) fn fold(ops: &[Pending]) -> Folded<'_> {
    let mut create = None;
    let mut changes = Vec::new();
    for p in ops {
        match &p.op {
            Op::Create { params, .. } => create = Some(params),
            Op::Edit { change, .. } => changes.push(change),
            Op::Archive { .. } if create.is_none() => {
                return Folded::Edit {
                    changes,
                    archive: true,
                };
            }
            Op::Delete { .. } if create.is_none() => return Folded::Delete,
            Op::Archive { .. } | Op::Delete { .. } => return Folded::Nothing,
        }
    }
    match create {
        Some(params) => Folded::Create(edited(params, &changes)),
        None => Folded::Edit {
            changes,
            archive: false,
        },
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
enum ItemEvent {
    /// The stream's next operation.
    Written(Box<Pending>),
    Attempted {
        n: u32,
    },
    /// Landed; a create's vault id.
    Pushed {
        n: u32,
        id: Option<String>,
    },
    /// The vault said no; dropped with a warning.
    Refused {
        n: u32,
        why: String,
    },
}

impl ItemEvent {
    /// The operation it is of.
    fn n(&self) -> u32 {
        match self {
            ItemEvent::Written(p) => p.n,
            ItemEvent::Attempted { n }
            | ItemEvent::Pushed { n, .. }
            | ItemEvent::Refused { n, .. } => *n,
        }
    }
}

/// The `n`th operation of a stream, still pending, on the item `id` (a
/// vault id, or a local id for the stream of a create).
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Pending {
    pub n: u32,
    pub id: String,
    pub op: Op,
    /// When it was written: milliseconds since the Unix epoch; 0 in a
    /// record from before it was kept.
    #[serde(default)]
    pub at: i64,
}

impl Pending {
    pub(crate) fn attempted(&self) -> bool {
        matches!(
            self.op,
            Op::Create {
                attempted: true,
                ..
            }
        )
    }
}

/// An item's stream, folded.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Stream {
    /// The item's vault id: as written, or as its create was pushed.
    pub vault_id: Option<String>,
    written: u32,
    pub pending: Vec<Pending>,
}

struct ItemStream;

impl Aggregate for ItemStream {
    const NAME: &'static str = AGGREGATE;
    type State = Stream;
    type Event = ItemEvent;

    fn evolve(s: &mut Stream, e: ItemEvent) {
        match e {
            ItemEvent::Written(p) => {
                if !p.id.starts_with(LOCAL) {
                    s.vault_id.get_or_insert_with(|| p.id.clone());
                }
                s.written = p.n;
                s.pending.push(*p);
            }
            ItemEvent::Attempted { n } => {
                if let Some(p) = s.pending.iter_mut().find(|p| p.n == n)
                    && let Op::Create { attempted, .. } = &mut p.op
                {
                    *attempted = true;
                }
            }
            // Pushed or refused: no longer pending.
            done => {
                s.pending.retain(|p| p.n != done.n());
                if let ItemEvent::Pushed { id: Some(id), .. } = done {
                    s.vault_id = Some(id);
                }
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
struct WriteParams {
    stream: Uuid,
    id: String,
    op: Op,
}

/// A write: its operation, recorded as the stream's next.
struct Write;

impl Command for Write {
    const NAME: &'static str = "item.write";
    type Aggregate = ItemStream;
    type Params = WriteParams;

    fn stream(p: &WriteParams) -> Uuid {
        p.stream
    }

    fn decide(
        s: &Stream,
        p: &WriteParams,
        _: &By,
        now: Instant,
    ) -> Result<Decision<ItemEvent>, Rejection> {
        Ok(vec![ItemEvent::Written(Box::new(Pending {
            n: s.written + 1,
            id: p.id.clone(),
            op: p.op.clone(),
            at: now.0,
        }))]
        .into())
    }
}

#[derive(Serialize, Deserialize)]
struct MarkParams {
    stream: Uuid,
    event: ItemEvent,
}

/// What became of a pending operation; refused once it is not pending.
struct Mark;

impl Command for Mark {
    const NAME: &'static str = "item.mark";
    type Aggregate = ItemStream;
    type Params = MarkParams;

    fn stream(p: &MarkParams) -> Uuid {
        p.stream
    }

    fn decide(
        s: &Stream,
        p: &MarkParams,
        _: &By,
        _: Instant,
    ) -> Result<Decision<ItemEvent>, Rejection> {
        let n = p.event.n();
        if !s.pending.iter().any(|o| o.n == n) {
            return Err(Rejection::new(
                "not_pending",
                format!("operation {n} is not pending"),
            ));
        }
        Ok(vec![p.event.clone()].into())
    }
}

/// Each operation written queues one push of its stream, ordered by it.
struct Push;

impl Process for Push {
    const NAME: &'static str = "opcore.push";
    type Input = Value;

    fn starts_on() -> Option<factum::StartsOn> {
        Some(factum::StartsOn {
            aggregate: AGGREGATE.into(),
            event: "Written".into(),
        })
    }

    fn next(input: &Value, progress: &Progress) -> Next {
        let stream = &input["stream"];
        match progress.outcome(TASK) {
            None => {
                Next::queue_ordered(TASK, TASK, json!({ "stream": stream }), &stream.to_string())
            }
            Some(factum::Outcome::Ok(_)) => Next::complete(()),
            Some(other) => Next::fail(format!("{other:?}")),
        }
    }
}

/// The read model: `ops`, each pending operation by `<stream>/<n>`; `ids`,
/// a pushed create's local id to its vault id, and back.
struct Reads;

impl Projection for Reads {
    fn name(&self) -> &str {
        PROJECTION
    }
    fn version(&self) -> u32 {
        1
    }
    fn tables(&self) -> Vec<Table> {
        vec![Table::new("ops", &["stream"]), Table::new("ids", &["id"])]
    }
    fn project(&self, e: &Event) -> Result<Vec<RowOp>, String> {
        if e.stream.aggregate != AGGREGATE {
            return Ok(Vec::new());
        }
        let event: ItemEvent = serde_json::from_value(json!({ "type": e.kind, "data": e.data }))
            .map_err(|err| format!("{}: {err}", e.kind))?;
        let row = |n: u32| format!("{}/{n:010}", e.stream.id);
        Ok(match event {
            ItemEvent::Written(p) => vec![RowOp::Put {
                table: "ops".into(),
                key: row(p.n),
                row: json!(p),
            }],
            ItemEvent::Attempted { .. } => Vec::new(),
            done => {
                let mut ops = vec![RowOp::Delete {
                    table: "ops".into(),
                    key: row(done.n()),
                }];
                if let ItemEvent::Pushed { id: Some(id), .. } = done {
                    let local = local_id(e.stream.id);
                    for (k, v) in [(&local, &id), (&id, &local)] {
                        ops.push(RowOp::Put {
                            table: "ids".into(),
                            key: k.clone(),
                            row: json!({ "id": v }),
                        });
                    }
                }
                ops
            }
        })
    }
}

/// The lock factum-sealed takes on the file at `path`: `<path>.lock`.
fn lock_of(path: &Path) -> PathBuf {
    let mut lock = path.as_os_str().to_owned();
    lock.push(".lock");
    lock.into()
}

/// The local id of the create recorded in stream `id`.
fn local_id(id: Uuid) -> String {
    format!("{LOCAL}{id}")
}

/// What one push of a pending operation came to.
pub(crate) enum Pushed {
    /// Landed; a create's vault id.
    Done(Option<String>),
    /// The vault said no (not found, bad params, permission): dropped.
    Refused(String),
    /// The vault could not be reached: this and the stream's later
    /// operations wait for factum's next try.
    Waits(String),
}

/// The pending writes of one Copy, in the sealed file at `path`.
pub(crate) struct Log {
    path: PathBuf,
    engine: Engine<SealedStore>,
    /// This process's name in the leases it takes.
    holder: String,
}

/// The read model as one read takes it.
#[derive(Default)]
pub(crate) struct Reading {
    /// Each pending operation, by stream, in order.
    pub ops: Vec<Pending>,
    /// A pushed create's local id to its vault id, and back.
    pub ids: BTreeMap<String, String>,
}

impl Log {
    /// The file `path`, opened with `key`, created if missing. One another
    /// token sealed is `Error::OtherToken`; one that will not open otherwise
    /// (damage, a newer format) is an error naming it. Either is left as it is.
    pub(crate) fn open(path: &Path, key: [u8; 32]) -> Result<Log, Error> {
        Log::with_clock(path, key, Arc::new(SystemClock))
    }

    /// `open`, its leases and backoffs timed by `clock`.
    fn with_clock(path: &Path, key: [u8; 32], clock: Arc<dyn Clock>) -> Result<Log, Error> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| fail(path, e))?;
        }
        // factum-sealed makes the file and its lock owner-only at every open.
        let store = SealedStore::open(path, key).map_err(|e| match e.to_string() {
            m if m.contains(WRONG_KEY) => Error::OtherToken(path.display().to_string()),
            m => fail(path, m),
        })?;
        let retry = RetryPolicy {
            attempts: u32::MAX,
            backoff_ms: 1_000,
            factor: 2,
            max_backoff_ms: 900_000,
            jitter_percent: 0,
        };
        let model = Model::new()
            .command::<Write>()
            .command::<Mark>()
            .process::<Push>()
            .task(TaskType {
                retry,
                ..TaskType::new(TASK)
            })
            .projection(Reads);
        let holder = format!("opcore-{}", Uuid::now_v7());
        let engine = Engine::new(Arc::new(store), Arc::new(model), clock, &holder);
        Ok(Log {
            path: path.to_path_buf(),
            engine,
            holder,
        })
    }

    /// The stream of the item `id`: a create's own, for its local id or the
    /// vault id it was pushed as; else the vault id's. Two ids share one
    /// exactly when `vault_id_of` names one item by both.
    fn stream_of(id: &str, ids: &BTreeMap<String, String>) -> Uuid {
        let local = if id.starts_with(LOCAL) {
            Some(id)
        } else {
            ids.get(id).map(String::as_str)
        };
        local
            .and_then(|l| l.strip_prefix(LOCAL))
            .and_then(|u| Uuid::parse_str(u).ok())
            .unwrap_or_else(|| Uuid::new_v5(&NAMESPACE, id.as_bytes()))
    }

    /// The item `id` names now: a pushed create's vault id for its local id.
    pub(crate) fn vault_id_of<'a>(id: &'a str, ids: &'a BTreeMap<String, String>) -> &'a str {
        match ids.get(id) {
            Some(v) if id.starts_with(LOCAL) => v,
            _ => id,
        }
    }

    /// A new create's local id, which names its stream.
    pub(crate) fn new_local() -> String {
        local_id(Uuid::now_v7())
    }

    /// Records each `(id, op)`, `op` on the item `id` (by `ids`, as
    /// `Reading::ids`, the stream of the item it names), in order, and
    /// queues their pushes: one settle for them all, as each tick is a
    /// durable write of the file.
    pub(crate) fn write(
        &self,
        writes: impl IntoIterator<Item = (String, Op)>,
        ids: &BTreeMap<String, String>,
    ) -> Result<(), Error> {
        let submitted = writes.into_iter().try_for_each(|(id, op)| {
            let params = WriteParams {
                stream: Log::stream_of(&id, ids),
                id,
                op,
            };
            self.submit(Write::NAME, params)
                .map_err(|e| fail(&self.path, e))
        });
        // What was submitted is settled even when a later one failed.
        let settled = self.settle();
        submitted.and(settled)
    }

    /// The read model, as the last tick of any process left it.
    pub(crate) fn read(&self) -> Result<Reading, Error> {
        let rows = |table| self.run(self.engine.rows(PROJECTION, table));
        let mut ops = rows("ops")?;
        ops.sort_by(|a, b| a.0.cmp(&b.0));
        let ops = ops
            .into_iter()
            .map(|(_, row)| serde_json::from_value(row).map_err(|e| fail(&self.path, e)))
            .collect::<Result<_, _>>()?;
        let ids = rows("ids")?
            .into_iter()
            .map(|(k, row)| (k, row["id"].as_str().unwrap_or_default().to_string()))
            .collect();
        Ok(Reading { ops, ids })
    }

    /// Closes the log (opened with `key`), answering the local ids its pushed creates map (as
    /// `Reading::ids`). A file with nothing pending is removed, so a token
    /// that did not seal it has nothing to open; it stays if a process wrote
    /// to it (or compacted it) since it was read: the next Sync tries again.
    pub(crate) fn close(self, key: [u8; 32]) -> Result<BTreeMap<String, String>, Error> {
        let ids = self.read()?.ids;
        let path = self.path.clone();
        // Closed first: a lock this process holds on the file stops its own.
        drop(self);
        let Ok(lock) = private::open(&lock_of(&path)) else {
            return Ok(ids);
        };
        // Under the lock every write takes (factum-sealed's), the file is whole.
        let read = || {
            lock.lock().ok()?;
            let bytes = std::fs::read(&path).ok();
            lock.unlock().ok().and(bytes)
        };
        let seen = read();
        let empty = Log::open(&path, key).and_then(|log| log.read());
        if seen.is_some() && empty.is_ok_and(|r| r.ops.is_empty()) && lock.lock().is_ok() {
            if std::fs::read(&path).ok() == seen {
                let _ = std::fs::remove_file(&path);
            }
            let _ = lock.unlock();
        }
        Ok(ids)
    }

    /// Pushes every due operation, in rounds. Each round gives `push` the
    /// first pending operation of every stream whose task it holds, with
    /// the stream as folded now, and takes what each came to, in the same
    /// order. A stream's next operation is in a later round, once its
    /// earlier one landed or was refused: one item's operations reach the
    /// vault in order, and no order holds across items. A stream whose
    /// operation `Waits` stops: it is not sent again in this Push, and its
    /// task is tried again on factum's backoff, by a later Sync.
    ///
    /// With `whole` (staged writes, ADR 0006), `push` is given each stream's
    /// pending operations all at once, to fold into one (`fold`); what it
    /// came to is each one's. Not after an attempted create: that create
    /// goes alone, as it was sent, and the rest in a later round.
    pub(crate) fn push(
        &self,
        whole: bool,
        push: impl FnMut(&[(&Stream, &[Pending])]) -> Vec<Pushed>,
    ) -> Result<(), Error> {
        let mut waited = Vec::new();
        let pushed = self.rounds(whole, push, &mut waited);
        // A stream that waited is let go only now, as its backoff starts
        // when it is: let go sooner, it could be due, claimed and sent again
        // before this Push ends, however slow the machine.
        let released = waited
            .into_iter()
            .try_for_each(|(task, why)| self.finish(&task, Some(why)));
        pushed.and(released).and_then(|()| self.settle())
    }

    /// `push`'s rounds, until no task is due; each task whose stream waits
    /// is kept, still held, in `waited` with why.
    fn rounds(
        &self,
        whole: bool,
        mut push: impl FnMut(&[(&Stream, &[Pending])]) -> Vec<Pushed>,
        waited: &mut Vec<(ClaimedTask, String)>,
    ) -> Result<(), Error> {
        self.settle()?;
        loop {
            // One task per stream is claimable: the first of its ordering key.
            let mut held = Vec::new();
            while let Some(task) = self.run(self.engine.claim_task(TASK, &self.holder, LEASE_MS))? {
                let stream: StreamId = serde_json::from_value(task.input["stream"].clone())
                    .map_err(|e| fail(&self.path, e))?;
                held.push((task, stream));
            }
            if held.is_empty() {
                return Ok(());
            }
            let mut renewed = self.engine.now();
            while !held.is_empty() {
                let mut round = Vec::new();
                for (task, stream) in held {
                    let s = self.state(&stream)?;
                    let Some(p) = s.pending.first() else {
                        self.finish(&task, None)?;
                        continue;
                    };
                    if matches!(
                        p.op,
                        Op::Create {
                            attempted: false,
                            ..
                        }
                    ) {
                        self.mark(stream.id, ItemEvent::Attempted { n: p.n })?;
                    }
                    let taken = match whole && !p.attempted() {
                        true => s.pending.len(),
                        false => 1,
                    };
                    round.push((task, stream, s, taken));
                }
                if round.is_empty() {
                    break;
                }
                let answers = push(
                    &round
                        .iter()
                        .map(|(_, _, s, taken)| (s, &s.pending[..*taken]))
                        .collect::<Vec<_>>(),
                );
                assert_eq!(answers.len(), round.len(), "an answer for each operation");
                held = Vec::new();
                for ((task, stream, s, taken), answer) in round.into_iter().zip(answers) {
                    if let Pushed::Waits(why) = answer {
                        waited.push((task, why));
                        continue;
                    }
                    for (i, p) in s.pending[..taken].iter().enumerate() {
                        let n = p.n;
                        let event = match &answer {
                            // A create's vault id is its first operation's.
                            Pushed::Done(id) => ItemEvent::Pushed {
                                n,
                                id: id.clone().filter(|_| i == 0),
                            },
                            Pushed::Refused(why) | Pushed::Waits(why) => ItemEvent::Refused {
                                n,
                                why: why.clone(),
                            },
                        };
                        self.mark(stream.id, event)?;
                    }
                    held.push((task, stream));
                }
                if self.engine.now() > renewed.plus(RENEW_MS) {
                    for task in held
                        .iter()
                        .map(|(t, _)| t)
                        .chain(waited.iter().map(|(t, _)| t))
                    {
                        self.run(self.engine.heartbeat(task, LEASE_MS))?;
                    }
                    renewed = self.engine.now();
                }
            }
            // A stream's next task is claimable now its first is finished.
            self.settle()?;
        }
    }

    /// Lets `task` go: done, or waiting on factum's backoff for why.
    fn finish(&self, task: &ClaimedTask, waits: Option<String>) -> Result<(), Error> {
        let result = waits.map_or(Ok(Value::Null), Err);
        self.run(self.engine.finish_task(task, result, &self.holder))
    }

    fn state(&self, stream: &StreamId) -> Result<Stream, Error> {
        let v = self.run(self.engine.state(stream))?;
        serde_json::from_value(v).map_err(|e| fail(&self.path, e))
    }

    /// Marks a pending operation; one no longer pending (another process
    /// marked it) is left as it is.
    fn mark(&self, stream: Uuid, event: ItemEvent) -> Result<(), Error> {
        match self.submit(Mark::NAME, MarkParams { stream, event }) {
            Err(factum::Error::Rejected(_)) => Ok(()),
            other => other.map_err(|e| fail(&self.path, e)),
        }
    }

    fn submit(&self, command: &str, params: impl Serialize) -> Result<(), factum::Error> {
        let by = By::Principal("opcore".into());
        let s = factum::Submission::new(command, params, Uuid::now_v7(), by)?;
        pollster::block_on(self.engine.submit(s)).map(|_| ())
    }

    /// Ticks until a tick does nothing: processes started and advanced,
    /// pushes queued, the read model caught up. All local: no network.
    fn settle(&self) -> Result<(), Error> {
        for _ in 0..100 {
            let tick = self.run(self.engine.tick())?;
            if let Some(f) = tick.faults.first() {
                return Err(fail(&self.path, format!("{}: {}", f.item, f.error)));
            }
            if tick.done == 0 {
                break;
            }
        }
        Ok(())
    }

    fn run<T>(&self, f: impl Future<Output = Result<T, factum::Error>>) -> Result<T, Error> {
        pollster::block_on(f).map_err(|e| fail(&self.path, e))
    }
}

fn fail(path: &Path, e: impl std::fmt::Display) -> Error {
    Error::Failed(format!("the pending writes `{}`: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use factum::ManualClock;

    #[test]
    fn a_push_longer_than_its_leases_keeps_every_stream_it_holds_from_another_process() {
        let dir = std::env::temp_dir().join(format!("opcore-{}", Uuid::now_v7()));
        let clock = Arc::new(ManualClock::new(Instant(0)));
        let open = || Log::with_clock(&dir.join("log"), [7; 32], clock.clone()).unwrap();
        let (first, second) = (open(), open());
        let write = |id: &str| (id.to_string(), Op::Archive { base_version: 1 });
        first
            .write(["a", "a", "b"].map(write), &BTreeMap::new())
            .unwrap();

        // Each round takes two thirds of a lease: the second ends past the
        // leases the first began with. b waits from the first round on.
        let mut rounds = Vec::new();
        first
            .push(false, |round| {
                clock.advance(LEASE_MS / 3 * 2);
                second
                    .push(false, |taken| {
                        panic!("another process took {} streams", taken.len())
                    })
                    .unwrap();
                let ids: Vec<_> = round.iter().map(|(_, ops)| ops[0].id.clone()).collect();
                let answers = ids.iter().map(|id| match id.as_str() {
                    "a" => Pushed::Done(None),
                    _ => Pushed::Waits("no network".into()),
                });
                let answers = answers.collect();
                rounds.push(ids);
                answers
            })
            .unwrap();
        rounds[0].sort();
        assert_eq!(rounds, [vec!["a", "b"], vec!["a"]]);
        let left: Vec<_> = first
            .read()
            .unwrap()
            .ops
            .into_iter()
            .map(|p| p.id)
            .collect();
        assert_eq!(left, ["b"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_create_another_process_pushed_once_its_lease_ran_out_keeps_that_ones_vault_id() {
        let dir = std::env::temp_dir().join(format!("opcore-{}", Uuid::now_v7()));
        let clock = Arc::new(ManualClock::new(Instant(0)));
        let open = || Log::with_clock(&dir.join("log"), [7; 32], clock.clone()).unwrap();
        let (first, second) = (open(), open());
        let local = Log::new_local();
        let create = Op::Create {
            params: ItemParams::default(),
            attempted: false,
        };
        first
            .write([(local.clone(), create)], &BTreeMap::new())
            .unwrap();

        // The first's call outlasts its lease: the second takes the create
        // over and lands it first; the first's landing is then left as it is.
        // (The first's push still ends in an error: the task it held is no
        // longer its to let go.)
        let _ = first.push(false, |round| {
            clock.advance(LEASE_MS + 1);
            second
                .push(false, |taken| {
                    taken
                        .iter()
                        .map(|_| Pushed::Done(Some("second".into())))
                        .collect()
                })
                .unwrap();
            round
                .iter()
                .map(|_| Pushed::Done(Some("first".into())))
                .collect()
        });
        // A later Sync finds nothing left and the read model caught up.
        second
            .push(false, |taken| {
                panic!("{} streams left to push", taken.len())
            })
            .unwrap();
        let reading = second.read().unwrap();
        assert!(reading.ops.is_empty());
        assert_eq!(Log::vault_id_of(&local, &reading.ids), "second");
        assert!(!reading.ids.contains_key("first"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
