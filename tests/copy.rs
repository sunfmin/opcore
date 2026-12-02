//! The Copy on the stand-in Core (`stand`): answered offline within its
//! Life, synced by one list and one batch get, sealed at rest (ADR 0002).
mod stand;

use opcore::{Copy, FieldType, ItemField, ItemParams, Sealer, Syncs};
use serde_json::json;
use stand::{Budget, OTHER_TOKEN, Stand, TOKEN};
use std::path::{Path, PathBuf};
use std::time::Duration;

const TOOL: &str = "sesame";
const HOUR: Duration = Duration::from_secs(3600);
const STALE: Duration = Duration::ZERO;
/// A Sync of a Copy that does not know its vault's id yet.
const SIGN_IN_AND_LIST: [&str; 3] = ["init_client", "VaultsList", "ItemsList"];
/// What it spends: the `VaultsList` is the sign-in's first vault call.
const SIGN_IN_AND_LIST_SPENT: Budget = Budget::new(1, 0);
/// A Sync of a Copy that knows it: no `VaultsList`.
const KNOWN_AND_LIST: [&str; 2] = ["init_client", "ItemsList"];
/// What it spends: the `ItemsList` is the sign-in's first vault call.
const KNOWN_AND_LIST_SPENT: Budget = Budget::new(1, 0);
const NOTHING: Budget = Budget::new(0, 0);

