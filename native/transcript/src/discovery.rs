//! Desktop session inventory. Enumerate only provider-owned records. A peer
//! addresses an entry already advertised by the host, never a path or raw CLI ID.
use super::*;
use sha2::{Digest, Sha256};
use std::{
    sync::{Mutex, RwLock},
    time::SystemTime,
};

mod changes;
pub use changes::{Source, Sources};
mod lineage;
mod sources;
pub use sources::millis as timestamp_ms;
#[cfg(test)]
mod tests;

pub const PREFIX: &str = "external-";

/// A cleared session keeps its desktop ID even when the provider assigns a
/// different one. Do not advertise the old transcript as another new chat.
#[derive(Default)]
pub struct Continuations {
    pub archived: HashSet<(String, String)>,
    pub external: HashMap<String, Option<String>>,
}

#[derive(Default)]
pub struct Inventory {
    profile: Option<PathBuf>,
    scan: Mutex<sources::Scanner>,
    visible: RwLock<HashMap<String, Entry>>,
}

#[derive(Clone)]
struct Entry {
    lead: Lead,
    name: String,
    path: PathBuf,
    modified: SystemTime,
    started: Option<i64>,
    exec: bool,
    child: bool,
}

impl Entry {
    fn new(agent: &str, sid: &str, cwd: PathBuf, path: &Path, name: &str) -> Option<Self> {
        let key = format!("{:x}", Sha256::digest(format!("{agent}:{sid}")));
        let mut name = label(name.trim());
        if name.is_empty() {
            let folder = cwd
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("Session");
            name = format!("{folder} · {}", sid.get(..6)?);
        }
        Some(Self {
            lead: Lead {
                tid: format!("local-{PREFIX}{}", &key[..32]),
                agent: agent.into(),
                sid: sid.into(),
                cwd,
            },
            name,
            path: path.to_owned(),
            modified: path.metadata().ok()?.modified().ok()?,
            started: None,
            exec: false,
            child: false,
        })
    }
    fn current(&self) -> bool {
        if !history::regular(&self.path, false)
            || !self
                .path
                .ancestors()
                .skip(1)
                .all(|p| history::regular(p, true))
        {
            return false;
        }
        let l = &self.lead;
        match l.agent.as_str() {
            "codex" => history::metadata(&self.path, &l.sid).as_ref() == Some(&l.cwd),
            "claude" => {
                record::resolve("claude", &l.sid, &l.cwd, &record::CodexFiles::new()).as_ref()
                    == Some(&self.path)
            }
            "koji" => koji::metadata(&self.path).is_ok_and(|(cwd, _)| cwd == l.cwd),
            _ => false,
        }
    }
}

fn desktop_id(lead: &Lead) -> String {
    lead.tid
        .strip_prefix("local-")
        .map(str::to_owned)
        .unwrap_or_else(|| format!("linked:{}", lead.tid))
}

impl Source {
    pub(super) fn child(lead: &Lead, child: &Child) -> Self {
        Self::branch(lead, child)
    }
}
impl Inventory {
    pub fn local() -> Self {
        env::var_os("USERPROFILE")
            .map(|p| Self::for_profile(p.into()))
            .unwrap_or_default()
    }
    pub fn for_profile(profile: PathBuf) -> Self {
        Self {
            profile: Some(profile),
            ..Default::default()
        }
    }

    /// Build a snapshot off the I/O loop. Neither chat reads nor live
    /// submission take the scanner mutex, even on a cold inventory.
    pub fn append(&self, known: Vec<Lead>, rows: &mut Vec<Value>) -> Result<()> {
        self.tracked(known, rows).map(|_| ())
    }
    pub fn tracked(&self, known: Vec<Lead>, rows: &mut Vec<Value>) -> Result<Sources> {
        self.current(known, rows, Continuations::default())
    }
    pub fn current(
        &self,
        mut known: Vec<Lead>,
        rows: &mut Vec<Value>,
        saved: Continuations,
    ) -> Result<Sources> {
        let Some(profile) = &self.profile else {
            super::append(known, rows, true)?;
            return Ok(Sources::new());
        };
        let mut scan = self.scan.lock().unwrap();
        let (mut entries, evidence) = scan.refresh(profile);
        let mut bound: HashSet<_> = known
            .iter()
            .map(|l| (l.agent.clone(), l.sid.clone()))
            .collect();
        let mut visible = HashMap::new();
        bound.extend(saved.archived);
        // Reserve new IDs first. Discovery order is by file modification time,
        // so the continuation can be encountered before its original entry.
        for entry in &entries {
            if let Some(Some(sid)) = saved.external.get(&desktop_id(&entry.lead)) {
                bound.insert((entry.lead.agent.clone(), sid.clone()));
            }
        }
        entries.sort_by_key(|e| std::cmp::Reverse(e.modified));
        for e in &entries {
            let mut lead = e.lead.clone();
            let id = desktop_id(&lead);
            if let Some(sid) = saved.external.get(&id) {
                lead.sid = sid.clone().unwrap_or_default();
            } else if !bound.insert((lead.agent.clone(), lead.sid.clone())) {
                continue;
            }
            let state = if !lead.sid.is_empty() && history::occupied(&lead.agent, &lead.sid) {
                "External"
            } else {
                "Saved"
            };
            rows.push(
                json!({"id":id,"name":e.name,"agent":lead.agent,"external":true,"state":state}),
            );
            if lead.agent == "koji" && e.path.starts_with(koji::basalt_root(profile)) {
                rows.last_mut().unwrap()["model"] = "qwen4".into();
            }
            visible.insert(id, e.clone());
            if !lead.sid.is_empty() {
                known.push(lead);
            }
        }
        let mut sources = Sources::new();
        let files: HashMap<_, _> = entries
            .iter()
            .map(|e| ((&e.lead.agent, &e.lead.sid), &e.path))
            .collect();
        for lead in &known {
            if let Some(path) = files.get(&(&lead.agent, &lead.sid)) {
                sources.insert(desktop_id(lead), Source::lead(lead, path));
            }
        }
        super::append_from(&known, rows, true, profile, Some(&mut sources))?;
        lineage::attach(&known, &entries, &evidence, rows);
        for row in rows {
            if let Some(e) = row["id"].as_str().and_then(|id| visible.get_mut(id)) {
                e.child = row["parent"].is_string();
            }
        }
        *self.visible.write().unwrap() = visible;
        Ok(sources)
    }
    pub fn lookup(&self, id: &str) -> Option<Lead> {
        self.visible.read().unwrap().get(id).map(|e| e.lead.clone())
    }
    /// A CLI launched by another agent can have a regular external ID.
    /// Use the same parent resolution as the latest inventory snapshot.
    pub fn is_external_lead(&self, id: &str) -> bool {
        self.visible
            .read()
            .unwrap()
            .get(id)
            .is_some_and(|e| !e.child)
    }
    pub fn resume(&self, id: &str) -> Result<(Lead, String)> {
        let entry = self
            .visible
            .read()
            .unwrap()
            .get(id)
            .cloned()
            .context("Refresh the session list")?;
        ensure!(
            !entry.child && entry.current(),
            "Session changed. Refresh the list."
        );
        Ok((entry.lead, entry.name))
    }
}
