//! A stand-in Core: a vault in memory behind the `Core` seam, answering as
//! the Core v0.4.1 does and recording each method called. No network.
#![allow(dead_code)] // each test file uses its own part
use opcore::core::{BATCH_MOST, Core, Failure};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::rc::Rc;

pub const TOKEN: &str = "ops_KNOWN-TOKEN";
/// A second token the stand-in signs in.
pub const OTHER_TOKEN: &str = "ops_OTHER-TOKEN";

/// What Core calls spend of the service account's Budget: its reads and
/// writes. The account's 1000 requests a day count each of them (ADR 0001).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Budget {
    pub reads: u32,
    pub writes: u32,
}

impl Budget {
    pub const fn new(reads: u32, writes: u32) -> Budget {
        Budget { reads, writes }
    }

    /// What it spends of the account's daily requests: each read and each
    /// write (ADR 0001, measured 2026-11-28).
    pub const fn account(&self) -> u32 {
        self.reads + self.writes
    }
}

impl std::ops::AddAssign for Budget {
    fn add_assign(&mut self, b: Budget) {
        self.reads += b.reads;
        self.writes += b.writes;
    }
}

/// What each sign-in's first vault call spends besides its own cost: one
/// read (ADR 0001).
pub const FIRST_CALL: Budget = Budget::new(1, 0);

/// What each Core method spends, as ADR 0001 measured it on the real Core:
/// the one home of these numbers, which `tests/budget.rs` checks the ADR's
/// table against. A call the stand-in fails (a rate limit, the network, a
/// batch too large) spends nothing.
pub const COST: [(&str, Budget); 10] = [
    ("init_client", Budget::new(0, 0)),
    ("ItemsList", Budget::new(0, 0)),
    ("ItemsGetAll", Budget::new(0, 0)),
    ("ItemsGet", Budget::new(1, 0)),
    ("ItemsCreateAll", Budget::new(1, 1)),
    ("ItemsDeleteAll", Budget::new(1, 1)),
    ("ItemsPut", Budget::new(2, 1)),
    ("ItemsArchive", Budget::new(2, 1)),
    ("VaultsList", Budget::new(0, 0)),
    ("ItemsDelete", Budget::new(2, 1)),
];

/// The cost of `method`, from `COST`.
pub fn cost(method: &str) -> Budget {
    COST.iter()
        .find(|(m, _)| *m == method)
        .unwrap_or_else(|| panic!("no cost of {method}"))
        .1
}

/// What `Vault::hook` runs.
pub type Hook = Box<dyn FnMut(&str) -> Option<String>>;

#[derive(Default)]
pub struct Vault {
    /// The id of the vault titled `scratch`, where every item is; `None`,
    /// no such vault. A call naming another vault id is refused as the Core
    /// refuses one it does not find.
    pub scratch: Option<String>,
    pub items: Vec<Value>,
    pub calls: Vec<String>,
    /// The next answer of `invoke` fails with this Core error.
    pub fail: Option<String>,
    /// The next `init_client` fails with this Core error.
    pub fail_sign_in: Option<String>,
    /// Archived items: out of every listing and read, refused by `ItemsDeleteAll`.
    pub archived: Vec<String>,
    /// `ItemsCreateAll` and `ItemsGetAll` answer one response fewer than
    /// they were given.
    pub short: bool,
    /// The ids of each `ItemsGetAll`, in order.
    pub got: Vec<Vec<String>>,
    /// Called with each method before it runs, the vault not borrowed (it
    /// may run another process on the stand-in); `Some` fails the call with
    /// that Core error.
    pub hook: Option<Hook>,
    /// `ItemsCreateAll` makes its items, then fails with this Core error:
    /// the answer lost on its way back.
    pub lose_answer: Option<String>,
    /// `ItemsCreateAll` makes no item of this title, answering this error
    /// (`{"type", "message"}`) in its place.
    pub refuse: Option<(String, Value)>,
    /// What the calls since the last `Stand::calls` spent.
    pub spent: Budget,
    /// The id of each Client released, in order.
    pub released: Vec<String>,
    /// The Client signed in last has made no vault call yet.
    first: bool,
    /// How many items it made: each new id is the next number.
    made: usize,
}

#[derive(Clone)]
pub struct Stand(pub Rc<RefCell<Vault>>);

impl Default for Stand {
    fn default() -> Stand {
        let v = Vault {
            scratch: Some("v1".into()),
            ..Default::default()
        };
        Stand(Rc::new(RefCell::new(v)))
    }
}

impl Vault {
    /// What a call of `method` that reached the vault spends, the sign-in's
    /// first vault call's among it.
    fn spend(&mut self, method: &str) {
        if std::mem::take(&mut self.first) {
            self.spent += FIRST_CALL;
        }
        self.spent += cost(method);
    }
}

impl Stand {
    /// The methods called since the last time, taken: `budget` starts again.
    pub fn calls(&self) -> Vec<String> {
        let mut v = self.0.borrow_mut();
        v.spent = Budget::default();
        std::mem::take(&mut v.calls)
    }

    /// What the calls since the last `calls` spent, by `COST`.
    pub fn budget(&self) -> Budget {
        self.0.borrow().spent
    }

    /// Item `id` written by someone else: its value, version and `updatedAt` change.
    pub fn change(&self, id: &str, value: &str) {
        let mut v = self.0.borrow_mut();
        let i = v.items.iter_mut().find(|i| i["id"] == id).unwrap();
        let n = i["version"].as_u64().unwrap() + 1;
        i["version"] = n.into();
        i["updatedAt"] = format!("t{n}").into();
        i["fields"][0]["value"] = value.into();
    }

