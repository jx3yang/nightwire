use super::*;

#[test]
fn resend_replays_locally_even_during_a_turn() {
    let (mut s, mut rx) = fixture();
    s.history.update(
        &json!({"state":"Running","owned":true,"steer":"T","source":"provider","messages":[
            {"mid":"work","role":"Codex","text":"Latest response"},
            {"mid":"me","role":"You","text":"Follow-up"}
        ]}),
        "Codex",
        false,
    );
    s.draft().text = "/resend".into();
    s.write(false);
    assert_eq!(s.replay.unwrap().1, "Latest response");
    assert!(rx.try_recv().is_err());
}

#[test]
fn async_button_immediately_steers_the_right_turn_without_the_draft() {
    for size in [vec2(420., 555.), vec2(1060., 720.)] {
        let (mut s, mut rx) = fixture();
        s.history.update(&json!({"state":"Running","owned":true,"steer":"T","source":"provider","messages":[
            {"mid":"q","role":"Codex","text":"Format?\n- HTML\n- CSV","questions":[{"title":"Format?","options":["HTML","CSV"]}]},
            {"mid":"work","role":"Codex","text":"Still checking."}
        ]}),"Codex",false);
        s.draft().text = "Include data.".into();
        let ctx = Context::default();
        let mut ui = view::Desktop::new(&ctx);
        {
            let mut paint = |events| painted(&ctx, &mut ui, &mut s, size, events);
            paint(vec![]);
            let labels = paint(vec![]);
            let at = point(&labels, "CSV");
            assert!(at.x < size.x && at.y < size.y);
            paint(pointer(at, true));
            paint(pointer(at, false));
            assert_eq!(s.draft().text, "Include data.");
        }
        let job = rx.try_recv().unwrap();
        assert_eq!(job.body["op"], "steer");
        assert_eq!(job.body["prompt"], "CSV");
        assert_eq!(job.body["steer"], "T");
        assert!(job.body.get("question").is_none());
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn answer_card_responds_to_option_click_or_typed_enter_and_leaves_a_steering_draft_alone() {
    for (size, option) in [(vec2(420., 555.), true), (vec2(1060., 720.), false)] {
        let (mut s, mut rx) = fixture();
        s.draft().text = "separate message".into();
        s.history.update(
            &json!({"state":"Running","messages":[],"owned":true,"steer":"turn",
            "question":{"key":"question","text":"Which file?","options":["Left","Right"]}}),
            "Codex",
            false,
        );
        let ctx = Context::default();
        let mut ui = view::Desktop::new(&ctx);
        let mut paint = |events| painted(&ctx, &mut ui, &mut s, size, events);
        paint(vec![]);
        let at = point(&paint(vec![]), "Answer");
        paint(pointer(at, true));
        paint(pointer(at, false));
        paint(vec![]);
        let labels = paint(vec![]);
        let at = point(
            &labels,
            if option {
                "Right"
            } else {
                "Type your own answer…"
            },
        );
        paint(pointer(at, true));
        paint(pointer(at, false));
        if !option {
            paint(vec![Event::Text("Other file".into())]);
            paint(vec![press(Key::Enter, Modifiers::NONE)]);
        }
        let job = rx.try_recv().unwrap();
        assert_eq!(job.body["op"], "answer");
        assert_eq!(
            job.body["prompt"],
            if option { "Right" } else { "Other file" }
        );
        assert_eq!(s.draft().text, "separate message");
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn an_answer_is_separate_from_the_composer_and_a_delayed_receipt_cannot_close_the_next_question() {
    let (mut s, mut rx) = fixture();
    let mut page = json!({"state":"Running","messages":[],"owned":true,"steer":"A",
        "question":{"key":"first","text":"Which file?","options":["Left","Right"]}});
    s.history.update(&page, "Codex", false);
    s.draft().text = "still typing".to_owned();
    s.history.question.as_mut().unwrap().open = true;
    s.answer("Right".into());
    s.answer("Left".into());
    let reply = rx.try_recv().unwrap();
    assert_eq!(reply.body["op"], "answer");
    assert_eq!(reply.body["prompt"], "Right");
    assert_eq!(reply.body["question"], "first");
    assert_eq!(reply.body["steer"], "A");
    assert!(rx.try_recv().is_err());
    s.history.update(&page, "Codex", false);
    let q = s.history.question.as_ref().unwrap();
    assert!(q.open && q.sending);
    page["question"]["key"] = "next".into();
    s.history.update(&page, "Codex", false);
    s.reply((reply, Some(json!({"status":"answered"}))));
    assert_eq!(s.history.question.as_ref().unwrap().key, "next");
    s.answer("custom".into());
    s.reply((rx.try_recv().unwrap(), None));
    let q = s.history.question.as_ref().unwrap();
    assert!(q.uncertain && !q.sending);
    assert_eq!(q.answer, "custom");
    assert_eq!(s.draft().text, "still typing");
    page["owned"] = false.into();
    s.history.update(&page, "Codex", false);
    assert!(s.history.question.is_none());
}

#[test]
fn a_terminal_child_of_a_claude_subagent_returns_to_the_owning_lead() {
    let (mut s, mut rx) = fixture();
    s.sessions.push(json!({"id":"external-abc","agent":"codex","parent":"child:0:1","state":"Subagent","name":"Launched from Bash"}));
    s.select("external-abc");
    let read = rx.try_recv().unwrap();
    s.reply((read, Some(json!({"state":"Saved","messages":[]}))));
    assert!(s.is_child());
    assert_eq!(s.status(), "Subagent");
    assert!(!s.can_send());
    s.write(false);
    assert!(rx.try_recv().is_err());
    assert!(s.return_to_lead());
    assert_eq!(s.target.1, "linked:0");
}

#[test]
fn rejected_followup_survives_reopening_without_replaying_or_hiding_a_repeated_message() {
    let (mut s, mut rx) = fixture();
    let page = json!({"state":"Done","messages":[{"role":"You","text":"repeat","mid":"previous"}],
        "followups":[{"key":"later","state":"rejected","draft":{"mid":"sending:later","role":"You","text":"repeat"}}]});
    for _ in 0..2 {
        s.history.update(&page, "Claude", false);
        assert_eq!(s.history.messages.len(), 2);
        assert_eq!(s.history.messages[1].stamp, "Not delivered");
        assert!(s.history.followup.unwrap().contains("not delivered"));
    }
    assert!(rx.try_recv().is_err());
}

#[test]
fn claude_keeps_each_pending_bubble_on_reopen_until_its_own_transcript_row() {
    let (mut s, mut rx) = fixture();
    let receipt = |key: &str| {
        json!({"key":key,"state":"accepted","transcript":"pending",
        "draft":{"mid":format!("sending:{key}"),"text":"repeat","role":"You"}})
    };
    let mut page = json!({"state":"Running","owned":true,"steer":"active","source":"provider",
        "messages":[{"mid":"older","role":"You","text":"repeat"}],
        "followups":[receipt("two"),receipt("one")]});
    let keys =
        |h: &crate::history::History| h.messages.iter().map(|m| m.key.clone()).collect::<Vec<_>>();
    for _ in 0..2 {
        s.reset_history();
        assert_eq!(rx.try_recv().unwrap().body["op"], "read");
        for _ in 0..3 {
            s.history.update(&page, "Claude", false);
            assert_eq!(keys(&s.history), ["older", "sending:one", "sending:two"]);
            assert_eq!(s.history.messages[2].stamp, "Written to Claude");
        }
    }
    // Even a fresh copy of an unrelated identical prompt cannot consume either steer.
    page["messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"mid":"external","role":"You","text":"repeat"}));
    s.history.update(&page, "Claude", false);
    assert_eq!(
        keys(&s.history),
        ["older", "external", "sending:one", "sending:two"]
    );
    page["followups"][1] = json!({"key":"one","state":"recorded","transcript":"visible"});
    page["messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"mid":"one","role":"You","text":"repeat"}));
    s.history.update(&page, "Claude", false);
    assert_eq!(
        keys(&s.history),
        ["older", "external", "one", "sending:two"]
    );
    s.reset_history();
    assert_eq!(rx.try_recv().unwrap().body["op"], "read");
    s.history.update(&page, "Claude", false);
    assert_eq!(
        keys(&s.history),
        ["older", "external", "one", "sending:two"]
    );
    page["followups"][0] = json!({"key":"two","state":"recorded","transcript":"visible"});
    page["messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"mid":"two","role":"You","text":"repeat"}));
    for _ in 0..2 {
        s.history.update(&page, "Claude", false);
        assert_eq!(keys(&s.history), ["older", "external", "one", "two"]);
    }
    assert!(
        rx.try_recv().is_err(),
        "history reads must never replay an input"
    );
}

#[test]
fn enter_steers_the_live_turn_then_stop_remains_available() {
    let (mut s, mut rx) = fixture();
    let ctx = Context::default();
    let mut ui = view::Desktop::new(&ctx);
    let mut page = json!({"messages":[], "state":"Running","owned":true,"steer":"active"});
    s.history.update(&page, "codex", false);
    frame(&ctx, &mut ui, &mut s, vec![]);
    frame(
        &ctx,
        &mut ui,
        &mut s,
        vec![Event::Text("change plans".into())],
    );
    frame(
        &ctx,
        &mut ui,
        &mut s,
        vec![press(Key::Enter, Modifiers::NONE)],
    );
    let job = rx.try_recv().unwrap();
    assert_eq!(job.body["op"], "steer");
    assert_eq!(job.body["steer"], "active");
    assert_eq!(job.body["prompt"], "change plans");
    assert!(job.body.get("model").is_none() && job.body.get("effort").is_none());
    let key = job.body["request_id"].clone();
    s.reply((job, Some(json!({"status":"steering","steer":"active"}))));
    assert!(s.draft().text.is_empty());
    assert_eq!(s.history.messages.last().unwrap().stamp, "Steering…");
    page["followups"] = json!([{"key":key,"state":"accepted"}]);
    s.history.update(&page, "codex", false);
    assert_eq!(s.history.messages.last().unwrap().stamp, "Accepted");
    page["followups"][0]["state"] = "recorded".into();
    page["messages"] = json!([{"mid":"first","role":"You","text":"change plans"}]);
    s.history.update(&page, "codex", false);
    assert_eq!(s.history.messages.len(), 1);
    assert_eq!(s.history.messages[0].key, "first");
    while rx.try_recv().is_ok() {}
    s.write(true);
    let stop = rx.try_recv().unwrap();
    assert_eq!(stop.body["op"], "stop");
    assert_eq!(stop.body["target_turn"], "active");
}

#[test]
fn identical_steers_survive_slow_pages_and_never_retarget_after_a_lost_reply() {
    let (mut s, mut rx) = fixture();
    let mut page = json!({"messages":[],"state":"Running","owned":true,"steer":"active"});
    s.history.update(&page, "codex", false);
    for key in ["a", "b"] {
        s.history
            .acknowledge("again", key, vec![], Some("active"), true);
    }
    page["messages"] = json!([{"role":"You","text":"again","mid":"one"}]);
    for _ in 0..2 {
        s.history.update(&page, "codex", false);
        assert_eq!(s.history.messages.len(), 2);
        assert_eq!(s.history.messages[1].key, "sending:b");
    }
    page["messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"role":"You","text":"again","mid":"two"}));
    s.history.update(&page, "codex", false);
    assert_eq!(s.history.messages.len(), 2);
    assert_eq!(s.history.messages[1].key, "two");
    s.draft().text = "one more".into();
    s.write(false);
    let sent = rx.try_recv().unwrap();
    let key = sent.body["request_id"].clone();
    s.reply((sent, None));
    page["steer"] = "new".into();
    s.history.update(&page, "codex", false);
    while rx.try_recv().is_ok() {}
    s.write(false);
    let retry = rx.try_recv().unwrap();
    assert_eq!(retry.body["request_id"], key);
    assert_eq!(retry.body["steer"], "active");
    s.reply((retry, Some(json!({"status":"turn ended"}))));
    assert_eq!(s.draft().text, "one more");
    assert!(s.draft().notice.contains("ended"));
}

#[test]
fn older_hosts_and_other_writers_never_receive_a_new_turn_as_a_steer() {
    for owned in [true, false] {
        let (mut s, mut rx) = fixture();
        s.history
            .update(&json!({"state":"Running","owned":owned}), "codex", false);
        s.draft().text = "keep".into();
        s.write(false);
        assert!(rx.try_recv().is_err());
        assert_eq!(s.draft().text, "keep");
    }
}

#[test]
fn async_buttons_keep_authored_text_support_multiple_questions_and_never_run_commands() {
    let (mut s, mut rx) = fixture();
    let mut row = json!({"role":"Codex","mid":"prompts","text":"Format?\n- CSV\n- HTML\n\nLocation?\n- Here\n- There","questions":[
        {"title":"Format?","options":["CSV","HTML"]},{"title":"Location?","options":["Here","There"]}
    ]});
    let ctx = Context::default();
    let mut ui = view::Desktop::new(&ctx);
    let mut pick = |s: &mut super::super::State, label: &str| {
        let mut paint = |events| painted(&ctx, &mut ui, s, vec2(1060., 720.), events);
        paint(vec![]);
        let at = point(&paint(vec![]), label);
        paint(pointer(at, true));
        paint(pointer(at, false));
    };
    s.history
        .update(&json!({"messages":[row],"state":"Done"}), "Codex", false);
    s.draft().text = "CSV".into();
    pick(&mut s, "There");
    pick(&mut s, "Here");
    assert!(rx.try_recv().is_err());
    pick(&mut s, "HTML");
    assert_eq!(s.draft().text, "CSV");
    assert_eq!(rx.try_recv().unwrap().body["prompt"], "1. HTML\n2. Here");
    let (mut s, mut rx) = fixture();
    row["questions"] = json!([{"title":"Which example?","options":["/clear","/status"]}]);
    row["text"] = "Which example?\n- /clear\n- /status".into();
    s.history
        .update(&json!({"messages":[row],"state":"Done"}), "Codex", false);
    s.draft().text.clear();
    pick(&mut s, "/clear");
    let job = rx.try_recv().unwrap();
    assert_eq!(job.body["op"], "send");
    assert_eq!(job.body["prompt"], "My reply is /clear");
}

#[test]
fn koji_echo_matches_before_a_trailing_agent_card_without_swallowing_repeats() {
    let (mut s, _rx) = fixture();
    let mut page = json!({"source":"provider","state":"Running","owned":true,"messages":[
        {"role":"You","text":"repeat","mid":"koji:0"},
        {"role":"Agent · Outgoing","text":"report","mid":"mail:one"}
    ]});
    s.history.update(&page, "Koji", false);
    s.history.acknowledge("repeat", "abc", vec![], None, false);
    s.history.update(&page, "Koji", false);
    assert_eq!(s.history.messages.len(), 3);
    page["messages"]
        .as_array_mut()
        .unwrap()
        .insert(1, json!({"role":"You","text":"repeat","mid":"koji:2"}));
    for _ in 0..2 {
        s.history.update(&page, "Koji", false);
        assert_eq!(s.history.messages.len(), 3);
        assert_eq!(s.history.messages[1].key, "koji:2");
        assert_eq!(s.history.messages[2].key, "mail:one");
    }
}
