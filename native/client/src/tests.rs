use super::*;
use egui::*;
use tokio::sync::mpsc::UnboundedReceiver;

mod pictures;
#[path = "snapshots.rs"]
mod snapshots;
mod steering;

pub(super) fn fixture() -> (super::State, UnboundedReceiver<Job>) {
    let (jobs, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let (_, replies) = std::sync::mpsc::channel();
    let mut state = super::State::new(
        vec!["This PC".into(), "Studio".into()],
        Transport { jobs, replies },
        true,
    );
    let mut rows = vec![
        json!({"id":NEW,"agent":"codex"}),
        json!({"id":"new:koji","agent":"koji"}),
        json!({"id":"new:claude","agent":"claude"}),
    ];
    for (i, (name, agent, status)) in [
        ("Nightwire", "codex", "Complete"),
        ("Orbital mechanics", "claude", "Working"),
        ("Studio lights", "koji", "Done"),
        ("Render pipeline", "codex", "Idle"),
        ("Tone mapping", "claude", "Done"),
        ("Notebook redesign", "codex", "Done"),
        ("Audio playground", "koji", "Idle"),
        ("Games", "codex", "Done"),
        ("Library", "codex", "Done"),
        ("Power tools", "codex", "Done"),
        ("Ideas", "claude", "Done"),
    ]
    .into_iter()
    .enumerate()
    {
        rows.push(json!({"id":format!("linked:{i}"),"agent":agent,"name":name,"state":status}));
    }
    for (i, name) in ["Layout", "Performance", "Verification"]
        .into_iter()
        .enumerate()
    {
        rows.push(json!({"id":format!("child:0:{i}"),"parent":"linked:0","agent":"codex","name":name,"state":"Subagent"}));
    }
    state.refresh();
    state.reply((rx.try_recv().unwrap(),Some(json!({"catalog":{"codex":{"default_model":"gpt-6.3-astra","models":["gpt-6.3-astra","gpt-6.2"],"efforts":["low","medium","high"],"default_effort":"high"}},"sessions":rows,"health":"1 active | 7.3 GiB RAM available"}))));
    let messages = json!({"source":"provider","messages":[
        {"mid":"1","role":"You","text":"How did the latency tests turn out?","timestamp":"2026-12-31T16:42:00Z"},
        {"mid":"2","role":"Codex","text":"**Session warming** helped the most on the first reply.\n\n| Test | Cold | Warm |\n|---|---:|---:|\n| First output | 2.8 s | 1.1 s |\n| Steering | 180 ms | 85 ms |\n\nI kept the original samples in metrics.json for comparison.","timestamp":"2026-12-31T16:42:13Z"},
        {"mid":"3","role":"You","text":"Show me how you calculated the improvement.","timestamp":"2026-12-31T16:43:00Z"},
        {"mid":"4","role":"Codex","text":"The median dropped by **61%**. Here’s the calculation.\n\n\\[\\frac{2.8 - 1.1}{2.8}\\times100\\% \\approx 60.7\\%\\]","timestamp":"2026-12-31T16:43:08Z"}
    ],"state":"Complete"});
    state.reply((rx.try_recv().unwrap(), Some(messages)));
    (state, rx)
}
fn frame(ctx: &Context, desktop: &mut view::Desktop, state: &mut super::State, events: Vec<Event>) {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1100., 780.))),
        events,
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| desktop.show(ctx, state));
}
fn press(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        modifiers,
        physical_key: None,
        pressed: true,
        repeat: false,
    }
}

#[test]
fn home_button_and_chat_navigation_preserve_the_editor() {
    let (mut s, mut rx) = fixture();
    let ctx = Context::default();
    let mut desktop = view::Desktop::new(&ctx);
    s.draft().text = "Unsent".into();
    let mut paint =
        |s: &mut State, events| painted(&ctx, &mut desktop, s, vec2(1140., 800.), events);
    paint(&mut s, vec![]);
    let labels = paint(&mut s, vec![]);
    let home = point(&labels, "Home");
    paint(&mut s, pointer(home, true));
    paint(&mut s, pointer(home, false));
    let labels = paint(&mut s, vec![]);
    assert!(s.home.open);
    assert!(
        labels
            .iter()
            .any(|(name, _, _)| name == "Host update needed")
    );
    assert!(rx.try_recv().is_err());
    let chat = point(&labels, "Nightwire");
    paint(&mut s, pointer(chat, true));
    paint(&mut s, pointer(chat, false));
    assert!(!s.home.open);
    assert_eq!(s.draft().text, "Unsent");
}

#[test]
fn home_keeps_chat_unread_draft_and_scopes_results_to_the_selected_machine() {
    let (mut s, mut rx) = fixture();
    let ctx = Context::default();
    let mut desktop = view::Desktop::new(&ctx);
    s.home.supported = true;
    s.draft().text = "keep my draft".into();
    s.history.unread_version = Some(10);
    frame(
        &ctx,
        &mut desktop,
        &mut s,
        vec![press(Key::Num1, Modifiers::COMMAND)],
    );
    assert!(s.home.open);
    assert!(rx.try_recv().is_err());
    let _ = ctx.run(Default::default(), |ctx| s.tick(ctx));
    let job = rx.try_recv().unwrap();
    assert_eq!(job.body, json!({"op":"home"}));
    assert_eq!(s.history.unread_version, Some(10));
    assert_eq!(s.draft().text, "keep my draft");
    s.switch(1);
    s.reply((job, Some(json!({"system":{"host_total":100}}))));
    assert!(s.home.data.is_null());
    assert!(s.home.open);
    frame(
        &ctx,
        &mut desktop,
        &mut s,
        vec![press(Key::Escape, Modifiers::NONE)],
    );
    assert!(!s.home.open);
}

#[test]
fn access_label_comes_from_the_selected_host_and_never_carries_over() {
    let (mut client, mut jobs) = fixture();
    assert_eq!(client.desktop_access, None);
    for (mode, expected) in [
        ("full", Some("Full host")),
        ("workspace", Some("Workspace write")),
        ("ask", Some("Approval required")),
        ("other", None),
        ("full", Some("Full host")),
    ] {
        client.refresh();
        let job = jobs.try_recv().unwrap();
        let response = json!({"sessions":client.sessions,"desktop_access":mode});
        client.reply((job, Some(response)));
        assert_eq!(client.desktop_access, expected);
    }
    client.switch(1);
    assert_eq!(client.desktop_access, None);
}

#[test]
fn only_visible_latest_page_is_acknowledged() {
    let (mut client, mut jobs) = fixture();
    client.history.unread_version = Some(7);
    client.mark_visible(false);
    client.history.reading_back = true;
    client.mark_visible(true);
    client.history.reading_back = false;
    client.history.deferred_tail = true;
    client.mark_visible(true);
    assert!(jobs.try_recv().is_err());
    client.history.deferred_tail = false;
    client.mark_visible(true);
    client.mark_visible(true);
    let job = jobs.try_recv().unwrap();
    assert_eq!(job.body, json!({"op":"seen","id":"linked:0","version":7}));
    assert!(jobs.try_recv().is_err());
    let row = client
        .sessions
        .iter_mut()
        .find(|r| r["id"] == "linked:0")
        .unwrap();
    row["version"] = 8.into();
    row["unread"] = true.into();
    client.reply((job, Some(json!({"unread":false}))));
    assert_eq!(client.row().unwrap()["unread"], true);
}

