//! The Copy (ADR 0002): the items a tool tags with its own name, sealed on
//! disk, answered with no network within its Life. A Sync is one `list` and
//! one `get_all` of what changed; a write keeps what the Client answered.
//! The vault's items without the tag that a Sync listed are kept in memory
//! only (`others`), never sealed: they are not the Copy's. The Copy keeps
//! its vault's id and signs in with it: a Sync makes no `VaultsList`.
//! A read past the Life whose Sync fails answers from a Copy that synced
//! before, with a warning, and tries no Sync again for one Life.
use crate::client::{Client, Error};
use crate::core::{Core, Wasm};
use crate::item::{Item, ItemParams, Listed};
use crate::private;
use crate::sealed::Sealer;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// What the file holds, sealed.
#[derive(Default, Serialize, Deserialize)]
struct Held {
    /// Seconds since the Unix epoch; 0, never.
    synced_at: u64,
    items: BTreeMap<String, Item>,
    /// The vault's id, as a `VaultsList` found it; absent in a file from
    /// before it was kept, and until the first sign-in.
    vault_id: Option<String>,
    /// The last Sync a read made, if it failed; gone at one that succeeds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failed: Option<Failed>,
}

/// A Sync that failed: when (seconds since the Unix epoch), and why, as the
/// `Error` says it (scrubbed of the token, holding no value).
#[derive(Serialize, Deserialize)]
struct Failed {
    at: u64,
    why: String,
}

/// Signs in, to the vault id given if any.
type SignIn<C> = Box<dyn FnOnce(Option<&str>) -> Result<Client<C>, Error>>;

pub struct Copy<C: Core = Wasm> {
    path: PathBuf,
    sealer: Sealer,
    tag: String,
    life: Duration,
    held: Held,
    /// The untagged items the last Sync of this process listed.
    others: Option<Vec<Listed>>,
    client: Option<Client<C>>,
    sign_in: Option<SignIn<C>>,
    /// Why the last read answered from a Copy past its Life.
    warning: Option<String>,
}

impl Copy<Wasm> {
    /// `tool`'s Copy of the items it tags `tool` in `vault`, kept at `path`
    /// and answered without a sync for `life` after the last. A file that
    /// does not open (another token, vault or tool, damage, an older format)
    /// is an empty Copy, which the first answer syncs. Signs in only when it
    /// syncs or writes.
    pub fn open(path: &Path, token: &str, vault: &str, tool: &str, life: Duration) -> Copy<Wasm> {
        let (t, v) = (token.to_string(), vault.to_string());
        let sign_in = Box::new(move |known: Option<&str>| Client::sign_in_to(&t, &v, known));
        Copy::with(path, token, vault, tool, life, sign_in)
    }
}

impl<C: Core + 'static> Copy<C> {
    /// As `open`, signing in on `core` (the real one, or a stand-in).
    pub fn with_core(
        core: C,
        path: &Path,
        token: &str,
        vault: &str,
        tool: &str,
        life: Duration,
    ) -> Copy<C> {
        let (t, v) = (token.to_string(), vault.to_string());
        let sign_in =
            Box::new(move |known: Option<&str>| Client::with_core_to(core, &t, &v, known));
        Copy::with(path, token, vault, tool, life, sign_in)
    }
}

impl<C: Core> Copy<C> {
    fn with(
        path: &Path,
        token: &str,
        vault: &str,
        tool: &str,
        life: Duration,
        sign_in: SignIn<C>,
    ) -> Copy<C> {
        let sealer = Sealer::new(token, &format!("{tool}'s copy of 1Password vault {vault}"));
        let held = std::fs::read(path)
            .ok()
            .and_then(|b| sealer.open(&b))
            .and_then(|plain| serde_json::from_slice(&plain).ok())
            .unwrap_or_default();
        Copy {
            path: path.to_path_buf(),
            sealer,
            tag: tool.to_string(),
            life,
            held,
            others: None,
            client: None,
            sign_in: Some(sign_in),
            warning: None,
        }
    }

    /// Every item of the Copy, by id; synced first if past its Life, or
    /// as held if that Sync fails (`warning`).
    pub fn items(&mut self) -> Result<Vec<&Item>, Error> {
        self.within_life()?;
        Ok(self.held.items.values().collect())
    }

