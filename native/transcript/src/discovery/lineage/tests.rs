use super::*;

const PARENT: &str = "10000000-0000-4000-8000-000000000001";
const CHILD: &str = "20000000-0000-4000-8000-000000000002";
fn parent() -> Owner {
    Owner {
        root: PARENT.into(),
        side: None,
    }
}

#[test]
fn redirected_exec_needs_a_valid_receipt_and_unique_literal_prompt() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let cwd = tmp.path().join("example project");
    let cmd = format!(
        "Set-Location '{}'; @'\r\nSame heading\r\nTask A\r\n'@ | codex exec -C '{}' -o result.txt - *> out.log",
        cwd.display(),
        cwd.display()
    );
    let call = json!({"type":"assistant","timestamp":"2026-12-31T19:03:00Z","message":{"content":[
        {"type":"tool_use","name":"PowerShell","id":"launch","input":{"command":cmd,"run_in_background":true}}
    ]}});
    let job = env::temp_dir()
        .join("claude/123456780abcdef0")
        .join(PARENT)
        .join("tasks/abc-123.output");
    let mut result = json!({"type":"user","timestamp":"2026-12-31T19:03:01Z","toolUseResult":{
        "backgroundTaskId":"wrong","backgroundOutputPath":job
    },"message":{"content":[{"type":"tool_result","tool_use_id":"launch","content":"running"}]}});
    let mut evidence = Evidence::default();
    let file = tmp.path().join("rollout.jsonl");
    let save = |suffix: &str| {
        fs::write(
            &file,
            json!({"type":"event_msg","payload":{
                "type":"user_message","message":format!("Same heading\nTask {suffix}")
            }})
            .to_string(),
        )
    };
    save("A")?;
    let mut child = Entry::new("codex", CHILD, cwd.clone(), &file, "Same heading").unwrap();
    child.exec = true;
    child.started = millis(&json!("2026-12-31T19:03:03Z"));
    let matches = |e: &Evidence, entries: &[Entry]| {
        let mut claims = Claims::new(tmp.path());
        claims.add(&parent(), e);
        claims.match_piped(entries);
        claims.owner(&entries[0]) == Some(&parent())
    };
    evidence.observe(&parent(), &call);
    evidence.observe(&parent(), &result);
    assert!(!matches(&evidence, std::slice::from_ref(&child)));
    result["toolUseResult"]["backgroundTaskId"] = "abc-123".into();
    evidence.observe(&parent(), &call);
    evidence.observe(&parent(), &result);
    assert!(matches(&evidence, std::slice::from_ref(&child)));
    let mut sibling = child.clone();
    sibling.lead.sid = "30000000-0000-4000-8000-000000000003".into();
    assert!(!matches(&evidence, &[child.clone(), sibling.clone()]));
    sibling.lead.cwd = tmp.path().into();
    assert!(matches(&evidence, &[child.clone(), sibling]));
    child.exec = false;
    assert!(!matches(&evidence, std::slice::from_ref(&child)));
    child.exec = true;
    save("B")?;
    assert!(!matches(&evidence, &[child]));
    for modified in [
        cmd.replace("exec ", "exec resume "),
        cmd.replace("-C ", "-c "),
        cmd.replace("@'", "@\""),
        cmd.replace("| codex", "| echo codex"),
        cmd.replace(" - *> ", " *> "),
    ] {
        assert!(PipedExec::parse(&modified).is_none());
    }
    Ok(())
}