#[test]
fn editor_word_deletion_newline_and_send() {
    let (mut state, mut rx) = fixture();
    let ctx = Context::default();
    let mut ui = view::Desktop::new(&ctx);
    frame(&ctx, &mut ui, &mut state, vec![]);
    frame(
        &ctx,
        &mut ui,
        &mut state,
        vec![Event::Text("hello world".into())],
    );
    frame(
        &ctx,
        &mut ui,
        &mut state,
        vec![press(Key::Backspace, Modifiers::CTRL)],
    );
    assert_eq!(state.draft().text, "hello ");
    frame(
        &ctx,
        &mut ui,
        &mut state,
        vec![press(Key::Enter, Modifiers::SHIFT)],
    );
    assert_eq!(state.draft().text, "hello \n");
    assert!(rx.try_recv().is_err());
    // Release the first keystroke so the next press is not an OS repeat.
    frame(
        &ctx,
        &mut ui,
        &mut state,
        vec![Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::SHIFT,
        }],
    );
    frame(
        &ctx,
        &mut ui,
        &mut state,
        vec![press(Key::Enter, Modifiers::NONE)],
    );
    let job = rx.try_recv().unwrap();
    assert_eq!(job.body["op"], "send");
    assert_eq!(job.body["prompt"], "hello \n");
    assert_eq!(job.body["id"], "linked:0");
    assert!(rx.try_recv().is_err());
}

#[test]
fn stale_messages_and_child_actions_never_retarget_a_send() {
    let (mut s, mut rx) = fixture();
    s.draft().text = "first".into();
    s.write(false);
    let send = rx.try_recv().unwrap();
    assert_eq!(send.body["id"], "linked:0");
    s.select("linked:2");
    let late = rx.try_recv().unwrap();
    s.select("child:0:1");
    let child = rx.try_recv().unwrap();
    s.write(true);
    s.write(false);
    assert!(rx.try_recv().is_err());
    s.reply((
        child,
        Some(json!({"state":"Subagent","messages":[{"text":"child","role":"Lead"}]})),
    ));
    s.reply((late, Some(json!({"answer":"stale"}))));
    assert_eq!(s.history.messages[0].text, "child");
    s.reply((send, Some(json!({"status":"busy"}))));
    assert!(s.draft().text.is_empty());
    s.select("linked:0");
    assert_eq!(s.draft().text, "first");
    assert!(s.draft().notice.contains("saved"));
}
#[test]
fn unconfirmed_delivery_reuses_receipt_for_unchanged_draft() {
    let (mut s, mut rx) = fixture();
    s.draft().text = "Hello".into();
    s.write(false);
    let job = rx.try_recv().unwrap();
    let key = job.body["request_id"].clone();
    s.reply((job, None));
    assert_eq!(rx.try_recv().unwrap().body["op"], "list");
    s.write(false);
    let again = rx.try_recv().unwrap();
    assert_eq!(again.body["request_id"], key);
    s.reply((again, Some(json!({"status":"accepted","id":"linked:0"}))));
    assert!(s.draft().text.is_empty());
}

fn stroke(key: Key, modifiers: Modifiers) -> Vec<Event> {
    vec![
        press(key, modifiers),
        Event::Key {
            key,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers,
        },
    ]
}
#[test]
fn returning_from_a_nested_agent_targets_the_real_lead() {
    let (mut s, mut rx) = fixture();
    s.sessions.push(json!({"id":"child:0:12","parent":"child:0:1","agent":"codex","state":"Subagent","name":"Nested"}));
    s.select("child:0:12");
    let _ = rx.try_recv().unwrap();
    assert_eq!(s.lead().unwrap()["id"], "linked:0");
    assert!(s.return_to_lead());
    assert_eq!(s.target.1, "linked:0");
    let _ = rx.try_recv().unwrap();
    s.draft().text = "Tell me more".into();
    s.write(false);
    let job = rx.try_recv().unwrap();
    assert_eq!(job.body["id"], "linked:0");
    s.reply((job, Some(json!({"status":"accepted","id":"linked:0"}))));
    assert_eq!(s.history.messages.last().unwrap().text, "Tell me more");
    let read = rx.try_recv().unwrap();
    s.reply((read,Some(json!({"owned":true,"messages":[{"role":"You","text":"Tell me more","mid":"item:123"}]}))));
    assert_eq!(s.history.messages.len(), 1);
    assert_eq!(s.history.messages[0].key, "item:123");
}
#[test]
fn ctrl_k_opens_the_match_and_ctrl_n_preserves_the_original_draft() {
    let (mut s, mut rx) = fixture();
    let ctx = Context::default();
    let mut ui = view::Desktop::new(&ctx);
    frame(&ctx, &mut ui, &mut s, vec![]);
    frame(&ctx, &mut ui, &mut s, vec![Event::Paste("keep me".into())]);
    frame(&ctx, &mut ui, &mut s, stroke(Key::K, Modifiers::COMMAND));
    frame(&ctx, &mut ui, &mut s, vec![Event::Text("mechanics".into())]);
    frame(&ctx, &mut ui, &mut s, stroke(Key::Enter, Modifiers::NONE));
    assert_eq!(s.target.1, "linked:1");
    assert_eq!(rx.try_recv().unwrap().body["op"], "read");
    frame(&ctx, &mut ui, &mut s, stroke(Key::N, Modifiers::COMMAND));
    assert!(s.is_new());
    s.select("linked:0");
    assert_eq!(s.draft().text, "keep me");
}
#[test]
fn paging_up_preserves_the_first_visible_message_on_prepend_and_refresh() {
    let (mut s, mut rx) = fixture();
    let ctx = Context::default();
    let mut ui = view::Desktop::new(&ctx);
    let page = |range: std::ops::Range<usize>| {
        let messages=range.map(|i|json!({"mid":format!("line:{i}"),"role":if i%2==0{"You"}else{"Codex"},"text":format!("Message {i}\nAnother line")})).collect::<Vec<_>>();
        json!({"messages":messages,"before":"line:20","state":"Complete"})
    };
    s.history = Default::default();
    s.history.update(&page(20..40), "Codex", false);
    for _ in 0..4 {
        frame(&ctx, &mut ui, &mut s, vec![]);
    }
    assert!(ui.timeline.at_end);
    for _ in 0..10 {
        frame(&ctx, &mut ui, &mut s, stroke(Key::PageUp, Modifiers::NONE));
        if s.reading() {
            break;
        }
    }
    assert!(!ui.timeline.at_end);
    let older = rx.try_recv().unwrap();
    assert_eq!(older.body["before"], "line:20");
    // Paging can land on the earlier-messages button. Its space can then
    // reveal part of row 19 above row 20. Check the original message's
    // screen position directly, including when that button disappears.
    let size = vec2(1100., 780.);
    let anchor = |ui: &mut view::Desktop, s: &mut State| {
        let labels = painted(&ctx, ui, s, size, vec![]);
        point(&labels, "Message 20\nAnother line")
    };
    assert_eq!(ui.timeline.first_visible.as_ref().unwrap().0, "line:20");
    let before = anchor(&mut ui, &mut s);
    let mut earlier = page(0..20);
    earlier["before"] = Value::Null;
    s.reply((older, Some(earlier)));
    for _ in 0..3 {
        frame(&ctx, &mut ui, &mut s, vec![]);
    }
    let after = anchor(&mut ui, &mut s);
    assert!(before.distance(after) < 2., "{before:?} vs {after:?}");
    s.history.update(&page(21..41), "Codex", false);
    let refreshed = anchor(&mut ui, &mut s);
    assert!(
        before.distance(refreshed) < 2.,
        "{before:?} vs {refreshed:?}"
    );
    frame(&ctx, &mut ui, &mut s, stroke(Key::End, Modifiers::COMMAND));
    frame(&ctx, &mut ui, &mut s, vec![]);
    assert!(ui.timeline.at_end);
}

