use super::*;
use crate::tests::fixture;

fn route() -> Value {
    json!({"TCP":{"8443":{"HTTPS":true}},
        "Web":{"studio.example.ts.net:8443":{"Handlers":{"/":{"Proxy":LOCAL}}}}})
}

#[test]
fn only_an_unambiguous_private_session_api_origin_is_eligible() {
    let host = "studio.example.ts.net:8443";
    let correct = Some("https://studio.example.ts.net:8443".to_owned());
    assert_eq!(origin(&route()), correct);
    assert_eq!(origin(&json!({})), None);
    let mut v = route();
    v["AllowFunnel"][host] = json!(true);
    assert_eq!(origin(&v), None);
    v["AllowFunnel"][host] = json!(false);
    assert_eq!(origin(&v), correct);
    v["TCP"]["8443"]["HTTPS"] = json!(false);
    assert_eq!(origin(&v), None);
    let mut v = route();
    v["Web"][host]["Handlers"]["/v1/pair"] = json!({"Proxy":"http://localhost:8181"});
    assert_eq!(origin(&v), None);
    v["Web"][host]["Handlers"] = json!({"/studio":{"Proxy":LOCAL}});
    assert_eq!(origin(&v), None);
    v["Web"][host]["Handlers"] = json!({"/":{"Proxy":"http://127.0.0.1:8421"}});
    assert_eq!(origin(&v), None);
    let mut v = route();
    v["Web"]["external.org:8443"] = v["Web"][host].clone();
    assert_eq!(origin(&v), correct);
    v["TCP"]["443"]["HTTPS"] = json!(true);
    v["Web"]["studio.example.ts.net:443"] = v["Web"][host].take();
    assert_eq!(origin(&v).unwrap(), "https://studio.example.ts.net");
    v["Web"][host] = v["Web"]["studio.example.ts.net:443"].clone();
    assert_eq!(origin(&v), None);
}

#[test]
fn discovery_is_local_and_stale_replies_cannot_resurrect_a_closed_panel() {
    let (mut state, mut jobs) = fixture();
    state.local = None;
    state.open_phone();
    assert!(jobs.try_recv().is_err());
    state.local = Some(0);
    state.open_phone();
    let lookup = jobs.try_recv().unwrap();
    assert_eq!(lookup.body["op"], "phone_address");
    state.close_phone();
    let address = json!({"origin":"https://studio.example.ts.net:8443"});
    state.reply((lookup, Some(address.clone())));
    assert!(jobs.try_recv().is_err());
    assert!(state.phone.is_none());

    state.open_phone();
    state.reply((jobs.try_recv().unwrap(), Some(address.clone())));
    let begin = jobs.try_recv().unwrap();
    let id = field(&begin.body, "id").to_owned();
    assert!(nightwire_mesh::validate_secret(&id).is_ok());
    assert_eq!(
        begin.body,
        json!({"op":"phone_pair","id":id,"action":"begin"})
    );
    assert!(state.phone.as_ref().unwrap().next.is_none());
    state.close_phone();
    assert_eq!(
        jobs.try_recv().unwrap().body,
        json!({"op":"phone_pair","action":"cancel","id":id})
    );
    state.open_phone();
    state.reply((begin, Some(json!({"status":"waiting"}))));
    assert!(matches!(
        state.phone.as_ref().unwrap().stage,
        Stage::Loading
    ));
    state.reply((jobs.try_recv().unwrap(), Some(address)));
    let begin = jobs.try_recv().unwrap();
    assert_ne!(begin.body["id"], id);
    state.reply((begin, Some(json!({"status":"waiting"}))));
    assert!(state.phone.as_ref().unwrap().next.is_some());
}

#[test]
fn a_missing_route_or_older_api_never_shows_a_live_code() {
    let (mut state, mut jobs) = fixture();
    state.local = Some(0);
    state.open_phone();
    state.reply((jobs.try_recv().unwrap(), None));
    assert!(matches!(
        state.phone.as_ref().unwrap().stage,
        Stage::Failed(_)
    ));
    assert!(jobs.try_recv().is_err());
    state.open_phone();
    state.reply((
        jobs.try_recv().unwrap(),
        Some(json!({"origin":"https://studio.example.ts.net:8443"})),
    ));
    state.reply((jobs.try_recv().unwrap(), None));
    assert!(matches!(
        state.phone.as_ref().unwrap().stage,
        Stage::Failed(_)
    ));
}