    /// The item with id or title `query`, if the Copy holds one; synced
    /// first if past its Life, or as held if that Sync fails (`warning`).
    pub fn find(&mut self, query: &str) -> Result<Option<&Item>, Error> {
        self.within_life()?;
        let items = &self.held.items;
        Ok(items
            .get(query)
            .or_else(|| items.values().find(|i| i.title == query)))
    }

    /// The vault's active items without the tool's tag (id, title, tags,
    /// `updatedAt`: no field) that the last Sync of this process listed;
    /// `None` when this process has not synced. Never on disk. A tool that
    /// must see them (a title another item holds) calls `sync` first.
    pub fn others(&self) -> Option<&[Listed]> {
        self.others.as_deref()
    }

    /// Why the last `items` or `find` answered from the Copy as held, past
    /// its Life, which it also wrote to stderr: the Sync failed (now, or
    /// within one Life before, when it is not tried again). Names the
    /// failure and the Copy's age, never a value. `None`, a current answer.
    pub fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }

    /// Past its Life, a Sync; one that fails leaves the Copy as held, with
    /// a warning, if it ever synced. No Sync within a Life of one failed.
    fn within_life(&mut self) -> Result<(), Error> {
        self.warning = None;
        let now = now();
        let synced = self.held.synced_at;
        let within = |at: u64| Duration::from_secs(now.saturating_sub(at)) < self.life;
        if synced != 0 && within(synced) {
            return Ok(());
        }
        let why = match &self.held.failed {
            Some(f) if synced != 0 && within(f.at) => f.why.clone(),
            _ => match self.sync() {
                Err(e) if synced != 0 => {
                    let why = e.to_string();
                    self.held.failed = Some(Failed {
                        at: now,
                        why: why.clone(),
                    });
                    // Unsaved, the next process tries once more: no worse.
                    let _ = self.save();
                    why
                }
                done => return done,
            },
        };
        let w = format!(
            "1Password could not be synced ({why}); answering from the local copy synced {} ago",
            age(now.saturating_sub(synced))
        );
        eprintln!("warning: {w}");
        self.warning = Some(w);
        Ok(())
    }

    /// Makes the Copy the vault's again (a tool's `--fresh`): one `list` of
    /// the tag, one `get_all` of the items whose `updatedAt` is not the
    /// Copy's (none, no call), and the items the list lacks leave. The
    /// list's untagged items are `others`.
    pub fn sync(&mut self) -> Result<(), Error> {
        let (tag, held) = (&self.tag, &self.held.items);
        let (listed, others, got) = with_vault(
            &mut self.client,
            &mut self.sign_in,
            &mut self.held.vault_id,
            |c| {
                let (listed, others) = c.list_split(tag)?;
                let changed: Vec<&str> = listed
                    .iter()
                    .filter(|l| held.get(&l.id).is_none_or(|i| i.updated_at != l.updated_at))
                    .map(|l| l.id.as_str())
                    .collect();
                let got = c.get_all(&changed)?;
                Ok((listed, others, got))
            },
        )?;
        let mut items: BTreeMap<String, Item> = listed
            .iter()
            .filter_map(|l| self.held.items.remove_entry(&l.id))
            .collect();
        items.extend(got.into_iter().map(|i| (i.id.clone(), i)));
        self.held.synced_at = now();
        self.held.failed = None;
        self.held.items = items;
        self.others = Some(others);
        self.save()
    }

    /// `Client::create_all`; each item made is the Copy's.
    pub fn create_all(&mut self, templates: &[ItemParams]) -> Result<Vec<Item>, Error> {
        let made = self.call(|c| c.create_all(templates))?;
        self.keep(&made)?;
        Ok(made)
    }

    /// `Client::edit`; the item the edit answered is the Copy's.
    pub fn edit(&mut self, id: &str, template: &ItemParams) -> Result<Item, Error> {
        let item = self.call(|c| c.edit(id, template))?;
        self.keep(std::slice::from_ref(&item))?;
        Ok(item)
    }

    /// `Client::archive_all`; each leaves the Copy.
    pub fn archive_all(&mut self, ids: &[&str]) -> Result<(), Error> {
        self.call(|c| c.archive_all(ids))?;
        self.drop_ids(ids)
    }

    /// `Client::delete_all`; each leaves the Copy.
    pub fn delete_all(&mut self, ids: &[&str]) -> Result<(), Error> {
        self.call(|c| c.delete_all(ids))?;
        self.drop_ids(ids)
    }

    /// What a write answered, kept with no read back; an item without the
    /// tag is not the Copy's, as a Sync would find.
    fn keep(&mut self, written: &[Item]) -> Result<(), Error> {
        for i in written {
            if i.tags.contains(&self.tag) {
                self.held.items.insert(i.id.clone(), i.clone());
            } else {
                self.held.items.remove(&i.id);
            }
        }
        self.save()
    }

    fn drop_ids(&mut self, ids: &[&str]) -> Result<(), Error> {
        for id in ids {
            self.held.items.remove(*id);
        }
        self.save()
    }

    /// `f` on the Client: `with_vault`.
    fn call<T>(&mut self, f: impl FnMut(&mut Client<C>) -> Result<T, Error>) -> Result<T, Error> {
        with_vault(
            &mut self.client,
            &mut self.sign_in,
            &mut self.held.vault_id,
            f,
        )
    }

    /// Sealed to a file beside it, then renamed over it: whole, or not at
    /// all, whatever another process writes at once.
    fn save(&self) -> Result<(), Error> {
        let plain = serde_json::to_vec(&self.held).expect("a Copy serializes");
        let sealed = self.sealer.seal(&plain);
        let mut name = self.path.file_name().unwrap_or_default().to_os_string();
        name.push(format!(".{}.tmp", std::process::id()));
        let temp = self.path.with_file_name(name);
        let written = self
            .path
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| {
                let _ = std::fs::remove_file(&temp);
                private::create(&temp, &sealed)
            })
            .and_then(|()| std::fs::rename(&temp, &self.path));
        written.map_err(|e| {
            let _ = std::fs::remove_file(&temp);
            Error::Failed(format!(
                "the Copy `{}` cannot be saved: {e}",
                self.path.display()
            ))
        })
    }
}

