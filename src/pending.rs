//! The pending writes (ADR 0003): each write that could not reach the vault,
//! kept in a factum log on one sealed file beside the Copy, until a Sync
//! that reaches the vault pushes it.
//!
//! In factum's words: a write is a command (`item.write`) that records an
//! operation in its item's stream, `item/<uuid>`; each operation starts a
//! process that queues a `push` task, ordered by its stream, so one item's
//! operations are pushed one at a time, in order. A Sync is the worker: it
//! claims each due task and pushes every pending operation of its stream,
//! marking each `Pushed` or `Refused` (`item.mark`) before it lets the task
//! go. A task that meets a vault it cannot reach is retried on factum's
//! backoff. A create is marked `Attempted` before its call: one attempted is
//! looked for in the vault before it is made again, so it is made at most
//! once. The `pending` projection is the read model: each pending operation,
//! and each local id a pushed create mapped to its vault id.
use crate::change::Change;
use crate::client::Error;
use crate::item::ItemParams;
use factum::{
    Aggregate, By, ClaimedTask, Command, Decision, Engine, Event, Instant, Model, Next, Process,
    Progress, Projection, Rejection, RetryPolicy, RowOp, StreamId, SystemClock, Table, TaskType,
    Uuid, Value,
};
use factum_sealed::SealedStore;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const AGGREGATE: &str = "item";
const TASK: &str = "push";
const PROJECTION: &str = "pending";
/// How a pending create names its item until it is pushed.
const LOCAL: &str = "local-";
/// How long a push holds its task before another process may take it over.
const LEASE_MS: i64 = 300_000;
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
        _: Instant,
    ) -> Result<Decision<ItemEvent>, Rejection> {
        Ok(vec![ItemEvent::Written(Box::new(Pending {
            n: s.written + 1,
            id: p.id.clone(),
            op: p.op.clone(),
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
    key: [u8; 32],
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
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(|e| fail(path, e))?;
        }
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
        let engine = Engine::new(
            Arc::new(store),
            Arc::new(model),
            Arc::new(SystemClock),
            &holder,
        );
        Ok(Log {
            path: path.to_path_buf(),
            key,
            engine,
            holder,
        })
    }

    /// The stream of the item `id`: a create's own, for its local id or the
    /// vault id it was pushed as; else the vault id's.
    pub(crate) fn stream_of(id: &str, ids: &BTreeMap<String, String>) -> Uuid {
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

    /// Records `op` on the item `id` in `stream`, and queues its push.
    pub(crate) fn write(&self, stream: Uuid, id: &str, op: Op) -> Result<(), Error> {
        let params = WriteParams {
            stream,
            id: id.to_string(),
            op,
        };
        self.submit(Write::NAME, params)
            .map_err(|e| fail(&self.path, e))?;
        self.settle()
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

    /// This log back while it holds pending operations; else none, and its
    /// file is removed, so a token that did not seal it has nothing to open.
    /// The file stays if a process wrote to it, or compacted it, between
    /// this read and the removal (the next Sync tries again), or if it
    /// cannot be removed: either way it holds nothing that waits.
    pub(crate) fn retire(self) -> Result<Option<Log>, Error> {
        if !self.read()?.ops.is_empty() {
            return Ok(Some(self));
        }
        let (path, key) = (self.path.clone(), self.key);
        // Closed first: a lock this process holds on the file stops its own.
        drop(self);
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(sibling(&path, ".lock"));
        let Ok(lock) = lock else {
            return Ok(None);
        };
        // Under the lock every write takes, the file is whole.
        let locked = |f: &mut dyn FnMut()| {
            if lock.lock().is_ok() {
                f();
                let _ = lock.unlock();
            }
        };
        let mut seen = None;
        locked(&mut || seen = std::fs::read(&path).ok());
        let empty = Log::open(&path, key)
            .and_then(|log| log.read())
            .is_ok_and(|r| r.ops.is_empty());
        if let Some(seen) = seen.filter(|_| empty) {
            locked(&mut || {
                if std::fs::read(&path).is_ok_and(|now| now == seen) {
                    let _ = std::fs::remove_file(&path);
                }
            });
        }
        Ok(None)
    }

    /// Pushes every due operation, a stream at a time, each by `push`, given
    /// its stream as folded now; stops at the first that `Waits`.
    pub(crate) fn push(
        &self,
        mut push: impl FnMut(&Stream, &Pending) -> Pushed,
    ) -> Result<(), Error> {
        self.settle()?;
        while let Some(task) = self.run(self.engine.claim_task(TASK, &self.holder, LEASE_MS))? {
            let waits = self.push_stream(&task, &mut push)?;
            let result = waits.clone().map_or(Ok(Value::Null), Err);
            self.run(self.engine.finish_task(&task, result, &self.holder))?;
            self.settle()?;
            if waits.is_some() {
                break;
            }
        }
        Ok(())
    }

    /// Pushes the pending operations of `task`'s stream in order; why the
    /// vault could not be reached, if it could not.
    fn push_stream(
        &self,
        task: &ClaimedTask,
        push: &mut impl FnMut(&Stream, &Pending) -> Pushed,
    ) -> Result<Option<String>, Error> {
        let stream: StreamId = serde_json::from_value(task.input["stream"].clone())
            .map_err(|e| fail(&self.path, e))?;
        loop {
            let s: Stream = self.state(&stream)?;
            let Some(p) = s.pending.first() else {
                return Ok(None);
            };
            let n = p.n;
            if matches!(
                p.op,
                Op::Create {
                    attempted: false,
                    ..
                }
            ) {
                self.mark(stream.id, ItemEvent::Attempted { n })?;
            }
            let event = match push(&s, p) {
                Pushed::Done(id) => ItemEvent::Pushed { n, id },
                Pushed::Refused(why) => ItemEvent::Refused { n, why },
                Pushed::Waits(why) => return Ok(Some(why)),
            };
            self.mark(stream.id, event)?;
            self.run(self.engine.heartbeat(task, LEASE_MS))?;
        }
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

/// `<path><suffix>`, beside it: factum-sealed's lock is `<file>.lock`.
fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

fn fail(path: &Path, e: impl std::fmt::Display) -> Error {
    Error::Failed(format!("the pending writes `{}`: {e}", path.display()))
}
