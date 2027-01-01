//! Follow-ups addressed to one live desktop turn. A late request must never
//! fall through to the ordinary "start a turn" path, including after restart.
use super::*;
use rusqlite::Transaction;

const SENDING: &str = "sending";

pub(super) struct Question {
    pub(super) card: Value,
    pub(super) choice: Option<tokio::sync::oneshot::Sender<String>>,
}

impl Node {
    // Only Codex user-input questions come here. Provider approvals and
    // tool permission requests keep their separate policies.
    pub(super) fn ask(
        &self,
        db: &Connection,
        id: &str,
        text: String,
        options: Vec<String>,
        choice: Option<tokio::sync::oneshot::Sender<String>>,
    ) {
        let mut turns = self.turns.lock().unwrap();
        let Some(turn) = turns.get_mut(id).filter(|t| t.steer.is_some()) else {
            return;
        };
        let Ok(key) = config::random() else {
            let _ = turn.input.send(Command::Stop);
            return;
        };
        let card = json!({"key":key,"text":text,"options":options});
        if self.runtime.is_some()
            && db
                .execute(
                    "UPDATE mesh_runs SET question=? WHERE id=? AND token IS NOT NULL",
                    params![card.to_string(), id],
                )
                .ok()
                != Some(1)
        {
            let _ = turn.input.send(Command::Stop);
            return;
        }
        turn.question = Some(Question { card, choice });
    }

    pub(super) fn steer(
        &self,
        tx: Transaction<'_>,
        body: &Value,
        target: &str,
        images: Vec<PathBuf>,
    ) -> Result<Value> {
        let key = field(body, "request_id")?;
        let external = field(body, "id")?;
        let token = field(body, "steer")?;
        let prompt = field(body, "prompt")?;
        let mut turns = self.turns.lock().unwrap();
        let Some(turn) = turns
            .get_mut(target)
            .filter(|t| !t.input.is_closed() && t.steer.as_deref() == Some(token))
        else {
            return Ok(json!({"status":"turn ended"}));
        };
        tx.execute("INSERT INTO sent VALUES(?,?)", params![key, external])?;
        if body["op"] == "answer" {
            let question = field(body, "question")?;
            if !turn
                .question
                .as_ref()
                .is_some_and(|q| q.card["key"] == question)
            {
                return Ok(json!({"status":"question ended"}));
            }
            tx.commit()?;
            let sent = match turn.question.take().unwrap().choice {
                Some(choice) => choice.send(prompt.to_owned()).is_ok(),
                None => turn.input.send(Command::Steer(prompt.into(), None)).is_ok(),
            };
            return Ok(json!({"status":if sent {"answered"} else {"question ended"}}));
        }
        ensure!(body.get("question").is_none());
        tx.execute(
            "INSERT INTO desktop_followups(id,key,prompt,state) VALUES(?,?,?,?)",
            params![target, key, prompt, SENDING],
        )?;
        // Negative receipt IDs distinguish local input from Discord snowflakes.
        let mid = -tx.last_insert_rowid();
        tx.commit()?;
        let cmd = if images.is_empty() {
            Command::Steer(prompt.into(), Some(mid))
        } else {
            Command::Images(prompt.into(), images, Some(mid))
        };
        if turn.input.send(cmd).is_err() {
            turn.steer = None;
            return Ok(json!({"status":"turn ended"}));
        }
        Ok(json!({"status":"steering","id":external,"steer":token}))
    }

