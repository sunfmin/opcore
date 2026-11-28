//! What each operation spends of the Budget, on the stand-in Core: each row
//! of `docs/budget.md` is a scenario here, and the file is compared with the
//! table they make (`UPDATE_BUDGET=1 cargo test --test budget` rewrites it).
//! The costs they sum, `stand::COST`, are checked against ADR 0001's.
mod stand;

use opcore::{Client, Copy, FieldType, ItemField, ItemParams, Syncs};
use serde_json::json;
use stand::{Budget, COST, FIRST_CALL, Stand, TOKEN, cost};
use std::path::{Path, PathBuf};
use std::time::Duration;

const TOOL: &str = "sesame";
const HOUR: Duration = Duration::from_secs(3600);
const STALE: Duration = Duration::ZERO;
const FILE: &str = "docs/budget.md";
const ADR: &str = "docs/adr/0001-the-1password-core-in-wasmi.md";

fn dir(test: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("budget")
        .join(test);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d.join("copy")
}

fn open(stand: &Stand, path: &Path, life: Duration) -> Copy<Stand> {
    Copy::with_core(stand.clone(), path, TOKEN, "scratch", TOOL, life)
}

/// A Copy whose reads sync on demand (ADR 0005).
fn on_demand(stand: &Stand, path: &Path) -> Copy<Stand> {
    let push = "sesame sync".to_string();
    Copy::with_core(
        stand.clone(),
        path,
        TOKEN,
        "scratch",
        TOOL,
        Syncs::OnDemand { push },
    )
}

fn template(title: &str) -> ItemParams {
    ItemParams {
        title: title.into(),
        tags: vec![TOOL.into()],
        fields: vec![ItemField {
            id: "f".into(),
            title: "F".into(),
            field_type: FieldType::Concealed,
            value: format!("VALUE-{title}"),
            ..Default::default()
        }],
        ..Default::default()
    }
}

fn templates(n: usize) -> Vec<ItemParams> {
    (0..n).map(|i| template(&format!("i{i}"))).collect()
}

fn rate(stand: &Stand) {
    let e = json!({"name": "RateLimitExceeded", "message": "1000 of 1000 requests used today"});
    stand.0.borrow_mut().fail = Some(e.to_string());
}

/// A Copy at `path` synced and holding `n` items, made online; their ids.
/// The stand-in's calls taken.
fn holding(stand: &Stand, path: &Path, n: usize) -> Vec<String> {
    let mut c = open(stand, path, HOUR);
    c.sync().unwrap();
    let made = c.create_all(&templates(n)).unwrap();
    stand.calls();
    made.into_iter().map(|i| i.id).collect()
}

/// One row: an operation, the Core calls it made and what they spent.
struct Row {
    operation: &'static str,
    calls: Vec<String>,
    spent: Budget,
}

/// `operation`, as `run` does it on `stand` after `set` made it ready.
fn row(operation: &'static str, stand: &Stand, run: impl FnOnce()) -> Row {
    stand.calls();
    run();
    let spent = stand.budget();
    Row {
        operation,
        calls: stand.calls(),
        spent,
    }
}