#[test]
fn claude_launch_checks_job_paths_finished_marker_timing_and_unique_exec() -> Result<()> {
    let id = "abc-12";
    let path = env::temp_dir()
        .join("claude/123456780abcdef0")
        .join(PARENT)
        .join("tasks")
        .join(format!("{id}.output"));
    let receipt = json!({"backgroundOutputPath":path,"backgroundTaskId":id});
    assert_eq!(output(&receipt, &parent()), Some(path));
    assert!(
        output(
            &receipt,
            &Owner {
                root: CHILD.into(),
                side: None
            }
        )
        .is_none()
    );
    for bad in ["../secret", "../../task", "other", ""] {
        let mut r = receipt.clone();
        r["backgroundTaskId"] = bad.into();
        assert!(output(&r, &parent()).is_none());
    }
    let tmp = tempfile::tempdir()?;
    let file = tmp.path().join("job.output");
    for value in [
        format!("session id: {CHILD}\n"),
        format!("session id: {CHILD}\n[exited with code 0]\nmore\n"),
        format!("session id: {CHILD}\nsession id: {PARENT}\n[exited with code 0]\n"),
        format!(
            "{}\nsession id: {CHILD}\n[exited with code 0]\n",
            "x".repeat(65536)
        ),
    ] {
        fs::write(&file, value)?;
        assert!(finished_job(&file).is_none());
    }
    fs::write(
        &file,
        format!("session id: {CHILD}\r\n[exited with code 0]\r\n"),
    )?;
    let mut child = Entry::new("codex", CHILD, tmp.path().into(), &file, "job").unwrap();
    let mut e = Evidence::default();
    e.proof.push(Proof::Job {
        path: file.clone(),
        piped: None,
        start: 50,
        resolved: Default::default(),
    });
    let mut claims = Claims::new(tmp.path());
    claims.add(&parent(), &e);
    child.started = Some(51);
    assert!(claims.owner(&child).is_none());
    child.exec = true;
    for t in [49, 30_051] {
        child.started = Some(t);
        assert!(claims.owner(&child).is_none())
    }
    child.started = Some(30_050);
    assert!(claims.owner(&child) == Some(&parent()));
    fs::remove_file(&file)?;
    let mut after = Claims::new(tmp.path());
    after.add(&parent(), &e);
    assert!(after.owner(&child) == Some(&parent()));
    Ok(())
}

#[test]
fn pid_reuse_wrong_folders_and_failed_results_cannot_adopt_a_session() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join(".claude/sessions");
    fs::create_dir_all(&dir)?;
    let path = dir.join("4242.json");
    let stamp = millis(&json!("2026-12-31T19:03:01.000Z")).unwrap();
    let record = |t: i64, cwd: &Path| json!({"pid":4242,"procStart":((t+11_644_473_600_000)*10000).to_string(),"sessionId":CHILD,"cwd":cwd});
    let mut e = Evidence::default();
    let call = json!({"type":"assistant","timestamp":"2026-12-31T19:03:00Z","message":{"content":[{"type":"tool_use","name":"PowerShell","id":"launch","input":{"command":"Start-Process claude.exe"}}]}});
    let mut result = json!({"type":"user","timestamp":"2026-12-31T19:03:02Z","message":{"content":[{"type":"tool_result","tool_use_id":"launch","content":"waiting for .claude/sessions/4242.json","is_error":true}]}});
    let match_result = |e: &Evidence, t, cwd: &Path| -> Result<bool> {
        fs::write(&path, record(t, cwd).to_string())?;
        let child = Entry::new("claude", CHILD, tmp.path().into(), &path, "session").unwrap();
        let mut claims = Claims::new(tmp.path());
        claims.add(&parent(), e);
        Ok(claims.owner(&child) == Some(&parent()))
    };
    e.observe(&parent(), &call);
    e.observe(&parent(), &result);
    assert!(!match_result(&e, stamp, tmp.path())?);
    result["message"]["content"][0]["is_error"] = false.into();
    e.observe(&parent(), &call);
    e.observe(&parent(), &result);
    assert!(!match_result(&e, stamp - 5000, tmp.path())?);
    assert!(!match_result(&e, stamp, &dir)?);
    assert!(match_result(&e, stamp, tmp.path())?);
    Ok(())
}

#[test]
fn contradictory_parent_cycles_stay_visible_as_separate_roots() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("test");
    fs::write(&path, "")?;
    let mut entries = vec![];
    let mut claims = Claims::new(tmp.path());
    let mut visible = vec![];
    let mut rows = vec![];
    for (sid, owner) in [(PARENT, CHILD), (CHILD, PARENT)] {
        let mut e = Entry::new("claude", sid, tmp.path().into(), &path, "one").unwrap();
        e.started = Some(1);
        rows.push(json!({"id":desktop_id(&e.lead),"external":true}));
        visible.push(e.lead.clone());
        entries.push(e);
        claims.links.insert(
            ("claude", sid.into()),
            vec![(
                Owner {
                    root: owner.into(),
                    side: None,
                },
                Check::Created {
                    cwd: None,
                    start: 0,
                    end: 2,
                },
            )],
        );
    }
    attach(&visible, &entries, &claims, &mut rows);
    assert!(rows.iter().all(|r| r["parent"].is_null()));
    Ok(())
}
