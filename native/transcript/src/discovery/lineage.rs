//! Reality Marble's launch evidence model. Never infer an owner from shared
//! folders, nearby timestamps, or an ID mentioned in conversation.
use super::*;
use sources::millis;

#[cfg(test)]
mod tests;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Owner {
    pub root: String,
    pub side: Option<String>,
}

struct Call {
    start: i64,
    spawn: bool,
    codex: bool,
    background: bool,
}

#[derive(Clone)]
enum Proof {
    Notice {
        agent: &'static str,
        id: String,
        cwd: Option<String>,
        start: i64,
        end: i64,
    },
    Job {
        path: PathBuf,
        start: i64,
        resolved: std::cell::OnceCell<String>,
    },
    Launch {
        pid: u32,
        start: i64,
        end: i64,
    },
}

struct Registration {
    pid: u32,
    millis: i64,
    sid: String,
    cwd: String,
}

fn registration(v: &Value) -> Option<Registration> {
    let sid = v["sessionId"].as_str()?;
    if !history::valid(sid) {
        return None;
    }
    let ticks = v["procStart"].as_str()?.parse::<i64>().ok()?;
    Some(Registration {
        pid: v["pid"].as_u64()?.try_into().ok()?,
        millis: ticks.checked_div(10000)?.checked_sub(11_644_473_600_000)?,
        sid: sid.into(),
        cwd: v["cwd"].as_str()?.into(),
    })
}

fn thread_start(line: &str) -> Option<String> {
    let raw = &line[line.find('{')?..];
    if let Ok(value) = serde_json::from_str::<Value>(raw) {
        return (value["method"] == "thread/started")
            .then(|| {
                value["params"]["thread"]["id"]
                    .as_str()
                    .filter(|s| history::valid(s))
                    .map(str::to_owned)
            })
            .flatten();
    }
    // Drivers sometimes prefix a line or truncate the JSON after the ID.
    let prefix: String = raw
        .chars()
        .take(200)
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let sid = prefix
        .strip_prefix(r#"{"method":"thread/started","params":{"thread":{"id":""#)?
        .split_once("\",")?
        .0;
    history::valid(sid).then(|| sid.to_owned())
}

fn output(receipt: &Value, owner: &Owner) -> Option<PathBuf> {
    let job = receipt["backgroundTaskId"].as_str()?;
    if job.is_empty()
        || job.len() > 128
        || !job
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return None;
    }
    let path = Path::new(receipt["backgroundOutputPath"].as_str()?);
    let base = env::temp_dir().join("claude");
    let bucket = path.strip_prefix(&base).ok()?.iter().next()?.to_str()?;
    if bucket.len() != 16 || !bucket.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let expected = base
        .join(bucket)
        .join(&owner.root)
        .join("tasks")
        .join(format!("{job}.output"));
    (history::valid(&owner.root) && expected == path).then_some(expected)
}