/// A new, empty directory for one test's Copy.
fn dir(test: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("copy")
        .join(test);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn open(stand: &Stand, path: &Path, life: Duration) -> Copy<Stand> {
    Copy::with_core(stand.clone(), path, TOKEN, "scratch", TOOL, life)
}

fn template(title: &str, value: &str) -> ItemParams {
    ItemParams {
        title: title.into(),
        tags: vec![TOOL.into()],
        fields: vec![ItemField {
            id: "f".into(),
            title: "F".into(),
            field_type: FieldType::Concealed,
            value: value.into(),
            ..Default::default()
        }],
        notes: format!("NOTES-OF-{title}"),
        ..Default::default()
    }
}

fn titles(c: &mut Copy<Stand>) -> Vec<String> {
    let mut t: Vec<String> = c.items().unwrap().iter().map(|i| i.title.clone()).collect();
    t.sort();
    t
}

/// A Copy at `path` holding a, b and c, synced; the stand-in's calls taken.
fn three(stand: &Stand, path: &Path) -> Vec<String> {
    let mut c = open(stand, path, HOUR);
    assert_eq!(titles(&mut c), Vec::<String>::new());
    assert_eq!(stand.budget(), SIGN_IN_AND_LIST_SPENT);
    assert_eq!(stand.calls(), SIGN_IN_AND_LIST);
    let made = c
        .create_all(&[
            template("a", "VALUE-A"),
            template("b", "VALUE-B"),
            template("c", "VALUE-C"),
        ])
        .unwrap();
    assert_eq!(stand.budget(), Budget::new(1, 1));
    assert_eq!(stand.calls(), ["ItemsCreateAll"]);
    made.into_iter().map(|i| i.id).collect()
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
fn within_its_life_it_answers_with_no_core_call_and_no_sign_in() {
    let (stand, path) = (Stand::default(), dir("fresh").join("copy"));
    let ids = three(&stand, &path);
    let mut c = open(&stand, &path, HOUR);
    assert_eq!(titles(&mut c), ["a", "b", "c"]);
    assert_eq!(c.find(&ids[1]).unwrap().unwrap().title, "b");
    assert_eq!(c.find("c").unwrap().unwrap().fields[0].value, "VALUE-C");
    assert!(c.find("none").unwrap().is_none());
    assert_eq!(stand.budget(), NOTHING);
    assert_eq!(stand.calls(), Vec::<String>::new());
}

#[test]
fn past_its_life_a_sync_lists_once_and_gets_only_what_changed() {
    let (stand, path) = (Stand::default(), dir("stale").join("copy"));
    let ids = three(&stand, &path);
    let mut c = open(&stand, &path, STALE);
    assert_eq!(titles(&mut c), ["a", "b", "c"]);
    assert_eq!(stand.budget(), KNOWN_AND_LIST_SPENT);
    assert_eq!(stand.calls(), KNOWN_AND_LIST);
    assert!(stand.0.borrow().got.is_empty());

    stand.change(&ids[0], "VALUE-A2");
    stand.change(&ids[2], "VALUE-C2");
    stand.0.borrow_mut().items.retain(|i| i["id"] != ids[1]);
    let mut c = open(&stand, &path, STALE);
    assert_eq!(titles(&mut c), ["a", "c"]);
    assert_eq!(
        stand.budget(),
        KNOWN_AND_LIST_SPENT,
        "a batch get spends no read"
    );
    assert_eq!(stand.calls(), ["init_client", "ItemsList", "ItemsGetAll"]);
    assert_eq!(stand.0.borrow().got, [[ids[0].clone(), ids[2].clone()]]);
    let a = c.find("a").unwrap().unwrap();
    assert_eq!((a.version, a.fields[0].value.as_str()), (2, "VALUE-A2"));
}

#[test]
fn a_sync_on_asking_is_one_list_within_its_life_too() {
    let (stand, path) = (Stand::default(), dir("fresh-flag").join("copy"));
    three(&stand, &path);
    let mut c = open(&stand, &path, HOUR);
    c.sync().unwrap();
    assert_eq!(stand.budget(), KNOWN_AND_LIST_SPENT);
    assert_eq!(stand.calls(), KNOWN_AND_LIST);
    c.sync().unwrap();
    assert_eq!(stand.budget(), NOTHING);
    assert_eq!(stand.calls(), ["ItemsList"]);
}

#[test]
fn a_write_keeps_what_the_client_answered_and_reads_nothing_back() {
    let (stand, path) = (Stand::default(), dir("writes").join("copy"));
    let ids = three(&stand, &path);
    let mut c = open(&stand, &path, HOUR);
    let edited = c.edit(&ids[0], &template("a2", "VALUE-A2")).unwrap();
    assert_eq!(stand.budget(), Budget::new(3, 1));
    assert_eq!(stand.calls(), ["init_client", "ItemsGetAll", "ItemsPut"]);
    let kept = c.find(&ids[0]).unwrap().unwrap();
    assert_eq!((kept.title.as_str(), kept.version), ("a2", edited.version));
    assert_eq!(kept.fields[0].value, "VALUE-A2");
    c.delete_all(&[&ids[1]]).unwrap();
    c.archive_all(&[&ids[2]]).unwrap();
    assert_eq!(stand.budget(), Budget::new(3, 2));
    assert_eq!(stand.calls(), ["ItemsDeleteAll", "ItemsArchive"]);
    assert_eq!(titles(&mut c), ["a2"]);
    // Untagged by an edit, an item is no longer the Copy's.
    let mut untagged = template("a3", "VALUE-A3");
    untagged.tags.clear();
    c.edit(&ids[0], &untagged).unwrap();
    stand.calls();
    assert_eq!(titles(&mut c), Vec::<String>::new());
    // And all of it is on disk for the next process.
    let mut next = open(&stand, &path, HOUR);
    assert_eq!(titles(&mut next), Vec::<String>::new());
    assert_eq!(stand.budget(), NOTHING);
    assert_eq!(stand.calls(), Vec::<String>::new());
}

#[test]
fn nothing_is_plain_in_its_directory_after_any_operation() {
    let (stand, d) = (Stand::default(), dir("sealed"));
    let path = d.join("copy");
    let ids = three(&stand, &path);
    nothing_plain_in(&d);
    let mut c = open(&stand, &path, STALE);
    c.items().unwrap();
    nothing_plain_in(&d);
    c.edit(&ids[0], &template("a", "VALUE-A2")).unwrap();
    nothing_plain_in(&d);
    c.delete_all(&[&ids[1]]).unwrap();
    nothing_plain_in(&d);
    assert_eq!(
        std::fs::read_dir(&d).unwrap().count(),
        1,
        "no temporary file is left"
    );
    // The Sync's list, the edit's get and Put, the delete.
    assert_eq!(stand.budget(), Budget::new(4, 2));
}

#[test]
fn a_copy_of_another_token_tool_or_a_damaged_one_is_rebuilt_silently() {
    let (stand, path) = (Stand::default(), dir("rebuilt").join("copy"));
    three(&stand, &path);
    let mut other = Copy::with_core(stand.clone(), &path, OTHER_TOKEN, "scratch", TOOL, HOUR);
    assert_eq!(titles(&mut other), ["a", "b", "c"]);
    assert_eq!(stand.budget(), SIGN_IN_AND_LIST_SPENT);
    assert_eq!(
        stand.calls(),
        ["init_client", "VaultsList", "ItemsList", "ItemsGetAll"]
    );
    // `other` sealed it for its token: a tool of another name opens nothing.
    let mut tool = Copy::with_core(
        stand.clone(),
        &path,
        OTHER_TOKEN,
        "scratch",
        "optokens",
        HOUR,
    );
    assert_eq!(titles(&mut tool), Vec::<String>::new());
    assert_eq!(stand.budget(), SIGN_IN_AND_LIST_SPENT);
    assert_eq!(stand.calls(), SIGN_IN_AND_LIST);
    std::fs::write(&path, b"sesame-sealed-1\ndamaged").unwrap();
    let mut damaged = open(&stand, &path, HOUR);
    assert_eq!(titles(&mut damaged), ["a", "b", "c"]);
    assert_eq!(stand.budget(), SIGN_IN_AND_LIST_SPENT);
    assert_eq!(
        stand.calls(),
        ["init_client", "VaultsList", "ItemsList", "ItemsGetAll"]
    );
}

#[cfg(unix)]
#[test]
fn its_file_is_the_owners_alone() {
    use std::os::unix::fs::PermissionsExt;
    let (stand, path) = (Stand::default(), dir("mode").join("copy"));
    three(&stand, &path);
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert_eq!(stand.budget(), NOTHING);
}

/// A save that cannot rename over its file fails naming the Copy, and
/// leaves no temporary file beside it.
#[test]
fn a_copy_that_cannot_be_saved_fails_naming_it_and_leaves_no_temp_file() {
    let d = dir("unsaved");
    let path = d.join("copy");
    std::fs::create_dir(&path).unwrap();
    let stand = Stand::default();
    let err = open(&stand, &path, HOUR).sync().unwrap_err().to_string();
    assert!(
        err.starts_with(&format!("the Copy `{}` cannot be saved: ", path.display())),
        "{err}"
    );
    let left: Vec<_> = std::fs::read_dir(&d)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, ["copy"]);
}

#[test]
fn a_sync_keeps_the_untagged_items_it_listed_in_memory_alone() {
    let (stand, d) = (Stand::default(), dir("others"));
    let path = d.join("copy");
    three(&stand, &path);
    let mut c = open(&stand, &path, HOUR);
    let mut theirs = template("UNTAGGED-github", "VALUE-G");
    theirs.tags = vec!["personal".into()];
    let made = c.create_all(&[theirs]).unwrap();
    assert_eq!(stand.budget(), Budget::new(2, 1));
    stand.calls();
    // A warm Copy within its Life: no Sync in this process, no call.
    let mut warm = open(&stand, &path, HOUR);
    assert_eq!(titles(&mut warm), ["a", "b", "c"]);
    assert!(warm.others().is_none());
    assert_eq!(stand.budget(), NOTHING);
    assert_eq!(stand.calls(), Vec::<String>::new());

    warm.sync().unwrap();
    assert_eq!(stand.budget(), KNOWN_AND_LIST_SPENT);
    assert_eq!(stand.calls(), KNOWN_AND_LIST);
    let others = warm.others().unwrap();
    assert_eq!(others.len(), 1);
    assert_eq!(
        (others[0].id.as_str(), others[0].title.as_str()),
        (made[0].id.as_str(), "UNTAGGED-github")
    );
    assert_eq!(titles(&mut warm), ["a", "b", "c"]);
    assert_eq!(stand.calls(), Vec::<String>::new());
    let sealed = std::fs::read(&path).unwrap();
    let plain = Sealer::new(TOKEN, &format!("{TOOL}'s copy of 1Password vault scratch"))
        .open(&sealed)
        .unwrap();
    let title = b"UNTAGGED-github";
    for bytes in [&sealed, &plain] {
        assert!(!bytes.windows(title.len()).any(|w| w == title));
    }
    // Nor is it in what the file opens to: the next process holds none.
    assert!(open(&stand, &path, HOUR).others().is_none());
}

#[test]
fn a_sync_of_a_vault_the_service_account_does_not_see_answers_no_vault() {
    let stand = Stand::default();
    let path = dir("no_vault").join("copy");
    let mut c = Copy::with_core(stand.clone(), &path, TOKEN, "nope", TOOL, HOUR);
    assert_eq!(c.sync(), Err(opcore::Error::NoVault("nope".into())));
    assert_eq!(stand.budget(), Budget::new(1, 0));
    assert_eq!(stand.calls(), ["init_client", "VaultsList"]);
}

#[test]
fn a_cold_sync_of_82_items_gets_them_in_batches_of_50() {
    let (stand, path) = (Stand::default(), dir("cold-82").join("copy"));
    let made = {
        let mut c = open(&stand, &path, HOUR);
        let t: Vec<ItemParams> = (0..82)
            .map(|i| template(&format!("i{i:02}"), "VALUE"))
            .collect();
        c.create_all(&t).unwrap()
    };
    std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    stand.calls();
    let mut c = open(&stand, &path, STALE);
    assert_eq!(titles(&mut c).len(), 82);
    assert_eq!(
        stand.budget(),
        SIGN_IN_AND_LIST_SPENT,
        "two batch gets spend no read"
    );
    assert_eq!(
        stand.calls(),
        [
            "init_client",
            "VaultsList",
            "ItemsList",
            "ItemsGetAll",
            "ItemsGetAll"
        ]
    );
    assert_eq!(c.find(&made[81].id).unwrap().unwrap().title, "i81");
}

/// What the Copy's file at `path` opens to, as JSON.
fn held(path: &Path) -> serde_json::Value {
    let sealed = std::fs::read(path).unwrap();
    let plain = Sealer::new(TOKEN, &format!("{TOOL}'s copy of 1Password vault scratch"))
        .open(&sealed)
        .unwrap();
    serde_json::from_slice(&plain).unwrap()
}

#[test]
fn a_file_from_before_the_vault_id_opens_learns_it_once_and_keeps_it_sealed() {
    let (stand, path) = (Stand::default(), dir("old-file").join("copy"));
    let ids = three(&stand, &path);
    let mut old = held(&path);
    old.as_object_mut().unwrap().remove("vault_id");
    let sealer = Sealer::new(TOKEN, &format!("{TOOL}'s copy of 1Password vault scratch"));
    std::fs::write(&path, sealer.seal(&serde_json::to_vec(&old).unwrap())).unwrap();
    // Within its Life it answers from the old file, with no call.
    let mut c = open(&stand, &path, HOUR);
    assert_eq!(c.find(&ids[0]).unwrap().unwrap().title, "a");
    assert_eq!(stand.budget(), NOTHING);
    assert_eq!(stand.calls(), Vec::<String>::new());
    c.sync().unwrap();
    assert_eq!(stand.budget(), SIGN_IN_AND_LIST_SPENT);
    assert_eq!(stand.calls(), SIGN_IN_AND_LIST);
    // It keeps the id inside the sealed bytes only, and signs in with it.
    assert_eq!(held(&path)["vault_id"], "v1");
    let sealed = std::fs::read(&path).unwrap();
    assert!(!sealed.windows(8).any(|w| w == b"vault_id"));
    let mut next = open(&stand, &path, STALE);
    assert_eq!(titles(&mut next), ["a", "b", "c"]);
    assert_eq!(stand.budget(), KNOWN_AND_LIST_SPENT);
    assert_eq!(stand.calls(), KNOWN_AND_LIST);
}

#[test]
fn a_remembered_vault_gone_from_its_id_is_found_again_once_and_the_call_retried() {
    let (stand, path) = (Stand::default(), dir("moved").join("copy"));
    three(&stand, &path);
    stand.0.borrow_mut().scratch = Some("v3".into());
    let mut c = open(&stand, &path, STALE);
    assert_eq!(titles(&mut c), ["a", "b", "c"]);
    // The list on the gone id spent nothing; the `VaultsList` is the first call.
    assert_eq!(stand.budget(), Budget::new(1, 0));
    assert_eq!(
        stand.calls(),
        ["init_client", "ItemsList", "VaultsList", "ItemsList"]
    );
    assert_eq!(held(&path)["vault_id"], "v3");
    // A write retries the same way.
    stand.0.borrow_mut().scratch = Some("v4".into());
    let mut c = open(&stand, &path, HOUR);
    c.create_all(&[template("d", "VALUE-D")]).unwrap();
    assert_eq!(stand.budget(), Budget::new(2, 1));
    assert_eq!(
        stand.calls(),
        [
            "init_client",
            "ItemsCreateAll",
            "VaultsList",
            "ItemsCreateAll"
        ]
    );
    assert_eq!(held(&path)["vault_id"], "v4");
    let mut next = open(&stand, &path, STALE);
    assert_eq!(titles(&mut next), ["a", "b", "c", "d"]);
    assert_eq!(stand.budget(), KNOWN_AND_LIST_SPENT);
    assert_eq!(stand.calls(), KNOWN_AND_LIST);
}

#[test]
fn a_remembered_vault_no_longer_seen_answers_no_vault() {
    let (stand, path) = (Stand::default(), dir("gone").join("copy"));
    three(&stand, &path);
    stand.0.borrow_mut().scratch = None;
    let mut c = open(&stand, &path, STALE);
    assert_eq!(c.sync(), Err(opcore::Error::NoVault("scratch".into())));
    assert_eq!(stand.budget(), Budget::new(1, 0));
    assert_eq!(stand.calls(), ["init_client", "ItemsList", "VaultsList"]);
}

#[test]
fn a_failure_with_the_vault_where_it_was_is_that_failure_not_retried() {
    let (stand, path) = (Stand::default(), dir("same-id").join("copy"));
    three(&stand, &path);
    let e = json!({"name": "Unknown", "message": "the server is down"});
    stand.0.borrow_mut().fail = Some(e.to_string());
    let mut c = open(&stand, &path, STALE);
    assert_eq!(
        c.sync(),
        Err(opcore::Error::Failed("the server is down".into()))
    );
    assert_eq!(stand.budget(), Budget::new(1, 0));
    assert_eq!(stand.calls(), ["init_client", "ItemsList", "VaultsList"]);
    // The rate limit is never a reason to look the vault up.
    let e = json!({"name": "RateLimitExceeded", "message": "later"});
    stand.0.borrow_mut().fail = Some(e.to_string());
    let mut c = open(&stand, &path, STALE);
    assert_eq!(c.sync(), Err(opcore::Error::RateLimited("later".into())));
    assert_eq!(stand.budget(), NOTHING);
    assert_eq!(stand.calls(), KNOWN_AND_LIST);
}

/// The Copy's file at `path` as if it synced `synced` ago and its last Sync
/// failed `failed` ago (`None`, never), for one test's clock.
fn age(path: &Path, synced: Duration, failed: Option<Duration>) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    let mut h = held(path);
    h["synced_at"] = (now - synced).as_secs().into();
    if let Some(f) = failed {
        h["failed"]["at"] = (now - f).as_secs().into();
    }
    let sealer = Sealer::new(TOKEN, &format!("{TOOL}'s copy of 1Password vault scratch"));
    std::fs::write(path, sealer.seal(&serde_json::to_vec(&h).unwrap())).unwrap();
}

