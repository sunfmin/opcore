//! The pending writes on the stand-in Core (ADR 0003): a write the vault
//! cannot take waits in a sealed factum log beside the Copy, reads show it,
//! and the next Sync that reaches the vault pushes it, once.
mod stand;

use opcore::{Copy, Error, FieldType, ItemField, ItemParams, ItemSection, PendingWrite};
use serde_json::json;
use stand::{Budget, OTHER_TOKEN, Stand, TOKEN};
use std::path::{Path, PathBuf};
use std::time::Duration;

const TOOL: &str = "sesame";
const HOUR: Duration = Duration::from_secs(3600);
const STALE: Duration = Duration::ZERO;
/// Past the first backoff of a push the vault could not take (1 s).
const BACKOFF: Duration = Duration::from_millis(1100);

fn dir(test: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("pending")
        .join(test);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn open(stand: &Stand, path: &Path, life: Duration) -> Copy<Stand> {
    Copy::with_core(stand.clone(), path, TOKEN, "scratch", TOOL, life)
}

fn field(title: &str, value: &str) -> ItemField {
    ItemField {
        id: title.to_lowercase(),
        title: title.into(),
        field_type: FieldType::Concealed,
        value: value.into(),
        ..Default::default()
    }
}

/// Fields F and G.
fn template(title: &str, f: &str, g: &str) -> ItemParams {
    ItemParams {
        title: title.into(),
        tags: vec![TOOL.into()],
        fields: vec![field("F", f), field("G", g)],
        notes: format!("NOTES-OF-{title}"),
        ..Default::default()
    }
}

/// A Copy at `path` holding a, b and c, synced; the stand-in's calls taken.
fn three(stand: &Stand, path: &Path) -> Vec<String> {
    let mut c = open(stand, path, HOUR);
    c.sync().unwrap();
    let made = c
        .create_all(&[
            template("a", "VALUE-A", "VALUE-AG"),
            template("b", "VALUE-B", "VALUE-BG"),
            template("c", "VALUE-C", "VALUE-CG"),
        ])
        .unwrap();
    stand.calls();
    made.into_iter().map(|i| i.id).collect()
}

fn network(s: &Stand) {
    let e = json!({"name": "Unknown", "message": "error sending request: connection refused"});
    s.0.borrow_mut().fail = Some(e.to_string());
}

fn rate(s: &Stand) {
    let e = json!({"name": "RateLimitExceeded", "message": "1000 of 1000 requests used today"});
    s.0.borrow_mut().fail = Some(e.to_string());
}

/// What a refused call spends: nothing.
const NOTHING: Budget = Budget::new(0, 0);
/// A process's sign-in and its Sync's one list: its first vault call.
const SIGN_IN_AND_LIST: Budget = Budget::new(1, 0);

/// A failure set on the stand-in for its next call.
type Fail = fn(&Stand);

/// What a Client's first call failed so spends: a network failure finds the
/// vault again (one `VaultsList`, the sign-in's first vault call), a rate
/// limit does not look.
const FAILURES: [(&str, Fail, Budget); 2] =
    [("network", network, LOOKED_UP), ("rate", rate, NOTHING)];

/// A Client's first call refused, and the `VaultsList` that finds the vault where it was.
const LOOKED_UP: Budget = Budget::new(1, 0);

fn titles(c: &mut Copy<Stand>) -> Vec<String> {
    let mut t: Vec<String> = c.items().unwrap().iter().map(|i| i.title.clone()).collect();
    t.sort();
    t
}

fn pending(c: &mut Copy<Stand>) -> Vec<(String, &'static str)> {
    let mut p: Vec<(String, &'static str)> = c
        .pending()
        .unwrap()
        .into_iter()
        .map(|PendingWrite { title, write, .. }| (title, write))
        .collect();
    p.sort();
    p
}

/// The value of field `f` of the vault's item `id`.
fn in_vault(stand: &Stand, id: &str, f: usize) -> String {
    let v = stand.0.borrow();
    let i = v.items.iter().find(|i| i["id"] == id).unwrap();
    i["fields"][f]["value"].as_str().unwrap().to_string()
}

/// Item `id`'s field `f` written by another host.
fn change(stand: &Stand, id: &str, f: usize, value: &str) {
    let mut v = stand.0.borrow_mut();
    let i = v.items.iter_mut().find(|i| i["id"] == id).unwrap();
    let n = i["version"].as_u64().unwrap() + 1;
    i["version"] = n.into();
    i["updatedAt"] = format!("t{n}").into();
    i["fields"][f]["value"] = value.into();
}

fn count(stand: &Stand, title: &str) -> usize {
    let v = stand.0.borrow();
    v.items.iter().filter(|i| i["title"] == title).count()
}

/// No token, value or notes in any file of `dir`.
fn nothing_plain_in(dir: &Path) {
    for f in std::fs::read_dir(dir).unwrap() {
        let bytes = std::fs::read(f.unwrap().path()).unwrap();
        for known in [TOKEN, "VALUE-", "NOTES-OF-"] {
            assert!(
                !bytes.windows(known.len()).any(|w| w == known.as_bytes()),
                "{known} is in the Copy's directory"
            );
        }
    }
}

#[test]
fn a_write_the_vault_cannot_take_is_answered_at_once_and_read_with_its_result() {
    for (name, fail, spent) in FAILURES {
        let (stand, d) = (Stand::default(), dir(&format!("answered-{name}")));
        let path = d.join("copy");
        let ids = three(&stand, &path);
        let mut c = open(&stand, &path, HOUR);
        let mut t = template("d", "VALUE-D", "VALUE-DG");
        t.sections = vec![ItemSection {
            id: "s".into(),
            title: "Server".into(),
        }];
        t.fields[0].section_id = Some("s".into());
        fail(&stand);
        let made = c.create_all(&[t.clone()]).unwrap();
        assert!(made[0].id.starts_with("local-"), "{name}");
        assert_eq!(
            made[0].sections, t.sections,
            "{name}: answered with its sections"
        );
        assert_eq!(made[0].notes, t.notes, "{name}: answered with its notes");
        fail(&stand);
        let edited = c
            .edit(&ids[0], &template("a2", "VALUE-A2", "VALUE-AG"))
            .unwrap();
        assert_eq!(edited.fields[0].value, "VALUE-A2", "{name}");
        fail(&stand);
        c.delete_all(&[&ids[1]]).unwrap();
        assert_eq!(c.write_warnings().len(), 3, "{name}");
        assert!(c.write_warnings()[0].contains("`d`"), "{name}");
        assert_eq!(
            stand.0.borrow().items.len(),
            3,
            "{name}: nothing reached the vault"
        );

        assert_eq!(stand.budget(), spent, "{name}: the refused calls");
        // Within its Life, this process and the next read the results, with
        // no Core call.
        stand.calls();
        for c in [&mut c, &mut open(&stand, &path, HOUR)] {
            assert_eq!(titles(c), ["a2", "c", "d"], "{name}");
            let d = c.find("d").unwrap().unwrap();
            assert_eq!(d.id, made[0].id, "{name}");
            assert_eq!(d.sections, t.sections, "{name}: read with its sections");
            assert_eq!(d.notes, t.notes, "{name}: read with its notes");
            let a = c.find(&ids[0]).unwrap().unwrap();
            assert_eq!(a.fields[0].value, "VALUE-A2", "{name}");
            assert!(c.find(&ids[1]).unwrap().is_none(), "{name}");
            let want = [("a2", "edit"), ("b", "delete"), ("d", "create")];
            let want: Vec<(String, &str)> = want.iter().map(|(t, w)| (t.to_string(), *w)).collect();
            assert_eq!(pending(c), want, "{name}");
        }
        assert_eq!(stand.budget(), NOTHING, "{name}");
        assert_eq!(stand.calls(), Vec::<String>::new(), "{name}");
        nothing_plain_in(&d);
    }
}

#[test]
fn a_not_found_or_permission_refusal_is_not_queued() {
    let (stand, d) = (Stand::default(), dir("refused"));
    let path = d.join("copy");
    let ids = three(&stand, &path);
    let mut c = open(&stand, &path, HOUR);
    for m in ["item couldn't be found", "permission denied"] {
        let e = json!({"name": "ItemApi", "message": m});
        stand.0.borrow_mut().fail = Some(e.to_string());
        let edited = c.edit(&ids[0], &template("a2", "VALUE-A2", "VALUE-AG"));
        assert_eq!(edited.err(), Some(Error::Failed(m.into())));
    }
    assert!(c.pending().unwrap().is_empty());
    assert!(c.write_warnings().is_empty());
    assert!(!d.join("copy.pending").exists());
    assert_eq!(stand.budget(), LOOKED_UP);
}

#[test]
fn the_next_sync_pushes_each_item_in_order_and_reads_nothing_back() {
    let (stand, path) = (Stand::default(), dir("pushed").join("copy"));
    let ids = three(&stand, &path);
    let mut c = open(&stand, &path, HOUR);
    rate(&stand);
    let d = c
        .create_all(&[template("d", "VALUE-D", "VALUE-DG")])
        .unwrap()
        .remove(0);
    // Behind its pending create, an edit of d waits with no call.
    c.edit(&d.id, &template("d", "VALUE-D2", "VALUE-DG"))
        .unwrap();
    rate(&stand);
    c.edit(&ids[0], &template("a", "VALUE-A2", "VALUE-AG"))
        .unwrap();
    rate(&stand);
    c.delete_all(&[&ids[1]]).unwrap();
    stand.calls();

    let mut next = open(&stand, &path, STALE);
    assert_eq!(titles(&mut next), ["a", "c", "d"]);
    // A round of each item's first write, then d's edit behind its create.
    assert_eq!(stand.budget(), Budget::new(7, 4));
    assert_eq!(
        stand.calls(),
        [
            "init_client",
            "ItemsList",
            "ItemsCreateAll",
            "ItemsPut",
            "ItemsDeleteAll",
            "ItemsPut"
        ]
    );
    assert!(next.pending().unwrap().is_empty());
    let made = next.find("d").unwrap().unwrap().clone();
    assert_eq!(made.id.len(), 26, "the vault's id");
    assert_eq!(made.fields[0].value, "VALUE-D2");
    assert_eq!(in_vault(&stand, &made.id, 0), "VALUE-D2");
    assert_eq!(in_vault(&stand, &ids[0], 0), "VALUE-A2");
    assert_eq!(count(&stand, "b"), 0);
    // The local id answers the item it became.
    assert_eq!(next.find(&d.id).unwrap().unwrap().id, made.id);
    stand.calls();
    // The Copy keeps what the pushes answered: the next Sync gets nothing.
    let mut again = open(&stand, &path, STALE);
    assert_eq!(titles(&mut again), ["a", "c", "d"]);
    assert_eq!(stand.budget(), SIGN_IN_AND_LIST);
    assert_eq!(stand.calls(), ["init_client", "ItemsList"]);
}

#[test]
fn a_push_cut_off_by_a_rate_limit_leaves_the_rest_pending_and_retries_them() {
    let (stand, path) = (Stand::default(), dir("cut").join("copy"));
    let ids = three(&stand, &path);
    let mut c = open(&stand, &path, HOUR);
    for (id, t) in ids.iter().zip(["a", "b", "c"]) {
        rate(&stand);
        c.edit(id, &template(t, &format!("VALUE-{t}2"), "VALUE-G"))
            .unwrap();
    }
    let mut puts = 0;
    stand.0.borrow_mut().hook = Some(Box::new(move |m| {
        puts += usize::from(m == "ItemsPut");
        let e = json!({"name": "RateLimitExceeded", "message": "100 of 100 writes this hour"});
        (m == "ItemsPut" && puts == 2).then(|| e.to_string())
    }));
    stand.calls();
    let mut next = open(&stand, &path, STALE);
    next.items().unwrap();
    assert_eq!(
        stand.budget(),
        Budget::new(3, 1),
        "the refused Put spent nothing"
    );
    assert_eq!(
        stand.calls(),
        ["init_client", "ItemsList", "ItemsPut", "ItemsPut"]
    );
    assert_eq!(next.pending().unwrap().len(), 2);
    assert_eq!(in_vault(&stand, &ids[0], 0), "VALUE-a2");

    std::thread::sleep(BACKOFF);
    let mut later = open(&stand, &path, STALE);
    later.items().unwrap();
    assert_eq!(stand.budget(), Budget::new(5, 2));
    assert_eq!(
        stand.calls(),
        ["init_client", "ItemsList", "ItemsPut", "ItemsPut"]
    );
    assert!(later.pending().unwrap().is_empty());
    assert_eq!(in_vault(&stand, &ids[1], 0), "VALUE-b2");
    assert_eq!(in_vault(&stand, &ids[2], 0), "VALUE-c2");
}

#[test]
fn an_edit_keeps_another_hosts_change_and_names_each_field_it_overwrote() {
    let (stand, path) = (Stand::default(), dir("conflict").join("copy"));
    let ids = three(&stand, &path);
    let mut c = open(&stand, &path, HOUR);
    rate(&stand);
    c.edit(&ids[0], &template("a", "VALUE-A2", "VALUE-AG"))
        .unwrap();
    change(&stand, &ids[0], 1, "VALUE-AG-THEIRS");
    let mut next = open(&stand, &path, STALE);
    next.items().unwrap();
    assert_eq!(in_vault(&stand, &ids[0], 0), "VALUE-A2");
    assert_eq!(in_vault(&stand, &ids[0], 1), "VALUE-AG-THEIRS");
    assert!(next.write_warnings().is_empty());
    assert_eq!(stand.budget(), Budget::new(3, 1));
    assert_eq!(
        stand.calls(),
        [
            "init_client",
            "ItemsGetAll",
            "init_client",
            "ItemsList",
            "ItemsGetAll",
            "ItemsPut"
        ]
    );

    rate(&stand);
    next.edit(&ids[0], &template("a", "VALUE-A3", "VALUE-AG-THEIRS"))
        .unwrap();
    change(&stand, &ids[0], 0, "VALUE-A-THEIRS");
    let mut last = open(&stand, &path, STALE);
    last.items().unwrap();
    assert_eq!(stand.budget(), Budget::new(3, 1));
    assert_eq!(in_vault(&stand, &ids[0], 0), "VALUE-A3");
    let [w] = last.write_warnings() else {
        panic!("{:?}", last.write_warnings())
    };
    assert!(w.contains("edit of `a` overwrote F changed"), "{w}");
    assert!(!w.contains("VALUE-"), "{w}");
}

#[test]
fn a_create_whose_answer_was_lost_is_found_by_the_next_sync_not_made_twice() {
    let (stand, path) = (Stand::default(), dir("lost").join("copy"));
    three(&stand, &path);
    let lost = json!({"name": "Unknown", "message": "error sending request: connection reset"});
    // Lost on the write's own call: it waits as a create that may be made.
    stand.0.borrow_mut().lose_answer = Some(lost.to_string());
    let mut c = open(&stand, &path, HOUR);
    let d = c
        .create_all(&[template("d", "VALUE-D", "VALUE-DG")])
        .unwrap()
        .remove(0);
    assert!(d.id.starts_with("local-"));
    assert_eq!(count(&stand, "d"), 1);
    assert_eq!(
        stand.budget(),
        Budget::new(2, 1),
        "made, its answer lost, the vault looked up"
    );
    stand.calls();
    let mut next = open(&stand, &path, STALE);
    assert_eq!(titles(&mut next), ["a", "b", "c", "d"]);
    assert_eq!(
        stand.budget(),
        SIGN_IN_AND_LIST,
        "found by the Sync's list: no write"
    );
    assert_eq!(stand.calls(), ["init_client", "ItemsList", "ItemsGetAll"]);
    assert_eq!(count(&stand, "d"), 1);
    assert_eq!(next.find(&d.id).unwrap().unwrap().title, "d");
    assert!(next.pending().unwrap().is_empty());

    // Lost on a push: the next Sync finds it too.
    rate(&stand);
    next.create_all(&[template("e", "VALUE-E", "VALUE-EG")])
        .unwrap();
    stand.0.borrow_mut().lose_answer = Some(lost.to_string());
    let mut pushing = open(&stand, &path, STALE);
    pushing.items().unwrap();
    assert_eq!(count(&stand, "e"), 1);
    assert_eq!(pushing.pending().unwrap().len(), 1);
    std::thread::sleep(BACKOFF);
    stand.calls();
    let mut found = open(&stand, &path, STALE);
    assert_eq!(titles(&mut found), ["a", "b", "c", "d", "e"]);
    assert_eq!(stand.budget(), SIGN_IN_AND_LIST);
    assert!(!stand.calls().iter().any(|c| c == "ItemsCreateAll"));
    assert_eq!(count(&stand, "e"), 1);
    assert!(found.pending().unwrap().is_empty());
}

#[test]
fn two_processes_syncing_at_once_push_each_operation_once() {
    let (stand, path) = (Stand::default(), dir("two").join("copy"));
    let ids = three(&stand, &path);
    let mut c = open(&stand, &path, HOUR);
    rate(&stand);
    c.create_all(&[template("d", "VALUE-D", "VALUE-DG")])
        .unwrap();
    rate(&stand);
    c.edit(&ids[0], &template("a", "VALUE-A2", "VALUE-AG"))
        .unwrap();
    // While the first pushes its first write, a second process syncs.
    let mut second = Some(open(&stand, &path, STALE));
    stand.0.borrow_mut().hook = Some(Box::new(move |m| {
        if (m == "ItemsCreateAll" || m == "ItemsPut")
            && let Some(mut s) = second.take()
        {
            s.items().unwrap();
        }
        None
    }));
    stand.calls();
    let mut first = open(&stand, &path, STALE);
    first.items().unwrap();
    // Two sign-ins' lists, one create, one Put.
    assert_eq!(stand.budget(), Budget::new(5, 2));
    let calls = stand.calls();
    let made = |m: &str| calls.iter().filter(|c| *c == m).count();
    assert_eq!(
        (made("ItemsCreateAll"), made("ItemsPut")),
        (1, 1),
        "{calls:?}"
    );
    assert_eq!(count(&stand, "d"), 1);
    assert_eq!(in_vault(&stand, &ids[0], 0), "VALUE-A2");
    assert!(open(&stand, &path, HOUR).pending().unwrap().is_empty());
}

#[test]
fn a_damaged_pending_store_is_an_error_and_is_left_as_it_is() {
    let (stand, d) = (Stand::default(), dir("unopened"));
    let (path, _) = edit_waits(&stand, &d);
    let file = d.join("copy.pending");
    let before = std::fs::read(&file).unwrap();

    let mut damaged = before.clone();
    let at = damaged.len() / 2;
    damaged[at] ^= 1;
    std::fs::write(&file, &damaged).unwrap();
    let mut c = open(&stand, &path, HOUR);
    let e = c.items().err().unwrap().to_string();
    assert!(e.contains("copy.pending"), "{e}");
    rate(&stand);
    assert!(
        c.create_all(&[template("d", "VALUE-D", "VALUE-DG")])
            .is_err()
    );
    assert_eq!(std::fs::read(&file).unwrap(), damaged);
    assert_eq!(stand.budget(), NOTHING);
}

#[test]
fn a_push_the_vault_refuses_is_dropped_with_a_warning_naming_it() {
    let (stand, path) = (Stand::default(), dir("dropped").join("copy"));
    let ids = three(&stand, &path);
    let mut c = open(&stand, &path, HOUR);
    rate(&stand);
    c.edit(&ids[0], &template("a", "VALUE-A2", "VALUE-AG"))
        .unwrap();
    rate(&stand);
    c.edit(&ids[1], &template("b", "VALUE-B2", "VALUE-BG"))
        .unwrap();
    let e = json!({"name": "ItemApi", "message": "permission denied"});
    stand.0.borrow_mut().hook = Some(Box::new(move |m| (m == "ItemsPut").then(|| e.to_string())));
    let mut next = open(&stand, &path, STALE);
    next.items().unwrap();
    assert_eq!(
        stand.budget(),
        LOOKED_UP,
        "a refused Put spends nothing; the vault looked up"
    );
    assert!(next.pending().unwrap().is_empty());
    let w = next.write_warnings().join("\n");
    assert!(w.contains("refused the pending edit of `a`"), "{w}");
    assert!(w.contains("refused the pending edit of `b`"), "{w}");
    assert!(
        w.contains("permission denied") && !w.contains("VALUE-"),
        "{w}"
    );
    assert_eq!(in_vault(&stand, &ids[0], 0), "VALUE-A");
}

#[test]
fn a_create_a_rate_limit_refused_is_made_even_beside_an_item_of_its_title() {
    let (stand, path) = (Stand::default(), dir("rate-create").join("copy"));
    three(&stand, &path);
    let mut c = open(&stand, &path, HOUR);
    rate(&stand);
    c.create_all(&[template("a", "VALUE-A2", "VALUE-AG2")])
        .unwrap();
    let mut next = open(&stand, &path, STALE);
    next.items().unwrap();
    assert!(next.pending().unwrap().is_empty());
    assert_eq!(count(&stand, "a"), 2, "a rate limit made nothing to find");
    assert_eq!(stand.budget(), Budget::new(2, 1));
}

#[test]
fn a_removal_the_vault_refuses_is_not_queued() {
    let (stand, d) = (Stand::default(), dir("refused-removal"));
    let path = d.join("copy");
    let ids = three(&stand, &path);
    let mut c = open(&stand, &path, HOUR);
    let m = "permission denied";
    for archive in [false, true] {
        let e = json!({"name": "ItemApi", "message": m});
        stand.0.borrow_mut().fail = Some(e.to_string());
        let removed = match archive {
            true => c.archive_all(&[&ids[0]]),
            false => c.delete_all(&[&ids[0]]),
        };
        assert_eq!(removed.err(), Some(Error::Failed(m.into())), "{archive}");
    }
    assert!(c.pending().unwrap().is_empty());
    assert!(c.write_warnings().is_empty());
    assert!(!d.join("copy.pending").exists());
    assert_eq!(stand.budget(), LOOKED_UP);
}

#[test]
fn a_pending_removal_of_an_item_another_host_removed_is_done_with_no_warning() {
    let (stand, path) = (Stand::default(), dir("gone").join("copy"));
    let ids = three(&stand, &path);
    let mut c = open(&stand, &path, HOUR);
    rate(&stand);
    c.delete_all(&[&ids[1]]).unwrap();
    stand.0.borrow_mut().items.retain(|i| i["id"] != ids[1]);
    let mut next = open(&stand, &path, STALE);
    assert_eq!(titles(&mut next), ["a", "c"]);
    assert_eq!(stand.budget(), SIGN_IN_AND_LIST, "gone already: no call");
    assert!(next.pending().unwrap().is_empty());
    assert!(
        next.write_warnings().is_empty(),
        "{:?}",
        next.write_warnings()
    );
}

#[test]
fn a_write_by_the_vault_id_of_a_pushed_create_waits_on_that_item() {
    let (stand, path) = (Stand::default(), dir("by-vault-id").join("copy"));
    three(&stand, &path);
    let mut c = open(&stand, &path, HOUR);
    rate(&stand);
    c.create_all(&[template("d", "VALUE-D", "VALUE-DG")])
        .unwrap();
    let mut next = open(&stand, &path, STALE);
    let made = next.find("d").unwrap().unwrap().id.clone();
    assert!(!made.starts_with("local-"));
    rate(&stand);
    let edited = next
        .edit(&made, &template("d", "VALUE-D2", "VALUE-DG"))
        .unwrap();
    assert_eq!(edited.id, made);
    let d = next.find("d").unwrap().unwrap();
    assert_eq!(
        (d.id.as_str(), d.fields[0].value.as_str()),
        (made.as_str(), "VALUE-D2")
    );
    assert_eq!(stand.budget(), Budget::new(4, 2));
}

/// A Copy in `d` holding a, b and c, with an edit of a waiting: its path, and the ids.
fn edit_waits(stand: &Stand, d: &Path) -> (PathBuf, Vec<String>) {
    let path = d.join("copy");
    let ids = three(stand, &path);
    rate(stand);
    let mut c = open(stand, &path, HOUR);
    c.edit(&ids[0], &template("a", "VALUE-A2", "VALUE-AG"))
        .unwrap();
    (path, ids)
}

fn other(stand: &Stand, path: &Path) -> Copy<Stand> {
    Copy::with_core(stand.clone(), path, OTHER_TOKEN, "scratch", TOOL, HOUR)
}

#[test]
fn once_a_sync_pushed_every_write_another_token_reads_with_no_error_and_no_warning() {
    let (stand, d) = (Stand::default(), dir("pushed-other"));
    let (path, ids) = edit_waits(&stand, &d);
    assert!(d.join("copy.pending").exists());
    let mut next = open(&stand, &path, STALE);
    assert_eq!(titles(&mut next), ["a", "b", "c"]);
    assert!(next.pending().unwrap().is_empty());
    assert!(!d.join("copy.pending").exists(), "nothing pending, no file");

    let mut rotated = other(&stand, &path);
    assert_eq!(titles(&mut rotated), ["a", "b", "c"]);
    assert_eq!(rotated.warning(), None);
    assert_eq!(
        rotated.find("a").unwrap().unwrap().fields[0].value,
        "VALUE-A2"
    );
    // A write that waits after it makes the file again.
    rate(&stand);
    rotated
        .edit(&ids[1], &template("b", "VALUE-B2", "VALUE-BG"))
        .unwrap();
    assert_eq!(pending(&mut rotated), [("b".to_string(), "edit")]);
    // The push's sign-in, list and Put; the other token's sign-in and Sync.
    assert_eq!(stand.budget(), Budget::new(4, 1));
}
// The push's sign-in, list and Put; the other token's sign-in, its VaultsList (the Copy is not its own) and Sync.
#[test]
fn writes_another_token_sealed_are_left_out_of_reads_with_a_warning_and_refuse_writes() {
    let (stand, d) = (Stand::default(), dir("sealed-other"));
    let (path, ids) = edit_waits(&stand, &d);
    let file = d.join("copy.pending");
    let before = std::fs::read(&file).unwrap();

    let mut rotated = other(&stand, &path);
    assert_eq!(titles(&mut rotated), ["a", "b", "c"]);
    let w = rotated.warning().unwrap().to_string();
    assert!(
        w.contains("copy.pending") && w.contains("another token"),
        "{w}"
    );
    let a = rotated.find("a").unwrap().unwrap();
    assert_eq!(a.fields[0].value, "VALUE-A", "the waiting edit not applied");
    assert!(rotated.find("a").is_ok() && rotated.warning().is_some());
    assert!(rotated.pending().unwrap().is_empty());

    assert_eq!(
        stand.budget(),
        Budget::new(1, 0),
        "a Copy it cannot open: a VaultsList"
    );
    stand.calls();
    let e = rotated
        .edit(&ids[1], &template("b", "VALUE-B2", "VALUE-BG"))
        .unwrap_err();
    assert!(
        matches!(&e, Error::OtherToken(f) if f.contains("copy.pending")),
        "{e:?}"
    );
    assert!(!e.is_transient());
    let e = rotated
        .create_all(&[template("d", "VALUE-D", "VALUE-DG")])
        .unwrap_err();
    assert!(matches!(e, Error::OtherToken(_)), "{e:?}");
    assert!(matches!(
        rotated.delete_all(&[&ids[2]]),
        Err(Error::OtherToken(_))
    ));
    assert_eq!(stand.budget(), NOTHING);
    assert!(stand.calls().is_empty(), "a refused write calls nothing");
    assert_eq!(count(&stand, "c"), 1);
    assert_eq!(std::fs::read(&file).unwrap(), before);

    // The token that sealed it still pushes it.
    let mut sealer = open(&stand, &path, STALE);
    assert_eq!(titles(&mut sealer), ["a", "b", "c"]);
    assert_eq!(stand.budget(), Budget::new(3, 1));
    assert_eq!(in_vault(&stand, &ids[0], 0), "VALUE-A2");
    assert!(!file.exists());
}

/// `titles` created while the vault refuses: each waits as a pending create.
fn queued(stand: &Stand, c: &mut Copy<Stand>, titles: &[&str]) {
    let t: Vec<ItemParams> = titles
        .iter()
        .map(|t| template(t, &format!("VALUE-{t}"), "VALUE-G"))
        .collect();
    rate(stand);
    c.create_all(&t).unwrap();
}

/// A Copy at `path` whose 60 items each wait as a pending delete; the
/// stand-in's calls taken.
fn sixty_queued_deletes(stand: &Stand, path: &Path) {
    let mut c = open(stand, path, HOUR);
    let t: Vec<ItemParams> = (0..60)
        .map(|i| template(&format!("n{i}"), "VALUE-N", "VALUE-G"))
        .collect();
    let ids: Vec<String> = c
        .create_all(&t)
        .unwrap()
        .into_iter()
        .map(|i| i.id)
        .collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    rate(stand);
    c.delete_all(&ids).unwrap();
    assert_eq!(c.pending().unwrap().len(), 60);
    stand.calls();
}

/// The stand-in fails its first `ItemsDeleteAll` with `e`.
fn fail_first_delete_all(stand: &Stand, e: serde_json::Value) {
    let mut deletes = 0;
    stand.0.borrow_mut().hook = Some(Box::new(move |m| {
        deletes += usize::from(m == "ItemsDeleteAll");
        (m == "ItemsDeleteAll" && deletes == 1).then(|| e.to_string())
    }));
}

#[test]
fn a_delete_batch_the_vault_cannot_take_sends_no_later_batch_and_all_wait() {
    let (stand, path) = (Stand::default(), dir("sixty-rate").join("copy"));
    sixty_queued_deletes(&stand, &path);
    fail_first_delete_all(
        &stand,
        json!({"name": "RateLimitExceeded", "message": "100 of 100 writes this hour"}),
    );
    let mut next = open(&stand, &path, STALE);
    next.items().unwrap();
    assert_eq!(
        stand.budget(),
        SIGN_IN_AND_LIST,
        "the refused batch spent nothing"
    );
    assert_eq!(
        stand.calls(),
        ["init_client", "ItemsList", "ItemsDeleteAll"]
    );
    assert_eq!(stand.0.borrow().items.len(), 60);
    assert_eq!(next.pending().unwrap().len(), 60);
    assert!(next.write_warnings().is_empty());
}

#[test]
fn a_delete_batch_the_vault_refuses_is_dropped_and_the_next_batch_is_sent() {
    let (stand, path) = (Stand::default(), dir("sixty-refused").join("copy"));
    sixty_queued_deletes(&stand, &path);
    fail_first_delete_all(
        &stand,
        json!({"name": "Unknown", "message": "vault is locked"}),
    );
    let mut next = open(&stand, &path, STALE);
    next.items().unwrap();
    assert_eq!(stand.budget(), Budget::new(2, 1));
    assert_eq!(
        stand.calls(),
        [
            "init_client",
            "ItemsList",
            "ItemsDeleteAll",
            "ItemsDeleteAll"
        ]
    );
    // The first 50 refused and dropped; the last 10 deleted.
    assert_eq!(stand.0.borrow().items.len(), 50);
    assert!(next.pending().unwrap().is_empty());
    assert_eq!(next.write_warnings().len(), 50);
    assert!(
        next.write_warnings()[0].contains("refused the pending delete of `n0`"),
        "{:?}",
        next.write_warnings()
    );
}

#[test]
fn an_items_later_write_waits_for_its_earlier_one_while_other_items_batch() {
    let (stand, path) = (Stand::default(), dir("ordered").join("copy"));
    three(&stand, &path);
    let mut c = open(&stand, &path, HOUR);
    queued(&stand, &mut c, &["d"]);
    let d = c.find("d").unwrap().unwrap().id.clone();
    c.edit(&d, &template("d", "VALUE-D2", "VALUE-G")).unwrap();
    queued(&stand, &mut c, &["e", "f"]);
    stand.calls();
    let mut next = open(&stand, &path, STALE);
    next.items().unwrap();
    // d, e and f made in one call; d's edit after it, in the next round.
    assert_eq!(stand.budget(), Budget::new(4, 2));
    assert_eq!(
        stand.calls(),
        ["init_client", "ItemsList", "ItemsCreateAll", "ItemsPut"]
    );
    let made = next.find("d").unwrap().unwrap().id.clone();
    assert_eq!(in_vault(&stand, &made, 0), "VALUE-D2");
    assert!(["d", "e", "f"].iter().all(|t| count(&stand, t) == 1));
    assert!(next.pending().unwrap().is_empty());
}

#[test]
fn a_batch_the_vault_takes_but_one_of_lands_the_others_and_keeps_that_one_pending() {
    let (stand, path) = (Stand::default(), dir("one-refused").join("copy"));
    three(&stand, &path);
    let mut c = open(&stand, &path, HOUR);
    queued(&stand, &mut c, &["d", "e", "f"]);
    let not_now = json!({"type": "unknown", "message": "service unavailable"});
    stand.0.borrow_mut().refuse = Some(("e".into(), not_now));
    stand.calls();
    let mut next = open(&stand, &path, STALE);
    next.items().unwrap();
    assert_eq!(stand.budget(), Budget::new(2, 1));
    assert_eq!(
        stand.calls(),
        ["init_client", "ItemsList", "ItemsCreateAll"]
    );
    assert_eq!(pending(&mut next), [("e".to_string(), "create")]);
    assert_eq!((count(&stand, "d"), count(&stand, "e")), (1, 0));
    assert!(next.write_warnings().is_empty());

    stand.0.borrow_mut().refuse = None;
    std::thread::sleep(BACKOFF);
    let mut later = open(&stand, &path, STALE);
    later.items().unwrap();
    // e alone: neither d nor f is made again.
    assert_eq!(stand.budget(), Budget::new(2, 1));
    assert_eq!(
        stand.calls(),
        ["init_client", "ItemsList", "ItemsCreateAll"]
    );
    assert!(["d", "e", "f"].iter().all(|t| count(&stand, t) == 1));
    assert!(later.pending().unwrap().is_empty());
}

#[test]
fn a_batch_item_the_vault_refuses_is_dropped_alone_with_a_warning() {
    let (stand, path) = (Stand::default(), dir("one-dropped").join("copy"));
    three(&stand, &path);
    let mut c = open(&stand, &path, HOUR);
    queued(&stand, &mut c, &["d", "e"]);
    let no = json!({"type": "invalidItem", "message": "bad field"});
    stand.0.borrow_mut().refuse = Some(("e".into(), no));
    stand.calls();
    let mut next = open(&stand, &path, STALE);
    next.items().unwrap();
    assert_eq!(stand.budget(), Budget::new(2, 1));
    assert_eq!(
        stand.calls(),
        ["init_client", "ItemsList", "ItemsCreateAll"]
    );
    assert!(next.pending().unwrap().is_empty());
    assert_eq!((count(&stand, "d"), count(&stand, "e")), (1, 0));
    let [w] = next.write_warnings() else {
        panic!("{:?}", next.write_warnings())
    };
    assert!(w.contains("refused the pending create of `e`"), "{w}");
}

/// Each file in `dir` and its mode.
#[cfg(unix)]
fn modes(dir: &Path) -> Vec<(String, u32)> {
    use std::os::unix::fs::PermissionsExt;
    let mut modes: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|f| {
            let f = f.unwrap();
            let mode = f.metadata().unwrap().permissions().mode() & 0o777;
            (f.file_name().to_string_lossy().into_owned(), mode)
        })
        .collect();
    modes.sort();
    modes
}

#[cfg(unix)]
#[test]
fn every_file_beside_the_copy_is_the_owners_alone_and_one_left_readable_is_tightened_once_opened() {
    use std::os::unix::fs::PermissionsExt;
    let (stand, d) = (Stand::default(), dir("modes"));
    let (path, _) = edit_waits(&stand, &d);
    let want = ["copy", "copy.pending", "copy.pending.lock"];
    let want: Vec<_> = want.iter().map(|f| (f.to_string(), 0o600)).collect();
    assert_eq!(modes(&d), want, "as a write that waits leaves them");
    for f in ["copy.pending", "copy.pending.lock"] {
        std::fs::set_permissions(d.join(f), std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    assert_eq!(pending(&mut open(&stand, &path, HOUR)).len(), 1);
    for (f, mode) in modes(&d) {
        assert_eq!(mode, 0o600, "{f}: tightened once opened");
    }
}

#[test]
fn a_pending_edit_of_an_item_another_host_removed_is_dropped_with_a_warning_naming_it() {
    let (stand, d) = (Stand::default(), dir("edit-gone"));
    let (path, ids) = edit_waits(&stand, &d);
    stand.0.borrow_mut().items.retain(|i| i["id"] != ids[0]);
    let mut next = open(&stand, &path, STALE);
    assert_eq!(titles(&mut next), ["b", "c"]);
    assert_eq!(stand.budget(), SIGN_IN_AND_LIST, "gone already: no Put");
    assert!(next.pending().unwrap().is_empty());
    let [w] = next.write_warnings() else {
        panic!("{:?}", next.write_warnings())
    };
    assert!(w.contains("refused the pending edit of"), "{w}");
    assert!(w.contains("no item"), "{w}");
    assert!(!w.contains("VALUE-"), "{w}");
}

#[test]
fn a_pending_delete_waits_unsent_once_an_edit_of_its_round_could_not_reach_the_vault() {
    let (stand, d) = (Stand::default(), dir("delete-waits"));
    let (path, ids) = edit_waits(&stand, &d);
    rate(&stand);
    open(&stand, &path, HOUR).delete_all(&[&ids[1]]).unwrap();
    stand.calls();
    let e = json!({"name": "RateLimitExceeded", "message": "100 of 100 writes this hour"});
    stand.0.borrow_mut().hook = Some(Box::new(move |m| (m == "ItemsPut").then(|| e.to_string())));
    let mut next = open(&stand, &path, STALE);
    next.items().unwrap();
    let calls = stand.calls();
    assert!(!calls.iter().any(|c| c == "ItemsDeleteAll"), "{calls:?}");
    assert_eq!(
        calls.iter().filter(|c| *c == "ItemsPut").count(),
        1,
        "{calls:?}"
    );
    assert_eq!(count(&stand, "b"), 1, "b is still in the vault");
    assert_eq!(
        pending(&mut next),
        [("a".into(), "edit"), ("b".into(), "delete")]
    );
    assert!(next.write_warnings().is_empty());
}

#[test]
fn an_item_whose_push_waits_is_not_sent_again_in_the_same_sync_however_long_it_runs() {
    let (stand, path) = (Stand::default(), dir("waits-once").join("copy"));
    let ids = three(&stand, &path);
    let mut c = open(&stand, &path, HOUR);
    // Two edits each of a and b: each item's second waits a round on its first.
    for (id, t) in ids.iter().zip(["a", "b"]) {
        rate(&stand);
        for v in ["2", "3"] {
            c.edit(id, &template(t, &format!("VALUE-{t}{v}"), "VALUE-G"))
                .unwrap();
        }
    }
    // The second Put cannot be taken; the round after it outlasts that
    // item's backoff, as a slow machine's would.
    let mut puts = 0;
    stand.0.borrow_mut().hook = Some(Box::new(move |m| {
        puts += usize::from(m == "ItemsPut");
        if m == "ItemsPut" && puts == 3 {
            std::thread::sleep(BACKOFF);
        }
        let e = json!({"name": "RateLimitExceeded", "message": "100 of 100 writes this hour"});
        (m == "ItemsPut" && puts == 2).then(|| e.to_string())
    }));
    stand.calls();
    let mut next = open(&stand, &path, STALE);
    next.items().unwrap();
    assert_eq!(stand.budget(), Budget::new(5, 2));
    assert_eq!(
        stand.calls(),
        [
            "init_client",
            "ItemsList",
            "ItemsPut",
            "ItemsPut",
            "ItemsPut"
        ],
        "the item that waited is not sent again"
    );
    assert_eq!(next.pending().unwrap().len(), 2);

    std::thread::sleep(BACKOFF);
    let mut later = open(&stand, &path, STALE);
    later.items().unwrap();
    assert_eq!(
        stand.calls(),
        ["init_client", "ItemsList", "ItemsPut", "ItemsPut"]
    );
    assert!(later.pending().unwrap().is_empty());
    assert_eq!(in_vault(&stand, &ids[0], 0), "VALUE-a3");
    assert_eq!(in_vault(&stand, &ids[1], 0), "VALUE-b3");
}
