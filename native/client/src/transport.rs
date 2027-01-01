//! One I/O thread. A slow history page never delays a send or a machine switch.
use crate::{Job, Reply};
use egui::Context;
use nightwire_mesh::{
    config::{LOCAL, Machine},
    pictures, request,
};
use serde_json::{Value, json};
use std::sync::{Arc, mpsc};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

pub struct Transport {
    pub jobs: UnboundedSender<Job>,
    pub replies: mpsc::Receiver<Reply>,
}

// Keep full-resolution data out of the list and history refreshes. An older
// paired machine must never accept a text send and silently drop the images.
fn payload(
    mut body: Value,
    uploads: &[crate::pictures::Upload],
    native: bool,
    local: bool,
) -> Result<Value, &'static str> {
    if uploads.is_empty() {
        return Ok(body);
    }
    if !native && (!local || body["op"] == "steer") {
        return Err("images unsupported");
    }
    let size: usize = uploads.iter().map(|p| p.data.len()).sum();
    if size > pictures::MAX_BYTES / 3 * 4 {
        return Err("images too large");
    }
    // Base64 never needs JSON escaping. Measure the envelope without making
    // an extra full-size copy of every photo just to check the wire limit.
    body["images"] = uploads
        .iter()
        .map(|p| json!({"data":"","name":p.name}))
        .collect::<Vec<_>>()
        .into();
    if native {
        body["op"] = if body["op"] == "steer" {
            "steer_images"
        } else {
            "send_images"
        }
        .into();
        if serde_json::to_vec(&body)
            .map_or(true, |b| b.len() + size > nightwire_mesh::PICTURE_LIMIT)
        {
            return Err("images too large");
        }
    }
    for (i, upload) in uploads.iter().enumerate() {
        body["images"][i]["data"] = upload.data.as_ref().into();
    }
    if !native {
        let dir = pictures::folder().map_err(|_| "image failed")?;
        pictures::prepare(&dir, &mut body, true).map_err(|_| "image failed")?;
    }
    Ok(body)
}

impl Transport {
    pub fn connect(machines: Vec<Machine>, ctx: Context) -> anyhow::Result<Self> {
        let (jobs, mut rx) = unbounded_channel::<Job>();
        let (done, replies) = mpsc::channel();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let machines = Arc::new(machines);
        std::thread::Builder::new()
            .name("nightwire-io".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let mut previous_read: Option<tokio::task::JoinHandle<()>> = None;
                    let mut previous_discord: Option<tokio::task::JoinHandle<()>> = None;
                    let mut previous_events: Option<tokio::task::JoinHandle<()>> = None;
                    let mut previous_list: Option<tokio::task::JoinHandle<()>> = None;
                    while let Some(job) = rx.recv().await {
                        let machines = machines.clone();
                        let done = done.clone();
                        let ctx = ctx.clone();
                        let slot = match job.body["op"].as_str() {
                            // A slow Discord preview must not delay the live provider tail.
                            Some("read") if job.body["source"] == "discord" => {
                                Some(&mut previous_discord)
                            }
                            Some("read") => Some(&mut previous_read),
                            Some("list") => Some(&mut previous_list),
                            Some("events") => Some(&mut previous_events),
                            _ => None,
                        };
                        let task = tokio::spawn(async move {
                            let Some(m) = machines.get(job.target.0) else {
                                return;
                            };
                            let body = if job.images.is_empty() {
                                Ok(job.body.clone())
                            } else {
                                let uploads = job.images.clone();
                                let body = job.body.clone();
                                let local = m.url == LOCAL;
                                let native = job.native_images;
                                tokio::task::spawn_blocking(move || {
                                    payload(body, &uploads, native, local)
                                })
                                .await
                                .unwrap_or(Err("image failed"))
                            };
                            let mut answer = match body {
                                Ok(body) if body["op"] == "phone_address" => {
                                    if m.url == LOCAL {
                                        crate::pairing::discover().await
                                    } else {
                                        None
                                    }
                                }
                                Ok(body) if body["op"] == "phone_pair" && m.url != LOCAL => None,
                                Ok(body)
                                    if m.url == LOCAL
                                        && body["op"] == "read"
                                        && body["archive"] == true =>
                                {
                                    tokio::task::spawn_blocking(move || {
                                        nightwire_transcript::compatible::desktop::read(&body)
                                    })
                                    .await
                                    .ok()
                                    .and_then(Result::ok)
                                }
                                Ok(body) => request(&m.url, &m.secret, body).await.ok(),
                                Err(status) => Some(json!({"status":status})),
                            };
                            if m.url == LOCAL
                                && job.body["op"] == "list"
                                && answer.as_ref().is_some_and(
                                    nightwire_transcript::compatible::desktop::eligible,
                                )
                                && let Ok(dir) = nightwire_mesh::config::root()
                            {
                                let mut list = answer.take().unwrap();
                                answer = tokio::task::spawn_blocking(move || {
                                    let _ = nightwire_transcript::compatible::desktop::extend(
                                        &dir, &mut list,
                                    );
                                    list
                                })
                                .await
                                .ok();
                            }
                            // Only the paired loopback host can request local enrichment.
                            // Leave remote hosts, Discord, and upgraded providers alone.
                            if let Some(page) = answer.as_ref()
                                && !job.native_images
                                && m.url == nightwire_mesh::config::LOCAL
                                && nightwire_transcript::compatible::eligible(&job.body, page)
                                && let Ok(dir) = nightwire_mesh::config::root()
                            {
                                let request = job.body.clone();
                                let mut page = answer.take().unwrap();
                                answer = tokio::task::spawn_blocking(move || {
                                    let _ = nightwire_transcript::compatible::enrich(
                                        &dir.with_file_name("sessions.sqlite"),
                                        &request,
                                        &mut page,
                                    );
                                    page
                                })
                                .await
                                .ok();
                            }
                            if done.send((job, answer)).is_ok() {
                                ctx.request_repaint();
                            }
                        });
                        // Abandon only obsolete queries. Mutations keep their original receipt.
                        if let Some(slot) = slot
                            && let Some(old) = slot.replace(task)
                        {
                            old.abort();
                        }
                    }
                });
            })?;
        Ok(Self { jobs, replies })
    }
}

#[test]
fn images_round_trip_on_capable_hosts_and_are_never_dropped_on_older_peers() {
    let request = json!({"op":"send","prompt":"","id":"new:codex","request_id":"a".repeat(32)});
    let uploads = [crate::pictures::Upload::rgba(1, 1, &[9, 20, 45, 255]).unwrap()];
    assert_eq!(
        payload(request.clone(), &[], false, false).unwrap(),
        request
    );
    assert_eq!(
        payload(request.clone(), &uploads, false, false).unwrap_err(),
        "images unsupported"
    );
    let mut body = payload(request.clone(), &uploads, true, false).unwrap();
    assert_eq!(body["op"], "send_images");
    assert_eq!(body["request_id"], request["request_id"]);
    let tmp = tempfile::tempdir().unwrap();
    let paths = pictures::prepare(tmp.path(), &mut body, false).unwrap();
    let rgba = image::open(&paths[0]).unwrap().into_rgba8();
    assert_eq!(rgba.as_raw(), &[9, 20, 45, 255]);
}
