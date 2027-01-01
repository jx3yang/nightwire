//! Desktop labels are scoped to a paired endpoint and a stable session id.
//! Renaming a chat never writes to the CLI or the Discord thread.
use super::{State, Value, config, field};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Library {
    // A true value means the folder is collapsed.
    pub folders: BTreeMap<String, bool>,
    titles: BTreeMap<String, String>,
    members: BTreeMap<String, String>,
    #[serde(default)]
    order: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    folder_order: Vec<String>,
    #[serde(default)]
    pub default_folded: bool,
    #[serde(skip)]
    path: Option<PathBuf>,
    #[serde(skip)]
    pub unreadable: bool,
}

pub enum Edit<'a> {
    Session {
        id: &'a str,
        title: &'a str,
        folder: Option<&'a str>,
    },
    Folder {
        old: Option<&'a str>,
        name: &'a str,
    },
    MoveFolder {
        name: &'a str,
        anchor: &'a str,
        after: bool,
    },
    Remove(&'a str),
    Toggle(&'a str),
    Place {
        id: &'a str,
        folder: &'a str,
        // An empty anchor drops at the top of a folder.
        anchor: Option<(&'a str, bool)>,
        create: bool,
    },
}

pub const DEFAULT: &str = "Default";
pub fn folder_label(name: &str) -> &str {
    if name.is_empty() { DEFAULT } else { name }
}

fn key(id: &str) -> &str {
    id.strip_prefix("linked:").unwrap_or(id)
}

fn valid(text: &str) -> bool {
    !text.trim().is_empty() && !text.chars().any(char::is_control)
}

impl Library {
    pub fn ordered_folders(&self) -> Vec<&str> {
        let mut names = self
            .folder_order
            .iter()
            .map(String::as_str)
            .filter(|s| s.is_empty() || self.folders.contains_key(*s))
            .collect::<Vec<_>>();
        let mut used = std::collections::HashSet::new();
        names.retain(|&s| used.insert(s));
        let position = names
            .iter()
            .position(|s| s.is_empty())
            .unwrap_or(names.len());
        names.splice(
            position..position,
            self.folders
                .keys()
                .map(String::as_str)
                .filter(|s| !used.contains(s)),
        );
        if !used.contains("") {
            names.push("");
        }
        names
    }
    fn export(&self) -> Value {
        let folders = self
            .folders
            .keys()
            .map(|s| (s.clone(), false))
            .collect::<BTreeMap<_, _>>();
        let mut book = serde_json::json!({"folders":folders,"members":self.members,"titles":self.titles,"order":self.order});
        if !self.folder_order.is_empty() {
            book["folder_order"] = serde_json::json!(self.ordered_folders());
        }
        book
    }
    fn receive(&mut self, body: &Value) -> bool {
        let Ok(mut next) = serde_json::from_value::<Library>(body.clone()) else {
            return false;
        };
        for (folder, folded) in &mut next.folders {
            *folded = self.collapsed(folder);
        }
        next.default_folded = self.default_folded;
        next.path = self.path.clone();
        next.unreadable = self.unreadable;
        *self = next;
        true
    }
    pub fn load(endpoint: &str) -> Self {
        let Ok(root) = config::root() else {
            return Self {
                unreadable: true,
                ..Default::default()
            };
        };
        let hash = Sha256::digest(endpoint.as_bytes());
        Self::open(root.join(format!("library-{hash:x}.dat")))
    }
    fn open(path: PathBuf) -> Self {
        let mut db = Self::read(&path).unwrap_or_else(|_| Self {
            unreadable: true,
            ..Default::default()
        });
        db.path = Some(path);
        db
    }
    fn read(path: &Path) -> anyhow::Result<Self> {
        if !path.try_exists()? {
            return Ok(Self::default());
        }
        let mut book: Self = serde_json::from_slice(&config::unseal(fs::read(path)?)?)?;
        // Previously any name was allowed. Preserve the old custom folder as
        // a separate group if its name collides with the new built-in one.
        if let Some(old) = book
            .folders
            .keys()
            .find(|n| n.eq_ignore_ascii_case(DEFAULT))
            .cloned()
        {
            let mut name = "Default (saved)".to_owned();
            let mut i = 2;
            while book.folders.keys().any(|f| f.eq_ignore_ascii_case(&name)) {
                name = format!("Default (saved {i})");
                i += 1;
            }
            book.apply(
                Edit::Folder {
                    old: Some(&old),
                    name: &name,
                },
                &[],
            )
            .map_err(anyhow::Error::msg)?;
        }
        Ok(book)
    }
    pub fn title<'a>(&'a self, row: &'a Value) -> &'a str {
        self.titles
            .get(key(field(row, "id")))
            .map_or_else(|| field(row, "name"), String::as_str)
    }
    pub fn folder(&self, id: &str) -> &str {
        self.members.get(key(id)).map_or("", String::as_str)
    }
    pub fn collapsed(&self, folder: &str) -> bool {
        if folder.is_empty() {
            self.default_folded
        } else {
            self.folders.get(folder) == Some(&true)
        }
    }
    pub fn sort(&self, indices: &mut [usize], sessions: &[Value]) {
        if self.order.is_empty() {
            return;
        }
        let ranks: HashMap<_, _> = self
            .order
            .values()
            .flat_map(|ids| ids.iter().enumerate().map(|(i, id)| (id.as_str(), i + 1)))
            .collect();
        // Keep newly discovered chats in host order above the arranged chats.
        indices.sort_by_key(|&i| {
            ranks
                .get(key(field(&sessions[i], "id")))
                .copied()
                .unwrap_or(0)
        });
    }
    fn assign(&mut self, id: &str, name: &str) {
        let id = key(id);
        if self.folder(id) != name {
            if let Some(list) = self
                .order
                .get_mut(self.members.get(id).map_or("", String::as_str))
            {
                list.retain(|s| s != id);
            }
            if name.is_empty() {
                self.members.remove(id);
            } else {
                self.members.insert(id.into(), name.into());
            }
        }
        if name.is_empty() {
            self.default_folded = false;
        } else {
            self.folders.insert(name.into(), false);
        }
    }
    fn apply(&mut self, edit: Edit<'_>, sessions: &[Value]) -> Result<(), &'static str> {
        match edit {
            Edit::Place {
                id,
                folder,
                anchor,
                create,
            } => {
                let folder = folder.trim();
                if create {
                    self.apply(
                        Edit::Folder {
                            old: None,
                            name: folder,
                        },
                        sessions,
                    )?;
                } else if !folder.is_empty() && !self.folders.contains_key(folder) {
                    return Err("That folder has changed.");
                }
                let mut roots: Vec<_> = sessions
                    .iter()
                    .enumerate()
                    .filter_map(|(i, row)| {
                        let other = field(row, "id");
                        (row["parent"].is_null()
                            && !other.starts_with("new:")
                            && other != id
                            && self.folder(other) == folder)
                            .then_some(i)
                    })
                    .collect();
                self.sort(&mut roots, sessions);
                let mut order: Vec<_> = roots
                    .into_iter()
                    .map(|i| key(field(&sessions[i], "id")).to_owned())
                    .collect();
                let index = match anchor {
                    Some((other, after)) => {
                        order
                            .iter()
                            .position(|s| s == key(other))
                            .ok_or("The list changed. Try dropping again.")?
                            + usize::from(after)
                    }
                    None => 0,
                };
                self.assign(id, folder);
                order.insert(index, key(id).into());
                self.order.insert(folder.into(), order);
            }
            Edit::Session { id, title, folder } => {
                if id.is_empty() || id.starts_with("new:") {
                    return Err("Select a saved session.");
                }
                let id = key(id);
                let title = title.trim();
                if folder.is_some_and(|f| f.trim().eq_ignore_ascii_case(DEFAULT)) {
                    return Err("Default already exists. Select it in the folder list.");
                }
                if title.is_empty() {
                    self.titles.remove(id);
                } else if valid(title) {
                    self.titles.insert(id.into(), title.into());
                } else {
                    return Err("Use a single line for the name.");
                }
                if let Some(name) = folder {
                    let name = name.trim();
                    if name.is_empty() {
                        self.assign(id, "");
                    } else {
                        if !valid(name) {
                            return Err("Use a single line for the folder name.");
                        }
                        let name = self
                            .folders
                            .keys()
                            .find(|f| f.eq_ignore_ascii_case(name))
                            .map_or_else(|| name.to_owned(), Clone::clone);
                        self.assign(id, &name);
                    }
                }
            }
            Edit::Folder { old, name } => {
                let name = name.trim();
                if !valid(name) {
                    return Err("Enter a folder name.");
                }
                if name.eq_ignore_ascii_case(DEFAULT) {
                    return Err("Default is the built-in folder. Choose another name.");
                }
                if self
                    .folders
                    .keys()
                    .any(|f| Some(f.as_str()) != old && f.to_lowercase() == name.to_lowercase())
                {
                    return Err("A folder with this name already exists.");
                }
                let mut folded = false;
                if let Some(old) = old {
                    if let Some(slot) = self.folder_order.iter_mut().find(|s| s.as_str() == old) {
                        *slot = name.into();
                    }
                    folded = self.folders.remove(old).ok_or("That folder has changed.")?;
                    if let Some(order) = self.order.remove(old) {
                        self.order.insert(name.into(), order);
                    }
                    for entry in self.members.values_mut().filter(|f| *f == old) {
                        *entry = name.into();
                    }
                }
                self.folders.insert(name.into(), folded);
            }
            Edit::MoveFolder {
                name,
                anchor,
                after,
            } => {
                if name == anchor {
                    return Ok(());
                }
                let mut order = self
                    .ordered_folders()
                    .into_iter()
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                let from = order
                    .iter()
                    .position(|s| s == name)
                    .ok_or("Folder no longer exists.")?;
                let moved = order.remove(from);
                let to = order
                    .iter()
                    .position(|s| s == anchor)
                    .ok_or("Folder no longer exists.")?;
                order.insert(to + usize::from(after), moved);
                self.folder_order = order;
            }
            Edit::Remove(name) => {
                self.folder_order.retain(|s| s != name);
                self.folders.remove(name);
                self.members.retain(|_, f| f != name);
                if let Some(order) = self.order.remove(name) {
                    self.order.entry("".into()).or_default().extend(order);
                }
                self.default_folded = false;
            }
            Edit::Toggle("") => self.default_folded = !self.default_folded,
            Edit::Toggle(name) => {
                let collapsed = self
                    .folders
                    .get_mut(name)
                    .ok_or("That folder has changed.")?;
                *collapsed = !*collapsed;
            }
        }
        Ok(())
    }
    #[cfg(test)]
    fn edit(&mut self, edit: Edit<'_>) -> Result<(), &'static str> {
        self.update(edit, &[])
    }
    fn update(&mut self, edit: Edit<'_>, sessions: &[Value]) -> Result<(), &'static str> {
        let Some(path) = &self.path else {
            if self.unreadable {
                return Err("The local library is unavailable.");
            }
            return self.apply(edit, sessions);
        };
        let parent = path.parent().ok_or("Missing data folder.")?;
        let error = "Couldn’t save the session library. Try again.";
        fs::create_dir_all(parent).map_err(|_| error)?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path.with_extension("lock"))
            .map_err(|_| error)?;
        lock.try_lock().map_err(|_| error)?;
        let mut next = Self::read(path)
            .map_err(|_| "Couldn’t read the library. The file was left untouched.")?;
        next.apply(edit, sessions)?;
        let bytes =
            config::seal(serde_json::to_vec(&next).map_err(|_| error)?).map_err(|_| error)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|_| error)?;
        tmp.write_all(&bytes).map_err(|_| error)?;
        tmp.as_file().sync_all().map_err(|_| error)?;
        tmp.persist(path).map_err(|_| error)?;
        next.path = Some(path.clone());
        *self = next;
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Shared {
    revision: Option<u64>,
    write: Option<u64>,
    cursor: Option<u64>,
    poll: Option<u64>,
}

impl State {
    pub(super) fn place_created(&mut self, id: &str, folder: &str, committed: bool) {
        if !self.library.folders.contains_key(folder) {
            return;
        }
        if committed {
            // The authoritative revision arrives on the next list. Show the
            // acknowledged placement immediately without a second host write.
            self.library.assign(id, folder);
            self.list_version += 1;
        } else if let Err(err) = self.organize(Edit::Place {
            id,
            folder,
            anchor: None,
            create: false,
        }) {
            self.draft().notice = format!("Session started. {err}");
        }
    }
    fn submit_library(&mut self, rev: u64) {
        let body =
            serde_json::json!({"op":"organize","revision":rev,"library":self.library.export()});
        self.shared.write = Some(self.request(body));
    }
    fn subscribe(&mut self) {
        if self.shared.poll.is_none()
            && let Some(cursor) = self.shared.cursor
        {
            self.shared.poll = Some(
                self.request(serde_json::json!({"op":"events","after":cursor,"wait_ms":15000})),
            );
        }
    }
    pub(super) fn synchronize(&mut self, v: &Value) {
        let Some(rev) = v["revision"].as_u64() else {
            return;
        };
        self.shared.cursor = self.shared.cursor.or_else(|| v["cursor"].as_u64());
        self.subscribe();
        if self.shared.write.is_some() || self.shared.revision.is_some_and(|r| r >= rev) {
            return;
        }
        if rev == 0
            && self.local == Some(self.target.0)
            && self.library.export() != v["library"]
            && !self.library.unreadable
        {
            self.shared.revision = Some(0);
            self.submit_library(0);
        } else if self.library.receive(&v["library"]) {
            self.shared.revision = Some(rev);
            self.list_version += 1;
        }
    }
    pub(super) fn shared_reply(&mut self, job: super::Job, result: Option<Value>) {
        if self.target.0 != job.target.0 {
            return;
        }
        if self.shared.write == Some(job.serial) {
            self.shared.write = None;
            if let Some(v) = result {
                self.shared.revision = None;
                self.synchronize(&v);
                if v["status"] == "conflict" {
                    self.draft().notice =
                        "Folders changed on another device. Review the list and try again.".into();
                }
            } else {
                self.shared.revision = None;
                self.draft().notice = "Folder sync unconfirmed. Refreshing the list.".into();
                self.next_list = std::time::Instant::now();
            }
        } else if self.shared.poll == Some(job.serial) {
            self.shared.poll = None;
            let Some(v) = result else {
                self.next_list = std::time::Instant::now() + std::time::Duration::from_secs(1);
                return;
            };
            self.shared.cursor = v["cursor"].as_u64();
            let mut list = v["reset"] == true;
            let mut read = list;
            if let Some(events) = v["events"].as_array() {
                for e in events {
                    list |= matches!(
                        field(e, "kind"),
                        "started" | "finished" | "cleared" | "library" | "inbox" | "seen"
                    );
                    read |= e["id"] == self.target.1 && e["kind"] != "seen";
                }
            }
            if list {
                self.next_list = std::time::Instant::now();
            }
            if read {
                self.next_read = std::time::Instant::now();
            }
            self.subscribe();
        }
    }
    pub fn organize(&mut self, edit: Edit<'_>) -> Result<(), &'static str> {
        let target = match &edit {
            Edit::Session { id, folder, .. } => Some((*id, folder.is_some())),
            Edit::Place { id, .. } => Some((*id, true)),
            _ => None,
        };
        if let Some((id, moving)) = target {
            let Some(row) = self
                .sessions
                .iter()
                .find(|v| v["id"] == id && !id.starts_with("new:"))
            else {
                return Err("That session is no longer listed.");
            };
            if moving && !row["parent"].is_null() {
                return Err("Move the lead session to move its entire branch.");
            }
        }
        if let Some(rev) = self.shared.revision {
            let local = matches!(edit, Edit::Toggle(_));
            if !local && self.shared.write.is_some() {
                return Err("Saving folders. Try again in a moment.");
            }
            self.library.apply(edit, &self.sessions)?;
            if !local {
                self.submit_library(rev);
            }
        } else {
            self.library.update(edit, &self.sessions)?;
        }
        self.list_version += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn folder_order_includes_default_and_survives_renames_and_sync() {
        let mut book = Library::default();
        for name in ["A", "B"] {
            book.edit(Edit::Folder { old: None, name }).unwrap();
        }
        book.edit(Edit::MoveFolder {
            name: "",
            anchor: "A",
            after: false,
        })
        .unwrap();
        book.edit(Edit::MoveFolder {
            name: "A",
            anchor: "B",
            after: true,
        })
        .unwrap();
        book.edit(Edit::Folder {
            old: Some("B"),
            name: "Z",
        })
        .unwrap();
        let mut peer = Library::default();
        assert!(peer.receive(&book.export()));
        assert_eq!(peer.ordered_folders(), vec!["", "Z", "A"]);
        peer.edit(Edit::Remove("Z")).unwrap();
        assert_eq!(peer.ordered_folders(), vec!["", "A"]);
    }
    #[test]
    fn shared_layout_migrates_once_and_conflicts_keep_other_clients_edits() {
        let (mut client, mut rx) = crate::tests::fixture();
        client.local = Some(0);
        client
            .organize(Edit::Session {
                id: "linked:0",
                title: "Custom",
                folder: Some("Home"),
            })
            .unwrap();
        client.organize(Edit::Toggle("Home")).unwrap();
        let empty =
            serde_json::json!({"revision":0,"cursor":4,"library":Library::default().export()});
        client.synchronize(&empty);
        let poll = rx.try_recv().unwrap();
        assert_eq!(poll.body["after"], 4);
        let import = rx.try_recv().unwrap();
        assert_eq!(import.body["revision"], 0);
        assert_eq!(import.body["library"]["folders"]["Home"], false);
        assert_eq!(import.body["library"]["members"]["0"], "Home");
        let saved =
            serde_json::json!({"revision":1,"library":import.body["library"],"status":"saved"});
        client.reply((import, Some(saved.clone())));
        client.synchronize(&empty);
        assert!(client.library.collapsed("Home"));
        assert!(rx.try_recv().is_err());
        client
            .organize(Edit::Session {
                id: "linked:0",
                title: "Edit",
                folder: None,
            })
            .unwrap();
        let job = rx.try_recv().unwrap();
        assert_eq!(job.body["revision"], 1);
        let mut conflict = saved;
        conflict["revision"] = 2.into();
        conflict["status"] = "conflict".into();
        conflict["library"]["titles"]["0"] = "Other client".into();
        client.reply((job, Some(conflict)));
        assert_eq!(client.library.titles["0"], "Other client");
        client.reply((
            poll,
            Some(serde_json::json!({"cursor":8,"events":[{"kind":"library"}]})),
        ));
        assert_eq!(rx.try_recv().unwrap().body["after"], 8);
        assert!(rx.try_recv().is_err());
    }
    #[test]
    fn placing_sessions_persists_anchors_and_preserves_older_default_names() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("test");
        let old = serde_json::json!({"titles":{"b":"Beta"},"members":{"b":"Default"},"folders":{"Default":true}});
        fs::write(
            &path,
            config::seal(serde_json::to_vec(&old).unwrap()).unwrap(),
        )
        .unwrap();
        let mut book = Library::open(path.clone());
        assert_eq!(book.folder("b"), "Default (saved)");
        assert!(book.collapsed("Default (saved)"));
        let items = ["linked:a", "linked:b", "linked:c"].map(|id| serde_json::json!({"id":id}));
        book.update(
            Edit::Place {
                id: "linked:b",
                folder: "",
                anchor: Some(("linked:c", true)),
                create: false,
            },
            &items,
        )
        .unwrap();
        book.edit(Edit::Toggle("")).unwrap();
        let book = Library::open(path);
        let mut roots = [1, 2, 0];
        book.sort(&mut roots, &items);
        assert_eq!(roots, [0, 2, 1]);
        assert!(book.collapsed(""));
        assert!(book.folder("b").is_empty());
        assert_eq!(book.title(&items[1]), "Beta");
    }

    #[test]
    fn labels_survive_restart_reordering_and_folder_removal_without_touching_the_host() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("test");
        let mut book = Library::open(path.clone());
        let mut second = Library::open(path.clone());
        let row = serde_json::json!({"name":"on host","id":"linked:10"});
        book.edit(Edit::Session {
            id: "linked:10",
            title: " Evening sky ",
            folder: Some("Sky"),
        })
        .unwrap();
        second
            .edit(Edit::Folder {
                old: Some("Sky"),
                name: "Studio",
            })
            .unwrap();
        let mut book = Library::open(path.clone());
        assert_eq!(book.title(&row), "Evening sky");
        assert_eq!(book.folder("10"), "Studio");
        assert!(
            book.edit(Edit::Folder {
                old: None,
                name: "STUDIO"
            })
            .is_err()
        );
        assert!(!String::from_utf8_lossy(&fs::read(&path).unwrap()).contains("Evening sky"));
        assert!(
            Library::open(tmp.path().join("other"))
                .folder("10")
                .is_empty()
        );
        book.edit(Edit::Remove("Studio")).unwrap();
        assert_eq!(book.title(&row), "Evening sky");
        assert!(book.folder("linked:10").is_empty());
        book.edit(Edit::Session {
            id: "linked:10",
            title: "",
            folder: None,
        })
        .unwrap();
        assert_eq!(book.title(&row), "on host");
        fs::write(&path, b"bad data").unwrap();
        assert!(
            book.edit(Edit::Folder {
                old: None,
                name: "Test"
            })
            .is_err()
        );
        assert_eq!(fs::read(path).unwrap(), b"bad data");
    }
}