/// Seconds since the Unix epoch; 0 before it.
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// `secs` as a person reads an age: 45s, 4m, 2h13m, 3d2h.
fn age(secs: u64) -> String {
    let (m, h, d) = (secs / 60, secs / 3600, secs / 86400);
    match () {
        _ if d > 0 => format!("{d}d{}h", h % 24),
        _ if h > 0 => format!("{h}h{}m", m % 60),
        _ if m > 0 => format!("{m}m"),
        _ => format!("{secs}s"),
    }
}

/// `f` on the Client, signed in on first need to the vault id the Copy
/// remembers (`vault_id`), which then names the vault the Client is on. A
/// failure of `f` on a remembered id finds the vault again (one
/// `VaultsList`): an id that changed retries `f` once, an unchanged one
/// leaves the failure as it was. A rate limit is not a reason to look.
/// Free of `Copy` so `f` may borrow the Copy's items while the Client is.
fn with_vault<C: Core, T>(
    client: &mut Option<Client<C>>,
    sign_in: &mut Option<SignIn<C>>,
    vault_id: &mut Option<String>,
    mut f: impl FnMut(&mut Client<C>) -> Result<T, Error>,
) -> Result<T, Error> {
    if let Some(sign_in) = sign_in.take() {
        *client = Some(sign_in(vault_id.as_deref())?);
    }
    let c = client
        .as_mut()
        .ok_or_else(|| Error::Failed("the sign-in failed before: open the Copy again".into()))?;
    let answer = match f(c) {
        Err(Error::Failed(_)) if !c.found && c.find_vault()? => f(c),
        answer => answer,
    };
    *vault_id = Some(c.vault_id().to_string());
    answer
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_age_reads_in_its_two_largest_units() {
        let read: Vec<String> = [45, 4 * 60 + 59, 2 * 3600 + 13 * 60 + 5, 3 * 86400 + 7200]
            .into_iter()
            .map(super::age)
            .collect();
        assert_eq!(read, ["45s", "4m", "2h13m", "3d2h"]);
    }
}
