use super::*;
use crate::{listen_with, request};
use reqwest::{Client, StatusCode, header};
use std::sync::Arc;
use tokio::net::TcpListener;

fn begin(id: &str) -> Value {
    json!({"op":"phone_pair","action":"begin","id":id})
}
fn accept(key: &str) -> Value {
    json!({"op":"phone_accept","fingerprint":digest(key)})
}

#[test]
fn cancellation_expiration_and_failures_never_leave_a_reusable_code() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let phones = Phones::load(dir.path().join("vault"), &config::random()?)?;
    let id = digest(&config::random()?);
    let next = digest(&config::random()?);
    let body = accept(&config::random()?);
    let cancel = |id: &str| json!({"action":"cancel","id":id});
    phones.control(&begin(&id))?;
    phones.control(&cancel(&id))?;
    assert!(!phones.redeem(&id, &body)?);
    phones.control(&begin(&id))?;
    phones.control(&begin(&next))?;
    phones.control(&cancel(&id))?;
    assert!(!phones.redeem(&id, &body)?);
    assert!(phones.redeem(&next, &body)?);
    phones.control(&begin(&id))?;
    phones
        .state
        .blocking_lock()
        .invite
        .as_mut()
        .unwrap()
        .started -= LIFETIME;
    assert!(!phones.redeem(&id, &body)?);
    phones.control(&begin(&next))?;
    phones.state.blocking_lock().invite.as_mut().unwrap().wall -= LIFETIME;
    assert!(!phones.redeem(&next, &body)?);
    phones.control(&begin(&id))?;
    assert!(
        phones
            .redeem(&id, &json!({"op":"phone_accept","fingerprint":id}))
            .is_err()
    );
    assert!(
        phones
            .redeem(&id, &json!({"op":"phone_accept","fingerprint":"bad"}))
            .is_err()
    );
    let failed = Phones::load(dir.path().join("missing/vault"), &config::random()?)?;
    failed.control(&begin(&id))?;
    assert!(failed.redeem(&id, &body).is_err());
    assert!(failed.state.blocking_lock().devices.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_single_scan_enrolls_a_separate_key_across_restarts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("vault");
    let owner = config::random()?;
    let ticket = config::random()?;
    let phone = config::random()?;
    let id = digest(&ticket);
    let db = Arc::new(Phones::load(path.clone(), &owner)?);
    let server = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", server.local_addr()?);
    let job = tokio::spawn(listen_with(
        server,
        owner.clone(),
        Some(db),
        |v| async move { Ok(v) },
    ));
    let raw = Client::builder().no_proxy().build()?;
    let scan = |token: &str| {
        raw.post(format!("{url}/v1/pair"))
            .bearer_auth(token)
            .json(&accept(&phone))
    };
    assert_eq!(
        scan(&ticket).send().await?.status(),
        StatusCode::UNAUTHORIZED
    );
    let control = |action: &str| json!({"op":"phone_pair","action":action,"id":id});
    assert_eq!(
        raw.post(format!("{url}/v1"))
            .bearer_auth(&owner)
            .header("x-forwarded-for", "100.64.0.1")
            .json(&begin(&id))
            .send()
            .await?
            .status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        request(&url, &owner, begin(&id)).await?["status"],
        "waiting"
    );
    assert!(request(&url, &ticket, json!({"op":"list"})).await.is_err());
    assert!(request(&url, &phone, json!({"op":"list"})).await.is_err());
    assert_eq!(
        scan(&owner).send().await?.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        scan(&ticket)
            .header(header::ORIGIN, "https://example.org")
            .send()
            .await?
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        scan(&ticket)
            .header(header::AUTHORIZATION, "Bearer duplicate")
            .send()
            .await?
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        raw.post(format!("{url}/v1/pair"))
            .bearer_auth(&ticket)
            .header(header::CONTENT_TYPE, "application/json")
            .body("x".repeat(1025))
            .send()
            .await?
            .status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(
        raw.post(format!("{url}/v1/pair"))
            .bearer_auth(&ticket)
            .json(&json!({"op":"send"}))
            .send()
            .await?
            .status(),
        StatusCode::BAD_REQUEST
    );
    let (first, second) = tokio::try_join!(scan(&ticket).send(), scan(&ticket).send())?;
    let (ok, conflict) = if first.status().is_success() {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(ok.status(), StatusCode::OK);
    assert_eq!(ok.headers()[header::CACHE_CONTROL], "no-store");
    assert_eq!(ok.json::<Value>().await?, json!({"paired":true}));
    assert_eq!(conflict.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        scan(&ticket).send().await?.status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        request(&url, &owner, control("check")).await?,
        json!({"status":"paired","devices":1})
    );
    assert_eq!(
        request(&url, &phone, json!({"op":"list"})).await?["op"],
        "list"
    );
    assert_eq!(
        request(&url, &phone, json!({"op":"picture"})).await?["op"],
        "picture"
    );
    assert!(request(&url, &phone, control("forget")).await.is_err());
    assert!(request(&url, &phone, begin(&id)).await.is_err());
    let saved = fs::read(&path)?;
    for value in [&ticket, &phone, &owner, &digest(&phone)] {
        assert!(!saved.windows(value.len()).any(|w| w == value.as_bytes()));
    }
    let loaded = Phones::load(path.clone(), &owner)?;
    assert!(loaded.authorizes(&digest(&phone), false).await);
    assert!(!loaded.authorizes(&id, true).await);
    let rotated = Phones::load(path.clone(), &config::random()?)?;
    assert!(!rotated.authorizes(&digest(&phone), false).await);
    assert_eq!(
        request(&url, &owner, control("forget")).await?["status"],
        "forgotten"
    );
    assert!(request(&url, &phone, json!({"op":"list"})).await.is_err());
    assert!(
        !Phones::load(path, &owner)?
            .authorizes(&digest(&phone), false)
            .await
    );
    job.abort();
    Ok(())
}