#[test]
fn composing_a_new_chat_is_local_to_its_machine_until_acknowledged() {
    let (mut state, mut rx) = fixture();
    state.select(NEW);
    state.settings.choose(view::AGENT, 1);
    state.draft().text = "Ready for a test".into();
    state.write(false);
    let job = rx.try_recv().unwrap();
    assert_eq!(job.body["id"], "new:claude");
    state.write(false);
    assert!(rx.try_recv().is_err());
    state.reply((job, Some(json!({"status":"accepted","id":"native-chat"}))));
    let first = rx.try_recv().unwrap();
    let second = rx.try_recv().unwrap();
    assert_eq!(first.body["op"], "read");
    assert_eq!(first.body["id"], "native-chat");
    assert_eq!(second.body["op"], "list");
    assert!(rx.try_recv().is_err());
    assert_eq!(state.row().unwrap()["agent"], "claude");
    assert_eq!(
        state.history.messages.last().unwrap().text,
        "Ready for a test"
    );
    state.draft().text = "Next draft".into();
    state.switch(1);
    let switched = rx.try_recv().unwrap();
    state.reply((second, Some(json!({"sessions":[]}))));
    state.reply((first, Some(json!({"answer":"old host"}))));
    state.reply((
        switched,
        Some(json!({"sessions":[{"name":"Other","id":"native-chat","agent":"codex"}]})),
    ));
    assert_eq!(state.target, (1, "native-chat".into()));
    assert_eq!(state.settings.label(view::AGENT), "Codex");
    assert!(state.history.messages.is_empty());
    assert_eq!(state.draft().text, "");
}
#[test]
fn select_all_paste_and_holding_enter_do_not_duplicate_a_retry() {
    let (mut state, mut rx) = fixture();
    let ctx = Context::default();
    let mut ui = view::Desktop::new(&ctx);
    frame(&ctx, &mut ui, &mut state, vec![]);
    frame(
        &ctx,
        &mut ui,
        &mut state,
        vec![Event::Text("original".into())],
    );
    frame(
        &ctx,
        &mut ui,
        &mut state,
        stroke(Key::A, Modifiers::COMMAND),
    );
    frame(
        &ctx,
        &mut ui,
        &mut state,
        vec![Event::Paste("replacement".into())],
    );
    assert_eq!(state.draft().text, "replacement");
    frame(
        &ctx,
        &mut ui,
        &mut state,
        vec![press(Key::Enter, Modifiers::NONE)],
    );
    let job = rx.try_recv().unwrap();
    assert_eq!(job.body["prompt"], "replacement");
    state.reply((job, Some(json!({"status":"busy"}))));
    let _ = rx.try_recv().unwrap();
    frame(
        &ctx,
        &mut ui,
        &mut state,
        vec![press(Key::Enter, Modifiers::NONE)],
    );
    assert!(rx.try_recv().is_err());
    assert_eq!(state.draft().text, "replacement");
}
#[test]
fn closing_with_a_draft_requires_explicit_discard() {
    let (mut state, _rx) = fixture();
    let ctx = Context::default();
    let mut ui = view::Desktop::new(&ctx);
    state.draft().text = "keep me".into();
    state.select("linked:1");
    let mut raw = RawInput::default();
    raw.viewports
        .get_mut(&ViewportId::ROOT)
        .unwrap()
        .events
        .push(ViewportEvent::Close);
    let output = ctx.run(raw, |ctx| ui.show(ctx, &mut state));
    assert!(
        output.viewport_output[&ViewportId::ROOT]
            .commands
            .iter()
            .any(|c| matches!(c, ViewportCommand::CancelClose))
    );
}

#[test]
fn the_next_draft_survives_both_slow_creation_and_failed_delivery() {
    let (mut s, mut rx) = fixture();
    s.select(NEW);
    s.settings.choose(view::AGENT, 2);
    s.draft().text = "First".into();
    s.write(false);
    let create = rx.try_recv().unwrap();
    assert_eq!(create.body["id"], "new:koji");
    assert_eq!(create.body["prompt"], "First");
    assert!(s.draft().text.is_empty());
    s.draft().text = "Second".into();
    s.reply((create, Some(json!({"status":"started","id":"new-thread"}))));
    assert_eq!(s.draft().text, "Second");
    assert_eq!(s.history.messages.last().unwrap().text, "First");
    s.select(NEW);
    assert_eq!(s.settings.label(view::AGENT), "Codex");
    assert!(s.draft().text.is_empty());
    s.select("new-thread");
    assert_eq!(s.draft().text, "Second");
    // Koji accepts the next draft only once the original turn is done.
    s.history
        .update(&json!({"state":"Done","messages":[]}), "koji", false);
    while rx.try_recv().is_ok() {}
    s.write(false);
    let send = rx.try_recv().unwrap();
    assert_eq!(send.body["prompt"], "Second");
    s.draft().text = "Third".into();
    s.reply((send, None));
    assert_eq!(s.draft().text, "Second\nThird");
    assert!(s.draft().notice.contains("unconfirmed"));
}

#[test]
fn draft_model_and_effort_are_scoped_to_the_chat() {
    let (mut s, _rx) = fixture();
    s.settings.choose(view::MODEL, 2);
    s.settings.choose(view::EFFORT, 1);
    s.select(NEW);
    assert_eq!(s.settings.label(view::MODEL), "gpt-6.3-astra");
    s.settings.choose(view::AGENT, 1);
    s.select("linked:3");
    assert_eq!(s.settings.label(view::EFFORT), "high effort");
    s.select("linked:0");
    assert_eq!(s.settings.label(view::MODEL), "gpt-6.2");
    assert_eq!(s.settings.label(view::EFFORT), "low effort");
    s.select(NEW);
    assert_eq!(s.settings.label(view::AGENT), "Claude");
}

#[test]
fn switching_index_format_cannot_evict_the_page_being_read() {
    let (mut s, _rx) = fixture();
    let ctx = Context::default();
    let mut ui = view::Desktop::new(&ctx);
    let page = |source: &str, n: usize| {
        let rows = (0..n)
            .map(|i| json!({"mid":format!("{source}:{i}"),"role":"You","text":format!("Row {i}")}))
            .collect::<Vec<_>>();
        json!({"messages":rows,"before":format!("{source}:0"),"state":"Working"})
    };
    s.history.update(&page("item", 28), "Codex", false);
    for _ in 0..3 {
        frame(&ctx, &mut ui, &mut s, vec![]);
    }
    frame(&ctx, &mut ui, &mut s, stroke(Key::PageUp, Modifiers::NONE));
    assert!(s.history.reading_back);
    let top = ui.timeline.first_visible.clone();
    s.history.update(&page("line", 30), "Codex", false);
    frame(&ctx, &mut ui, &mut s, vec![]);
    assert_eq!(ui.timeline.first_visible, top);
    assert_eq!(s.history.before.as_deref(), Some("item:0"));
    assert!(s.history.deferred_tail);
    s.next_read = Instant::now() + Duration::from_secs(10);
    frame(&ctx, &mut ui, &mut s, stroke(Key::End, Modifiers::COMMAND));
    frame(&ctx, &mut ui, &mut s, vec![]);
    assert!(!s.history.reading_back && !s.history.deferred_tail);
    assert!(s.next_read <= Instant::now());
    s.history.update(&page("line", 30), "Codex", false);
    assert_eq!(s.history.messages.len(), 30);
    assert_eq!(s.history.before.as_deref(), Some("line:0"));
}

