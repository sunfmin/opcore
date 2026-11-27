//! The Client on a stand-in Core: a vault in memory behind the `Core` seam,
//! answering as the Core v0.4.1 does and recording each method called. No
//! network. These tests keep the least Budget (ADR 0001).
use opcore::core::{Core, Failure};
use opcore::{Client, Error, FieldType, ItemField, ItemParams};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;

const TOKEN: &str = "ops_KNOWN-TOKEN";

#[derive(Default)]
struct Vault {
    items: Vec<Value>,
    calls: Vec<String>,
    /// The next answer of `invoke` fails with this Core error.
    fail: Option<String>,
    /// Archived items: out of every listing and read, refused by `ItemsDeleteAll`.
    archived: Vec<String>,
    /// `ItemsCreateAll` answers one response fewer than it was given.
    short: bool,
}

#[derive(Clone, Default)]
struct Stand(Rc<RefCell<Vault>>);

impl Stand {
    fn calls(&self) -> Vec<String> {
        std::mem::take(&mut self.0.borrow_mut().calls)
    }

    fn item(v: &Vault, id: &str) -> Option<Value> {
        v.items.iter().find(|i| i["id"] == id).cloned()
    }
}

impl Core for Stand {
    fn init_client(&mut self, config: &str) -> Result<String, Failure> {
        let c: Value = serde_json::from_str(config).unwrap();
        if c["serviceAccountToken"] != TOKEN {
            let m = format!("invalid token {}", c["serviceAccountToken"]);
            return Err(Failure::Error(
                json!({"name": "Unauthorized", "message": m}).to_string(),
            ));
        }
        self.0.borrow_mut().calls.push("init_client".into());
        Ok("7".into())
    }

    fn invoke(&mut self, invocation: &str) -> Result<String, Failure> {
        let inv: Value = serde_json::from_str(invocation).unwrap();
        assert_eq!(inv["invocation"]["clientId"], 7);
        let name = inv["invocation"]["parameters"]["name"]
            .as_str()
            .unwrap()
            .to_string();
        let p = &inv["invocation"]["parameters"]["parameters"];
        let mut v = self.0.borrow_mut();
        v.calls.push(name.clone());
        if let Some(e) = v.fail.take() {
            return Err(Failure::Error(e));
        }
        let answer = match name.as_str() {
            "VaultsList" => {
                json!([{"id": "v1", "title": "scratch"}, {"id": "v2", "title": "other"}])
            }
            "ItemsList" => {
                assert_eq!(
                    p["filters"][0]["content"],
                    json!({"active": true, "archived": false})
                );
                Value::Array(
                    v.items
                        .iter()
                        .map(|i| {
                            json!({"id": i["id"], "title": i["title"], "category": i["category"],
                            "vaultId": "v1", "websites": [], "tags": i["tags"],
                            "createdAt": "t", "updatedAt": i["updatedAt"], "state": "active"})
                        })
                        .collect(),
                )
            }
            "ItemsGetAll" => {
                let each = p["item_ids"].as_array().unwrap().iter().map(|id| {
                    match Stand::item(&v, id.as_str().unwrap()) {
                        Some(i) => json!({"content": i}),
                        None => json!({"error": {"type": "itemNotFound"}}),
                    }
                });
                json!({"individualResponses": each.collect::<Vec<_>>()})
            }
            "ItemsCreateAll" => {
                let mut each = Vec::new();
                for t in p["params"].as_array().unwrap() {
                    let mut i = t.clone();
                    let n = v.items.len() + 1;
                    i["id"] = format!("{n:0>26}").into();
                    i["version"] = 1.into();
                    i["websites"] = json!([]);
                    i["files"] = json!([]);
                    i["createdAt"] = "t".into();
                    i["updatedAt"] = "t1".into();
                    for k in ["fields", "sections", "tags"] {
                        if i.get(k).is_none() {
                            i[k] = json!([]);
                        }
                    }
                    if i.get("notes").is_none() {
                        i["notes"] = "".into();
                    }
                    v.items.push(i.clone());
                    each.push(json!({"content": i}));
                }
                if v.short {
                    each.pop();
                }
                json!({"individualResponses": each})
            }
            "ItemsPut" => {
                let mut i = p["item"].clone();
                let at = v.items.iter().position(|x| x["id"] == i["id"]).unwrap();
                assert_eq!(
                    v.items[at]["version"], i["version"],
                    "a Put names the version it replaces"
                );
                i["version"] = (i["version"].as_u64().unwrap() + 1).into();
                v.items[at] = i.clone();
                i
            }
            "ItemsArchive" => {
                let id = p["item_id"].as_str().unwrap();
                v.items.retain(|i| i["id"] != id);
                v.archived.push(id.into());
                return Ok(String::new());
            }
            "ItemsDelete" => {
                let id = p["item_id"].as_str().unwrap();
                v.items.retain(|i| i["id"] != id);
                v.archived.retain(|a| a != id);
                return Ok(String::new());
            }
            "ItemsDeleteAll" => {
                let ids: Vec<String> = p["item_ids"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|i| i.as_str().unwrap().into())
                    .collect();
                if ids.iter().any(|id| v.archived.contains(id)) {
                    let e = json!({"name": "Unknown", "message": "item is not in an active state"});
                    return Err(Failure::Error(e.to_string()));
                }
                v.items.retain(|i| !ids.iter().any(|id| i["id"] == *id));
                let each: serde_json::Map<String, Value> = ids
                    .into_iter()
                    .map(|id| (id, json!({"content": {}})))
                    .collect();
                json!({"individualResponses": each})
            }
            other => panic!("the stand-in has no {other}"),
        };
        Ok(answer.to_string())
    }

    fn release_client(&mut self, _id: &str) {}
}

fn signed_in() -> (Client<Stand>, Stand) {
    let stand = Stand::default();
    let client = Client::with_core(stand.clone(), TOKEN, "scratch").unwrap();
    assert_eq!(client.vault_id(), "v1");
    assert_eq!(stand.calls(), ["init_client", "VaultsList"]);
    (client, stand)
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
}

#[test]
fn an_edit_puts_once_on_the_current_version_and_reads_nothing_back() {
    let (mut c, stand) = signed_in();
    let id = c.create_all(&[template("a", "va")]).unwrap().remove(0).id;
    stand.calls();
    let edited = c.edit(&id, &template("a2", "va2")).unwrap();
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
    assert_eq!(stand.calls(), ["ItemsDeleteAll"]);
    c.archive_all(&ids[2..]).unwrap();
    assert_eq!(stand.calls(), ["ItemsArchive"]);
    // The Core refuses a batch holding an archived item: each is deleted alone.
    c.delete_all(&ids[2..]).unwrap();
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
    assert!(e.to_string().contains("nope"), "{e}");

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
    assert_eq!(stand.calls(), ["ItemsDeleteAll"]);
}