/// A failure of a Sync on the stand-in.
struct Failure {
    name: &'static str,
    /// Sets it on the stand-in, for its next call.
    set: fn(&Stand),
    /// The calls a Sync of a Copy that knows its vault makes.
    calls: Vec<&'static str>,
    /// What they, or a write's, spend.
    spent: Budget,
    /// What its warning names.
    why: &'static str,
}

fn failures() -> [Failure; 3] {
    fn network(s: &Stand) {
        let m = "error sending request: connection refused";
        let e = json!({"name": "Unknown", "message": m});
        s.0.borrow_mut().fail = Some(e.to_string());
    }
    fn rate(s: &Stand) {
        let m = "1000 of 1000 requests used today";
        let e = json!({"name": "RateLimitExceeded", "message": m});
        s.0.borrow_mut().fail = Some(e.to_string());
    }
    fn sign_in(s: &Stand) {
        // The Core quotes the token it refused: never in the warning.
        let m = format!("invalid token {TOKEN}");
        let e = json!({"name": "Unauthorized", "message": m});
        s.0.borrow_mut().fail_sign_in = Some(e.to_string());
    }
    [
        Failure {
            name: "network",
            set: network,
            calls: vec!["init_client", "ItemsList", "VaultsList"],
            spent: Budget::new(1, 0),
            why: "connection refused",
        },
        Failure {
            name: "rate",
            set: rate,
            calls: vec!["init_client", "ItemsList"],
            spent: NOTHING,
            why: "1000 of 1000 requests used today",
        },
        Failure {
            name: "sign-in",
            set: sign_in,
            calls: vec![],
            spent: NOTHING,
            why: "invalid token <redacted>",
        },
    ]
}