#[test]
fn tab_cycles_visible_sessions_and_preserves_unsent_text() {
    let (mut state, _rx) = fixture();
    let ctx = Context::default();
    let mut ui = view::Desktop::new(&ctx);
    frame(&ctx, &mut ui, &mut state, vec![]);
    state.draft().text = "Review later".into();
    frame(
        &ctx,
        &mut ui,
        &mut state,
        stroke(Key::Tab, Modifiers::COMMAND),
    );
    assert_eq!(state.target.1, "linked:1");
    frame(
        &ctx,
        &mut ui,
        &mut state,
        stroke(Key::Tab, Modifiers::COMMAND | Modifiers::SHIFT),
    );
    assert_eq!(state.target.1, "linked:0");
    assert_eq!(state.draft().text, "Review later");
    frame(
        &ctx,
        &mut ui,
        &mut state,
        stroke(Key::K, Modifiers::COMMAND),
    );
    frame(
        &ctx,
        &mut ui,
        &mut state,
        vec![Event::Text("Performance".into())],
    );
    frame(
        &ctx,
        &mut ui,
        &mut state,
        stroke(Key::Enter, Modifiers::NONE),
    );
    assert_eq!(state.target.1, "child:0:1");
    frame(&ctx, &mut ui, &mut state, vec![]);
    frame(
        &ctx,
        &mut ui,
        &mut state,
        stroke(Key::Tab, Modifiers::COMMAND),
    );
    assert_eq!(state.target.1, "child:0:2");
}

#[test]
fn confirming_a_windows_ime_candidate_does_not_send_the_chat() {
    let (mut state, mut rx) = fixture();
    let ctx = Context::default();
    let mut ui = view::Desktop::new(&ctx);
    frame(&ctx, &mut ui, &mut state, vec![]);
    frame(&ctx, &mut ui, &mut state, vec![Event::Text("test ".into())]);
    frame(
        &ctx,
        &mut ui,
        &mut state,
        vec![
            Event::Ime(ImeEvent::Enabled),
            Event::Ime(ImeEvent::Preedit("shi".into())),
        ],
    );
    frame(
        &ctx,
        &mut ui,
        &mut state,
        stroke(Key::Enter, Modifiers::NONE),
    );
    assert!(rx.try_recv().is_err());
    let mut commit = vec![
        Event::Ime(ImeEvent::Commit("式".into())),
        Event::Ime(ImeEvent::Disabled),
    ];
    commit.extend(stroke(Key::Enter, Modifiers::NONE));
    frame(&ctx, &mut ui, &mut state, commit);
    assert!(rx.try_recv().is_err());
    frame(
        &ctx,
        &mut ui,
        &mut state,
        stroke(Key::Enter, Modifiers::NONE),
    );
    let sent = rx.try_recv().unwrap();
    assert_eq!(sent.body["prompt"], "test 式");
}

#[test]
fn compact_session_picker_enters_the_right_chat_and_keeps_a_draft() {
    let (mut state, mut rx) = fixture();
    let ctx = Context::default();
    let mut ui = view::Desktop::new(&ctx);
    let mut compact_frame = |events| {
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(420., 460.))),
            events,
            ..Default::default()
        };
        let _ = ctx.run(raw, |ctx| ui.show(ctx, &mut state));
    };
    compact_frame(vec![]);
    compact_frame(vec![Event::Text("stay".into())]);
    compact_frame(stroke(Key::K, Modifiers::COMMAND));
    compact_frame(vec![Event::Text("Orbital".into())]);
    compact_frame(stroke(Key::Enter, Modifiers::NONE));
    compact_frame(vec![]);
    compact_frame(vec![Event::Text("next".into())]);
    assert_eq!(rx.try_recv().unwrap().body["op"], "read");
    assert!(rx.try_recv().is_err());
    assert_eq!(state.target.1, "linked:1");
    assert_eq!(state.draft().text, "next");
    state.select("linked:0");
    assert_eq!(state.draft().text, "stay");
}

#[test]
fn resizing_preserves_the_first_visible_row_while_scrolled_up() {
    let (mut s, _rx) = fixture();
    let ctx = Context::default();
    let mut ui = view::Desktop::new(&ctx);
    let messages=(0..100).map(|i|json!({"mid":i.to_string(),"role":"Codex",
        "text":format!("Row {i} {}", "Long paragraphs wrap at a different point when the window shrinks. ".repeat(4))})).collect::<Vec<_>>();
    s.history
        .update(&json!({"messages":messages}), "Codex", false);
    for _ in 0..3 {
        frame(&ctx, &mut ui, &mut s, vec![]);
    }
    for _ in 0..3 {
        frame(&ctx, &mut ui, &mut s, stroke(Key::PageUp, Modifiers::NONE));
    }
    assert!(!ui.timeline.at_end);
    let (anchor, y) = ui.timeline.first_visible.clone().unwrap();
    for width in [966., 850., 725., 966., 1100.] {
        for _ in 0..3 {
            let raw = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 780.))),
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| ui.show(ctx, &mut s));
        }
        let (current, offset) = ui.timeline.first_visible.clone().unwrap();
        assert_eq!(current, anchor, "width {width}");
        assert!((y - offset).abs() < 3., "{y} vs {offset} at {width}");
    }
}

#[test]
fn a_pending_send_has_one_bubble_and_disappears_on_failure() {
    let (mut s, mut rx) = fixture();
    let ctx = Context::default();
    let mut ui = view::Desktop::new(&ctx);
    s.select(NEW);
    s.draft().text = "hello".into();
    s.write(false);
    let request = rx.try_recv().unwrap();
    frame(&ctx, &mut ui, &mut s, vec![]);
    let key = format!("sending:{}", request.body["request_id"].as_str().unwrap());
    assert_eq!(ui.timeline.first_visible.as_ref().unwrap().0, key);
    assert!(s.history.messages.is_empty());
    s.reply((request, None));
    assert!(!s.draft().sending());
    assert_eq!(s.draft().text, "hello");
    assert!(s.history.messages.is_empty());
    drop(rx);
    s.write(false);
    assert_eq!(s.draft().text, "hello");
    assert!(!s.draft().writing);
    assert!(!s.online);
}

#[test]
fn live_claude_discord_previews_give_way_to_the_recorded_followups() {
    let (mut s, mut rx) = fixture();
    s.select("linked:1");
    let mut page = json!({
        "source":"provider","state":"Running","messages":[
            {"mid":"line:1","role":"Claude","text":"Working"}
        ],"pending_inputs":["2026-01-01T00:01:02Z","2026-01-01T00:01:06Z"]
    });
    s.reply((rx.try_recv().unwrap(), Some(page.clone())));
    let preview = rx.try_recv().unwrap();
    assert_eq!(
        preview.body,
        json!({"op":"read","id":"linked:1","source":"discord"})
    );
    let discord = json!({"source":"discord","messages":[
        {"mid":"0","from_owner":true,"role":"You","text":"earlier","timestamp":"2026-01-01T00:00:00Z"},
        {"mid":"1","from_owner":true,"role":"You","text":"first","timestamp":"2026-01-01T00:01:00.900+00:00"},
        {"mid":"2","role":"You","text":"mirror","timestamp":"2026-01-01T00:01:01Z"},
        {"mid":"3","from_owner":true,"role":"You","text":"second","timestamp":"2026-01-01T00:01:05Z"},
        {"mid":"4","role":"Claude","text":"working","timestamp":"2026-01-01T00:01:06Z"}
    ]});
    s.reply((preview, Some(discord)));
    assert_eq!(s.history.previews.len(), 2);
    assert_eq!(s.history.previews[0].text, "first");
    assert_eq!(s.history.previews[1].text, "second");
    assert!(s.history.previews[0].stamp.starts_with("Discord · "));
    s.read(false);
    s.reply((rx.try_recv().unwrap(), Some(page.clone())));
    assert!(
        rx.try_recv().is_err(),
        "Don't poll Discord for an unchanged queue"
    );
    assert_eq!(s.history.previews.len(), 2);
    assert_eq!(s.history.source, "provider");
    page["pending_inputs"] = json!([]);
    page["messages"].as_array_mut().unwrap().extend([
        json!({"role":"You","text":"first","mid":"line:2"}),
        json!({"role":"You","text":"second","mid":"line:3"}),
    ]);
    s.read(false);
    s.reply((rx.try_recv().unwrap(), Some(page)));
    assert!(s.history.previews.is_empty());
    assert_eq!(s.history.messages.len(), 3);
    assert_eq!(s.history.messages[1].text, "first");
    assert_eq!(s.history.messages[2].text, "second");
    assert!(rx.try_recv().is_err());
}

