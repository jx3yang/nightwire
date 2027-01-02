use super::*;
use lineage::{Evidence, Owner};

#[derive(Default)]
pub(super) struct Scanner {
    claude: HashMap<PathBuf, Stream>,
    checkpoints: HashMap<PathBuf, (u64, SystemTime, Entry)>,
}

pub fn millis(value: &Value) -> Option<i64> {
    let stamp = time::OffsetDateTime::parse(
        value.as_str()?,
        &time::format_description::well_known::Rfc3339,
    )
    .ok()?;
    (stamp.unix_timestamp_nanos() / 1_000_000).try_into().ok()
}

fn regular(path: &Path) -> bool {
    history::regular(path, false) && path.ancestors().skip(1).all(|p| history::regular(p, true))
}

// Prefer the live index. Archived, delegated and missing rollouts must never
// become extra top-level chats. Check each candidate's own provider header.
fn indexed(root: &Path) -> Result<Vec<(PathBuf, String, String)>> {
    let file = root.join("state_5.sqlite");
    ensure!(regular(&file));
    let db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(std::time::Duration::from_millis(150))?;
    let columns = db.prepare("SELECT * FROM threads LIMIT 0")?;
    let present = |s: &str| columns.column_index(s).is_ok();
    let mut titles = vec![];
    for col in ["name", "title", "first_user_message"] {
        if present(col) {
            titles.push(format!("nullif(substr(t.{col},1,160),'')"))
        }
    }
    titles.push("''".into());
    let name = if titles.len() == 1 {
        "''".to_string()
    } else {
        format!("coalesce({})", titles.join(","))
    };
    let mut sql = format!("SELECT t.rollout_path,t.id,{name} FROM threads t WHERE t.archived=0");
    if present("source") {
        sql.push_str(" AND coalesce(t.source,'') NOT LIKE '{%'");
    }
    if present("attached_thread_parent_id") {
        sql.push_str(" AND t.attached_thread_parent_id IS NULL");
    }
    if db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='thread_spawn_edges')",[],|r|r.get::<_,bool>(0))? {
        sql.push_str(
            " AND NOT EXISTS(SELECT 1 FROM thread_spawn_edges e WHERE e.child_thread_id=t.id)",
        );
    }
    let mut q = db.prepare(&sql)?;
    let rows = q.query_map([], |r| {
        let raw: String = r.get(0)?;
        Ok((
            PathBuf::from(raw.strip_prefix(r"\\?\").unwrap_or(&raw)),
            r.get(1)?,
            r.get(2)?,
        ))
    })?;
    Ok(rows.flatten().collect())
}
fn codex(root: &Path) -> Vec<Entry> {
    let paths = indexed(root).unwrap_or_else(|_| {
        history::files_in(root)
            .unwrap_or_default()
            .into_iter()
            .map(|(_, sid, path)| (path, sid, String::new()))
            .collect()
    });
    let sessions = root.join("sessions");
    let mut entries = Vec::new();
    for (path, sid, title) in paths {
        if !history::valid(&sid)
            || !path.starts_with(&sessions)
            || path
                .components()
                .any(|p| p == std::path::Component::ParentDir)
            || !regular(&path)
        {
            continue;
        }
        let Some((cwd, header)) = history::header(&path, &sid) else {
            continue;
        };
        let Some(mut entry) = Entry::new("codex", &sid, cwd, &path, &title) else {
            continue;
        };
        entry.started =
            millis(&header["payload"]["timestamp"]).or_else(|| millis(&header["timestamp"]));
        entry.exec = header["payload"]["source"] == "exec";
        if title.is_empty()
            && let Some(text) = first_message(&path, &sid)
        {
            entry.name = label(text.trim());
        }
        entries.push(entry);
    }
    entries
}

pub(super) fn first_message(path: &Path, sid: &str) -> Option<String> {
    let reader = BufReader::new(File::open(path).ok()?.take(1024 * 1024));
    for line in reader.lines().take(64).map_while(Result::ok) {
        if let Ok(v) = serde_json::from_str(&line)
            && let Some((true, text)) = record::visible_message("codex", sid, None, &v)
            && !text.is_empty()
        {
            return Some(text);
        }
    }
    None
}

fn paths(root: &Path, ext: &str) -> Vec<(String, PathBuf)> {
    let mut out = vec![];
    if !history::regular(root, true) {
        return out;
    }
    for dir in fs::read_dir(root).into_iter().flatten().flatten() {
        if !history::regular(&dir.path(), true) {
            continue;
        }
        for file in fs::read_dir(dir.path()).into_iter().flatten().flatten() {
            let path = file.path();
            if path.extension().is_some_and(|e| e == ext)
                && regular(&path)
                && let Some(id) = path.file_stem().and_then(|s| s.to_str())
            {
                out.push((id.into(), path))
            }
        }
    }
    out
}

#[derive(Default)]
struct Stream {
    identity: Option<(SystemTime, SystemTime, u64)>,
    offset: u64,
    owner: Option<Owner>,
    title: String,
    started: Option<i64>,
    evidence: Evidence,
}

impl Stream {
    fn update(&mut self, path: &Path, owner: Owner) -> Result<()> {
        let mut file = File::open(path)?;
        let meta = file.metadata()?;
        let stamp = (meta.created()?, meta.modified()?, meta.len());
        if self.identity == Some(stamp) && self.owner.as_ref() == Some(&owner) {
            return Ok(());
        }
        if self.owner.as_ref() != Some(&owner)
            || self
                .identity
                .is_some_and(|s| s.0 != stamp.0 || s.2 >= stamp.2)
        {
            *self = Self::default();
        }
        self.owner = Some(owner.clone());
        file.seek(SeekFrom::Start(self.offset))?;
        let mut lines = BufReader::with_capacity(64 * 1024, file.take(stamp.2 - self.offset));
        let mut line = Vec::new();
        loop {
            line.clear();
            // Skip huge encoded attachments without retaining their bytes.
            let n = lines
                .by_ref()
                .take(1024 * 1024)
                .read_until(b'\n', &mut line)?;
            if n == 0 {
                break;
            }
            if line.last() != Some(&b'\n') {
                if n == 1024 * 1024 {
                    let rest = lines.skip_until(b'\n')?;
                    if rest != 0 && self.offset + ((n + rest) as u64) < stamp.2 {
                        self.offset += (n + rest) as u64;
                        continue;
                    }
                }
                // Only consume complete records. A later append finishes the line.
                break;
            }
            self.offset += n as u64;
            if self.started.is_some()
                && !self.title.is_empty()
                && memchr::memmem::find(&line, b"\"tool_").is_none()
                && memchr::memmem::find(&line, b"\"custom-title\"").is_none()
            {
                continue;
            }
            let Ok(row) = serde_json::from_slice::<Value>(&line) else {
                continue;
            };
            if row["sessionId"] != owner.root {
                continue;
            }
            if owner.side.is_none()
                && row["type"] == "custom-title"
                && let Some(name) = row["customTitle"].as_str()
            {
                self.title = label(name);
                continue;
            }
            if row["isSidechain"] != owner.side.is_some()
                || owner.side.as_ref().is_some_and(|s| row["agentId"] != *s)
            {
                continue;
            }
            if self.started.is_none() {
                self.started = millis(&row["timestamp"]);
            }
            if self.title.is_empty()
                && let Some((true, text)) =
                    record::visible_message("claude", &owner.root, owner.side.as_deref(), &row)
            {
                self.title = label(text.trim())
            }
            self.evidence.observe(&owner, &row);
        }
        self.identity = Some(stamp);
        Ok(())
    }
}

impl Scanner {
    pub(super) fn refresh(&mut self, profile: &Path) -> (Vec<Entry>, lineage::Claims) {
        let mut entries = codex(&profile.join(".codex"));
        let mut evidence = lineage::Claims::new(profile);
        let mut seen = HashSet::new();
        let projects = profile.join(".claude/projects");
        let files = paths(&projects, "jsonl");
        let mut ids = HashSet::new();
        let ambiguous: HashSet<_> = files
            .iter()
            .filter_map(|(id, _)| (!ids.insert(id)).then_some(id.clone()))
            .collect();
        for (id, path) in files {
            if !history::valid(&id) || ambiguous.contains(&id) {
                continue;
            }
            let Some(cwd) = record::claude_workspace(&path, &id) else {
                continue;
            };
            let owner = Owner {
                root: id.clone(),
                side: None,
            };
            let stream = self.claude.entry(path.clone()).or_default();
            if stream.update(&path, owner.clone()).is_err() {
                continue;
            }
            let Some(mut item) = Entry::new("claude", &id, cwd, &path, &stream.title) else {
                continue;
            };
            item.started = stream.started;
            evidence.add(&owner, &stream.evidence);
            entries.push(item);
            seen.insert(path);
            for child in claude_children_in(&projects, &id).unwrap_or_default() {
                let stream = self.claude.entry(child.path.clone()).or_default();
                let owner = Owner {
                    root: id.clone(),
                    side: Some(child.sid),
                };
                if stream.update(&child.path, owner.clone()).is_ok() {
                    evidence.add(&owner, &stream.evidence);
                    seen.insert(child.path);
                }
            }
        }
        self.claude.retain(|path, _| seen.contains(path));
        evidence.match_piped(&entries);
        let mut checkpoints = HashMap::new();
        for (id, path) in paths(&koji::root(profile), "json")
            .into_iter()
            .chain(paths(&koji::basalt_root(profile), "json"))
        {
            if !koji::valid(&id) {
                continue;
            }
            let Ok(meta) = path.metadata() else { continue };
            let Ok(stamp) = meta.modified() else { continue };
            let item = if let Some((len, old, e)) = self.checkpoints.remove(&path)
                && old == stamp
                && len == meta.len()
            {
                e
            } else if let Ok((cwd, title)) = koji::describe(&path)
                && let Some(e) = Entry::new("koji", &id, cwd, &path, &title)
            {
                e
            } else {
                continue;
            };
            checkpoints.insert(path, (meta.len(), stamp, item.clone()));
            entries.push(item);
        }
        self.checkpoints = checkpoints;
        (entries, evidence)
    }
}
