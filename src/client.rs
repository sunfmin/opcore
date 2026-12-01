//! A Client: one signed-in session of the Core on one vault, and the item
//! calls that spend the least of the Budget (ADR 0001): a listing is one
//! `ItemsList`, any read one `ItemsGetAll`, a create or delete of many one
//! batch call (per `BATCH_MOST` ids, the most the Core takes), and what a
//! write answers is returned, never read back.
use crate::core::{
    BATCH_MOST, CORE_SHA256, Core, Failure, SDK_VERSION, Wasm, client_config, invocation,
};
use crate::item::{Item, ItemParams, Listed};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq)]
pub enum Error {
    /// No item of the vault has this id or title.
    NoItem(String),
    /// The service account sees no vault of this title.
    NoVault(String),
    /// 1Password's rate limit, with its message. Not retried.
    RateLimited(String),
    /// The Core answered what opcore cannot read: it may be newer than the
    /// code that reads it.
    OutOfDate(String),
    /// The pending writes at this path (ADR 0003) were sealed with another
    /// token: they are pushed only with that token. Reads leave them out,
    /// with a warning; writes are refused until that token pushes them or
    /// the file is moved aside, losing the writes that wait in it.
    OtherToken(String),
    /// Anything else 1Password, the Core or the network answered.
    Failed(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NoItem(q) => write!(f, "no item `{q}` in the vault"),
            Error::NoVault(v) => write!(
                f,
                "the service account cannot read a vault titled `{v}`: check its name \
                 and that the service account has access to it"
            ),
            Error::RateLimited(m) => write!(f, "1Password's rate limit: {m}"),
            Error::OutOfDate(why) => write!(
                f,
                "the 1Password Core (SDK {SDK_VERSION}, sha256 {CORE_SHA256}) may be out of date: \
                 see UPGRADING.md ({why})"
            ),
            Error::OtherToken(path) => write!(
                f,
                "the pending writes `{path}` were sealed with another token: run with the \
                 token that wrote them, whose next Sync pushes them, or move the file aside, \
                 losing the writes that wait in it"
            ),
            Error::Failed(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for Error {}

/// How a failure that did not reach 1Password, or that 1Password answered
/// with "not now", reads, lowercased: the network's and HTTP's words, and
/// 1Password's own for a server that is down. Any other `Failed` is 1Password's
/// answer to the call (not found, bad params, permission).
const UNREACHED: [&str; 12] = [
    "error sending request",
    "connection",
    "timed out",
    "os error",
    "dns",
    "failed to lookup",
    "network",
    "bad http answer",
    "unexpected end of file",
    "unavailable",
    "server error",
    "server is down",
];

impl Error {
    /// The vault could not be reached now: the rate limit, the network, or
    /// 1Password unavailable. The same call may land later, so a write that
    /// fails so waits (ADR 0003); any other error is the call's answer.
    pub fn is_transient(&self) -> bool {
        match self {
            Error::RateLimited(_) => true,
            Error::Failed(m) => {
                let m = m.to_lowercase();
                UNREACHED.iter().any(|w| m.contains(w))
            }
            _ => false,
        }
    }
}

/// The Core v0.4.1's refusal of an `ItemsDeleteAll` that holds an archived item.
const NOT_ACTIVE: &str = "item is not in an active state";

pub struct Client<C: Core = Wasm> {
    core: C,
    id: u64,
    /// The vault's title, and its id.
    vault: String,
    vault_id: String,
    /// The id came from this Client's own `VaultsList`, not from its caller.
    found: bool,
    /// Kept only to scrub it from errors.
    token: String,
}

impl Client<Wasm> {
    /// Signs in with a service account `token` (one `init_client`) and finds
    /// the vault titled `vault` (one `VaultsList`).
    pub fn sign_in(token: &str, vault: &str) -> Result<Client<Wasm>, Error> {
        Client::sign_in_to(token, vault, None)
    }

    /// As `sign_in`, to the vault whose id the caller remembers (`known`):
    /// then no `VaultsList`: one round trip fewer (ADR 0002). A call to a
    /// stale id fails as the Core fails one to a vault it does not find;
    /// `on_vault` then finds it again.
    pub fn sign_in_to(
        token: &str,
        vault: &str,
        known: Option<&str>,
    ) -> Result<Client<Wasm>, Error> {
        let core = Wasm::new().map_err(|e| failure(e, &[token]))?;
        Client::with_core_to(core, token, vault, known)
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
    pub fn with_core(core: C, token: &str, vault: &str) -> Result<Client<C>, Error> {
        Client::with_core_to(core, token, vault, None)
    }

    /// As `sign_in_to`, on the Core `core`.
    pub fn with_core_to(
        mut core: C,
        token: &str,
        vault: &str,
        known: Option<&str>,
    ) -> Result<Client<C>, Error> {
        let answer = core
            .init_client(&client_config(token))
            .map_err(|e| failure(e, &[token]))?;
        let id = parse("init_client", &answer)?;
        let mut client = Client {
            core,
            id,
            vault: vault.to_string(),
            vault_id: known.unwrap_or_default().to_string(),
            found: false,
            token: token.to_string(),
        };
        if known.is_none() {
            client.find_vault()?;
        }
        Ok(client)
    }

    pub fn vault_id(&self) -> &str {
        &self.vault_id
    }

    /// `f` on this Client. A failure of `f` on a vault id its caller gave
    /// (`sign_in_to`'s `known`) finds the vault again (one `VaultsList`):
    /// an id that changed retries `f` once, an unchanged one leaves the
    /// failure as it was. A rate limit is not a reason to look.
    pub(crate) fn on_vault<T>(
        &mut self,
        mut f: impl FnMut(&mut Self) -> Result<T, Error>,
    ) -> Result<T, Error> {
        match f(self) {
            Err(Error::Failed(_)) if !self.found && self.find_vault()? => f(self),
            answer => answer,
        }
    }

    /// Finds the vault's id by its title: one `VaultsList`. Whether the id
    /// changed; `NoVault` when the service account sees no such vault.
    fn find_vault(&mut self) -> Result<bool, Error> {
        let vaults: Vec<Vault> = self.call("VaultsList", json!({ "params": null }), &[])?;
        let id = vaults
            .into_iter()
            .find(|v| v.title == self.vault)
            .ok_or_else(|| Error::NoVault(self.vault.clone()))?
            .id;
        self.found = true;
        Ok(std::mem::replace(&mut self.vault_id, id) != self.vault_id)
    }

    /// The vault's active items tagged `tag`: one `ItemsList`, no read.
    pub fn list(&mut self, tag: &str) -> Result<Vec<Listed>, Error> {
        Ok(self.list_split(tag)?.0)
    }

    /// The vault's active items tagged `tag`, and those not: one `ItemsList`.
    pub(crate) fn list_split(&mut self, tag: &str) -> Result<(Vec<Listed>, Vec<Listed>), Error> {
        let all = self.overviews()?;
        Ok(all
            .into_iter()
            .partition(|i| i.tags.iter().any(|t| t == tag)))
    }

    fn overviews(&mut self) -> Result<Vec<Listed>, Error> {
        let active =
            json!([{ "type": "ByState", "content": { "active": true, "archived": false } }]);
        let params = json!({ "vault_id": self.vault_id, "filters": active });
        self.call("ItemsList", params, &[])
    }

    /// The items `ids`, in their order: one `ItemsGetAll` per `BATCH_MOST`
    /// ids, no read. Any id the vault lacks fails the whole call with `NoItem`.
    pub fn get_all(&mut self, ids: &[&str]) -> Result<Vec<Item>, Error> {
        let mut items = Vec::with_capacity(ids.len());
        for batch in ids.chunks(BATCH_MOST) {
            items.extend(self.get_batch(batch)?);
        }
        Ok(items)
    }

    /// One `ItemsGetAll` of at most `BATCH_MOST` ids.
    fn get_batch(&mut self, ids: &[&str]) -> Result<Vec<Item>, Error> {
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
        let mut made = Vec::new();
        let mut failed = Vec::new();
        for answer in self.create_each(templates)? {
            match answer {
                Ok(item) => made.push(item),
                Err(e) => failed.push(e.to_string()),
            }
        }
        if failed.is_empty() {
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

    /// One `ItemsCreateAll` of every template, whatever their number (the
    /// Core took 51, ADR 0001): each one's item as the Core answered it, or
    /// why it made none; one it answered nothing for is `OutOfDate`. The
    /// error, when the call failed whole.
    pub(crate) fn create_each(
        &mut self,
        templates: &[ItemParams],
    ) -> Result<Vec<Result<Item, Error>>, Error> {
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
        let mut answers = b.individual_responses.into_iter();
        let each = templates.iter().map(|t| match answers.next() {
            Some(Each {
                content: Some(item),
                ..
            }) => Ok(item),
            Some(a) => Err(self.reason(&t.title, a.error, &secrets)),
            None => Err(Error::OutOfDate(format!(
                "ItemsCreateAll answered nothing for `{}`",
                t.title
            ))),
        });
        Ok(each.collect())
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
        self.put(&item)
    }

    /// Replaces `item` with itself as given, at its version: one `ItemsPut`
    /// and no read, for a caller that holds the current item (a Sync's).
    pub(crate) fn put(&mut self, item: &Item) -> Result<Item, Error> {
        let secrets: Vec<&str> = item
            .fields
            .iter()
            .map(|f| f.value.as_str())
            .chain([item.notes.as_str()])
            .collect();
        self.call("ItemsPut", json!({ "item": item }), &secrets)
    }

    /// Archives each item (restorable in 1Password). The Core v0.4.1 has no
    /// batch archive: one `ItemsArchive` per id.
    pub fn archive_all(&mut self, ids: &[&str]) -> Result<(), Error> {
        self.each("ItemsArchive", ids)
    }

    /// One `method` per id, of the calls the Core has no batch of.
    fn each(&mut self, method: &str, ids: &[&str]) -> Result<(), Error> {
        for id in ids {
            let params = json!({ "vault_id": self.vault_id, "item_id": id });
            let _: Value = self.call(method, params, &[])?;
        }
        Ok(())
    }

    /// Deletes each item for good: one `ItemsDeleteAll` per `BATCH_MOST`
    /// ids. The Core refuses a whole batch when an item of it is archived;
    /// then each of that batch is deleted by its own `ItemsDelete`, which
    /// takes an archived one.
    pub fn delete_all(&mut self, ids: &[&str]) -> Result<(), Error> {
        for batch in ids.chunks(BATCH_MOST) {
            let failed: Vec<String> = self
                .delete_batch(batch)?
                .into_iter()
                .filter_map(|a| a.err().map(|e| e.to_string()))
                .collect();
            if !failed.is_empty() {
                return Err(Error::Failed(format!("not deleted: {}", failed.join("; "))));
            }
        }
        Ok(())
    }

    /// As `delete_all`, answering each id's outcome, in order: a batch that
    /// failed whole is its error for each of its ids. After one the vault
    /// could not take (`is_transient`), no later batch is sent: each of
    /// theirs answers that error.
    pub(crate) fn delete_each(&mut self, ids: &[&str]) -> Vec<Result<(), Error>> {
        let mut each = Vec::with_capacity(ids.len());
        for batch in ids.chunks(BATCH_MOST) {
            match self.delete_batch(batch) {
                Ok(answers) => each.extend(answers),
                Err(e) if e.is_transient() => {
                    each.resize(ids.len(), Err(e));
                    break;
                }
                Err(e) => each.extend(batch.iter().map(|_| Err(e.clone()))),
            }
        }
        each
    }

    /// One `ItemsDeleteAll` of at most `BATCH_MOST` ids: each one's outcome,
    /// in order; an id it answers nothing for is deleted.
    fn delete_batch(&mut self, ids: &[&str]) -> Result<Vec<Result<(), Error>>, Error> {
        let params = json!({ "vault_id": self.vault_id, "item_ids": ids });
        let b: Batch<std::collections::BTreeMap<String, Each<Value>>> =
            match self.call("ItemsDeleteAll", params, &[]) {
                Err(Error::Failed(m)) if m.contains(NOT_ACTIVE) => {
                    self.each("ItemsDelete", ids)?;
                    return Ok(ids.iter().map(|_| Ok(())).collect());
                }
                other => other?,
            };
        let mut answers = b.individual_responses;
        Ok(ids
            .iter()
            .map(|id| match answers.remove(*id).and_then(|a| a.error) {
                Some(r) => Err(self.reason(id, Some(r), &[])),
                None => Ok(()),
            })
            .collect())
    }

    /// One `invoke` of `method`; its answer read as `T`. `secrets` are
    /// scrubbed from any error, with the token.
    fn call<T: DeserializeOwned>(
        &mut self,
        method: &str,
        params: Value,
        secrets: &[&str],
    ) -> Result<T, Error> {
        let answer = self
            .core
            .invoke(&invocation(self.id, method, &params))
            .map_err(|e| {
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
    fn a_sign_in_runs_on_the_embedded_core_and_answers_its_refusal() {
        // The real Core makes the first request to the token's address; the
        // host refuses it with no network, and sign_in answers that refusal.
        let refused = Error::Failed(
            "refused https://opcore.invalid/api/v3/auth/start?: \
             only hosts under 1password.com are reached"
                .into(),
        );
        let token = crate::core::token_at("opcore.invalid");
        assert_eq!(Client::sign_in(&token, "v").err(), Some(refused.clone()));
        let known = Client::sign_in_to(&token, "v", Some("j74qbjhqy3m7n4cwl4due4gcae"));
        assert_eq!(known.err(), Some(refused));
        // A malformed token is the Core's answer, read as a failure.
        assert!(matches!(
            Client::sign_in("not-a-token", "v").err(),
            Some(Error::Failed(_))
        ));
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
