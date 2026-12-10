//! The Client on the stand-in Core (`stand`). These tests keep the least
//! Budget (ADR 0001).
mod stand;

use opcore::core::{Core, Failure, invocation};
use opcore::{Client, Error, FieldType, ItemField, ItemParams};
use serde_json::json;
use stand::{Budget, Stand, TOKEN};

fn signed_in() -> (Client<Stand>, Stand) {
    let stand = Stand::default();
    let client = Client::with_core(stand.clone(), TOKEN, "scratch").unwrap();
    assert_eq!(client.vault_id(), "v1");
    // The sign-in's first vault call is the `VaultsList`.
    assert_eq!(stand.budget(), Budget::new(1, 0));
    assert_eq!(stand.calls(), ["init_client", "VaultsList"]);
    (client, stand)
}

#[test]
fn a_sign_in_to_a_known_vault_id_lists_no_vaults() {
    let stand = Stand::default();
    let mut c = Client::with_core_to(stand.clone(), TOKEN, "scratch", Some("v1")).unwrap();
    assert_eq!(c.vault_id(), "v1");
    assert_eq!(c.list("t").unwrap(), []);
    assert_eq!(stand.budget(), Budget::new(1, 0));
    assert_eq!(stand.calls(), ["init_client", "ItemsList"]);
    let c = Client::with_core_to(stand.clone(), TOKEN, "scratch", None).unwrap();
    assert_eq!(c.vault_id(), "v1");
    assert_eq!(stand.budget(), Budget::new(1, 0));
    assert_eq!(stand.calls(), ["init_client", "VaultsList"]);
}

#[test]
fn dropping_a_client_releases_its_core_session() {
    let (client, stand) = signed_in();
    assert!(stand.0.borrow().released.is_empty());
    drop(client);
    assert_eq!(stand.0.borrow().released, ["7"]);
    assert_eq!(
        stand.calls(),
        Vec::<String>::new(),
        "a release spends no call"
    );
}

/// Items a, b and c, made in one call.
fn three(c: &mut Client<Stand>) -> Vec<opcore::Item> {
    let t = [
        template("a", "va"),
        template("b", "vb"),
        template("c", "vc"),
    ];
    c.create_all(&t).unwrap()
}

fn template(title: &str, value: &str) -> ItemParams {
    ItemParams {
        title: title.into(),
        tags: vec!["t".into()],
        fields: vec![ItemField {
            id: "f".into(),
            title: "F".into(),
            field_type: FieldType::Concealed,
            value: value.into(),
            ..Default::default()
        }],
        notes: format!("notes of {title}"),
        ..Default::default()
    }
}

#[test]
fn creating_n_is_one_batch_call_and_nothing_is_read_back() {
    let (mut c, stand) = signed_in();
    let made = three(&mut c);
    assert_eq!(stand.budget(), Budget::new(1, 1));
    assert_eq!(stand.calls(), ["ItemsCreateAll"]);
    assert_eq!(
        made.iter().map(|i| i.title.as_str()).collect::<Vec<_>>(),
        ["a", "b", "c"]
    );
    assert_eq!(made[1].fields[0].value, "vb");
    assert_eq!(made[1].notes, "notes of b");
    assert_eq!(made[1].version, 1);
}

#[test]
fn list_is_one_items_list_and_reading_n_is_one_items_get_all() {
    let (mut c, stand) = signed_in();
    let made = three(&mut c);
    let mut other = template("d", "vd");
    other.tags = vec!["x".into()];
    c.create_all(&[other]).unwrap();
    stand.calls();
    let listed = c.list("t").unwrap();
    assert_eq!(stand.calls(), ["ItemsList"]);
    assert_eq!(
        listed.iter().map(|l| l.title.as_str()).collect::<Vec<_>>(),
        ["a", "b", "c"]
    );
    assert_eq!(listed[0].updated_at, "t1");
    let ids: Vec<&str> = made.iter().map(|i| i.id.as_str()).rev().collect();
    let items = c.get_all(&ids).unwrap();
    assert_eq!(stand.calls(), ["ItemsGetAll"]);
    assert_eq!(
        items.iter().map(|i| i.title.as_str()).collect::<Vec<_>>(),
        ["c", "b", "a"]
    );
    assert_eq!(c.get_all(&[]).unwrap(), []);
    assert_eq!(
        stand.budget(),
        Budget::default(),
        "a list and a batch get spend nothing"
    );
    assert_eq!(stand.calls(), Vec::<String>::new());
}

