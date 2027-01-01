//! Provision a fresh profile without overwriting existing credentials or jobs.
use super::*;
use std::{
    io::{self, Write},
    path::Path,
};
fn line(label: &str) -> Result<String> {
    print!("{label} > ");
    io::stdout().flush()?;
    let mut s = String::new();
    io::stdin().read_line(&mut s)?;
    ensure!(!s.trim().is_empty());
    Ok(s.trim().to_owned())
}
pub(crate) fn hidden(label: &str) -> Result<String> {
    use windows_sys::Win32::System::Console::*;
    let mut mode = 0;
    // Restore terminal echo even when reading fails.
    unsafe {
        let handle = GetStdHandle(STD_INPUT_HANDLE);
        ensure!(GetConsoleMode(handle, &mut mode) != 0);
        ensure!(SetConsoleMode(handle, mode & !ENABLE_ECHO_INPUT) != 0);
        let result = line(label);
        SetConsoleMode(handle, mode);
        println!();
        result
    }
}
fn create(path: &Path, value: &str) -> Result<()> {
    fs::File::create_new(path)?.write_all(value.as_bytes())?;
    Ok(())
}
fn initialize(s: &Store) -> Result<()> {
    let fresh = !s.file.exists();
    let db = rusqlite::Connection::open(&s.file)?;
    db.execute_batch(include_str!("schema.sql"))?;
    if fresh {
        db.execute(
            "INSERT INTO codex_network VALUES(?,?,?)",
            [&s.owner, &s.guild, &s.parent],
        )?;
    }
    s.init()
}
fn commands() -> Result<Value> {
    let mut data: Value = serde_json::from_str(include_str!("commands.json"))?;
    for item in data.as_array_mut().context("commands")? {
        item.as_object_mut()
            .context("command")?
            .retain(|key, _| matches!(key.as_str(), "type" | "name" | "description" | "options"));
    }
    Ok(data)
}
pub async fn run(path: &Path, setup: bool) -> Result<()> {
    let dir = path.parent().context("profile")?;
    if setup {
        service::secure(dir)?;
        fs::create_dir_all(dir.join("logs"))?;
        if !path.exists() {
            let mut text = String::new();
            for key in ["owner_id", "guild_id", "channel_id"] {
                let n = line(key)?.parse::<i64>()?;
                ensure!(n >= 10_000_000_000_000_000);
                text += &format!("{key} = {n}\n");
            }
            text += "codex_hourly = true\n";
            create(path, &text)?;
        }
        let secret = dir.join("token");
        if !secret.exists() {
            create(&secret, &hidden("Discord bot token (hidden)")?)?;
        }
    }
    let s = Store::load(path)?;
    let api = connect(path, &s).await?;
    let bot = api.api(Method::GET, "users/@me", Value::Null).await?;
    let id = field(&bot, "id")?;
    if setup {
        initialize(&s)?;
    }
    let result = api
        .api(
            Method::PUT,
            &format!("applications/{id}/guilds/{}/commands", s.guild),
            commands()?,
        )
        .await?;
    println!(
        "Registered {} commands.",
        result.as_array().context("commands")?.len()
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bootstrap() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let s = Store {
            file: tmp.path().join("sessions.sqlite"),
            owner: "10".into(),
            guild: "20".into(),
            parent: "30".into(),
            hourly: true,
        };
        initialize(&s)?;
        assert_eq!(s.desktop_access()?, Some(nightwire_agent::Access::FullHost));
        s.db()?.execute("DELETE FROM codex_network", [])?;
        initialize(&s)?;
        assert_eq!(
            s.desktop_access()?,
            Some(nightwire_agent::Access::WorkspaceWrite)
        );
        assert_eq!(s.check()?, 0);
        assert_eq!(
            s.db()?
                .query_row("SELECT count(*) FROM codex_network", [], |r| r
                    .get::<_, i64>(0))?,
            0
        );
        let schema = commands()?;
        let tune = schema
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "tune")
            .unwrap();
        for name in ["model", "effort"] {
            let opt = tune["options"]
                .as_array()
                .unwrap()
                .iter()
                .find(|o| o["name"] == name)
                .unwrap();
            assert_eq!(opt["autocomplete"], true);
            assert!(opt.get("choices").is_none());
        }
        let names = schema
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["name"].as_str().unwrap())
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(names.len(), 34);
        assert!(names.contains("clear") && names.contains("reset"));
        let dispatch = include_str!("main.rs").to_owned() + include_str!("maintenance.rs");
        for name in names {
            assert!(dispatch.contains(&format!("\"{name}\"")), "missing {name}");
        }
        Ok(())
    }
}