#[test]
fn slow_preview_does_not_delay_or_duplicate_the_durable_input() {
    let (mut s, mut rx) = fixture();
    s.select("linked:1");
    let mut page = json!({"source":"provider","state":"Running",
        "pending_inputs":["2026-01-01T00:01:02Z"],"messages":[]});
    s.reply((rx.try_recv().unwrap(), Some(page.clone())));
    let preview = rx.try_recv().unwrap();
    assert!(!s.reading());
    s.read(false);
    page["messages"] =
        json!([{"role":"You","text":"here","timestamp":"2026-01-01T00:01:02Z","mid":"line:1"}]);
    s.reply((rx.try_recv().unwrap(), Some(page)));
    s.reply((preview,Some(json!({"source":"discord","messages":[
        {"mid":"1","from_owner":true,"role":"You","text":"here","timestamp":"2026-01-01T00:01:00Z"}
    ]}))));
    assert_eq!(s.history.messages.len(), 1);
    assert_eq!(s.history.messages[0].text, "here");
    assert!(s.history.previews.is_empty());
    assert!(rx.try_recv().is_err());
}

#[test]
fn missing_or_late_steer_previews_never_replace_the_selected_conversation() {
    let (mut s, mut rx) = fixture();
    s.select("linked:1");
    let mut page = json!({"source":"provider","state":"Working",
        "pending_inputs":["2026-01-01T00:01:02Z"],
        "messages":[{"mid":"line:1","role":"Claude","text":"working"}]});
    s.reply((rx.try_recv().unwrap(), Some(page.clone())));
    s.reply((rx.try_recv().unwrap(), None));
    assert!(!s.history.error);
    assert_eq!(s.history.messages[0].text, "working");
    page["pending_inputs"][0] = "2026-01-01T00:02:00Z".into();
    s.read(false);
    s.reply((rx.try_recv().unwrap(), Some(page)));
    let previous = rx.try_recv().unwrap();
    s.select("linked:0");
    s.reply((
        rx.try_recv().unwrap(),
        Some(json!({"source":"provider","messages":[{"mid":"1","role":"Codex","text":"active"}]})),
    ));
    s.reply((previous,Some(json!({"source":"discord","messages":[
        {"mid":"1","from_owner":true,"role":"You","text":"late","timestamp":"2026-01-01T00:02:00Z"}
    ]}))));
    assert!(s.history.previews.is_empty());
    assert_eq!(s.history.messages[0].text, "active");
    assert!(rx.try_recv().is_err());
}

#[test]
fn sidebar_gear_and_keyboard_open_the_same_settings_without_sending() {
    let (mut s, mut rx) = fixture();
    let ctx = Context::default();
    let mut ui = view::Desktop::new(&ctx);
    frame(&ctx, &mut ui, &mut s, vec![]);
    s.draft().text = "keep this draft".into();
    let pos = pos2(260., 729.);
    for pressed in [true, false] {
        frame(
            &ctx,
            &mut ui,
            &mut s,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
    }
    assert!(ui.settings_open);
    frame(&ctx, &mut ui, &mut s, vec![]);
    frame(&ctx, &mut ui, &mut s, stroke(Key::Enter, Modifiers::NONE));
    assert!(rx.try_recv().is_err());
    frame(&ctx, &mut ui, &mut s, stroke(Key::Escape, Modifiers::NONE));
    assert!(!ui.settings_open);
    frame(
        &ctx,
        &mut ui,
        &mut s,
        stroke(Key::Comma, Modifiers::COMMAND),
    );
    assert!(ui.settings_open);
    frame(&ctx, &mut ui, &mut s, stroke(Key::F1, Modifiers::NONE));
    assert!(!ui.settings_open);
    assert_eq!(s.draft().text, "keep this draft");
    assert!(rx.try_recv().is_err());
}

#[test]
fn organizing_a_running_lead_keeps_its_session_and_draft() {
    use library::Edit;
    let (mut s, mut rx) = fixture();
    let ctx = Context::default();
    let mut desktop = view::Desktop::new(&ctx);
    frame(&ctx, &mut desktop, &mut s, vec![]);
    s.draft().text = "unsubmitted".into();
    let id = s.target.clone();
    frame(&ctx, &mut desktop, &mut s, stroke(Key::F2, Modifiers::NONE));
    frame(&ctx, &mut desktop, &mut s, vec![]);
    frame(
        &ctx,
        &mut desktop,
        &mut s,
        vec![Event::Text("Workbench".into())],
    );
    frame(
        &ctx,
        &mut desktop,
        &mut s,
        stroke(Key::Enter, Modifiers::NONE),
    );
    assert_eq!(s.library.title(s.row().unwrap()), "Workbench");
    assert_eq!(s.target, id);
    assert_eq!(s.draft().text, "unsubmitted");
    assert!(rx.try_recv().is_err());
    s.organize(Edit::Session {
        id: "linked:0",
        title: "Workbench",
        folder: Some("Studio"),
    })
    .unwrap();
    s.organize(Edit::Toggle("Studio")).unwrap();
    assert!(
        s.organize(Edit::Session {
            id: "child:0:1",
            title: "",
            folder: Some("Other")
        })
        .is_err()
    );
    frame(&ctx, &mut desktop, &mut s, vec![]);
    frame(
        &ctx,
        &mut desktop,
        &mut s,
        stroke(Key::Tab, Modifiers::COMMAND),
    );
    assert_eq!(s.target.1, "linked:1");
    frame(
        &ctx,
        &mut desktop,
        &mut s,
        stroke(Key::K, Modifiers::COMMAND),
    );
    frame(
        &ctx,
        &mut desktop,
        &mut s,
        vec![Event::Text("Workbench".into())],
    );
    frame(
        &ctx,
        &mut desktop,
        &mut s,
        stroke(Key::Enter, Modifiers::NONE),
    );
    assert_eq!(s.target, id);
    assert_eq!(s.draft().text, "unsubmitted");
    assert!(!s.library.folders["Studio"]);
}

fn activity_fixture(s: &mut State) {
    for (id, folder, title) in [
        ("linked:0", "Development", "Desktop client"),
        ("linked:3", "Design", ""),
        ("linked:4", "Design", ""),
        ("linked:5", "Development", ""),
        ("linked:7", "Development", ""),
        ("linked:1", "Research", ""),
    ] {
        s.organize(library::Edit::Session {
            id,
            title,
            folder: Some(folder),
        })
        .unwrap();
    }
    s.catalog["codex"]["efforts"] = json!(["low", "medium", "high", "ultra", "persistent"]);
    s.catalog["codex"]["default_effort"] = "persistent".into();
    s.sync_settings();
    s.sessions
        .iter_mut()
        .find(|r| r["id"] == "linked:0")
        .unwrap()["state"] = "Running".into();
    let page = json!({
        "state":"Running","source":"provider","owned":true,"progress":{"text":"Running a command...","age":4},
        "messages":[
            {"mid":"i1","role":"You","text":"Check the startup time and make sure my draft survives a restart.","timestamp":"2026-12-31T17:20:35Z"},
            {"mid":"i2","role":"Codex","text":"I’ll measure a cold launch and a restart with two unsent messages.","timestamp":"2026-12-31T17:20:44Z"},
            {"mid":"i3","kind":"tool","text":"git status","shell":true,"status":"done","duration_ms":43,"timestamp":"2026-12-31T17:20:57Z"},
            {"mid":"i4","kind":"tool","text":"cargo check","shell":true,"status":"done","duration_ms":1278,"timestamp":"2026-12-31T17:21:03Z"},
            {"mid":"i5","kind":"tool","text":"cargo test","shell":true,"status":"done","duration_ms":2100,"timestamp":"2026-12-31T17:21:15Z"},
            {"mid":"i6","kind":"compaction","text":"Older context was summarized","timestamp":"2026-12-31T17:21:21Z"},
            {"mid":"i7","role":"Codex","text":"Both drafts came back in the right conversations. The window reopened in **340 ms**. I’ll check the same flow with a running turn.","timestamp":"2026-12-31T17:22:04Z"},
            {"mid":"i8","kind":"tool","text":"Editing restart.rs","status":"done","duration_ms":35,"timestamp":"2026-12-31T17:22:23Z"},
            {"mid":"i9","kind":"tool","text":"cargo test","shell":true,"status":"running","timestamp":"2026-12-31T17:22:24Z"}
        ]
    });
    s.history.update(&page, "Codex", false);
}

fn painted(
    ctx: &Context,
    desktop: &mut view::Desktop,
    s: &mut State,
    size: Vec2,
    events: Vec<Event>,
) -> Vec<(String, Pos2, bool)> {
    fn collect(shape: &Shape, labels: &mut Vec<(String, Pos2, bool)>) {
        match shape {
            Shape::Text(t) => labels.push((
                t.galley.text().into(),
                t.pos + t.galley.size() * 0.5,
                t.galley.elided,
            )),
            Shape::Vec(items) => {
                for item in items {
                    collect(item, labels)
                }
            }
            _ => {}
        }
    }
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
        events,
        ..Default::default()
    };
    let output = ctx.run(input, |ctx| desktop.show(ctx, s));
    let mut labels = vec![];
    for shape in &output.shapes {
        collect(&shape.shape, &mut labels);
    }
    labels
}
fn point(labels: &[(String, Pos2, bool)], name: &str) -> Pos2 {
    labels
        .iter()
        .find(|(text, _, _)| text == name)
        .unwrap_or_else(|| panic!("missing {name}"))
        .1
}
fn pointer(pos: Pos2, pressed: bool) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        },
    ]
}