/// Every operation, each from a new process (its sign-in, its Client's
/// first vault call), on a vault whose id the Copy knows unless it says.
fn rows() -> Vec<Row> {
    let mut rows = Vec::new();

    let stand = Stand::default();
    rows.push(row("Sign-in, the vault found by its title", &stand, || {
        Client::with_core(stand.clone(), TOKEN, "scratch").unwrap();
    }));

    let (stand, path) = (Stand::default(), dir("unchanged"));
    holding(&stand, &path, 3);
    rows.push(row("Sync, nothing changed", &stand, || {
        open(&stand, &path, STALE).items().unwrap();
    }));

    let (stand, path) = (Stand::default(), dir("two"));
    let ids = holding(&stand, &path, 3);
    stand.change(&ids[0], "VALUE-NEW");
    stand.change(&ids[2], "VALUE-NEW");
    rows.push(row("Sync, 2 items changed", &stand, || {
        open(&stand, &path, STALE).items().unwrap();
    }));

    let (stand, path) = (Stand::default(), dir("120"));
    for id in holding(&stand, &path, 120) {
        stand.change(&id, "VALUE-NEW");
    }
    rows.push(row("Sync, 120 items changed", &stand, || {
        open(&stand, &path, STALE).items().unwrap();
    }));

    let (stand, path) = (Stand::default(), dir("on-demand"));
    holding(&stand, &path, 3);
    rows.push(row("Read on demand, a Copy past any Life", &stand, || {
        let mut c = on_demand(&stand, &path);
        c.items().unwrap();
        c.find("i0").unwrap().unwrap();
    }));

    let (stand, path) = (Stand::default(), dir("on-demand-miss"));
    holding(&stand, &path, 3);
    open(&stand, &dir("on-demand-elsewhere"), HOUR)
        .create_all(&[template("elsewhere")])
        .unwrap();
    rows.push(row(
        "Find on demand, a miss: an item made on another host",
        &stand,
        || {
            let mut c = on_demand(&stand, &path);
            assert_eq!(c.items().unwrap().len(), 3);
            c.find("elsewhere").unwrap().unwrap();
            c.find("none").unwrap();
        },
    ));

    // Staged on demand (ADR 0006): each write a process of its own.
    let (stand, path) = (Stand::default(), dir("staged"));
    let ids = holding(&stand, &path, 3);
    rows.push(row(
        "Stage 2 creates, 3 edits of one item and 2 deletes on demand",
        &stand,
        || {
            for t in templates(2) {
                on_demand(&stand, &path).create_all(&[t]).unwrap();
            }
            for n in 0..3 {
                let edited = template(&format!("edited{n}"));
                on_demand(&stand, &path).edit(&ids[0], &edited).unwrap();
            }
            for id in &ids[1..] {
                on_demand(&stand, &path).delete_all(&[id]).unwrap();
            }
        },
    ));
    rows.push(row(
        "Push of those, each item's writes folded into one",
        &stand,
        || {
            let mut c = on_demand(&stand, &path);
            c.push().unwrap();
            assert!(c.pending().unwrap().is_empty());
        },
    ));
    assert_eq!(rows.last().unwrap().spent, Budget::new(5, 3));

    for (operation, n) in [("Create 1 item", 1), ("Create 10 items", 10)] {
        let (stand, path) = (Stand::default(), dir(operation));
        holding(&stand, &path, 0);
        rows.push(row(operation, &stand, || {
            open(&stand, &path, HOUR).create_all(&templates(n)).unwrap();
        }));
    }

    let (stand, path) = (Stand::default(), dir("edit"));
    let ids = holding(&stand, &path, 1);
    rows.push(row("Edit 1 item", &stand, || {
        open(&stand, &path, HOUR)
            .edit(&ids[0], &template("edited"))
            .unwrap();
    }));

    for (operation, n) in [("Delete 1 item", 1), ("Delete 60 items", 60)] {
        let (stand, path) = (Stand::default(), dir(operation));
        let ids = holding(&stand, &path, n);
        let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
        rows.push(row(operation, &stand, || {
            open(&stand, &path, HOUR).delete_all(&ids).unwrap();
        }));
    }

    let (stand, path) = (Stand::default(), dir("push"));
    // 51 deletes: one more than `BATCH_MOST`, so two `ItemsDeleteAll`.
    let ids = holding(&stand, &path, 53);
    {
        let mut c = open(&stand, &path, HOUR);
        rate(&stand);
        c.create_all(&templates(2)).unwrap();
        for id in &ids[..2] {
            rate(&stand);
            c.edit(id, &template("edited")).unwrap();
        }
        let deleted: Vec<&str> = ids[2..].iter().map(String::as_str).collect();
        rate(&stand);
        c.delete_all(&deleted).unwrap();
        assert_eq!(c.pending().unwrap().len(), 55);
    }
    rows.push(row(
        "Push of 2 pending creates, 2 edits and 51 deletes",
        &stand,
        || {
            let mut c = open(&stand, &path, STALE);
            c.items().unwrap();
            assert!(c.pending().unwrap().is_empty());
        },
    ));
    let push = rows.last().unwrap();
    assert_eq!(
        push.calls,
        [
            "init_client",
            "ItemsList",
            "ItemsCreateAll",
            "ItemsPut",
            "ItemsPut",
            "ItemsDeleteAll",
            "ItemsDeleteAll"
        ]
    );
    // One call per write spent 2 + 2 + 51 writes.
    assert_eq!(push.spent, Budget::new(8, 5));

    let (stand, path) = (Stand::default(), dir("attempted"));
    holding(&stand, &path, 3);
    let lost = json!({"name": "Unknown", "message": "error sending request: connection reset"});
    stand.0.borrow_mut().lose_answer = Some(lost.to_string());
    open(&stand, &path, HOUR)
        .create_all(&[template("made")])
        .unwrap();
    rows.push(row(
        "Push of a create whose answer was lost (found, not made again)",
        &stand,
        || {
            let mut c = open(&stand, &path, STALE);
            c.items().unwrap();
            assert!(c.pending().unwrap().is_empty());
        },
    ));
    rows
}

/// The calls in order, a run of one method as one entry with its count.
fn calls(calls: &[String]) -> String {
    let mut runs: Vec<(&str, usize)> = Vec::new();
    for c in calls {
        match runs.last_mut() {
            Some((m, n)) if m == c => *n += 1,
            _ => runs.push((c, 1)),
        }
    }
    let run = |(m, n): &(&str, usize)| match n {
        1 => format!("`{m}`"),
        n => format!("`{m}` ×{n}"),
    };
    match runs.len() {
        0 => "none".into(),
        _ => runs.iter().map(run).collect::<Vec<_>>().join(", "),
    }
}

