//! Self-contained local report. Only named numeric series leave SQLite.
use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags};
use std::{collections::BTreeMap, io::Write, path::Path};

const KEYS:&str="rust_private launcher_private rust_rss launcher_rss child_private child_rss
rust_cpu launcher_cpu child_cpu gpu vram host_used host_total gateway intake intake_check
ack dispatch steer delivery first_text first_delta turn loop update_ready koji_api koji_shell
delivery_first delivery_format delivery_api delivery_upload delivery_files delivery_plain delivery_failed delivery_upload_errors
warm_resume cold_resume warm_new cold_new warm_resume_delta cold_resume_delta warm_new_delta cold_new_delta
pre_attempt pre_init pre_used pre_expired pre_replaced pre_failed pre_timeout pre_stale pre_private pre_rss";

fn data(db: &Connection, now: i64) -> Result<String> {
    let mut map: BTreeMap<&str, Vec<(f64, f64)>> =
        KEYS.split_whitespace().map(|k| (k, vec![])).collect();
    let mut query = db.prepare(
        "SELECT stamp,name,value FROM metrics WHERE stamp BETWEEN ? AND ? ORDER BY stamp",
    )?;
    let mut rows = query.query([now - 86400, now])?;
    while let Some(row) = rows.next()? {
        if let Ok(key) = row.get_ref(1)?.as_str()
            && let Some(series) = map.get_mut(key)
            && let Ok(v) = row.get::<_, f64>(2)
            && v.is_finite()
        {
            series.push((row.get(0)?, v));
        }
    }
    Ok(serde_json::to_string(&map)?)
}

pub fn write(path: &Path) -> Result<()> {
    let now = super::epoch();
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let series = data(&db, now)?;
    drop(db);
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().context("profile")?)?;
    let html = include_str!("dashboard.html")
        .replace("__STAMP__", &now.to_string())
        .replace("__SERIES__", &series);
    tmp.write_all(html.as_bytes())?;
    tmp.persist(path.with_file_name("dashboard.html"))?;
    Ok(())
}

#[test]
fn dashboard_only_exports_recent_numeric_metrics() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE metrics(stamp REAL,name TEXT,value REAL);
    INSERT INTO metrics VALUES(1,'intake',9),(90001,'intake',0.25),(90002,'</script>',1),
    (90002,'intake','private'),(90004,'intake',2);",
    )
    .unwrap();
    let payload = data(&db, 90003).unwrap();
    assert!(!payload.contains('<'));
    let map: serde_json::Value = serde_json::from_str(&payload).unwrap();
    assert_eq!(map["intake"], serde_json::json!([[90001.0, 0.25]]));
    assert_eq!(map["cold_resume"], serde_json::json!([]));
}
