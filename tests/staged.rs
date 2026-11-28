//! Writes staged on a Copy on demand (ADR 0006): each is kept in the sealed
//! pending writes with no Core call and answered at once; `push` folds each
//! item's staged writes into one operation and sends them all in one
//! process: one of the account's requests.
mod stand;

use opcore::{Copy, FieldType, ItemField, ItemParams, PendingWrite, Syncs};
use stand::{Budget, Stand, TOKEN};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const TOOL: &str = "sesame";
const HOUR: Duration = Duration::from_secs(3600);
const NOTHING: Budget = Budget::new(0, 0, 0);

fn dir(test: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("staged")
        .join(test);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A Copy whose reads sync on demand, its push command `sesame sync`.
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

/// A Copy at `path` holding a, b and c, made online with a Life; their
/// ids. The stand-in's calls taken.
fn three(stand: &Stand, path: &Path) -> Vec<String> {
    let mut c = Copy::with_core(stand.clone(), path, TOKEN, "scratch", TOOL, HOUR);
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

/// The value of field `f` of the vault's item `id`.
fn in_vault(stand: &Stand, id: &str, f: usize) -> String {
    let v = stand.0.borrow();
    let i = v.items.iter().find(|i| i["id"] == id).unwrap();
    i["fields"][f]["value"].as_str().unwrap().to_string()
}

fn titles_in_vault(stand: &Stand) -> Vec<String> {
    let mut t: Vec<String> = stand
        .0
        .borrow()
        .items
        .iter()
        .map(|i| i["title"].as_str().unwrap().to_string())
        .collect();
    t.sort();
    t
}

fn titles(c: &mut Copy<Stand>) -> Vec<String> {
    let mut t: Vec<String> = c.items().unwrap().iter().map(|i| i.title.clone()).collect();
    t.sort();
    t
}

/// Each staged write's (title, kind).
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

/// 10 creates, 3 edits of a and the removals of b and c, each in a process
/// of its own: no Core call, each answered at once.
fn staged(stand: &Stand, path: &Path, ids: &[String]) {
    for n in 0..10 {
        let mut c = on_demand(stand, path);
        let t = format!("n{n}");
        let made = c
            .create_all(&[template(&t, "VALUE-N", "VALUE-NG")])
            .unwrap();
        assert!(made[0].id.starts_with("local-"));
        assert_eq!(c.find(&t).unwrap().unwrap().id, made[0].id);
        assert!(
            c.write_warnings()[0].contains("staged"),
            "{:?}",
            c.write_warnings()
        );
        assert!(c.write_warnings()[0].contains("`sesame sync`"));
    }
    for n in 1..=3 {
        let mut c = on_demand(stand, path);
        let edited = c
            .edit(&ids[0], &template("a", &format!("VALUE-A{n}"), "VALUE-AG"))
            .unwrap();
        assert_eq!(edited.fields[0].value, format!("VALUE-A{n}"));
        let a = c.find(&ids[0]).unwrap().unwrap();
        assert_eq!(a.fields[0].value, format!("VALUE-A{n}"));
    }
    let mut c = on_demand(stand, path);
    c.delete_all(&[&ids[1]]).unwrap();
    let mut c = on_demand(stand, path);
    c.delete_all(&[&ids[2]]).unwrap();
}

#[test]
fn on_demand_writes_are_staged_with_no_call_and_pushed_folded_in_one_request() {
    let (stand, d) = (Stand::default(), dir("fifteen"));
    let path = d.join("copy");
    let ids = three(&stand, &path);
    let before = SystemTime::now();
    staged(&stand, &path, &ids);
    assert_eq!(stand.budget(), NOTHING);
    assert_eq!(stand.calls(), Vec::<String>::new(), "staged: no Core call");
    assert_eq!(titles_in_vault(&stand), ["a", "b", "c"]);

    let mut c = on_demand(&stand, &path);
    let mut titles_now = titles(&mut c);
    titles_now.retain(|t| !t.starts_with('n'));
    assert_eq!(titles_now, ["a"]);
    let p = c.pending().unwrap();
    assert_eq!(p.len(), 15);
    assert!(
        p.iter()
            .all(|w| w.at >= before && w.at <= SystemTime::now())
    );
    let kinds = pending(&mut c);
    assert_eq!(kinds.iter().filter(|(_, k)| *k == "create").count(), 10);
    assert_eq!(
        kinds
            .iter()
            .filter(|(t, k)| t == "a" && *k == "edit")
            .count(),
        3
    );
    assert_eq!(
        kinds.iter().filter(|(_, k)| *k == "delete").count(),
        2,
        "{kinds:?}"
    );
    stand.calls();

    c.push().unwrap();
    assert_eq!(stand.budget(), Budget::new(5, 3, 1), "one account request");
    assert_eq!(
        stand.calls(),
        [
            "init_client",
            "ItemsList",
            "ItemsGetAll",
            "ItemsCreateAll",
            "ItemsPut",
            "ItemsDeleteAll"
        ]
    );
    assert!(c.pending().unwrap().is_empty());
    assert!(c.write_warnings().iter().all(|w| !w.contains("refused")));
    let mut want: Vec<String> = (0..10).map(|n| format!("n{n}")).collect();
    want.insert(0, "a".into());
    assert_eq!(titles_in_vault(&stand), want);
    assert_eq!(in_vault(&stand, &ids[0], 0), "VALUE-A3");
    assert_eq!(titles(&mut c), want);
    assert!(c.warning().is_none());
    // Nothing waits: the file is gone, and a push calls nothing.
    assert!(!d.join("copy.pending").exists());
    stand.calls();
    c.push().unwrap();
    assert_eq!(stand.calls(), Vec::<String>::new());
}

#[test]
fn a_create_then_its_removal_makes_no_call_at_all() {
    let (stand, d) = (Stand::default(), dir("undone"));
    let path = d.join("copy");
    three(&stand, &path);
    let mut c = on_demand(&stand, &path);
    let made = c
        .create_all(&[template("d", "VALUE-D", "VALUE-DG")])
        .unwrap();
    let mut c = on_demand(&stand, &path);
    c.edit(&made[0].id, &template("d", "VALUE-D2", "VALUE-DG"))
        .unwrap();
    let mut c = on_demand(&stand, &path);
    c.delete_all(&[&made[0].id]).unwrap();
    assert_eq!(titles(&mut c), ["a", "b", "c"]);
    assert_eq!(pending(&mut c).len(), 3);
    c.push().unwrap();
    assert_eq!(stand.budget(), NOTHING);
    assert_eq!(stand.calls(), Vec::<String>::new());
    assert!(c.pending().unwrap().is_empty());
    assert_eq!(titles(&mut c), ["a", "b", "c"]);
    assert_eq!(titles_in_vault(&stand), ["a", "b", "c"]);
}

#[test]
fn a_create_then_edits_is_one_create_of_the_final_fields() {
    let (stand, d) = (Stand::default(), dir("create-edits"));
    let path = d.join("copy");
    three(&stand, &path);
    let mut c = on_demand(&stand, &path);
    let made = c
        .create_all(&[template("d", "VALUE-D", "VALUE-DG")])
        .unwrap();
    for v in ["VALUE-D2", "VALUE-D3"] {
        c.edit(&made[0].id, &template("e", v, "VALUE-DG")).unwrap();
    }
    c.push().unwrap();
    assert_eq!(
        stand.calls(),
        ["init_client", "ItemsList", "ItemsCreateAll"]
    );
    let e = c.find("e").unwrap().unwrap().clone();
    assert_eq!(e.id.len(), 26, "the vault's id");
    assert_eq!(in_vault(&stand, &e.id, 0), "VALUE-D3");
    assert_eq!(titles_in_vault(&stand), ["a", "b", "c", "e"]);
    // The local id answers the item it became.
    assert_eq!(c.find(&made[0].id).unwrap().unwrap().id, e.id);
}

#[test]
fn edits_then_a_removal_are_one_delete() {
    let (stand, d) = (Stand::default(), dir("edits-delete"));
    let path = d.join("copy");
    let ids = three(&stand, &path);
    let mut c = on_demand(&stand, &path);
    c.edit(&ids[0], &template("a", "VALUE-A2", "VALUE-AG"))
        .unwrap();
    c.delete_all(&[&ids[0]]).unwrap();
    c.push().unwrap();
    assert_eq!(
        stand.calls(),
        ["init_client", "ItemsList", "ItemsDeleteAll"]
    );
    assert_eq!(titles_in_vault(&stand), ["b", "c"]);
}

#[test]
fn a_field_another_host_changed_meanwhile_is_kept() {
    let (stand, d) = (Stand::default(), dir("merged"));
    let path = d.join("copy");
    let ids = three(&stand, &path);
    let mut c = on_demand(&stand, &path);
    c.edit(&ids[0], &template("a", "VALUE-A2", "VALUE-AG"))
        .unwrap();
    c.edit(&ids[0], &template("a", "VALUE-A3", "VALUE-AG"))
        .unwrap();
    // Another host writes G, and the Copy does not know.
    stand.change(&ids[0], "VALUE-UNUSED");
    {
        let mut v = stand.0.borrow_mut();
        let i = v.items.iter_mut().find(|i| i["id"] == ids[0]).unwrap();
        i["fields"][0]["value"] = "VALUE-A".into();
        i["fields"][1]["value"] = "VALUE-AG-THEIRS".into();
    }
    stand.calls();
    let mut c = on_demand(&stand, &path);
    c.push().unwrap();
    assert_eq!(in_vault(&stand, &ids[0], 0), "VALUE-A3");
    assert_eq!(in_vault(&stand, &ids[0], 1), "VALUE-AG-THEIRS");
    assert!(c.write_warnings().is_empty(), "{:?}", c.write_warnings());
    assert_eq!(
        stand.calls(),
        ["init_client", "ItemsList", "ItemsGetAll", "ItemsPut"]
    );
    let a = c.find(&ids[0]).unwrap().unwrap();
    assert_eq!(a.fields[1].value, "VALUE-AG-THEIRS");
}

#[test]
fn staged_writes_are_sealed_and_survive_a_crash_before_the_push() {
    let (stand, d) = (Stand::default(), dir("crash"));
    let path = d.join("copy");
    let ids = three(&stand, &path);
    let mut c = on_demand(&stand, &path);
    c.create_all(&[template("d", "VALUE-D", "VALUE-DG")])
        .unwrap();
    c.edit(&ids[0], &template("a", "VALUE-A2", "VALUE-AG"))
        .unwrap();
    // Killed: nothing of the Copy runs on its way out.
    std::mem::forget(c);
    for f in std::fs::read_dir(&d).unwrap() {
        let bytes = std::fs::read(f.unwrap().path()).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        for known in ["VALUE-", "NOTES-OF-", TOKEN] {
            assert!(!text.contains(known), "{known} is in the Copy's directory");
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for f in std::fs::read_dir(&d).unwrap() {
            let f = f.unwrap();
            let mode = f.metadata().unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{:?}", f.file_name());
        }
    }
    let mut c = on_demand(&stand, &path);
    assert_eq!(
        pending(&mut c),
        [("a".into(), "edit"), ("d".into(), "create")]
    );
    assert_eq!(stand.calls(), Vec::<String>::new());
    c.push().unwrap();
    assert!(c.pending().unwrap().is_empty());
    assert_eq!(in_vault(&stand, &ids[0], 0), "VALUE-A2");
    assert_eq!(titles_in_vault(&stand), ["a", "b", "c", "d"]);
}

#[test]
fn edits_then_an_archive_are_one_put_then_the_archive() {
    let (stand, d) = (Stand::default(), dir("edits-archive"));
    let path = d.join("copy");
    let ids = three(&stand, &path);
    let mut c = on_demand(&stand, &path);
    for v in ["VALUE-A2", "VALUE-A3"] {
        c.edit(&ids[0], &template("a", v, "VALUE-AG")).unwrap();
    }
    c.archive_all(&[&ids[0]]).unwrap();
    c.push().unwrap();
    assert_eq!(
        stand.calls(),
        [
            "init_client",
            "ItemsList",
            "ItemsGetAll",
            "ItemsPut",
            "ItemsArchive"
        ]
    );
    assert!(stand.0.borrow().archived.contains(&ids[0]));
    assert!(c.pending().unwrap().is_empty());
}

#[test]
fn a_folded_create_whose_answer_was_lost_is_found_by_its_edited_title_not_made_twice() {
    let (stand, d) = (Stand::default(), dir("lost"));
    let path = d.join("copy");
    three(&stand, &path);
    let mut c = on_demand(&stand, &path);
    let made = c
        .create_all(&[template("d", "VALUE-D", "VALUE-DG")])
        .unwrap();
    c.edit(&made[0].id, &template("e", "VALUE-E", "VALUE-DG"))
        .unwrap();
    let lost = serde_json::json!({"name": "Unknown", "message": "error sending request: connection reset"});
    stand.0.borrow_mut().lose_answer = Some(lost.to_string());
    assert!(c.push().is_ok());
    assert_eq!(pending(&mut c).len(), 2, "the answer lost: both wait");
    assert_eq!(titles_in_vault(&stand), ["a", "b", "c", "e"]);
    std::thread::sleep(Duration::from_millis(1100));
    let mut c = on_demand(&stand, &path);
    c.push().unwrap();
    assert!(c.pending().unwrap().is_empty());
    assert_eq!(titles_in_vault(&stand), ["a", "b", "c", "e"]);
    assert_eq!(c.find(&made[0].id).unwrap().unwrap().title, "e");
}