#[test]
fn work_strip_and_tool_dropdown_are_interactive_without_mutating_history() {
    let (mut s, mut rx) = fixture();
    activity_fixture(&mut s);
    let ctx = Context::default();
    let mut desktop = view::Desktop::new(&ctx);
    let size = vec2(1140., 800.);
    let mut paint = |s: &mut State, events| painted(&ctx, &mut desktop, s, size, events);
    paint(&mut s, vec![]);
    let labels = paint(&mut s, vec![]);
    assert!(
        labels
            .iter()
            .any(|(t, _, _)| t.starts_with("Older context was summarized"))
    );
    assert!(labels.iter().any(|(t, _, _)| t == "Running a command"));
    assert!(!labels.iter().any(|(t, _, _)| t == "git status"));
    let pos = point(&labels, "3 commands");
    paint(&mut s, pointer(pos, true));
    let open = paint(&mut s, pointer(pos, false));
    assert!(point(&open, "git status").y < point(&open, "cargo test").y);
    assert!(open.iter().any(|(t, _, _)| t.contains("43 ms")));
    let keys = s
        .history
        .messages
        .iter()
        .map(|m| m.key.clone())
        .collect::<Vec<_>>();
    activity_fixture(&mut s);
    let refreshed = paint(&mut s, vec![]);
    assert!(refreshed.iter().any(|(t, _, _)| t == "git status"));
    assert_eq!(
        s.history
            .messages
            .iter()
            .map(|m| m.key.clone())
            .collect::<Vec<_>>(),
        keys
    );
    let pos = point(&refreshed, "3 commands");
    paint(&mut s, pointer(pos, true));
    s.history.state = "Done".into();
    s.history.owned = false;
    let folded = paint(&mut s, pointer(pos, false));
    assert!(
        !folded
            .iter()
            .any(|(t, _, _)| t == "git status" || t == "Running a command")
    );
    assert!(rx.try_recv().is_err());
}

#[test]
fn persistent_and_model_fit_at_minimum_width() {
    let (mut s, _) = fixture();
    activity_fixture(&mut s);
    s.draft().text = "An unsent follow-up".into();
    let ctx = Context::default();
    let mut desktop = view::Desktop::new(&ctx);
    for size in [vec2(420., 460.), vec2(690., 510.), vec2(1050., 780.)] {
        painted(&ctx, &mut desktop, &mut s, size, vec![]);
        let labels = painted(&ctx, &mut desktop, &mut s, size, vec![]);
        let activity = point(&labels, "Running a command").y;
        let editor = point(&labels, "An unsent follow-up").y;
        for label in ["persistent", "gpt-6.3-astra"] {
            let matches: Vec<_> = labels.iter().filter(|(t, _, _)| t == label).collect();
            assert_eq!(matches.len(), 1, "{label} at {size:?}");
            let (_, at, elided) = matches[0];
            assert!(
                !elided && at.x < size.x && activity < at.y && at.y < editor && editor - at.y < 76.,
                "{label} at {at:?} must fit between activity {activity} and draft {editor} at {size:?}"
            );
        }
    }
}

#[test]
fn composer_selectors_open_upward_and_preserve_the_draft() {
    for size in [vec2(420., 460.), vec2(1060., 720.)] {
        let (mut s, mut rx) = fixture();
        s.catalog["codex"]["defaults"] = json!({"gpt-6.2": "low"});
        s.sync_settings();
        let ctx = Context::default();
        let mut desktop = view::Desktop::new(&ctx);
        s.draft().text = "Keep this draft".into();
        let mut paint = |events| painted(&ctx, &mut desktop, &mut s, size, events);
        paint(vec![]);
        for (control, item) in [("gpt-6.3-astra", "gpt-6.2"), ("low", "medium")] {
            let labels = paint(vec![]);
            let at = point(&labels, control);
            assert!((size.y - 150.0..size.y - 90.0).contains(&at.y));
            paint(pointer(at, true));
            paint(pointer(at, false));
            let menu = paint(vec![]);
            let option = point(&menu, item);
            assert!(option.y > 0. && option.y < at.y && option.x < size.x);
            paint(pointer(option, true));
            paint(pointer(option, false));
        }
        let labels = paint(vec![]);
        let editor = point(&labels, "Keep this draft").y;
        assert!(editor > size.y - 90.);
        for label in ["gpt-6.2", "medium"] {
            assert!((editor - 76.0..editor - 30.0).contains(&point(&labels, label).y));
        }
        assert_eq!(s.draft().text, "Keep this draft");
        assert!(rx.try_recv().is_err());
    }
}

