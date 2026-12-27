//! Scope one final answer, excluding the parallel status edit and manual resends.
use super::*;
use std::cell::RefCell;

#[derive(Default)]
struct Timings {
    first: Option<Instant>,
    format: Duration,
    discord: Duration,
    upload: Duration,
    attempts: usize,
    failed: usize,
}

tokio::task_local! { static CURRENT: RefCell<Timings>; }

pub enum Stage {
    Format,
    Check,
    Post,
    Upload,
}

pub async fn timed<T>(stage: Stage, work: impl Future<Output = Result<T>>) -> Result<T> {
    let start = Instant::now();
    let result = work.await;
    let end = Instant::now();
    let _ = CURRENT.try_with(|state| {
        let mut t = state.borrow_mut();
        if matches!(stage, Stage::Post | Stage::Upload) && result.is_ok() {
            t.first.get_or_insert(end);
        }
        let elapsed = end - start;
        match stage {
            Stage::Format => t.format += elapsed,
            Stage::Check | Stage::Post => t.discord += elapsed,
            Stage::Upload => {
                t.upload += elapsed;
                t.attempts += 1;
                t.failed += usize::from(result.is_err());
            }
        }
    });
    result
}

pub fn format<T>(work: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let value = work();
    let _ = CURRENT.try_with(|state| state.borrow_mut().format += start.elapsed());
    value
}

pub async fn send(app: &App, tid: &str, text: &str, notify: bool, start: Instant) -> Result<()> {
    CURRENT
        .scope(RefCell::default(), async {
            let result = output::send(app, tid, text, notify).await;
            let total = start.elapsed();
            let stats = CURRENT.with(|state| state.take());
            if let Ok(db) = app.store.db()
                && stats.save(&db, start, total, result.is_ok()).is_err()
            {
                log_event("Delivery telemetry write failed");
            }
            result
        })
        .await
}

impl Timings {
    fn save(
        &self,
        db: &rusqlite::Connection,
        start: Instant,
        total: Duration,
        ok: bool,
    ) -> rusqlite::Result<()> {
        let tx = db.unchecked_transaction()?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64();
        let insert = |key: &str, value: f64| {
            tx.execute(
                "INSERT INTO metrics(stamp,name,value) VALUES(?,?,?)",
                rusqlite::params![stamp, key, value],
            )
        };
        if let Some(first) = self.first {
            insert("delivery_first", (first - start).as_secs_f64())?;
        }
        if self.failed > 0 {
            insert("delivery_upload_errors", self.failed as f64)?;
        }
        if ok {
            insert("delivery", total.as_secs_f64())?;
            insert("delivery_format", self.format.as_secs_f64())?;
            insert("delivery_api", self.discord.as_secs_f64())?;
            if self.attempts > 0 {
                insert("delivery_upload", self.upload.as_secs_f64())?;
                insert("delivery_files", total.as_secs_f64())?;
            } else {
                insert("delivery_plain", total.as_secs_f64())?;
            }
        } else {
            insert("delivery_failed", total.as_secs_f64())?;
        }
        tx.commit()
    }
}
