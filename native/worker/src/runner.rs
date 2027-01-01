//! A private, per-turn mailbox. A runner owns the CLI and remains connected to
//! it when no Discord application is attached. Only the application owns delivery.
use crate::koji;
use anyhow::{Context, Result, ensure};
use nightwire_agent::{Command, Event, Request};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::sync::{mpsc, oneshot};

const VERSION: u32 = 1;
const POLL: Duration = Duration::from_millis(20);
type Turn = std::result::Result<(), String>;
type Replies = HashMap<i64, oneshot::Receiver<String>>;

pub fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().context("missing parent")?)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct Header<T> {
    version: u32,
    agent: String,
    strategy: String,
    request: T,
    tid: String,
    db_path: PathBuf,
}

pub fn prepare(
    dir: &Path,
    agent: &str,
    strategy: &str,
    request: &Request,
    tid: &str,
    db_path: &Path,
) -> Result<()> {
    let header = Header {
        version: VERSION,
        agent: agent.into(),
        strategy: strategy.into(),
        request,
        tid: tid.into(),
        db_path: db_path.into(),
    };
    if strategy == "desktop" {
        return atomic(&dir.join("request.json"), &serde_json::to_vec(&header)?);
    }
    let path = dir.join("mailbox.sqlite");
    fs::File::create_new(&path)?;
    Connection::open(path)?.execute_batch("
        PRAGMA journal_mode=WAL;
        CREATE TABLE events(seq INTEGER PRIMARY KEY AUTOINCREMENT,body BLOB NOT NULL,ack INTEGER DEFAULT 0,choice INTEGER NOT NULL);
        CREATE TABLE commands(seq INTEGER PRIMARY KEY,body BLOB NOT NULL);
        CREATE TABLE finished(ok INTEGER NOT NULL);
    ")?;
    atomic(&dir.join("request.json"), &serde_json::to_vec(&header)?)
}

fn header(dir: &Path) -> Result<Header<Request>> {
    let h: Header<Request> = serde_json::from_slice(&fs::read(dir.join("request.json"))?)?;
    ensure!(h.version == VERSION, "unsupported runner protocol");
    Ok(h)
}
pub fn request(dir: &Path) -> Result<Request> {
    Ok(header(dir)?.request)
}
fn mailbox(dir: &Path) -> Result<Connection> {
    Ok(Connection::open_with_flags(
        dir.join("mailbox.sqlite"),
        OpenFlags::SQLITE_OPEN_READ_WRITE,
    )?)
}

pub struct Acks {
    db: Connection,
    next: std::sync::Arc<tokio::sync::Notify>,
}
impl Acks {
    // Only one event in flight. A choice remains recoverable until its answer
    // is committed. Wake the local pump immediately instead of polling an ACK.
    pub fn ack(&self) -> Result<()> {
        let (seq, choice): (i64, bool) = self.db.query_row(
            "SELECT seq,choice FROM events WHERE ack=0 ORDER BY seq LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if !choice
            || self
                .db
                .execute("UPDATE events SET ack=1 WHERE seq=? AND choice=1", [seq])?
                == 0
        {
            self.db.execute("DELETE FROM events WHERE seq=?", [seq])?;
        }
        self.next.notify_one();
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
enum Input {
    Agent(Command),
    Choice(i64, Option<String>),
}
fn send(db: &Connection, input: Input) -> Result<()> {
    db.execute(
        "INSERT INTO commands(body) VALUES(?)",
        [serde_json::to_vec(&input)?],
    )?;
    Ok(())
}

// The provider executes at most once. The supervisor never relaunches a
// claimed runner; a lost process must not replay a mutating command.
pub async fn run(dir: &Path) -> Result<()> {
    if dir.join("component").is_file() {
        return crate::node::primary::component(dir).await;
    }
    if crate::node::primary::redirect(dir, "runners").await? {
        return Ok(());
    }
    // Publish identity before even a prewarmed CLI can start its shell.
    atomic(
        &dir.join("agent.pid"),
        std::process::id().to_string().as_bytes(),
    )?;
    let warm = crate::workflow::preboot(dir).await?;
    let h = header(dir)?;
    if h.strategy == "desktop" {
        return crate::node::durable::execute(dir, h.tid, h.agent, h.request).await;
    }
    let (commands, rx) = mpsc::unbounded_channel();
    let (tx, events) = mpsc::unbounded_channel();
    let provider = tokio::spawn(async move {
        crate::workflow::run_runner(
            &h.agent,
            &h.strategy,
            h.request,
            rx,
            tx,
            &h.tid,
            &h.db_path,
            warm,
        )
        .await
    });
    drive(dir, commands, events, provider).await
}

async fn drive(
    dir: &Path,
    commands: mpsc::UnboundedSender<Command>,
    mut events: mpsc::UnboundedReceiver<Event>,
    provider: tokio::task::JoinHandle<Turn>,
) -> Result<()> {
    let db = mailbox(dir)?;
    let progress = mailbox(dir)?;
    // Drafts and progress are still retained across process handoff. They do
    // not require a physical disk flush for every streamed fragment.
    progress.pragma_update(None, "synchronous", "NORMAL")?;
    let mut choices = HashMap::<i64, oneshot::Sender<String>>::new();
    let mut tick = tokio::time::interval(POLL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            event=events.recv()=>{
                let Some(event)=event else{break};
                let channel=if matches!(event,Event::Progress(_)|Event::Draft(_)){&progress}else{&db};
                emit(channel,&event)?;
                if let Event::Choice(_,_,answer)=event{
                    choices.insert(db.last_insert_rowid(),answer);
                }
            }
            _=tick.tick()=>{
                for (&id,choice) in &choices{
                    if choice.is_closed(){close_choice(&db,id)?;}
                }
                choices.retain(|_,c|!c.is_closed());
                // Don't take a SQLite writer lock on idle ticks.
                while let Some((seq,body))=db.query_row("SELECT seq,body FROM commands ORDER BY seq LIMIT 1",[],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,Vec<u8>>(1)?))).optional()?{
                    db.execute("DELETE FROM commands WHERE seq=?",[seq])?;
                    match serde_json::from_slice(&body)?{
                        Input::Agent(cmd)=>if let Err(closed)=commands.send(cmd){unsent(&db,closed.0)?},
                        Input::Choice(id,value)=>{
                            if let (Some(reply),Some(text))=(choices.remove(&id),value){let _=reply.send(text);}
                        }
                    }
                }
            }
        }
    }
    for id in choices.keys() {
        close_choice(&db, *id)?;
    }
    let result = provider.await;
    if let Ok(Err(message)) = &result
        && let Some(label) = koji::safe_failure(message)
    {
        db.execute_batch("CREATE TABLE IF NOT EXISTS runner_failure(label TEXT)")?;
        db.execute("INSERT INTO runner_failure VALUES(?)", [label])?;
    }
    let ok = matches!(result, Ok(Ok(())));
    db.execute("INSERT INTO finished VALUES(?)", [ok])?;
    ensure!(ok, "agent failed");
    Ok(())
}

fn emit(db: &Connection, event: &Event) -> Result<()> {
    db.execute(
        "INSERT INTO events(body,choice) VALUES(?,?)",
        params![
            serde_json::to_vec(event)?,
            matches!(event, Event::Choice(..))
        ],
    )?;
    Ok(())
}

// The runner may finish before its next mailbox tick. Only explicitly
// undelivered commands can be queued. Never replay a consumed command.
fn unsent(db: &Connection, cmd: Command) -> Result<()> {
    match cmd {
        Command::Steer(_, Some(id)) | Command::Images(_, _, Some(id)) if id < 0 => {
            emit(db, &Event::SteerRejected(id))
        }
        Command::Steer(text, _) => emit(db, &Event::SteerFailed(text)),
        Command::Images(..) => emit(
            db,
            &Event::Commentary(
                "File follow-up arrived after completion. Please resend the files.".to_owned(),
            ),
        ),
        Command::Stop => Ok(()),
    }
}

fn finish_inputs(db: &mut Connection, rx: &mut mpsc::UnboundedReceiver<Command>) -> Result<()> {
    rx.close();
    let tx = db.transaction()?;
    while let Some(body) = tx
        .query_row(
            "DELETE FROM commands WHERE seq=(SELECT min(seq) FROM commands) RETURNING body",
            [],
            |r| r.get::<_, Vec<u8>>(0),
        )
        .optional()?
    {
        if let Input::Agent(cmd) = serde_json::from_slice(&body)? {
            unsent(&tx, cmd)?
        }
    }
    while let Ok(cmd) = rx.try_recv() {
        unsent(&tx, cmd)?;
    }
    tx.commit()?;
    Ok(())
}

fn close_choice(db: &Connection, id: i64) -> Result<()> {
    db.execute("UPDATE events SET choice=0 WHERE seq=?", [id])?;
    db.execute("DELETE FROM events WHERE seq=? AND ack=1", [id])?;
    Ok(())
}

fn answer_choices(db: &mut Connection, replies: &mut Replies) -> Result<()> {
    for (&id, rx) in replies.iter_mut() {
        let reply = match rx.try_recv() {
            Ok(text) => Some(text),
            Err(oneshot::error::TryRecvError::Empty) => continue,
            Err(oneshot::error::TryRecvError::Closed) => None,
        };
        let tx = db.transaction()?;
        send(&tx, Input::Choice(id, reply))?;
        close_choice(&tx, id)?;
        tx.commit()?;
    }
    for id in replies.keys().copied().collect::<Vec<_>>() {
        if !db.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE seq=? AND choice=1)",
            [id],
            |r| r.get::<_, bool>(0),
        )? {
            replies.remove(&id);
        }
    }
    Ok(())
}

