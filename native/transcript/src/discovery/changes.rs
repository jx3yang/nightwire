//! Incremental public chat activity for the desktop index. No paths or
//! transcript data cross the wire. Tool calls alone never set unread.
use super::*;

pub type Sources = HashMap<String, Source>;
pub struct Source {
    path: PathBuf,
    agent: String,
    sid: String,
    side: Option<String>,
}
#[derive(Default)]
pub struct Change {
    pub position: u64,
    pub modified: i64,
    pub activity: i64,
    pub reply: i64,
}
impl Source {
    pub(super) fn lead(lead: &Lead, path: &Path) -> Self {
        Self {
            path: path.into(),
            agent: lead.agent.clone(),
            sid: lead.sid.clone(),
            side: None,
        }
    }
    pub(in crate::discovery) fn branch(lead: &Lead, child: &Child) -> Self {
        let mut source = Self::lead(lead, &child.path);
        if lead.agent == "claude" {
            source.side = Some(child.sid.clone())
        } else {
            source.sid = child.sid.clone()
        }
        source
    }
    pub fn changes(&self, previous: Option<(u64, i64)>, since: i64) -> Result<Option<Change>> {
        let meta = self.path.metadata()?;
        let modified = meta
            .modified()?
            .duration_since(SystemTime::UNIX_EPOCH)?
            .as_millis() as i64;
        let end = meta.len();
        if previous
            .is_some_and(|(pos, stamp)| stamp == modified && (self.agent == "koji" || pos == end))
        {
            return Ok(None);
        }
        ensure!(
            self.path
                .ancestors()
                .enumerate()
                .all(|(i, p)| history::regular(p, i != 0))
        );
        let baseline = previous.is_none() && modified <= since;
        let mut out = Change {
            modified,
            ..Default::default()
        };
        if self.agent == "koji" {
            let (_, value) = koji::checkpoint(&self.path)?;
            for row in value["history"].as_array().context("history")? {
                if let Some((role, _)) = koji::visible(row) {
                    out.position += 1;
                    if out.position > previous.unwrap_or_default().0 {
                        out.activity = modified;
                        if role == "Koji" && !baseline {
                            out.reply = modified;
                        }
                    }
                }
            }
            return Ok(Some(out));
        }
        if baseline {
            out.activity = modified;
            out.position = end;
            return Ok(Some(out));
        }
        let from = previous.map_or(0, |p| p.0);
        let start = if from > end { 0 } else { from }.max(end.saturating_sub(4 * 1024 * 1024));
        let mut f = File::open(&self.path)?;
        f.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        f.take(end - start).read_to_end(&mut bytes)?;
        out.position = start;
        for line in bytes.split_inclusive(|&b| b == b'\n') {
            if !line.ends_with(b"\n") {
                break;
            }
            out.position += line.len() as u64;
            let Ok(v) = serde_json::from_slice::<Value>(line) else {
                continue;
            };
            let user = if let Some((user, text)) =
                record::visible_message(&self.agent, &self.sid, self.side.as_deref(), &v)
            {
                if text.is_empty() {
                    if !user {
                        continue;
                    }
                    let mut row = json!({});
                    pictures::annotate(&mut row, pictures::content(&v), None);
                    if row.get("pictures").is_none() {
                        continue;
                    }
                }
                user
            } else if self.agent == "codex" && pictures::generated(&v, &self.sid).is_some() {
                false
            } else {
                continue;
            };
            let at = sources::millis(&v["timestamp"]).unwrap_or(modified);
            out.activity = out.activity.max(at);
            if !user {
                out.reply = out.reply.max(at);
            }
        }
        Ok(Some(out))
    }
}

#[test]
fn claude_tool_calls_do_not_mark_the_chat_unread() {
    let dir = tempfile::tempdir().unwrap();
    let source = Source {
        path: dir.path().join("test.jsonl"),
        agent: "claude".into(),
        sid: "test".into(),
        side: None,
    };
    let line = |content: Value| {
        format!(
            "{}\n",
            json!({
                "type":"assistant","sessionId":"test","isSidechain":false,
                "message":{"role":"assistant","content":content}
            })
        )
    };
    let tool = line(json!([{"type":"tool_use","name":"Read"}]));
    fs::write(&source.path, &tool).unwrap();
    let initial = source.changes(None, 0).unwrap().unwrap();
    assert_eq!((initial.activity, initial.reply), (0, 0));
    fs::write(
        &source.path,
        tool + &line(json!([{"type":"text","text":"All done"}])),
    )
    .unwrap();
    assert!(
        source
            .changes(Some((initial.position, initial.modified)), 0)
            .unwrap()
            .unwrap()
            .reply
            > 0
    );
}

#[test]
fn only_complete_visible_replies_count() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.jsonl");
    let source = Source {
        path: path.clone(),
        agent: "codex".into(),
        sid: "test".into(),
        side: None,
    };
    let reply = r#"{"type":"event_msg","payload":{"type":"agent_message","message":"ok"}}"#;
    fs::write(&path, format!("{reply}\n")).unwrap();
    let initial = source.changes(None, i64::MAX).unwrap().unwrap();
    assert_eq!(initial.reply, 0);
    fs::write(&path, format!("{reply}\n{{\"type\":\"tool\"}}\n{reply}")).unwrap();
    let second = source
        .changes(Some((initial.position, initial.modified)), 0)
        .unwrap()
        .unwrap();
    assert_eq!(second.reply, 0);
    fs::write(&path, format!("{reply}\n{{\"type\":\"tool\"}}\n{reply}\n")).unwrap();
    let latest = source
        .changes(Some((second.position, second.modified)), 0)
        .unwrap()
        .unwrap();
    assert!(latest.reply > 0);
    assert!(
        source
            .changes(Some((latest.position, latest.modified)), 0)
            .unwrap()
            .is_none()
    );
}
