use super::*;
use eframe::egui::*;
use tokio::sync::mpsc::UnboundedReceiver;

#[path = "snapshots.rs"]
mod snapshots;

fn fixture() -> (super::State, UnboundedReceiver<Job>) {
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
    let (id, y) = ui.timeline.first_visible.clone().unwrap();
    let mut earlier = page(0..20);
    earlier["before"] = Value::Null;
    s.reply((older, Some(earlier)));
    for _ in 0..3 {
        frame(&ctx, &mut ui, &mut s, vec![]);
    }
    let (after, post_y) = ui.timeline.first_visible.clone().unwrap();
    assert_eq!(after, id);
    assert!((post_y - y).abs() < 2., "{post_y} vs {y}");
    s.history.update(&page(21..41), "Codex", false);
    frame(&ctx, &mut ui, &mut s, vec![]);
    assert_eq!(ui.timeline.first_visible.as_ref().unwrap().0, id);
    frame(&ctx, &mut ui, &mut s, stroke(Key::End, Modifiers::COMMAND));
    frame(&ctx, &mut ui, &mut s, vec![]);
    assert!(ui.timeline.at_end);
}
