use super::*;
use std::process::Stdio;
use tokio::{io::AsyncReadExt, process::Command as Process};
fn tool(name: &str) -> Result<Process> {
    let exe = koji::paths()
        .into_iter()
        .map(|d| d.join(name))
        .find(|p| p.is_file())
        .context("command missing")?;
    let mut cmd = Process::new(exe);
    koji::clean(cmd.as_std_mut())?;
    cmd.kill_on_drop(true)
        .creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(cmd)
}
pub async fn diff(s: &Store, tid: &str) -> Result<String> {
    let cwd: String = s.db()?.query_row(
        "SELECT cwd FROM threads WHERE id=? AND owner=?",
        rusqlite::params![tid, s.owner],
        |r| r.get(0),
    )?;
    let work = async {
        let mut proc = tool("git.exe")?
            .current_dir(cwd)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "NUL")
            .env("GIT_TERMINAL_PROMPT", "0")
            .args([
                "--no-optional-locks",
                "-c",
                "core.fsmonitor=false",
                "status",
                "--short",
                "--branch",
                "--untracked-files=normal",
                "--ignore-submodules=all",
                "--",
                ".",
            ])
            .stdout(Stdio::piped())
            .spawn()?;
        let mut data = Vec::new();
        proc.stdout
            .take()
            .context("git stdout")?
            .take(1700)
            .read_to_end(&mut data)
            .await?;
        let suffix = if data.len() == 1700 {
            "\n… truncated"
        } else {
            ensure!(proc.wait().await?.success());
            ""
        };
        let body = String::from_utf8_lossy(&data).replace('`', "ˋ");
        Ok::<_, anyhow::Error>(format!(
            "**Working tree** · includes pre-existing changes\n```\n{}{suffix}\n```",
            body.trim_end()
        ))
    };
    Ok(tokio::time::timeout(Duration::from_secs(8), work)
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_else(|| "Git status unavailable. Check Git and the thread directory.".into()))
}

pub async fn voice(s: &Store, path: PathBuf) -> Result<String> {
    let config: toml::Value = fs::read_to_string(s.file.with_file_name("config.toml"))?.parse()?;
    let mut model = PathBuf::from(
        config
            .get("voice_model")
            .and_then(|v| v.as_str())
            .context("voice_model")?,
    );
    ensure!(model.is_absolute());
    if model.is_dir() {
        model = fs::read_dir(&model)?
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                p.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("ggml-"))
                    && p.extension().is_some_and(|e| e == "bin")
            })
            .context("ggml model missing")?;
    }
    ensure!(model.is_file());
    let dir = tempfile::tempdir()?;
    let wav = dir.path().join("voice.wav");
    let prefix = dir.path().join("transcript");
    ensure!(
        tool("ffmpeg.exe")?
            .args([
                "-nostdin",
                "-loglevel",
                "error",
                "-protocol_whitelist",
                "file",
                "-f",
                "ogg",
                "-i"
            ])
            .arg(path)
            .args(["-vn", "-ar", "16000", "-ac", "1", "-c:a", "pcm_s16le"])
            .arg(&wav)
            .status()
            .await?
            .success()
    );
    ensure!(
        tool("whisper-cli.exe")?
            .arg("-m")
            .arg(model)
            .arg("-f")
            .arg(wav)
            .args(["-l", "auto", "-otxt", "-of"])
            .arg(&prefix)
            .status()
            .await?
            .success()
    );
    let text = tokio::fs::read_to_string(prefix.with_extension("txt")).await?;
    ensure!(!text.trim().is_empty());
    Ok(text.trim().to_owned())
}
pub fn cuda() -> String {
    use windows_sys::Win32::{
        Foundation::FreeLibrary,
        System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
    };
    // SAFETY: resolve only the CUDA driver from System32. These entry points
    // have the CUDAAPI calling convention, and the module spans both calls.
    let mut count = 0;
    let ready = unsafe {
        let module = LoadLibraryExW(
            windows_sys::core::w!("nvcuda.dll"),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if module.is_null() {
            false
        } else {
            let result = if let (Some(init), Some(get)) = (
                GetProcAddress(module, c"cuInit".as_ptr().cast()),
                GetProcAddress(module, c"cuDeviceGetCount".as_ptr().cast()),
            ) {
                let init: unsafe extern "system" fn(u32) -> i32 = std::mem::transmute(init);
                let get: unsafe extern "system" fn(*mut i32) -> i32 = std::mem::transmute(get);
                init(0) == 0 && get(&mut count) == 0 && count > 0
            } else {
                false
            };
            FreeLibrary(module);
            result
        }
    };
    if ready {
        format!("CUDA ready on Windows · {count} GPU(s).")
    } else {
        "CUDA unavailable on Windows. Check the NVIDIA driver and nvidia-smi.".into()
    }
}