    /// The Core's refusal of a batch of more than `BATCH_MOST` ids, as it
    /// words it for `verb` ("retrieve", "delete").
    fn too_many(verb: &str) -> Failure {
        let m = format!(
            "invalid user input: encountered the following errors: \
             you can only {verb} up to {BATCH_MOST} items at once"
        );
        Failure::Error(json!({"name": "InvalidConfiguration", "message": m}).to_string())
    }

    fn item(v: &Vault, id: &str) -> Option<Value> {
        v.items.iter().find(|i| i["id"] == id).cloned()
    }
}

impl Core for Stand {
    fn init_client(&mut self, config: &str) -> Result<String, Failure> {
        let c: Value = serde_json::from_str(config).unwrap();
        if let Some(e) = self.0.borrow_mut().fail_sign_in.take() {
            return Err(Failure::Error(e));
        }
        if c["serviceAccountToken"] != TOKEN && c["serviceAccountToken"] != OTHER_TOKEN {
            let m = format!("invalid token {}", c["serviceAccountToken"]);
            return Err(Failure::Error(
                json!({"name": "Unauthorized", "message": m}).to_string(),
            ));
        }
        let mut v = self.0.borrow_mut();
        v.calls.push("init_client".into());
        v.first = true;
        Ok("7".into())
    }

    fn invoke(&mut self, invocation: &str) -> Result<String, Failure> {
        let inv: Value = serde_json::from_str(invocation).unwrap();
        assert_eq!(inv["invocation"]["clientId"], 7);
        let name = inv["invocation"]["parameters"]["name"]
            .as_str()
            .unwrap()
            .to_string();
        let hook = self.0.borrow_mut().hook.take();
        if let Some(mut h) = hook {
            let failed = h(&name);
            self.0.borrow_mut().hook.get_or_insert(h);
            if let Some(e) = failed {
                self.0.borrow_mut().calls.push(name);
                return Err(Failure::Error(e));
            }
        }
        let p = &inv["invocation"]["parameters"]["parameters"];
        let mut v = self.0.borrow_mut();
        v.calls.push(name.clone());
        if let Some(e) = v.fail.take() {
            return Err(Failure::Error(e));
        }
        if let Some(asked) = p["vault_id"].as_str()
            && v.scratch.as_deref() != Some(asked)
        {
            // As the Core v0.4.1 answers a vault id it does not find
            // (measured 2026-11-27): `ItemsGetAll` says "bad request".
            let m = if name == "ItemsGetAll" {
                "bad request"
            } else {
                "item couldn't be found"
            };
            let e = json!({"name": "ItemApi", "message": m});
            return Err(Failure::Error(e.to_string()));
        }
        let answer = match name.as_str() {
            "VaultsList" => {
                let mut all = vec![json!({"id": "v2", "title": "other"})];
                if let Some(id) = &v.scratch {
                    all.insert(0, json!({"id": id, "title": "scratch"}));
                }
                Value::Array(all)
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
                            "vaultId": v.scratch, "websites": [], "tags": i["tags"],
                            "createdAt": "t", "updatedAt": i["updatedAt"], "state": "active"})
                        })
                        .collect(),
                )
            }
            "ItemsGetAll" => {
                let ids: Vec<String> = p["item_ids"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|i| i.as_str().unwrap().to_string())
                    .collect();
                if ids.len() > BATCH_MOST {
                    return Err(Stand::too_many("retrieve"));
                }
                let mut each: Vec<Value> = ids
                    .iter()
                    .map(|id| match Stand::item(&v, id) {
                        Some(i) => json!({"content": i}),
                        None => json!({"error": {"type": "itemNotFound"}}),
                    })
                    .collect();
                if v.short {
                    each.pop();
                }
                v.got.push(ids);
                json!({"individualResponses": each})
            }
            "ItemsCreateAll" => {
                let mut each = Vec::new();
                for t in p["params"].as_array().unwrap() {
                    if let Some((_, e)) = v.refuse.as_ref().filter(|(r, _)| t["title"] == *r) {
                        each.push(json!({ "error": e }));
                        continue;
                    }
                    let mut i = t.clone();
                    v.made += 1;
                    let n = v.made;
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
                if let Some(e) = v.lose_answer.take() {
                    v.spend(&name);
                    return Err(Failure::Error(e));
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
                let n = i["version"].as_u64().unwrap() + 1;
                i["version"] = n.into();
                i["updatedAt"] = format!("t{n}").into();
                v.items[at] = i.clone();
                i
            }
            "ItemsArchive" => {
                let id = p["item_id"].as_str().unwrap();
                v.items.retain(|i| i["id"] != id);
                v.archived.push(id.into());
                v.spend(&name);
                return Ok(String::new());
            }
            "ItemsDelete" => {
                let id = p["item_id"].as_str().unwrap();
                v.items.retain(|i| i["id"] != id);
                v.archived.retain(|a| a != id);
                v.spend(&name);
                return Ok(String::new());
            }
            "ItemsDeleteAll" => {
                let ids: Vec<String> = p["item_ids"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|i| i.as_str().unwrap().into())
                    .collect();
                if ids.len() > BATCH_MOST {
                    return Err(Stand::too_many("delete"));
                }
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
        v.spend(&name);
        Ok(answer.to_string())
    }

    fn release_client(&mut self, id: &str) {
        self.0.borrow_mut().released.push(id.into());
    }
}