#[test]
fn past_its_life_a_failed_sync_answers_from_the_copy_with_a_warning() {
    for Failure {
        name,
        set: fail,
        calls,
        spent,
        why,
    } in failures()
    {
        let (stand, path) = (Stand::default(), dir(&format!("stale-{name}")).join("copy"));
        let ids = three(&stand, &path);
        age(&path, Duration::from_secs(2 * 3600 + 13 * 60), None);
        fail(&stand);
        let mut c = open(&stand, &path, HOUR);
        assert!(c.warning().is_none());
        assert_eq!(titles(&mut c), ["a", "b", "c"], "{name}");
        assert_eq!(stand.budget(), spent, "{name}");
        assert_eq!(stand.calls(), calls, "{name}");
        let w = c.warning().unwrap().to_string();
        assert!(w.contains(why), "{name}: {w}");
        assert!(w.contains("synced 2h13m ago"), "{name}: {w}");
        for secret in [TOKEN, "VALUE-"] {
            assert!(!w.contains(secret), "{name}: {secret} in {w}");
        }
        assert_eq!(c.find(&ids[1]).unwrap().unwrap().title, "b");
        assert_eq!(c.find("c").unwrap().unwrap().fields[0].value, "VALUE-C");
        // Within one Life of the failure, no Core call, in this process or
        // the next, and each answer still warns.
        assert_eq!(stand.calls(), Vec::<String>::new(), "{name}");
        let mut next = open(&stand, &path, HOUR);
        assert_eq!(titles(&mut next), ["a", "b", "c"]);
        assert!(next.warning().unwrap().contains(why), "{name}");
        assert_eq!(stand.budget(), NOTHING, "{name}");
        assert_eq!(stand.calls(), Vec::<String>::new(), "{name}");
        nothing_plain_in(path.parent().unwrap());
    }
}