#[test]
fn reorder_folders_and_switch_to_activity_without_losing_the_draft() {
    let (mut s, mut rx) = fixture();
    for name in ["Art", "Code"] {
        s.organize(library::Edit::Folder { old: None, name })
            .unwrap();
    }
    s.draft().text = "stay here".into();
    s.sessions
        .iter_mut()
        .find(|row| row["id"] == "linked:2")
        .unwrap()["activity_ms"] = 999.into();
    let ctx = Context::default();
    let mut desktop = view::Desktop::new(&ctx);
    let mut paint =
        |s: &mut State, events| painted(&ctx, &mut desktop, s, vec2(1140., 800.), events);
    paint(&mut s, vec![]);
    let labels = paint(&mut s, vec![]);
    let start = point(&labels, "Code");
    let end = point(&labels, "Art") - vec2(0., 10.);
    paint(&mut s, pointer(start, true));
    paint(&mut s, vec![Event::PointerMoved(end)]);
    paint(&mut s, vec![Event::PointerMoved(end)]);
    paint(&mut s, pointer(end, false));
    let labels = paint(&mut s, vec![]);
    assert_eq!(s.library.ordered_folders(), vec!["Code", "Art", ""]);
    let tab = point(&labels, "Latest");
    paint(&mut s, pointer(tab, true));
    paint(&mut s, pointer(tab, false));
    let labels = paint(&mut s, vec![]);
    assert!(!labels.iter().any(|(name, _, _)| name == "Default"));
    assert!(point(&labels, "Studio lights").y < point(&labels, "Orbital mechanics").y);
    let tab = point(&labels, "Folders");
    paint(&mut s, pointer(tab, true));
    paint(&mut s, pointer(tab, false));
    let labels = paint(&mut s, vec![]);
    assert!(point(&labels, "Code").y < point(&labels, "Art").y);
    assert_eq!(s.draft().text, "stay here");
    assert!(rx.try_recv().is_err());
}

#[test]
fn dragging_a_lead_to_a_folder_keeps_the_live_chat_open() {
    let (mut s, mut rx) = fixture();
    activity_fixture(&mut s);
    let ctx = Context::default();
    let mut desktop = view::Desktop::new(&ctx);
    let size = vec2(1140., 800.);
    let mut paint = |s: &mut State, events| painted(&ctx, &mut desktop, s, size, events);
    paint(&mut s, vec![]);
    let labels = paint(&mut s, vec![]);
    let start = labels
        .iter()
        .find(|(t, p, _)| t == "Desktop client" && p.x < 270.)
        .unwrap()
        .1;
    let finish = point(&labels, "Design");
    paint(&mut s, pointer(start, true));
    paint(&mut s, vec![Event::PointerMoved(start - vec2(0., 19.))]);
    paint(&mut s, vec![Event::PointerMoved(finish)]);
    paint(&mut s, pointer(finish, false));
    assert_eq!(s.library.folder("linked:0"), "Design");
    assert_eq!(s.library.title(s.row().unwrap()), "Desktop client");
    assert!(s.active());
    assert!(rx.try_recv().is_err());
}

#[test]
fn drag_scrolls_beyond_the_original_row_and_places_the_session_in_a_closed_folder() {
    let (mut s, mut rx) = fixture();
    for n in 0..16 {
        let folder = format!("Group {n:02}");
        s.organize(library::Edit::Folder {
            old: None,
            name: &folder,
        })
        .unwrap();
        s.organize(library::Edit::Toggle(&folder)).unwrap();
    }
    s.organize(library::Edit::Session {
        id: "linked:0",
        title: "",
        folder: Some("Group 00"),
    })
    .unwrap();
    let ctx = Context::default();
    let mut desktop = view::Desktop::new(&ctx);
    let mut paint =
        |s: &mut State, events| painted(&ctx, &mut desktop, s, vec2(1030., 695.), events);
    paint(&mut s, vec![]);
    let labels = paint(&mut s, vec![]);
    let start = labels
        .iter()
        .find(|(label, pos, _)| label == "Nightwire" && pos.x < 250.)
        .unwrap()
        .1;
    let edge = pos2(112., 605.);
    paint(&mut s, pointer(start, true));
    paint(&mut s, vec![Event::PointerMoved(edge)]);
    let mut finish = None;
    for _ in 0..210 {
        let labels = paint(&mut s, vec![Event::PointerMoved(edge)]);
        if let Some((_, at, _)) = labels
            .iter()
            .find(|(label, pos, _)| label == "Group 13" && pos.y < 550. && pos.y > 182.)
        {
            finish = Some(*at);
            break;
        }
    }
    let finish = finish.expect("did not scroll to the hidden folder");
    paint(&mut s, vec![Event::PointerMoved(finish)]);
    paint(&mut s, pointer(finish, false));
    assert_eq!(s.library.folder("linked:0"), "Group 13");
    assert!(!s.library.collapsed("Group 13"));
    assert!(rx.try_recv().is_err());
}

#[test]
fn default_folder_drag_reorders_without_losing_the_session_or_draft() {
    let (mut s, mut rx) = fixture();
    s.draft().text = "keep this".into();
    let ctx = Context::default();
    let mut desktop = view::Desktop::new(&ctx);
    let mut paint =
        |s: &mut State, events| painted(&ctx, &mut desktop, s, vec2(1140., 800.), events);
    let pos = |labels: &[(String, Pos2, bool)], title: &str| {
        labels
            .iter()
            .find(|(t, p, _)| t == title && p.x < 280.)
            .unwrap()
            .1
    };
    paint(&mut s, vec![]);
    let labels = paint(&mut s, vec![]);
    assert!(pos(&labels, "Default").y < pos(&labels, "Nightwire").y);
    let start = pos(&labels, "Nightwire");
    let end = pos(&labels, "Studio lights") + vec2(0., 20.);
    paint(&mut s, pointer(start, true));
    paint(&mut s, vec![Event::PointerMoved(end)]);
    paint(&mut s, vec![Event::PointerMoved(end)]);
    paint(&mut s, pointer(end, false));
    let after = paint(&mut s, vec![]);
    assert!(pos(&after, "Studio lights").y < pos(&after, "Nightwire").y);
    assert!(pos(&after, "Nightwire").y < pos(&after, "Render pipeline").y);
    let start = pos(&after, "Render pipeline");
    let end = pos(&after, "Orbital mechanics");
    paint(&mut s, pointer(start, true));
    paint(&mut s, vec![Event::PointerMoved(end)]);
    paint(&mut s, pointer(end, false));
    let after = paint(&mut s, vec![]);
    assert!(pos(&after, "Render pipeline").y < pos(&after, "Orbital mechanics").y);
    assert_eq!(s.target.1, "linked:0");
    assert_eq!(s.draft().text, "keep this");
    assert!(rx.try_recv().is_err());
}

#[test]
fn dropping_on_new_folder_can_be_cancelled_then_created_in_one_edit() {
    let (mut s, mut rx) = fixture();
    let ctx = Context::default();
    let mut desktop = view::Desktop::new(&ctx);
    let mut paint =
        |s: &mut State, events| painted(&ctx, &mut desktop, s, vec2(1140., 800.), events);
    for cancel in [true, false] {
        paint(&mut s, vec![]);
        let start = point(&paint(&mut s, vec![]), "Studio lights");
        paint(&mut s, pointer(start, true));
        paint(&mut s, vec![Event::PointerMoved(start - vec2(0., 16.))]);
        let end = point(&paint(&mut s, vec![]), "Drop in new folder");
        paint(&mut s, vec![Event::PointerMoved(end)]);
        paint(&mut s, pointer(end, false));
        paint(&mut s, vec![]);
        let editing = paint(&mut s, vec![Event::Text("Experiments".into())]);
        assert!(editing.iter().any(|(t, _, _)| t == "Create and move"));
        paint(
            &mut s,
            stroke(
                if cancel { Key::Escape } else { Key::Enter },
                Modifiers::NONE,
            ),
        );
        paint(&mut s, vec![]);
        assert_eq!(
            s.library.folder("linked:2"),
            if cancel { "" } else { "Experiments" }
        );
    }
    assert_eq!(s.target.1, "linked:0");
    assert!(rx.try_recv().is_err());
}