pub fn attach(
    dir: PathBuf,
    rx: mpsc::UnboundedReceiver<Command>,
    tx: mpsc::UnboundedSender<Event>,
) -> Result<(tokio::task::JoinHandle<Turn>, Acks)> {
    let db = mailbox(&dir)?;
    db.execute("UPDATE events SET ack=0 WHERE choice=1 AND ack=1", [])?;
    let next = std::sync::Arc::new(tokio::sync::Notify::new());
    let acks = Acks {
        db: mailbox(&dir)?,
        next: next.clone(),
    };
    acks.db.pragma_update(None, "synchronous", "NORMAL")?;
    Ok((
        tokio::spawn(async move {
            pump(dir, db, rx, tx, next).await.map_err(|e| {
                koji::safe_failure(&e.to_string())
                    .unwrap_or("Runner disconnected.")
                    .to_owned()
            })
        }),
        acks,
    ))
}

async fn pump(
    dir: PathBuf,
    mut db: Connection,
    mut rx: mpsc::UnboundedReceiver<Command>,
    tx: mpsc::UnboundedSender<Event>,
    wake: std::sync::Arc<tokio::sync::Notify>,
) -> Result<()> {
    let mut replies = Replies::new();
    let mut waiting = false;
    let mut closed = false;
    loop {
        if tx.is_closed() {
            return Ok(());
        }
        answer_choices(&mut db, &mut replies)?;
        if dir.join("detach").exists() {
            while let Ok(cmd) = rx.try_recv() {
                send(&db, Input::Agent(cmd))?;
            }
            if !dir.join("detached").exists() {
                atomic(&dir.join("detached"), b"")?;
            }
            tokio::time::sleep(POLL).await;
            continue;
        }
        // Read completion first: once written there can be no further events.
        let exited = dir.join("exited").exists();
        let done = db
            .query_row("SELECT ok FROM finished", [], |r| r.get::<_, bool>(0))
            .optional()?;
        if !waiting {
            let next = db
                .query_row(
                    "SELECT seq,body,choice FROM events WHERE ack=0 ORDER BY seq LIMIT 1",
                    [],
                    |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, Vec<u8>>(1)?,
                            r.get::<_, bool>(2)?,
                        ))
                    },
                )
                .optional()?;
            if let Some((seq, body, open)) = next {
                let mut event: Event = serde_json::from_slice(&body)?;
                if let Event::Choice(_, _, answer) = &mut event
                    && open
                {
                    let (out, input) = oneshot::channel();
                    *answer = out;
                    replies.insert(seq, input);
                }
                tx.send(event).map_err(|_| anyhow::anyhow!("detached"))?;
                waiting = true;
            } else if done.is_some() || exited {
                // Leave the channel open until presentation of the last event
                // finishes. A follow-up during a slow Discord upload belongs
                // to the next turn, even if the provider has already exited.
                if !closed {
                    finish_inputs(&mut db, &mut rx)?;
                    closed = true;
                    continue;
                }
                if done == Some(false)
                    && let Ok(label) = db.query_row("SELECT label FROM runner_failure", [], |r| {
                        r.get::<_, String>(0)
                    })
                    && let Some(reason) = koji::safe_failure(&label)
                {
                    anyhow::bail!("{reason}");
                }
                ensure!(done == Some(true), "runner interrupted");
                return Ok(());
            }
        }
        tokio::select! {
            _=wake.notified()=>waiting=false,
            cmd=rx.recv(),if !closed=>match cmd{
                Some(cmd)=>send(&db,Input::Agent(cmd))?,
                None=>return Ok(()),
            },
            _=tokio::time::sleep(POLL)=>{},
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nightwire_agent::Access;
    fn fixture() -> Result<tempfile::TempDir> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path();
        let req = Request {
            cwd: dir.into(),
            access: Access::ReadOnly,
            prompt: "fake".into(),
            images: vec![],
            effort: None,
            model: None,
            session: None,
        };
        prepare(
            dir,
            "codex",
            "solo",
            &req,
            "1",
            &dir.join("sessions.sqlite"),
        )?;
        assert_eq!(request(dir)?.prompt, "fake");
        Ok(tmp)
    }

    // A second copy of the test executable exercises real process boundaries
    // without a live agent, Discord account, or user profile.
    #[tokio::test]
    async fn synthetic_provider() -> Result<()> {
        let Some(dir) = std::env::var_os("NIGHTWIRE_TEST_RUNNER_MAILBOX") else {
            return Ok(());
        };
        let dir = PathBuf::from(dir);
        ensure!(dir.starts_with(std::env::temp_dir()) && dir.join("synthetic").is_file());
        let (commands, mut rx) = mpsc::unbounded_channel();
        let (tx, events) = mpsc::unbounded_channel();
        let provider = tokio::spawn(async move {
            tx.send(Event::Session("same-session".into())).unwrap();
            let Some(Command::Steer(text, Some(42))) = rx.recv().await else {
                return Err("missing steer".into());
            };
            tx.send(Event::Commentary(text)).unwrap();
            let (reply, answer) = oneshot::channel();
            tx.send(Event::Choice(
                "Pick".into(),
                vec!["A".into(), "B".into()],
                reply,
            ))
            .unwrap();
            tx.send(Event::Answer(answer.await.unwrap())).unwrap();
            Ok(())
        });
        tokio::time::timeout(
            Duration::from_secs(25),
            drive(&dir, commands, events, provider),
        )
        .await?
    }

    type Client = (
        mpsc::UnboundedSender<Command>,
        mpsc::UnboundedReceiver<Event>,
        tokio::task::JoinHandle<Turn>,
        Acks,
    );
    fn client(dir: &Path) -> Result<Client> {
        let (out, commands) = mpsc::unbounded_channel();
        let (tx, events) = mpsc::unbounded_channel();
        let (task, acks) = attach(dir.to_owned(), commands, tx)?;
        Ok((out, events, task, acks))
    }

    #[tokio::test]
    async fn disconnected_application_recovers_unacked_events_and_pending_choices() -> Result<()> {
        let tmp = fixture()?;
        let dir = tmp.path();
        fs::write(dir.join("synthetic"), [])?;
        let mut runner = tokio::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "runner::tests::synthetic_provider"])
            .env("NIGHTWIRE_TEST_RUNNER_MAILBOX", dir)
            .stdout(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        tokio::time::timeout(Duration::from_secs(20), async {
            let (out, mut events, first, acks) = client(dir)?;
            assert!(matches!(events.recv().await, Some(Event::Session(_))));
            out.send(Command::Steer("forward once".into(), Some(42)))
                .unwrap();
            acks.ack()?;
            atomic(&dir.join("detach"), b"")?;
            while !dir.join("detached").exists() {
                tokio::time::sleep(POLL).await;
            }
            first.abort();
            let _ = first.await;
            fs::remove_file(dir.join("detach"))?;
            let (_out, mut events, second, _acks) = client(dir)?;
            assert!(matches!(events.recv().await,Some(Event::Commentary(s)) if s=="forward once"));
            second.abort();
            let _ = second.await;
            let (_out, mut events, third, acks) = client(dir)?;
            assert!(matches!(events.recv().await,Some(Event::Commentary(s)) if s=="forward once"));
            acks.ack()?;
            let Some(Event::Choice(_, _, _held)) = events.recv().await else {
                panic!("expected choice")
            };
            acks.ack()?;
            third.abort();
            let _ = third.await;
            let (_out, mut events, last, acks) = client(dir)?;
            let Some(Event::Choice(_, _, answer)) = events.recv().await else {
                panic!("choice lost")
            };
            acks.ack()?;
            answer.send("B".into()).unwrap();
            assert!(matches!(events.recv().await,Some(Event::Answer(s)) if s=="B"));
            acks.ack()?;
            assert!(events.recv().await.is_none());
            assert!(last.await?.is_ok());
            assert!(runner.wait().await?.success());
            Ok::<(), anyhow::Error>(())
        })
        .await?
    }
    #[tokio::test]
    async fn finished_runner_retains_unread_steer_commands_once() -> Result<()> {
        let tmp = fixture()?;
        let dir = tmp.path();
        let db = mailbox(dir)?;
        emit(&db, &Event::Answer("final".into()))?;
        send(&db, Input::Agent(Command::Steer("late".to_owned(), None)))?;
        send(
            &db,
            Input::Agent(Command::Steer("desktop".into(), Some(-3))),
        )?;
        db.execute("INSERT INTO finished VALUES(1)", [])?;
        let (out, mut events, task, acks) = client(dir)?;
        assert!(matches!(events.recv().await, Some(Event::Answer(_))));
        out.send(Command::Steer("during upload".into(), None))
            .unwrap();
        acks.ack()?;
        assert!(matches!(events.recv().await,Some(Event::SteerFailed(prompt)) if prompt=="late"));
        acks.ack()?;
        assert!(matches!(
            events.recv().await,
            Some(Event::SteerRejected(-3))
        ));
        acks.ack()?;
        assert!(
            matches!(events.recv().await,Some(Event::SteerFailed(prompt)) if prompt=="during upload")
        );
        acks.ack()?;
        assert!(task.await?.is_ok());
        let (_out, mut events, task, _acks) = client(dir)?;
        assert!(events.recv().await.is_none());
        assert!(task.await?.is_ok());
        Ok(())
    }
}