#[test]
fn get_never_spends_a_read() {
    let (mut c, stand) = signed_in();
    let id = c.create_all(&[template("a", "va")]).unwrap().remove(0).id;
    stand.calls();
    assert_eq!(c.get(&id).unwrap().title, "a");
    assert_eq!(stand.calls(), ["ItemsGetAll"]);
    assert_eq!(c.get("a").unwrap().id, id);
    assert_eq!(stand.calls(), ["ItemsList", "ItemsGetAll"]);
    assert_eq!(c.get("none"), Err(Error::NoItem("none".into())));
    let missing = "zzzzzzzzzzzzzzzzzzzzzzzzzz";
    assert_eq!(c.get_all(&[missing]), Err(Error::NoItem(missing.into())));
    assert_eq!(stand.budget(), Budget::default());
}

#[test]
fn a_query_shaped_as_an_id_that_names_no_item_is_a_title() {
    let (mut c, stand) = signed_in();
    let title = "zzzzzzzzzzzzzzzzzzzzzzzzzz";
    let id = c.create_all(&[template(title, "v")]).unwrap().remove(0).id;
    stand.calls();
    assert_eq!(c.get(title).unwrap().id, id);
    assert_eq!(stand.calls(), ["ItemsGetAll", "ItemsList", "ItemsGetAll"]);

    // Any other failure of the read by id is the answer: no title is looked for.
    stand.0.borrow_mut().fail =
        Some(json!({"name": "RateLimitExceeded", "message": "rate limit exceeded"}).to_string());
    assert_eq!(
        c.get(title),
        Err(Error::RateLimited("rate limit exceeded".into()))
    );
    assert_eq!(stand.calls(), ["ItemsGetAll"]);
}

#[test]
fn an_edit_puts_once_on_the_current_version_and_reads_nothing_back() {
    let (mut c, stand) = signed_in();
    let id = c.create_all(&[template("a", "va")]).unwrap().remove(0).id;
    stand.calls();
    let edited = c.edit(&id, &template("a2", "va2")).unwrap();
    assert_eq!(stand.budget(), Budget::new(2, 1));
    assert_eq!(stand.calls(), ["ItemsGetAll", "ItemsPut"]);
    assert_eq!((edited.title.as_str(), edited.version), ("a2", 2));
    assert_eq!(edited.fields[0].value, "va2");
}

#[test]
fn removing_n_is_one_delete_all_or_an_archive_each() {
    let (mut c, stand) = signed_in();
    let made = three(&mut c);
    let ids: Vec<&str> = made.iter().map(|i| i.id.as_str()).collect();
    stand.calls();
    c.delete_all(&ids[..2]).unwrap();
    assert_eq!(stand.budget(), Budget::new(1, 1));
    assert_eq!(stand.calls(), ["ItemsDeleteAll"]);
    c.archive_all(&ids[2..]).unwrap();
    assert_eq!(stand.budget(), Budget::new(2, 1));
    assert_eq!(stand.calls(), ["ItemsArchive"]);
    // The Core refuses a batch holding an archived item: each is deleted alone.
    c.delete_all(&ids[2..]).unwrap();
    assert_eq!(stand.budget(), Budget::new(2, 1));
    assert_eq!(stand.calls(), ["ItemsDeleteAll", "ItemsDelete"]);
    assert!(stand.0.borrow().archived.is_empty());
    assert_eq!(c.list("t").unwrap(), []);
}

#[test]
fn no_token_or_value_is_in_an_error() {
    let stand = Stand::default();
    let e = Client::with_core(stand.clone(), "ops_WRONG-TOKEN", "scratch")
        .err()
        .unwrap();
    assert!(!e.to_string().contains("WRONG-TOKEN"), "{e}");
    let e = Client::with_core(stand, TOKEN, "nope").err().unwrap();
    assert_eq!(e, Error::NoVault("nope".into()));
    assert_eq!(
        e.to_string(),
        "the service account cannot read a vault titled `nope`: check its name \
         and that the service account has access to it"
    );

    let (mut c, stand) = signed_in();
    stand.0.borrow_mut().fail = Some(
        json!({"name": "Invalid", "message": format!("{TOKEN} rejected VALUE-KNOWN in notes of x")})
            .to_string(),
    );
    let e = c
        .create_all(&[template("x", "VALUE-KNOWN")])
        .unwrap_err()
        .to_string();
    assert!(
        !e.contains("VALUE-KNOWN") && !e.contains(TOKEN) && !e.contains("notes of x"),
        "{e}"
    );
    assert_eq!(stand.budget(), Budget::default());
}