fn table(rows: &[Row]) -> String {
    let mut t = String::from(
        "# Budget per operation\n\n\
         Generated by `tests/budget.rs`, which fails when this file differs from \
         what its scenarios spend on the stand-in Core; \
         `UPDATE_BUDGET=1 cargo test --test budget` rewrites it. Each cost is \
         ADR 0001's, as `tests/stand/mod.rs` (`COST`) holds it. Each operation \
         is a new process: its first vault call spends one read. The account's \
         daily requests count each read and each write.\n\n\
         | Operation | Core calls | Reads | Writes | Account requests |\n\
         |---|---|---|---|---|\n",
    );
    for r in rows {
        t.push_str(&format!(
            "| {} | {} | {} | {} | {} |\n",
            r.operation,
            calls(&r.calls),
            r.spent.reads,
            r.spent.writes,
            r.spent.account()
        ));
    }
    t
}

#[test]
fn docs_budget_md_is_what_each_operation_spends() {
    let made = table(&rows());
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(FILE);
    if std::env::var_os("UPDATE_BUDGET").is_some() {
        std::fs::write(&path, &made).unwrap();
    }
    let kept = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        kept == made,
        "{FILE} is not what the operations spend: run `UPDATE_BUDGET=1 cargo test --test budget` \
         and commit it.\n--- {FILE}\n{kept}\n--- the scenarios\n{made}"
    );
}

/// ADR 0001's table, as (each method a row names, reads, writes).
fn measured() -> Vec<(Vec<String>, u32, u32)> {
    let adr = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(ADR)).unwrap();
    adr.lines()
        .filter(|l| l.starts_with("| `"))
        .map(|l| {
            let cells: Vec<&str> = l.split('|').map(str::trim).collect();
            // A parenthesis says how it was measured, not what.
            let methods = cells[1]
                .split('(')
                .next()
                .unwrap()
                .split('`')
                .skip(1)
                .step_by(2)
                .map(String::from)
                .collect();
            (
                methods,
                cells[2].parse().unwrap(),
                cells[3].parse().unwrap(),
            )
        })
        .collect()
}

#[test]
fn the_stand_ins_costs_are_adr_0001s() {
    let measured = measured();
    let mut named = Vec::new();
    for (methods, reads, writes) in &measured {
        for m in methods {
            assert_eq!(cost(m), Budget::new(*reads, *writes), "{m}");
            named.push(m.as_str());
        }
    }
    for (m, _) in COST {
        assert!(named.contains(&m), "ADR 0001 measures no {m}");
    }
    let adr = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(ADR)).unwrap();
    let first = format!(
        "A sign-in's first vault call: {} read; the rows follow it. The account's 1000/day count each read and write",
        FIRST_CALL.reads
    );
    assert!(adr.contains(&first), "ADR 0001 does not say: {first}");
}

/// What a push on demand spends of `creates` new items, edits of
/// `edits` and deletes of `deletes` of the items it held, each staged by a
/// process of its own.
fn push_of(test: &str, creates: usize, edits: usize, deletes: usize) -> Budget {
    let (stand, path) = (Stand::default(), dir(test));
    let ids = holding(&stand, &path, edits + deletes);
    for t in templates(creates) {
        on_demand(&stand, &path).create_all(&[t]).unwrap();
    }
    for id in &ids[..edits] {
        on_demand(&stand, &path)
            .edit(id, &template("edited"))
            .unwrap();
    }
    let deleted: Vec<&str> = ids[edits..].iter().map(String::as_str).collect();
    if !deleted.is_empty() {
        on_demand(&stand, &path).delete_all(&deleted).unwrap();
    }
    stand.calls();
    on_demand(&stand, &path).push().unwrap();
    stand.budget()
}

/// The account's daily requests count each read and each write: what
/// optokens' steps spent on `sesame-scratch` on 2026-11-28 (ADR 0001), each
/// as (reads, writes, the account's requests).
#[test]
fn the_account_counts_each_read_and_write_as_measured() {
    let first_sync = {
        let stand = Stand::default();
        open(&stand, &dir("first-sync"), STALE).items().unwrap();
        stand.budget()
    };
    let put_now = {
        let (stand, path) = (Stand::default(), dir("put-now"));
        holding(&stand, &path, 0);
        open(&stand, &path, HOUR)
            .create_all(&[template("new")])
            .unwrap();
        stand.budget()
    };
    let measured = [
        ("first Sync on a new host", first_sync, (1, 0, 1)),
        ("put --now of a new Secret", put_now, (2, 1, 3)),
        (
            "push of 3 creates, 1 edit, 2 deletes",
            push_of("push-3-1-2", 3, 1, 2),
            (5, 3, 8),
        ),
        ("push of one edit", push_of("push-edit", 0, 1, 0), (3, 1, 4)),
        (
            "push of 4 deletes",
            push_of("push-4-deletes", 0, 0, 4),
            (2, 1, 3),
        ),
    ];
    for (step, spent, (reads, writes, account)) in measured {
        assert_eq!(spent, Budget::new(reads, writes), "{step}");
        assert_eq!(spent.account(), account, "{step}");
    }
}