#[test]
fn a_life_after_a_failed_sync_the_next_read_syncs_again() {
    let (stand, path) = (Stand::default(), dir("stale-retry").join("copy"));
    three(&stand, &path);
    age(&path, 3 * HOUR, None);
    (failures()[1].set)(&stand);
    let mut c = open(&stand, &path, HOUR);
    assert_eq!(titles(&mut c), ["a", "b", "c"]);
    assert_eq!(stand.budget(), NOTHING);
    assert_eq!(stand.calls(), KNOWN_AND_LIST);
    age(&path, 3 * HOUR, Some(2 * HOUR));
    let mut c = open(&stand, &path, HOUR);
    assert_eq!(titles(&mut c), ["a", "b", "c"]);
    assert_eq!(stand.budget(), KNOWN_AND_LIST_SPENT);
    assert_eq!(stand.calls(), KNOWN_AND_LIST);
    assert!(c.warning().is_none());
    // A Sync that succeeds forgets the failure.
    assert!(held(&path).get("failed").is_none_or(|f| f.is_null()));
}

/// A write the vault could not take waits (ADR 0003, `tests/pending.rs`); a refused
/// sign-in is no such failure: the write fails.
#[test]
fn a_sync_asked_for_still_fails_and_a_write_waits_or_fails_with_the_failure() {
    for Failure {
        name,
        set: fail,
        spent,
        ..
    } in failures()
    {
        let (stand, path) = (Stand::default(), dir(&format!("fresh-{name}")).join("copy"));
        three(&stand, &path);
        age(&path, 2 * HOUR, None);
        let before = std::fs::read(&path).unwrap();
        fail(&stand);
        let mut c = open(&stand, &path, HOUR);
        assert!(c.sync().is_err(), "{name}");
        assert_eq!(stand.budget(), spent, "{name}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "{name}");

        let (stand, path) = (Stand::default(), dir(&format!("write-{name}")).join("copy"));
        three(&stand, &path);
        let (items, before) = (stand.0.borrow().items.len(), std::fs::read(&path).unwrap());
        fail(&stand);
        let mut c = open(&stand, &path, HOUR);
        let made = c.create_all(&[template("d", "VALUE-D")]);
        assert_eq!(made.is_err(), name == "sign-in", "{name}");
        assert_eq!(stand.budget(), spent, "{name}");
        assert_eq!(stand.0.borrow().items.len(), items, "{name}");
        assert_eq!(std::fs::read(&path).unwrap(), before, "{name}");
    }
}

#[test]
fn a_copy_that_never_synced_answers_the_failure() {
    for Failure {
        name, set: fail, ..
    } in failures()
    {
        let (stand, path) = (Stand::default(), dir(&format!("never-{name}")).join("copy"));
        three(&stand, &path);
        std::fs::remove_file(&path).unwrap();
        stand.calls();
        fail(&stand);
        let mut c = open(&stand, &path, HOUR);
        assert!(c.items().is_err(), "{name}");
        assert!(c.warning().is_none(), "{name}");
        assert_eq!(
            stand.budget(),
            NOTHING,
            "{name}: the sign-in's VaultsList refused"
        );
    }
}

/// A Copy whose reads sync on demand (ADR 0005), its push command `sesame sync`.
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

const YEAR: Duration = Duration::from_secs(365 * 86400);

#[test]
fn on_demand_a_copy_synced_a_year_ago_answers_with_no_core_call_and_no_sign_in() {
    let (stand, path) = (Stand::default(), dir("on-demand-old").join("copy"));
    let ids = three(&stand, &path);
    age(&path, YEAR, None);
    let mut c = on_demand(&stand, &path);
    assert_eq!(titles(&mut c), ["a", "b", "c"]);
    assert_eq!(c.find(&ids[1]).unwrap().unwrap().title, "b");
    assert_eq!(c.find("c").unwrap().unwrap().fields[0].value, "VALUE-C");
    assert!(c.warning().is_none());
    assert_eq!(stand.budget(), NOTHING);
    assert_eq!(stand.calls(), Vec::<String>::new());
}

#[test]
fn open_answers_the_copy_its_token_vault_and_tool_sealed_as_its_syncs_say_with_no_sign_in() {
    let (stand, path) = (Stand::default(), dir("open").join("copy"));
    let ids = three(&stand, &path);
    age(&path, YEAR, None);
    // On demand, a year-old Copy answers as held: `open` reads the file with
    // the same seal and keeps the Syncs given, or it would sign in for real.
    let push = Syncs::OnDemand {
        push: "sesame sync".into(),
    };
    let mut c = Copy::open(&path, TOKEN, "scratch", TOOL, push);
    let mut t: Vec<String> = c.items().unwrap().iter().map(|i| i.title.clone()).collect();
    t.sort();
    assert_eq!(t, ["a", "b", "c"]);
    assert_eq!(c.find(&ids[1]).unwrap().unwrap().title, "b");
    assert_eq!(c.find("c").unwrap().unwrap().fields[0].value, "VALUE-C");
    assert!(c.warning().is_none());
}

#[test]
fn on_demand_a_miss_syncs_once_and_finds_an_item_made_elsewhere() {
    let (stand, path) = (Stand::default(), dir("on-demand-miss").join("copy"));
    three(&stand, &path);
    age(&path, YEAR, None);
    let elsewhere = dir("on-demand-miss-elsewhere").join("copy");
    let mut other = open(&stand, &elsewhere, HOUR);
    other.create_all(&[template("d", "VALUE-D")]).unwrap();
    stand.calls();
    stand.budget();
    let mut c = on_demand(&stand, &path);
    assert_eq!(c.find("d").unwrap().unwrap().fields[0].value, "VALUE-D");
    assert_eq!(stand.budget(), KNOWN_AND_LIST_SPENT);
    assert_eq!(stand.calls(), ["init_client", "ItemsList", "ItemsGetAll"]);
    assert!(c.find("none").unwrap().is_none());
    assert_eq!(stand.calls(), Vec::<String>::new());
    // The next process: its first miss syncs, its second does not.
    let mut c = on_demand(&stand, &path);
    assert!(c.find("none").unwrap().is_none());
    assert!(c.find("other").unwrap().is_none());
    assert_eq!(stand.budget(), KNOWN_AND_LIST_SPENT);
    assert_eq!(stand.calls(), KNOWN_AND_LIST);
}

#[test]
fn on_demand_a_miss_whose_sync_fails_answers_from_the_copy_with_a_warning() {
    let (stand, path) = (Stand::default(), dir("on-demand-miss-fails").join("copy"));
    three(&stand, &path);
    age(&path, 2 * HOUR, None);
    (failures()[1].set)(&stand);
    let mut c = on_demand(&stand, &path);
    assert!(c.find("none").unwrap().is_none());
    let w = c.warning().unwrap();
    assert!(w.contains("1000 of 1000 requests used today"), "{w}");
    assert!(w.contains("synced 2h0m ago"), "{w}");
    assert_eq!(stand.budget(), NOTHING);
    assert_eq!(stand.calls(), KNOWN_AND_LIST);
    // A found item afterwards is a current answer: no warning.
    assert_eq!(c.find("a").unwrap().unwrap().title, "a");
    assert!(c.warning().is_none());
}

#[test]
fn on_demand_with_no_copy_file_the_first_read_syncs_once() {
    let (stand, path) = (Stand::default(), dir("on-demand-none").join("copy"));
    three(&stand, &path);
    std::fs::remove_file(&path).unwrap();
    stand.calls();
    let mut c = on_demand(&stand, &path);
    assert_eq!(titles(&mut c), ["a", "b", "c"]);
    assert_eq!(stand.budget(), SIGN_IN_AND_LIST_SPENT);
    let got_all: Vec<String> = SIGN_IN_AND_LIST
        .iter()
        .chain(&["ItemsGetAll"])
        .map(|m| m.to_string())
        .collect();
    assert_eq!(stand.calls(), got_all);
    assert_eq!(titles(&mut c), ["a", "b", "c"]);
    assert!(c.find("none").unwrap().is_none());
    assert_eq!(stand.calls(), Vec::<String>::new());
}

#[test]
fn on_demand_each_read_names_the_command_that_pushes_what_waits() {
    let (stand, path) = (Stand::default(), dir("on-demand-pending").join("copy"));
    three(&stand, &path);
    let mut c = on_demand(&stand, &path);
    // Staged (ADR 0006): no call.
    c.create_all(&[template("d", "VALUE-D")]).unwrap();
    assert_eq!(titles(&mut c), ["a", "b", "c", "d"]);
    let w = c.warning().unwrap();
    assert!(w.contains("1 pending write(s) wait in"), "{w}");
    assert!(w.contains("`sesame sync` pushes them"), "{w}");
    assert_eq!(c.find("d").unwrap().unwrap().title, "d");
    assert!(c.warning().unwrap().contains("`sesame sync`"));
    c.sync().unwrap();
    assert_eq!(titles(&mut c), ["a", "b", "c", "d"]);
    assert!(c.warning().is_none());
}