    pub(super) fn progress(&self, id: &str, reply: &mut Value) -> Result<()> {
        let db = self.db.lock().unwrap();
        if reply["owned"] == true {
            durable::decorate(&db, id, reply)?;
        }
        if reply["owned"] == true
            && let Some(turn) = self.turns.lock().unwrap().get(id)
        {
            reply["steer"] = json!(turn.steer);
            if let Some(question) = &turn.question {
                reply["question"] = question.card.clone();
            }
            if let Some((at, action)) = &turn.progress {
                reply["progress"] = json!({"text":action,"age":at.elapsed().as_secs()});
            }
        }
        let mut stmt = db.prepare_cached(
            "SELECT key,state,CASE WHEN state IN ('rejected','unconfirmed') THEN prompt END FROM desktop_followups WHERE id=? ORDER BY seq DESC LIMIT 32",
        )?;
        let mut budget = 1024usize * 1024;
        let receipts = stmt
            .query_map([id], |row| {
                let key: String = row.get(0)?;
                let mut r = json!({"key":key, "state":row.get::<_,String>(1)?});
                // Recover a missed follow-up after a window switch without
                // ever claiming that it exists in the provider transcript.
                if let Some(text) = row.get::<_, Option<String>>(2)?
                    && text.len() <= budget
                {
                    budget -= text.len();
                    let mut m = json!({"mid":format!("sending:{key}"),"role":"You"});
                    dispatch::caption(&mut m, text);
                    r["draft"] = m;
                }
                Ok(r)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if !receipts.is_empty() {
            reply["followups"] = receipts.into();
        }
        Ok(())
    }
}

// Only add input to fallback history once the provider has accepted it.
// A second receipt can confirm recording without duplicating the message.
pub(super) fn receipt(db: &Connection, id: &str, r: &nightwire_agent::Receipt) -> Result<()> {
    let Some(seq) = r.message.filter(|n| *n < 0).and_then(i64::checked_neg) else {
        return Ok(());
    };
    if r.accepted.is_none() {
        return Ok(());
    }
    let tx = db.unchecked_transaction()?;
    tx.execute(
        "INSERT INTO desktop_history(id,prompt,answer,created,updated)
        SELECT id,prompt,'',unixepoch(),unixepoch() FROM desktop_followups
        WHERE id=? AND seq=? AND state IN ('sending','unconfirmed')",
        params![id, seq],
    )?;
    let status = if r.recorded.is_some() {
        "recorded"
    } else {
        "accepted"
    };
    tx.execute(
        "UPDATE desktop_followups SET state=?,prompt=NULL WHERE id=? AND seq=?
        AND state IN ('sending','accepted','unconfirmed')",
        params![status, id, seq],
    )?;
    tx.commit()?;
    Ok(())
}

pub(super) fn rejected(db: &Connection, id: &str, mid: i64) -> Result<usize> {
    let Some(seq) = mid.checked_neg().filter(|seq| *seq > 0) else {
        return Ok(0);
    };
    Ok(db.execute(
        "UPDATE desktop_followups SET state='rejected' WHERE id=? AND seq=? AND state IN ('sending','unconfirmed')",
        params![id, seq],
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};

    #[tokio::test]
    async fn questions_are_explicit_and_bound_to_one_field_even_when_another_client_answers()
    -> Result<()> {
        let dir = tempfile::tempdir()?;
        let node = Arc::new(Node::open(
            Connection::open_in_memory()?,
            dir.path().into(),
            false,
        )?);
        let (input, mut rx) = mpsc::unbounded_channel();
        node.db.lock().unwrap().execute("INSERT INTO sessions(id,agent,state,cwd,prompt,answer) VALUES('local','codex','Running',?,'initial','')",[dir.path().to_str()])?;
        node.turns.lock().unwrap().insert(
            "local".into(),
            Turn {
                input,
                steer: Some("active".into()),
                question: None,
                progress: None,
            },
        );
        let (choice, answer) = tokio::sync::oneshot::channel();
        node.ask(
            &node.db.lock().unwrap(),
            "local",
            "Pick one".into(),
            vec!["First".into(), "Second".into()],
            Some(choice),
        );
        let read = json!({"op":"read","id":"local"});
        let page = node.handle(read.clone()).await?;
        assert_eq!(page["question"]["options"][1], "Second");
        let mut body = json!({"op":"steer","id":"local","steer":"active","prompt":"follow up","request_id":"b".repeat(32)});
        assert_eq!(node.handle(body.clone()).await?["status"], "steering");
        assert!(matches!(rx.try_recv(),Ok(Command::Steer(_,Some(n))) if n < 0));
        body["op"] = "answer".into();
        body["question"] = page["question"]["key"].clone();
        body["prompt"] = "Second".into();
        body["request_id"] = "a".repeat(32).into();
        assert_eq!(node.handle(body.clone()).await?["status"], "answered");
        assert_eq!(answer.await?, "Second");
        assert_eq!(node.handle(body.clone()).await?["status"], "duplicate");
        node.ask(
            &node.db.lock().unwrap(),
            "local",
            "Next?".into(),
            vec![],
            None,
        );
        body["request_id"] = "c".repeat(32).into();
        assert_eq!(node.handle(body.clone()).await?["status"], "question ended");
        assert!(rx.try_recv().is_err());
        body["question"] = node.handle(read.clone()).await?["question"]["key"].clone();
        body["prompt"] = "my answer".into();
        assert_eq!(node.handle(body).await?["status"], "answered");
        assert!(matches!(rx.try_recv(),Ok(Command::Steer(text,None)) if text=="my answer"));
        assert!(node.handle(read).await?["question"].is_null());
        Ok(())
    }

    #[tokio::test]
    async fn input_is_bound_to_one_process_and_receipts_do_not_duplicate_prompts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let node = Arc::new(Node::open(
            Connection::open_in_memory()?,
            dir.path().into(),
            false,
        )?);
        let (input, mut rx) = mpsc::unbounded_channel();
        node.db.lock().unwrap().execute(
            "INSERT INTO sessions(id,agent,state,cwd,prompt,answer) VALUES('local','codex','Running',?,'initial','')",
            [dir.path().to_str()],
        )?;
        node.turns.lock().unwrap().insert(
            "local".into(),
            Turn {
                input,
                progress: None,
                question: None,
                steer: Some("active".into()),
            },
        );
        let read = json!({"op":"read","id":"local"});
        assert_eq!(node.handle(read.clone()).await?["steer"], "active");
        let mut body = json!({"op":"steer","id":"local","prompt":"adjust","request_id":"a".repeat(32),"steer":"old"});
        assert_eq!(node.handle(body.clone()).await?["status"], "turn ended");
        assert!(rx.try_recv().is_err());
        body["steer"] = "active".into();
        let (a, b) = tokio::try_join!(node.handle(body.clone()), node.handle(body.clone()))?;
        let mut replies = [a["status"].as_str(), b["status"].as_str()];
        replies.sort();
        assert_eq!(replies, [Some("duplicate"), Some("steering")]);
        let Command::Steer(text, Some(mid)) = rx.try_recv()? else {
            panic!("text steer missing")
        };
        assert_eq!(text, "adjust");
        assert!(mid < 0 && rx.try_recv().is_err());
        let mut event = nightwire_agent::Receipt {
            message: Some(mid),
            accepted: Some(1),
            recorded: None,
            client_id: "1".into(),
            sent: std::time::Instant::now(),
        };
        receipt(&node.db.lock().unwrap(), "local", &event)?;
        assert_eq!(
            node.handle(read.clone()).await?["followups"][0]["state"],
            "accepted"
        );
        event.recorded = Some(2);
        for _ in 0..2 {
            receipt(&node.db.lock().unwrap(), "local", &event)?;
        }
        let page = node.handle(read.clone()).await?;
        assert_eq!(page["followups"][0]["state"], "recorded");
        assert_eq!(page["messages"].as_array().unwrap().len(), 1);
        let png = b"\x89PNG\r\n\x1a\nimage";
        body["op"] = "steer_images".into();
        body["request_id"] = "b".repeat(32).into();
        body["prompt"] = "".into();
        body["images"] = json!([{"name":"pic.png","data":STANDARD.encode(png)}]);
        assert_eq!(node.handle(body.clone()).await?["status"], "steering");
        let Command::Images(caption, paths, Some(other)) = rx.try_recv()? else {
            panic!("image steer missing")
        };
        assert_ne!(mid, other);
        assert_eq!(std::fs::read(&paths[0])?, png);
        assert!(pictures::unpack(&caption).is_some());
        rejected(&node.db.lock().unwrap(), "local", other)?;
        let reopened = node.handle(read.clone()).await?;
        let draft = &reopened["followups"][0]["draft"];
        assert_eq!(reopened["followups"][0]["state"], "rejected");
        assert_eq!(draft["pictures"][0]["stored"], pictures::key(png)?);
        assert!(!draft.to_string().contains("nightwire_picture"));
        let late_stop = node
            .handle(
                json!({"op":"stop","id":"local","target_turn":"old","request_id":"f".repeat(32)}),
            )
            .await?;
        assert_eq!(late_stop["status"], "idle");
        assert!(rx.try_recv().is_err());
        node.handle(json!({"op":"stop","id":"local","request_id":"c".repeat(32)}))
            .await?;
        assert!(matches!(rx.try_recv(), Ok(Command::Stop)));
        body["request_id"] = "d".repeat(32).into();
        assert_eq!(node.handle(body).await?["status"], "turn ended");
        assert!(rx.try_recv().is_err());
        assert!(node.handle(read).await?["steer"].is_null());
        Ok(())
    }
}
