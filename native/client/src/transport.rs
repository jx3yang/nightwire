//! One I/O thread. A slow history page never delays a send or a machine switch.
use crate::{Job, Reply};
use egui::Context;
use nightwire_mesh::{config::Machine, request};
use std::sync::{Arc, mpsc};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

pub struct Transport {
    pub jobs: UnboundedSender<Job>,
    pub replies: mpsc::Receiver<Reply>,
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
                            _ => None,
                        };
                        let task = tokio::spawn(async move {
                            let Some(m) = machines.get(job.target.0) else {
                                return;
                            };
                            let mut answer =
                                request(&m.url, &m.secret, job.body.clone()).await.ok();
                            // Only the paired loopback host can request local enrichment.
                            // Leave remote hosts, Discord, and upgraded providers alone.
                            if let Some(page) = answer.as_ref()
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
