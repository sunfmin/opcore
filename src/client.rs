//! A Client: one signed-in session of the Core on one vault, and the item
//! calls that spend the least of the Budget (ADR 0001): a listing is one
//! `ItemsList`, any read one `ItemsGetAll`, a create or delete of many one
//! batch call, and what a write answers is returned, never read back.
use crate::core::{CORE_SHA256, Core, Failure, SDK_BUILD, SDK_VERSION, Wasm};
use crate::item::{Item, ItemParams, Listed};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

#[derive(Debug, PartialEq)]
pub enum Error {
    /// No item of the vault has this id or title.
    NoItem(String),
    /// 1Password's rate limit, with its message. Not retried.
    RateLimited(String),
    /// The Core answered what opcore cannot read: it may be newer than the
    /// code that reads it.
    OutOfDate(String),
    /// Anything else 1Password, the Core or the network answered.
    Failed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NoItem(q) => write!(f, "no item `{q}` in the vault"),
            Error::RateLimited(m) => write!(f, "1Password's rate limit: {m}"),
            Error::OutOfDate(why) => write!(
                f,
                "the 1Password Core (SDK {SDK_VERSION}, sha256 {CORE_SHA256}) may be out of date: \
                 see UPGRADING.md ({why})"
            ),
            Error::Failed(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for Error {}

/// The Core v0.4.1's refusal of an `ItemsDeleteAll` that holds an archived item.
const NOT_ACTIVE: &str = "item is not in an active state";

pub struct Client<C: Core = Wasm> {
    core: C,
    id: u64,
    vault_id: String,
    /// Kept only to scrub it from errors.
    token: String,
}

impl Client<Wasm> {
    /// Signs in with a service account `token` (one `init_client`) and finds
    /// the vault titled `vault` (one `VaultsList`).
    pub fn sign_in(token: &str, vault: &str) -> Result<Client<Wasm>, Error> {
        let core = Wasm::new().map_err(|e| failure(e, &[token]))?;
        Client::with_core(core, token, vault)
    }
}

#[derive(Deserialize)]
struct Vault {
    id: String,
    title: String,
}

/// One answer of a batch: the item, or why not.
#[derive(Deserialize)]
struct Each<T> {
    content: Option<T>,
    error: Option<Reason>,
}

#[derive(Deserialize)]
struct Reason {
    #[serde(rename = "type")]
    kind: String,
    message: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Batch<T> {
    individual_responses: T,
}

impl<C: Core> Client<C> {
    /// As `sign_in`, on the Core `core` (the real one, or a stand-in).
    pub fn with_core(mut core: C, token: &str, vault: &str) -> Result<Client<C>, Error> {
        let config = json!({
            "serviceAccountToken": token,
            "programmingLanguage": "Go",
            "sdkVersion": SDK_BUILD,
            "integrationName": "opcore",
            "integrationVersion": env!("CARGO_PKG_VERSION"),
            "requestLibraryName": "opcore",
            "requestLibraryVersion": env!("CARGO_PKG_VERSION"),
            "os": std::env::consts::OS,
            "osVersion": "0.0.0",
            "architecture": std::env::consts::ARCH,
            "account_name": null,
        });
        let answer = core
            .init_client(&config.to_string())
            .map_err(|e| failure(e, &[token]))?;
        let id = parse("init_client", &answer)?;
        let mut client = Client {
            core,
            id,
            vault_id: String::new(),
            token: token.to_string(),
        };
        let vaults: Vec<Vault> = client.call("VaultsList", json!({ "params": null }), &[])?;
        client.vault_id = vaults
            .into_iter()
            .find(|v| v.title == vault)
            .ok_or_else(|| {
                Error::Failed(format!(
                    "the service account cannot read a vault titled `{vault}`: check its name \
                     and that the service account has access to it"
                ))
            })?
            .id;
        Ok(client)
    }

    pub fn vault_id(&self) -> &str {
        &self.vault_id
    }

    /// The vault's active items tagged `tag`: one `ItemsList`, no read.
    pub fn list(&mut self, tag: &str) -> Result<Vec<Listed>, Error> {
        let mut all = self.overviews()?;
        all.retain(|i| i.tags.iter().any(|t| t == tag));
        Ok(all)
    }

    fn overviews(&mut self) -> Result<Vec<Listed>, Error> {
        let active =
            json!([{ "type": "ByState", "content": { "active": true, "archived": false } }]);
        let params = json!({ "vault_id": self.vault_id, "filters": active });
        self.call("ItemsList", params, &[])
    }

    /// The items `ids`, in their order: one `ItemsGetAll`, no read. Any id
    /// the vault lacks fails the whole call with `NoItem`.
    pub fn get_all(&mut self, ids: &[&str]) -> Result<Vec<Item>, Error> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let params = json!({ "vault_id": self.vault_id, "item_ids": ids });
        let b: Batch<Vec<Each<Item>>> = self.call("ItemsGetAll", params, &[])?;
        let answers = b.individual_responses;
        if answers.len() != ids.len() {
            return Err(Error::OutOfDate(format!(
                "ItemsGetAll answered {} items for {} ids",
                answers.len(),
                ids.len()
            )));
        }
        ids.iter()
            .zip(answers)
            .map(|(id, a)| match (a.content, a.error) {
                (Some(item), _) => Ok(item),
                (None, Some(r)) if r.kind == "itemNotFound" => Err(Error::NoItem(id.to_string())),
                (None, r) => Err(self.reason(id, r, &[])),
            })
            .collect()
    }

    /// The item with id or title `query`. By id it is one `ItemsGetAll`;
    /// by title, one `ItemsList` and one `ItemsGetAll`: never a read of the
    /// Budget, which `ItemsGet` would spend (ADR 0001).
    pub fn get(&mut self, query: &str) -> Result<Item, Error> {
        if is_id(query) {
            match self.get_all(&[query]) {
                Ok(mut items) => return Ok(items.remove(0)),
                Err(Error::NoItem(_)) => {}
                Err(e) => return Err(e),
            }
        }
        let id = self
            .overviews()?
            .into_iter()
            .find(|i| i.title == query)
            .ok_or_else(|| Error::NoItem(query.to_string()))?
            .id;
        Ok(self.get_all(&[&id])?.remove(0))
    }

    /// Creates an item of each template: one `ItemsCreateAll`. The items as
    /// the Core answered them, in order.
    pub fn create_all(&mut self, templates: &[ItemParams]) -> Result<Vec<Item>, Error> {
        if templates.is_empty() {
            return Ok(Vec::new());
        }
        let params: Vec<Value> = templates
            .iter()
            .map(|t| {
                let mut v = serde_json::to_value(t).expect("params serialize");
                v["vaultId"] = self.vault_id.clone().into();
                v
            })
            .collect();
        let secrets = values(templates);
        let params = json!({ "vault_id": self.vault_id, "params": params });
        let b: Batch<Vec<Each<Item>>> = self.call("ItemsCreateAll", params, &secrets)?;
        let mut made = Vec::new();
        let mut failed = Vec::new();
        for (t, a) in templates.iter().zip(b.individual_responses) {
            match a.content {
                Some(item) => made.push(item),
                None => failed.push(self.reason(&t.title, a.error, &secrets).to_string()),
            }
        }
        if failed.is_empty() && made.len() == templates.len() {
            return Ok(made);
        }
        let ids: Vec<&str> = made.iter().map(|i| i.id.as_str()).collect();
        Err(Error::Failed(format!(
            "created {} of {} items (ids {}); {}",
            made.len(),
            templates.len(),
            ids.join(", "),
            failed.join("; ")
        )))
    }

    /// Replaces item `id`'s title, category, fields, sections, notes and
    /// tags with the template's; its websites, files and the rest stay. One
    /// `ItemsGetAll` (no read) for its version and the rest, then one
    /// `ItemsPut`; the item as the Put answered it.
    pub fn edit(&mut self, id: &str, template: &ItemParams) -> Result<Item, Error> {
        let mut item = self.get_all(&[id])?.remove(0);
        item.title = template.title.clone();
        item.category = template.category;
        item.fields = template.fields.clone();
        item.sections = template.sections.clone();
        item.notes = template.notes.clone();
        item.tags = template.tags.clone();
        let secrets = values(std::slice::from_ref(template));
        self.call("ItemsPut", json!({ "item": item }), &secrets)
    }

    /// Archives each item (restorable in 1Password). The Core v0.4.1 has no
    /// batch archive: one `ItemsArchive` per id.
    pub fn archive_all(&mut self, ids: &[&str]) -> Result<(), Error> {
        for id in ids {
            let params = json!({ "vault_id": self.vault_id, "item_id": id });
            let _: Value = self.call("ItemsArchive", params, &[])?;
        }
        Ok(())
    }

    /// Deletes each item for good: one `ItemsDeleteAll`. The Core refuses
    /// that whole batch when an item of it is archived; then each is deleted
    /// by its own `ItemsDelete`, which takes an archived one.
    pub fn delete_all(&mut self, ids: &[&str]) -> Result<(), Error> {
        if ids.is_empty() {
            return Ok(());
        }
        let params = json!({ "vault_id": self.vault_id, "item_ids": ids });
        let b: Batch<std::collections::BTreeMap<String, Each<Value>>> =
            match self.call("ItemsDeleteAll", params, &[]) {
                Err(Error::Failed(m)) if m.contains(NOT_ACTIVE) => {
                    for id in ids {
                        let params = json!({ "vault_id": self.vault_id, "item_id": id });
                        let _: Value = self.call("ItemsDelete", params, &[])?;
                    }
                    return Ok(());
                }
                other => other?,
            };
        let failed: Vec<String> = b
            .individual_responses
            .into_iter()
            .filter_map(|(id, a)| a.error.map(|r| self.reason(&id, Some(r), &[]).to_string()))
            .collect();
        if failed.is_empty() {
            return Ok(());
        }
        Err(Error::Failed(format!("not deleted: {}", failed.join("; "))))
    }

    /// One `invoke` of `method`; its answer read as `T`. `secrets` are
    /// scrubbed from any error, with the token.
    fn call<T: DeserializeOwned>(
        &mut self,
        method: &str,
        params: Value,
        secrets: &[&str],
    ) -> Result<T, Error> {
        let invocation = json!({ "invocation": {
            "clientId": self.id,
            "parameters": { "name": method, "parameters": params },
        }});
        let answer = self.core.invoke(&invocation.to_string()).map_err(|e| {
            let mut all = vec![self.token.as_str()];
            all.extend_from_slice(secrets);
            failure(e, &all)
        })?;
        // A call that answers nothing answers JSON null.
        parse(method, if answer.is_empty() { "null" } else { &answer })
    }

    fn reason(&self, what: &str, r: Option<Reason>, secrets: &[&str]) -> Error {
        let Some(r) = r else {
            return Error::OutOfDate(format!("`{what}` answered neither an item nor an error"));
        };
        let mut all = vec![self.token.as_str()];
        all.extend_from_slice(secrets);
        let m = r.message.map(|m| format!(" ({m})")).unwrap_or_default();
        Error::Failed(scrub(&format!("{what}: {}{m}", r.kind), &all))
    }
}

impl<C: Core> Drop for Client<C> {
    fn drop(&mut self) {
        self.core.release_client(&self.id.to_string());
    }
}

/// An id as 1Password makes them: 26 lowercase letters and digits.
fn is_id(s: &str) -> bool {
    s.len() == 26
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Every value and notes of `templates`: never in an error.
fn values(templates: &[ItemParams]) -> Vec<&str> {
    templates
        .iter()
        .flat_map(|t| {
            t.fields
                .iter()
                .map(|f| f.value.as_str())
                .chain([t.notes.as_str()])
        })
        .collect()
}

/// The Core's answer to `method` read as `T`. Serde's message would quote
/// the answer (values among it): only where it stopped is told.
fn parse<T: DeserializeOwned>(method: &str, answer: &str) -> Result<T, Error> {
    serde_json::from_str(answer).map_err(|e| {
        Error::OutOfDate(format!(
            "{method} answered what opcore cannot read ({:?} at line {} column {})",
            e.classify(),
            e.line(),
            e.column()
        ))
    })
}

fn failure(f: Failure, secrets: &[&str]) -> Error {
    match f {
        Failure::Trap(m) => Error::Failed(scrub(&m, secrets)),
        Failure::Error(json) => {
            #[derive(Deserialize)]
            struct CoreError {
                name: String,
                message: String,
            }
            match serde_json::from_str::<CoreError>(&json) {
                Ok(e) if e.name == "RateLimitExceeded" => {
                    Error::RateLimited(scrub(&e.message, secrets))
                }
                Ok(e) => Error::Failed(scrub(&e.message, secrets)),
                Err(_) => Error::OutOfDate("the Core's error does not parse".into()),
            }
        }
    }
}

/// `message` with each secret of four or more characters cut out. A
/// shorter one would cut words of the message itself.
fn scrub(message: &str, secrets: &[&str]) -> String {
    let mut m = message.to_string();
    for s in secrets.iter().filter(|s| s.len() >= 4) {
        m = m.replace(s, "<redacted>");
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_26_lowercase_letters_and_digits() {
        assert!(is_id("j74qbjhqy3m7n4cwl4due4gcae"));
        assert!(!is_id("sesame.github"));
        assert!(!is_id("J74QBJHQY3M7N4CWL4DUE4GCAE"));
    }

    #[test]
    fn a_parse_error_quotes_nothing_of_the_answer() {
        let e = parse::<Vec<u32>>("ItemsList", r#"["VALUE-SECRET"]"#).unwrap_err();
        assert!(matches!(e, Error::OutOfDate(_)));
        let shown = e.to_string();
        assert!(!shown.contains("VALUE-SECRET"), "{shown}");
        assert!(
            shown.contains(CORE_SHA256) && shown.contains("UPGRADING.md"),
            "{shown}"
        );
    }

    #[test]
    fn the_cores_errors_are_read_and_scrubbed() {
        let rate = Failure::Error(r#"{"name":"RateLimitExceeded","message":"try later"}"#.into());
        assert_eq!(failure(rate, &[]), Error::RateLimited("try later".into()));
        let leak = Failure::Error(r#"{"name":"Other","message":"bad ops_TOKEN and abc"}"#.into());
        assert_eq!(
            failure(leak, &["ops_TOKEN", "abc"]),
            Error::Failed("bad <redacted> and abc".into())
        );
        let trap = Failure::Trap("refused http://x/ops_TOKEN".into());
        assert_eq!(
            failure(trap, &["ops_TOKEN"]),
            Error::Failed("refused http://x/<redacted>".into())
        );
        assert!(matches!(
            failure(Failure::Error("nope".into()), &[]),
            Error::OutOfDate(_)
        ));
    }
}