#[test]
fn title_editor_can_create_a_folder_and_reset_the_original_name_without_a_sidebar() {
    let (mut s, mut rx) = fixture();
    let ctx = Context::default();
    let mut desktop = view::Desktop::new(&ctx);
    let mut paint =
        |s: &mut State, events| painted(&ctx, &mut desktop, s, vec2(548., 660.), events);
    let mut click = |s: &mut State, name: &str| {
        paint(s, vec![]);
        let labels = paint(s, vec![]);
        let at = point(&labels, name);
        paint(s, vec![Event::PointerMoved(at)]);
        paint(s, pointer(at, true));
        paint(s, pointer(at, false));
        paint(s, vec![]);
    };
    s.draft().text = "no sends from this test".into();
    click(&mut s, "Nightwire");
    click(&mut s, "Default");
    click(&mut s, "＋ New folder");
    let labels = paint(&mut s, vec![Event::Text("Design".into())]);
    assert!(labels.iter().any(|(t, _, _)| t == "Design"));
    paint(&mut s, stroke(Key::Enter, Modifiers::NONE));
    paint(&mut s, vec![]);
    assert_eq!(s.library.folder("linked:0"), "Design");
    paint(&mut s, stroke(Key::F2, Modifiers::NONE));
    paint(&mut s, vec![]);
    paint(&mut s, vec![Event::Text("Work on the client".into())]);
    paint(&mut s, stroke(Key::Enter, Modifiers::NONE));
    assert_eq!(s.library.title(s.row().unwrap()), "Work on the client");
    paint(&mut s, vec![]);
    paint(&mut s, stroke(Key::F2, Modifiers::NONE));
    for name in ["Use original name", "Save"] {
        paint(&mut s, vec![]);
        let at = point(&paint(&mut s, vec![]), name);
        paint(&mut s, pointer(at, true));
        paint(&mut s, pointer(at, false));
    }
    assert_eq!(s.library.title(s.row().unwrap()), "Nightwire");
    assert_eq!(s.library.folder("linked:0"), "Design");
    assert_eq!(s.draft().text, "no sends from this test");
    assert!(rx.try_recv().is_err());
}

#[test]
fn clear_is_a_host_operation_and_preserves_new_drafts() {
    let (mut state, mut jobs) = fixture();
    state.draft().text = " /clear\n".into();
    state.write(false);
    let job = jobs.try_recv().unwrap();
    assert_eq!(job.body["op"], "clear");
    assert_eq!(job.body["id"], "linked:0");
    assert!(job.body.get("prompt").is_none());
    assert_eq!(job.body["request_id"].as_str().unwrap().len(), 32);
    assert!(state.draft().text.is_empty());
    state.draft().text = "next message".into();
    state.reply((job, Some(json!({"status":"cleared"}))));
    assert_eq!(state.draft().text, "next message");
    assert!(state.draft().notice.contains("starts fresh"));
    assert!(!state.draft().writing);
    assert_eq!(jobs.try_recv().unwrap().body["op"], "read");
}

#[test]
fn plus_in_each_folder_selects_the_right_destination_and_preserves_the_agent() {
    let (mut s, mut rx) = fixture();
    s.session_folders = true;
    s.organize(library::Edit::Folder {
        old: None,
        name: "Experiments",
    })
    .unwrap();
    s.organize(library::Edit::Toggle("Experiments")).unwrap();
    let ctx = Context::default();
    let mut desktop = view::Desktop::new(&ctx);
    let mut paint =
        |s: &mut State, events| painted(&ctx, &mut desktop, s, vec2(1110., 760.), events);
    paint(&mut s, vec![]);
    for folder in ["Experiments", "", "Experiments"] {
        paint(&mut s, vec![]);
        let button = Id::new(("start-in", s.target.0, folder));
        let at = ctx
            .read_response(button)
            .expect("Visible folder action")
            .rect
            .center();
        assert!(
            at.x > 170. && at.x < 275. && at.y > 150.,
            "Clipped button {folder} at {at:?}"
        );
        paint(&mut s, vec![Event::PointerMoved(at)]);
        paint(&mut s, pointer(at, true));
        paint(&mut s, pointer(at, false));
        assert_eq!(s.draft().folder, folder, "Click at {at:?}");
        let labels = paint(&mut s, vec![]);
        assert!(s.is_new());
        assert_eq!(s.draft().folder, folder);
        assert!(labels.iter().any(|(t, _, _)| t == "What are we building?"));
        assert!(!s.library.collapsed("Experiments"));
        assert!(rx.try_recv().is_err());
    }
    s.settings.choose(view::AGENT, 1);
    s.draft().text = "Start in this group".into();
    s.write(false);
    let job = rx.try_recv().unwrap();
    assert_eq!(job.body["folder"], "Experiments");
    assert_eq!(job.body["id"], "new:claude");
    s.reply((job, Some(json!({"status":"accepted","id":"fresh"}))));
    assert_eq!(s.target.1, "fresh");
    assert_eq!(s.library.folder("fresh"), "Experiments");
    assert!(s.draft().folder.is_empty());
}

#[test]
fn folder_draft_survives_errors_and_never_moves_the_following_session() {
    let (mut s, mut rx) = fixture();
    s.session_folders = true;
    s.organize(library::Edit::Folder {
        old: None,
        name: "Focus",
    })
    .unwrap();
    s.start_in("Focus");
    s.settings.choose(view::AGENT, 1);
    s.draft().text = "Review the patch".into();
    s.write(false);
    let first = rx.try_recv().unwrap();
    assert_eq!(first.body["id"], "new:claude");
    assert_eq!(first.body["folder"], "Focus");
    s.reply((first, Some(json!({"status":"folder unavailable"}))));
    assert_eq!(s.draft().text, "Review the patch");
    assert_eq!(s.draft().folder, "Focus");
    assert!(s.draft().notice.contains("Folder changed"));
    s.start_in("");
    s.write(false);
    let mut send = rx.try_recv().unwrap();
    if send.body["op"] == "list" {
        send = rx.try_recv().unwrap();
    }
    assert_eq!(send.body["op"], "send");
    assert_eq!(send.body["prompt"], "Review the patch");
    assert!(send.body.get("folder").is_none());
}

#[test]
fn clear_cannot_be_steered_and_old_pages_do_not_replace_usage() {
    let (mut state, mut jobs) = fixture();
    state.history.update(&json!({"state":"Running","owned":true,"steer":"turn","context":{"used":231},"messages":[]}),"codex",false);
    state.history.update(&json!({"context":{"used":997},"messages":[{"kind":"clear","text":"Context cleared","mid":"clear:1"}]}),"codex",true);
    assert_eq!(state.history.context["used"], 231);
    state.draft().text = "/clear".into();
    state.write(false);
    assert!(jobs.try_recv().is_err());
    assert_eq!(state.draft().text, "/clear");
    assert!(state.draft().notice.contains("stop"));
    state
        .history
        .update(&json!({"state":"Done","messages":[]}), "codex", false);
    assert!(state.history.context.is_null());
    state.clear_context();
    let job = jobs.try_recv().unwrap();
    state.reply((job, Some(json!({"status":"busy"}))));
    assert!(state.draft().notice.contains("unchanged"));
    assert!(jobs.try_recv().is_err());
}
