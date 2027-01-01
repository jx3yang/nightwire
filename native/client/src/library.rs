//! Desktop labels are scoped to a paired endpoint and a stable session id.
//! Renaming a chat never writes to the CLI or the Discord thread.
use super::{State, Value, config, field};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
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
    Remove(&'a str),
    Toggle(&'a str),
}

fn key(id: &str) -> &str {
    id.strip_prefix("linked:").unwrap_or(id)
}

fn valid(text: &str) -> bool {
    !text.trim().is_empty() && !text.chars().any(char::is_control)
}

impl Library {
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
        Ok(serde_json::from_slice(&config::unseal(fs::read(path)?)?)?)
    }
    pub fn title<'a>(&'a self, row: &'a Value) -> &'a str {
        self.titles
            .get(key(field(row, "id")))
            .map_or_else(|| field(row, "name"), String::as_str)
    }
    pub fn folder(&self, id: &str) -> &str {
        self.members.get(key(id)).map_or("", String::as_str)
    }
    fn apply(&mut self, edit: Edit<'_>) -> Result<(), &'static str> {
        match edit {
            Edit::Session { id, title, folder } => {
                if id.is_empty() || id.starts_with("new:") {
                    return Err("Select a saved session.");
                }
                let id = key(id);
                let title = title.trim();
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
                        self.members.remove(id);
                    } else {
                        if !valid(name) {
                            return Err("Use a single line for the folder name.");
                        }
                        let name = self
                            .folders
                            .keys()
                            .find(|f| f.eq_ignore_ascii_case(name))
                            .map_or_else(|| name.to_owned(), Clone::clone);
                        self.folders.insert(name.clone(), false);
                        self.members.insert(id.into(), name);
                    }
                }
            }
            Edit::Folder { old, name } => {
                let name = name.trim();
                if !valid(name) {
                    return Err("Enter a folder name.");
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
                    folded = self.folders.remove(old).ok_or("That folder has changed.")?;
                    for entry in self.members.values_mut().filter(|f| *f == old) {
                        *entry = name.into();
                    }
                }
                self.folders.insert(name.into(), folded);
            }
            Edit::Remove(name) => {
                self.folders.remove(name);
                self.members.retain(|_, f| f != name);
            }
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
    fn edit(&mut self, edit: Edit<'_>) -> Result<(), &'static str> {
        let Some(path) = &self.path else {
            if self.unreadable {
                return Err("The local library is unavailable.");
            }
            return self.apply(edit);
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
        next.apply(edit)?;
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

impl State {
    pub fn organize(&mut self, edit: Edit<'_>) -> Result<(), &'static str> {
        if let Edit::Session { id, folder, .. } = &edit {
            let Some(row) = self.sessions.iter().find(|v| v["id"] == *id) else {
                return Err("That session is no longer listed.");
            };
            if folder.is_some() && !row["parent"].is_null() {
                return Err("Move the lead session to move its entire branch.");
            }
        }
        self.library.edit(edit)?;
        self.list_version += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