#[test]
fn a_rate_limit_is_not_retried() {
    let (mut c, stand) = signed_in();
    stand.0.borrow_mut().fail =
        Some(json!({"name": "RateLimitExceeded", "message": "rate limit exceeded"}).to_string());
    assert_eq!(
        c.list("t"),
        Err(Error::RateLimited("rate limit exceeded".into()))
    );
    assert_eq!(stand.budget(), Budget::default());
    assert_eq!(stand.calls(), ["ItemsList"]);
}

#[test]
fn a_batch_answering_fewer_items_than_asked_is_a_failure() {
    let (mut c, stand) = signed_in();
    stand.0.borrow_mut().short = true;
    let e = c
        .create_all(&[template("a", "va"), template("b", "vb")])
        .unwrap_err();
    assert!(e.to_string().contains("created 1 of 2 items"), "{e}");
    assert_eq!(stand.budget(), Budget::new(1, 1), "the call made its items");
    let ids: Vec<String> = stand
        .0
        .borrow()
        .items
        .iter()
        .map(|i| i["id"].as_str().unwrap().into())
        .collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    assert_eq!(
        c.get_all(&ids),
        Err(Error::OutOfDate(
            "ItemsGetAll answered 1 items for 2 ids".into()
        ))
    );
}

#[test]
fn a_delete_all_refused_for_another_reason_is_not_retried_one_by_one() {
    let (mut c, stand) = signed_in();
    let made = three(&mut c);
    let ids: Vec<&str> = made.iter().map(|i| i.id.as_str()).collect();
    stand.calls();
    stand.0.borrow_mut().fail =
        Some(json!({"name": "Unknown", "message": "vault is locked"}).to_string());
    assert_eq!(
        c.delete_all(&ids),
        Err(Error::Failed("vault is locked".into()))
    );
    assert_eq!(stand.budget(), Budget::default());
    assert_eq!(stand.calls(), ["ItemsDeleteAll"]);
}

/// `n` items, made in one call; their ids in order.
fn many(c: &mut Client<Stand>, n: usize) -> Vec<String> {
    let t: Vec<ItemParams> = (0..n)
        .map(|i| template(&format!("i{i}"), &format!("v{i}")))
        .collect();
    c.create_all(&t)
        .unwrap()
        .into_iter()
        .map(|i| i.id)
        .collect()
}

#[test]
fn the_stand_in_refuses_a_batch_of_more_than_50_ids_as_the_core_does() {
    let mut stand = Stand::default();
    let ids: Vec<String> = (0..51).map(|i| format!("{i:0>26}")).collect();
    let call = |method| invocation(7, method, &json!({ "vault_id": "v1", "item_ids": ids }));
    for (method, verb) in [("ItemsGetAll", "retrieve"), ("ItemsDeleteAll", "delete")] {
        let want = format!(
            "invalid user input: encountered the following errors: \
             you can only {verb} up to 50 items at once"
        );
        let Err(Failure::Error(e)) = stand.invoke(&call(method)) else {
            panic!("{method} of 51 ids is not refused");
        };
        let e: serde_json::Value = serde_json::from_str(&e).unwrap();
        assert_eq!(e["name"], "InvalidConfiguration");
        assert_eq!(e["message"], want.as_str());
    }
    assert_eq!(
        stand.budget(),
        Budget::default(),
        "refused whole, spending nothing"
    );
}

#[test]
fn reading_or_deleting_82_is_a_batch_call_of_50_then_one_of_32() {
    let (mut c, stand) = signed_in();
    let made = many(&mut c, 82);
    stand.calls();
    let ids: Vec<&str> = made.iter().map(String::as_str).rev().collect();
    let items = c.get_all(&ids).unwrap();
    assert_eq!(stand.budget(), Budget::default());
    assert_eq!(stand.calls(), ["ItemsGetAll", "ItemsGetAll"]);
    let sizes: Vec<usize> = stand.0.borrow().got.iter().map(Vec::len).collect();
    assert_eq!(sizes, [50, 32]);
    assert_eq!(items.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), ids);
    c.delete_all(&ids).unwrap();
    assert_eq!(stand.budget(), Budget::new(2, 2));
    assert_eq!(stand.calls(), ["ItemsDeleteAll", "ItemsDeleteAll"]);
    assert_eq!(c.list("t").unwrap(), []);
}