fn finished_job(path: &Path) -> Option<String> {
    if !path.ancestors().skip(1).all(|p| history::regular(p, true))
        || !history::regular(path, false)
    {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(65537)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > 65536 {
        return None;
    }
    let body = std::str::from_utf8(bytes.strip_suffix(b"\n")?).ok()?;
    body.lines()
        .next_back()?
        .strip_prefix("[exited with code ")?
        .trim_end_matches('\r')
        .strip_suffix(']')?
        .parse::<i64>()
        .ok()?;
    let mut ids = body
        .lines()
        .filter_map(|l| l.trim().strip_prefix("session id: "))
        .filter(|s| history::valid(s));
    let first = ids.next()?;
    ids.all(|s| s == first).then(|| first.to_owned())
}

#[derive(Default)]
pub(super) struct Evidence {
    pending: HashMap<String, Call>,
    proof: Vec<Proof>,
    records: Vec<Registration>,
}

impl Evidence {
    pub fn observe(&mut self, owner: &Owner, event: &Value) {
        let Some(at) = millis(&event["timestamp"]) else {
            return;
        };
        let Some(parts) = event["message"]["content"].as_array() else {
            return;
        };
        for part in parts {
            if event["type"] == "assistant"
                && part["type"] == "tool_use"
                && matches!(part["name"].as_str(), Some("Bash" | "PowerShell"))
            {
                let Some(call) = part["id"].as_str() else {
                    continue;
                };
                let command = part["input"]["command"]
                    .as_str()
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let background = part["input"]["run_in_background"] == true;
                let codex = command.contains("thread/start") || command.contains("codex exec");
                let spawn = command.split_ascii_whitespace().any(|w| {
                    matches!(
                        w.trim_matches(['"', '\'', '(', ')', ';'])
                            .rsplit(['/', '\\'])
                            .next(),
                        Some("spawnterm.py" | "claude" | "claude.exe")
                    )
                });
                if background
                    || codex
                    || spawn
                    || ["unittest", ".hire(", "sessions/", "sessions\\"]
                        .iter()
                        .any(|s| command.contains(s))
                {
                    self.pending.insert(
                        call.into(),
                        Call {
                            start: at,
                            background,
                            codex,
                            spawn,
                        },
                    );
                }
                continue;
            }
            if event["type"] != "user" || part["type"] != "tool_result" {
                continue;
            }
            let Some(call) = part["tool_use_id"]
                .as_str()
                .and_then(|s| self.pending.remove(s))
            else {
                continue;
            };
            if part["is_error"] == true || at < call.start {
                continue;
            }
            if call.background
                && let Some(path) = output(&event["toolUseResult"], owner)
            {
                self.proof.push(Proof::Job {
                    path,
                    start: call.start,
                    resolved: Default::default(),
                })
            }
            if let Some(s) = part["content"].as_str() {
                self.parse(&call, at, s)
            }
            if let Some(blocks) = part["content"].as_array() {
                for text in blocks.iter().filter_map(|b| b["text"].as_str()) {
                    self.parse(&call, at, text)
                }
            }
        }
    }

    fn parse(&mut self, call: &Call, end: i64, text: &str) {
        let start = call.start;
        for line in text.lines().map(str::trim) {
            if call.codex
                && line.contains("thread/started")
                && let Some(id) = thread_start(line)
            {
                self.proof.push(Proof::Notice {
                    agent: "codex",
                    id,
                    cwd: None,
                    start,
                    end,
                });
            } else if let Some((key, dir)) = line
                .strip_prefix("created ")
                .and_then(|s| s.split_once(" in "))
                && let Some((agent, id)) = key.split_once(':')
                && history::valid(id)
                && !dir.is_empty()
            {
                let agent = match agent {
                    "codex" => "codex",
                    "claude" => "claude",
                    _ => continue,
                };
                self.proof.push(Proof::Notice {
                    agent,
                    id: id.into(),
                    cwd: Some(dir.into()),
                    start,
                    end,
                })
            } else if line.starts_with('{')
                && line.contains("procStart")
                && let Ok(value) = serde_json::from_str::<Value>(line)
                && let Some(r) = registration(&value)
            {
                if call.spawn {
                    self.proof.push(Proof::Launch {
                        pid: r.pid,
                        start,
                        end,
                    });
                }
                self.records.push(r)
            } else if call.spawn {
                let path = line.replace('\\', "/");
                let raw = path
                    .split_once(".claude/sessions/")
                    .and_then(|(_, s)| s.split_once(".json"))
                    .map_or(line, |(pid, _)| pid);
                if let Ok(pid) = raw.parse() {
                    self.proof.push(Proof::Launch { pid, start, end });
                }
            }
        }
    }
}

type Target = (&'static str, String);
pub(super) struct Claims {
    records: Vec<Registration>,
    links: HashMap<Target, Vec<(Owner, Check)>>,
}

enum Check {
    Created {
        cwd: Option<String>,
        start: i64,
        end: i64,
    },
    Registered(String),
    Exec(i64),
}

impl Claims {
    pub fn new(profile: &Path) -> Self {
        let mut records = Vec::new();
        let root = profile.join(".claude/sessions");
        if history::regular(&root, true) {
            for file in fs::read_dir(root).into_iter().flatten().flatten() {
                let path = file.path();
                if path.extension().is_some_and(|e| e == "json")
                    && history::regular(&path, false)
                    && let Ok(file) = File::open(&path)
                    && let Ok(value) = serde_json::from_reader::<_, Value>(file.take(65536))
                    && let Some(r) = registration(&value)
                    && path
                        .file_stem()
                        .and_then(|s| s.to_str()?.parse::<u32>().ok())
                        == Some(r.pid)
                {
                    records.push(r)
                }
            }
        }
        Self {
            records,
            links: HashMap::new(),
        }
    }
    pub fn add(&mut self, owner: &Owner, e: &Evidence) {
        for proof in &e.proof {
            match proof {
                Proof::Notice {
                    agent,
                    id,
                    cwd,
                    start,
                    end,
                } => self.links.entry((agent, id.clone())).or_default().push((
                    owner.clone(),
                    Check::Created {
                        cwd: cwd.clone(),
                        start: *start,
                        end: *end,
                    },
                )),
                Proof::Job {
                    path,
                    start,
                    resolved,
                } => {
                    // Claude cleans up completed tasks. Retain only the
                    // validated session ID while this source stream exists.
                    if resolved.get().is_none()
                        && let Some(id) = finished_job(path)
                    {
                        let _ = resolved.set(id);
                    }
                    if let Some(id) = resolved.get() {
                        self.links
                            .entry(("codex", id.clone()))
                            .or_default()
                            .push((owner.clone(), Check::Exec(*start)));
                    }
                }
                Proof::Launch { pid, start, end } => {
                    for r in self.records.iter().chain(&e.records) {
                        if r.pid == *pid && *start <= r.millis && r.millis <= *end {
                            self.links
                                .entry(("claude", r.sid.clone()))
                                .or_default()
                                .push((owner.clone(), Check::Registered(r.cwd.clone())));
                        }
                    }
                }
            }
        }
    }

    fn owner(&self, item: &Entry) -> Option<&Owner> {
        let dir = item.lead.cwd.to_str()?.replace('/', "\\");
        let matches = |d: &str| {
            d.trim_start_matches(r"\\?\")
                .replace('/', "\\")
                .eq_ignore_ascii_case(&dir)
        };
        let agent = match item.lead.agent.as_str() {
            "claude" => "claude",
            "codex" => "codex",
            _ => return None,
        };
        let mut claims = self
            .links
            .get(&(agent, item.lead.sid.clone()))?
            .iter()
            .filter(|(_, check)| match check {
                Check::Registered(cwd) => matches(cwd),
                Check::Created { cwd, start, end } => {
                    item.started.is_some_and(|t| *start <= t && t <= *end)
                        && cwd.as_deref().is_none_or(matches)
                }
                Check::Exec(start) => {
                    item.exec
                        && item
                            .started
                            .is_some_and(|t| t >= *start && t.abs_diff(*start) <= 30_000)
                }
            })
            .map(|(owner, _)| owner);
        let first = claims.next()?;
        claims.all(|owner| owner == first).then_some(first)
    }
}

pub(super) fn attach(known: &[Lead], entries: &[Entry], claims: &Claims, rows: &mut [Value]) {
    let ids: HashSet<_> = rows.iter().filter_map(|r| r["id"].as_str()).collect();
    let mut parents: HashMap<String, String> = rows
        .iter()
        .filter_map(|r| Some((r["id"].as_str()?.into(), r["parent"].as_str()?.into())))
        .collect();
    for e in entries {
        let id = desktop_id(&e.lead);
        if !ids.contains(id.as_str()) || parents.contains_key(&id) {
            continue;
        }
        let Some(owner) = claims.owner(e) else {
            continue;
        };
        let mut roots = known
            .iter()
            .filter(|l| l.agent == "claude" && l.sid == owner.root);
        let Some(root) = roots.next() else { continue };
        if roots.next().is_some() {
            continue;
        }
        let parent = owner.side.as_ref().map_or_else(
            || desktop_id(root),
            |sid| format!("child:{}:{sid}", root.tid),
        );
        if ids.contains(parent.as_str()) {
            parents.insert(id, parent);
        }
    }
    for row in rows {
        if row["external"] != true || row["parent"].is_string() {
            continue;
        }
        let Some(id) = row["id"].as_str() else {
            continue;
        };
        let Some(parent) = parents.get(id) else {
            continue;
        };
        let mut seen = HashSet::from([id]);
        let mut next = Some(parent);
        while let Some(p) = next {
            if !seen.insert(p) {
                break;
            }
            next = parents.get(p)
        }
        if next.is_none() {
            row["parent"] = parent.clone().into();
            row["state"] = "Subagent".into();
        }
    }
}
