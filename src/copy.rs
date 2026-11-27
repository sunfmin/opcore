//! The Copy (ADR 0002): the items a tool tags with its own name, sealed on
//! disk, answered with no network within its Life. A Sync is one `list` and
//! one `get_all` of what changed; a write keeps what the Client answered.
use crate::client::{Client, Error};
use crate::core::{Core, Wasm};
use crate::item::{Item, ItemParams};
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
}

type SignIn<C> = Box<dyn FnOnce() -> Result<Client<C>, Error>>;

pub struct Copy<C: Core = Wasm> {
    path: PathBuf,
    sealer: Sealer,
    tag: String,
    life: Duration,
    held: Held,
    client: Option<Client<C>>,
    sign_in: Option<SignIn<C>>,
}

impl Copy<Wasm> {
    /// `tool`'s Copy of the items it tags `tool` in `vault`, kept at `path`
    /// and answered without a sync for `life` after the last. A file that
    /// does not open (another token, vault or tool, damage, an older format)
    /// is an empty Copy, which the first answer syncs. Signs in only when it
    /// syncs or writes.
    pub fn open(path: &Path, token: &str, vault: &str, tool: &str, life: Duration) -> Copy<Wasm> {
        let (t, v) = (token.to_string(), vault.to_string());
        let sign_in = Box::new(move || Client::sign_in(&t, &v));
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
        let sign_in = Box::new(move || Client::with_core(core, &t, &v));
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
            client: None,
            sign_in: Some(sign_in),
        }
    }

    /// Every item of the Copy, by id; synced first if past its Life.
    pub fn items(&mut self) -> Result<Vec<&Item>, Error> {
        self.within_life()?;
        Ok(self.held.items.values().collect())
    }

    /// The item with id or title `query`, if the Copy holds one; synced
    /// first if past its Life.
    pub fn find(&mut self, query: &str) -> Result<Option<&Item>, Error> {
        self.within_life()?;
        let items = &self.held.items;
        Ok(items
            .get(query)
            .or_else(|| items.values().find(|i| i.title == query)))
    }

    fn within_life(&mut self) -> Result<(), Error> {
        let synced = UNIX_EPOCH + Duration::from_secs(self.held.synced_at);
        match SystemTime::now().duration_since(synced) {
            Ok(age) if self.held.synced_at != 0 && age < self.life => Ok(()),
            _ => self.sync(),
        }
    }

    /// Makes the Copy the vault's again (a tool's `--fresh`): one `list` of
    /// the tag, one `get_all` of the items whose `updatedAt` is not the
    /// Copy's (none, no call), and the items the list lacks leave.
    pub fn sync(&mut self) -> Result<(), Error> {
        let tag = self.tag.clone();
        let listed = self.client()?.list(&tag)?;
        let held = &self.held.items;
        let changed: Vec<String> = listed
            .iter()
            .filter(|l| held.get(&l.id).is_none_or(|i| i.updated_at != l.updated_at))
            .map(|l| l.id.clone())
            .collect();
        let changed: Vec<&str> = changed.iter().map(String::as_str).collect();
        let got = self.client()?.get_all(&changed)?;
        let mut items: BTreeMap<String, Item> = listed
            .iter()
            .filter_map(|l| self.held.items.remove_entry(&l.id))
            .collect();
        items.extend(got.into_iter().map(|i| (i.id.clone(), i)));
        self.held = Held {
            synced_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
            items,
        };
        self.save()
    }

    /// `Client::create_all`; each item made is the Copy's.
    pub fn create_all(&mut self, templates: &[ItemParams]) -> Result<Vec<Item>, Error> {
        let made = self.client()?.create_all(templates)?;
        self.keep(&made)?;
        Ok(made)
    }

    /// `Client::edit`; the item the edit answered is the Copy's.
    pub fn edit(&mut self, id: &str, template: &ItemParams) -> Result<Item, Error> {
        let item = self.client()?.edit(id, template)?;
        self.keep(std::slice::from_ref(&item))?;
        Ok(item)
    }

    /// `Client::archive_all`; each leaves the Copy.
    pub fn archive_all(&mut self, ids: &[&str]) -> Result<(), Error> {
        self.client()?.archive_all(ids)?;
        self.drop_ids(ids)
    }

    /// `Client::delete_all`; each leaves the Copy.
    pub fn delete_all(&mut self, ids: &[&str]) -> Result<(), Error> {
        self.client()?.delete_all(ids)?;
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

    /// The Client, signed in on first need.
    fn client(&mut self) -> Result<&mut Client<C>, Error> {
        if let Some(sign_in) = self.sign_in.take() {
            self.client = Some(sign_in()?);
        }
        self.client
            .as_mut()
            .ok_or_else(|| Error::Failed("the sign-in failed before: open the Copy again".into()))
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
