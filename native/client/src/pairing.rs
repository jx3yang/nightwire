//! Android pairing is local to This PC. Only the ticket's digest goes to
//! the API before a scan. The QR stays in the window and out of saved drafts.
use crate::{Job, State, field};
use egui::{Button, Color32, RichText, Sense, Ui, vec2};
use nightwire_mesh::{config::LOCAL, phones, validate_url};
use qrcodegen::{QrCode, QrCodeEcc};
use serde_json::{Value, json};
use std::{
    process::Stdio,
    time::{Duration, Instant},
};

#[cfg(test)]
mod tests;

fn origin(status: &Value) -> Option<String> {
    let mut routes = status["Web"]
        .as_object()?
        .iter()
        .filter_map(|(authority, web)| {
            let (name, port) = authority.rsplit_once(':')?;
            let port = port.parse::<u16>().ok()?;
            let target = if port == 443 { name } else { authority };
            let url = format!("https://{target}");
            let handlers = web["Handlers"].as_object()?;
            let proxy = handlers.get("/")?["Proxy"].as_str()?.trim_end_matches('/');
            (proxy == LOCAL
                && validate_url(&url).is_ok()
                && status["TCP"][port.to_string()]["HTTPS"] == true
                && status["AllowFunnel"][authority] != true
                && !handlers.keys().any(|p| p.starts_with("/v1")))
            .then_some(url)
        });
    let route = routes.next()?;
    routes.next().is_none().then_some(route)
}

pub(super) async fn discover() -> Option<Value> {
    let mut cmd = tokio::process::Command::new(r"C:\Program Files\Tailscale\tailscale.exe");
    cmd.args(["serve", "status", "--json"])
        .creation_flags(0x08000000)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    let output = tokio::time::timeout(Duration::from_secs(6), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let url = origin(&serde_json::from_slice(&output.stdout).ok()?)?;
    Some(json!({"origin":url}))
}

enum Stage {
    Loading,
    Revoking,
    Scanning(QrCode),
    Authorized,
    Closed,
    Forgotten,
    Failed(&'static str),
}

pub(super) struct Panel {
    stage: Stage,
    job: Option<u64>,
    id: String,
    address: String,
    expires: Instant,
    next: Option<Instant>,
    devices: u64,
    confirm: bool,
}

impl Panel {
    fn new(serial: u64) -> Self {
        let now = Instant::now();
        Self {
            stage: Stage::Loading,
            id: String::new(),
            address: String::new(),
            job: Some(serial),
            expires: now,
            next: None,
            devices: 0,
            confirm: false,
        }
    }
    fn prepare(&mut self, url: &str, ticket: &str) -> Option<()> {
        if !url.starts_with("https://") || validate_url(url).is_err() {
            return None;
        }
        let text = format!("NW1 {url} {ticket}").to_ascii_uppercase();
        let qr = QrCode::encode_text(&text, QrCodeEcc::Medium).ok()?;
        self.address = url.to_owned();
        self.id = phones::digest(ticket);
        self.expires = Instant::now() + phones::LIFETIME;
        self.stage = Stage::Scanning(qr);
        Some(())
    }
    fn command(&self, action: &str) -> Value {
        json!({"op":"phone_pair","id":self.id,"action":action})
    }
}

// Integer physical pixels and an unbroken, four-module quiet zone. Do not
// interpolate this as an egui texture or expose its payload to accessibility.
fn draw_code(ui: &mut Ui, code: &QrCode) {
    let scale = ui.ctx().pixels_per_point();
    let modules = code.size() + 8;
    let target = ui
        .available_width()
        .min((ui.ctx().content_rect().height() - 235.).clamp(175., 314.));
    let cell = (target * scale / modules as f32).floor().max(1.) / scale;
    let side = cell * modules as f32;
    let (area, _) = ui.allocate_exact_size(vec2(side, side), Sense::hover());
    let start = (area.min.to_vec2() * scale).round() / scale;
    let p = ui.painter();
    p.rect_filled(
        egui::Rect::from_min_size(start.to_pos2(), area.size()),
        8,
        Color32::WHITE,
    );
    let mut mesh = egui::Mesh::default();
    for y in 0..code.size() {
        let mut x = 0;
        while x < code.size() {
            if !code.get_module(x, y) {
                x += 1;
                continue;
            }
            let left = x;
            while code.get_module(x, y) {
                x += 1;
            }
            let min = start + vec2((left + 4) as f32, (y + 4) as f32) * cell;
            mesh.add_colored_rect(
                egui::Rect::from_min_size(min.to_pos2(), vec2((x - left) as f32 * cell, cell)),
                Color32::BLACK,
            );
        }
    }
    p.add(mesh);
}

#[cfg(test)]
pub(super) fn fixture() -> Panel {
    let mut panel = Panel::new(0);
    panel
        .prepare("https://studio.example.ts.net:8443", &"a".repeat(64))
        .unwrap();
    panel.next = Some(Instant::now() + Duration::from_secs(60));
    panel.job = None;
    panel
}

impl State {
    pub(super) fn open_phone(&mut self) {
        if self.local != Some(self.target.0) {
            return;
        }
        self.close_phone();
        let serial = self.request(json!({"op":"phone_address"}));
        self.phone = Some(Panel::new(serial));
    }

    pub(super) fn close_phone(&mut self) {
        if let Some(panel) = self.phone.take()
            && !panel.id.is_empty()
            && self.local == Some(self.target.0)
        {
            self.request(panel.command("cancel"));
        }
    }

    pub(super) fn phone_reply(&mut self, job: Job, value: Option<Value>) {
        if self.local != Some(job.target.0) || self.local != Some(self.target.0) {
            return;
        }
        let Some(panel) = self.phone.as_mut().filter(|p| p.job == Some(job.serial)) else {
            return;
        };
        panel.job = None;
        let reply = value.unwrap_or_default();
        if job.body["op"] == "phone_address" {
            let url = field(&reply, "origin");
            if url.is_empty() {
                panel.stage = Stage::Failed(
                    "No private Nightwire address found. Check Tailscale Serve for 127.0.0.1:8420.",
                );
                return;
            }
            if nightwire_mesh::config::random()
                .ok()
                .and_then(|key| panel.prepare(url, &key))
                .is_none()
            {
                panel.stage = Stage::Failed("Couldn’t create a pairing code on this PC.");
                return;
            }
            let body = panel.command("begin");
            // Don't display a code until the host has acknowledged it.
            let serial = self.request(body);
            if let Some(panel) = self.phone.as_mut() {
                panel.job = Some(serial);
            }
            return;
        }
        panel.devices = reply["devices"].as_u64().unwrap_or_default();
        match field(&reply, "status") {
            "waiting" => panel.next = Some(Instant::now() + Duration::from_secs(1)),
            "paired" => panel.stage = Stage::Authorized,
            "closed" => panel.stage = Stage::Closed,
            "forgotten" => panel.stage = Stage::Forgotten,
            _ => {
                panel.stage = Stage::Failed(
                    "Pairing unavailable. Update the Session API in Settings on this PC, then try again.",
                )
            }
        }
    }

    pub(super) fn phone_panel(&mut self, ui: &mut Ui, accent: Color32, muted: Color32) {
        let Some(panel) = self.phone.as_mut() else {
            return;
        };
        let now = Instant::now();
        if matches!(panel.stage, Stage::Scanning(_)) && now >= panel.expires {
            panel.stage = Stage::Closed;
        }
        ui.add_space(6.);
        let height = (ui.ctx().content_rect().height() - 108.).max(160.);
        let chosen = egui::ScrollArea::vertical()
            .id_salt("phone-pairing")
            .max_height(height)
            .show(ui, |ui| {
                ui.vertical_centered(|ui| panel.controls(ui, accent, muted, now))
                    .inner
            })
            .inner;
        match chosen {
            Some("new") => self.open_phone(),
            Some(action) => {
                let body = panel.command(action);
                let serial = self.request(body);
                if let Some(panel) = self.phone.as_mut() {
                    panel.job = Some(serial);
                }
            }
            None => {}
        }
    }
}

impl Panel {
    fn controls(
        &mut self,
        ui: &mut Ui,
        accent: Color32,
        muted: Color32,
        now: Instant,
    ) -> Option<&'static str> {
        let mut action = None;
        let button = match &self.stage {
            Stage::Revoking => {
                ui.spinner();
                ui.label("Revoking phone access…");
                None
            }
            Stage::Loading => {
                ui.spinner();
                ui.label("Checking Tailscale Serve…");
                None
            }
            Stage::Scanning(_) if self.next.is_none() => {
                ui.spinner();
                ui.label("Preparing code…");
                None
            }
            Stage::Scanning(qr) => {
                ui.label("In Nightwire on Android, tap Scan QR code.");
                ui.add_space(12.);
                draw_code(ui, qr);
                ui.add_space(10.);
                let seconds = self.expires.saturating_duration_since(now).as_secs() + 1;
                let timer = format!("Single use   ·   {}:{:02} left", seconds / 60, seconds % 60);
                ui.label(RichText::new(timer).color(accent).strong());
                ui.add_space(5.);
                ui.label(RichText::new(&self.address).size(13.).color(muted));
                let warning = "Keep this code private. It grants access to this PC.";
                ui.label(RichText::new(warning).size(13.).color(muted));
                if self.job.is_none() && self.next.is_some_and(|time| now >= time) {
                    action = Some("check");
                }
                ui.ctx().request_repaint_after(Duration::from_secs(1));
                None
            }
            Stage::Authorized => {
                ui.label(RichText::new("Phone authorized").size(19.).color(accent));
                ui.label("This code has been used. Finish connecting on your phone.");
                Some("Pair another phone")
            }
            Stage::Closed => {
                ui.label("Code expired or replaced.");
                Some("New code")
            }
            Stage::Forgotten => {
                ui.label("All QR phone credentials have been revoked.");
                Some("New code")
            }
            Stage::Failed(message) => {
                ui.label(*message);
                Some("Try again")
            }
        };
        if let Some(text) = button {
            ui.add_space(8.);
            if ui
                .add(Button::new(text).min_size(vec2(144., 32.)).corner_radius(9))
                .clicked()
            {
                return Some("new");
            }
        }
        if self.devices > 0 {
            ui.add_space(10.);
            ui.separator();
            if self.confirm {
                ui.label("Revoke all phones paired by QR? Each will need to scan a new code.");
                if ui.button("Revoke all QR pairings").clicked() {
                    self.confirm = false;
                    self.devices = 0;
                    self.stage = Stage::Revoking;
                    return Some("forget");
                }
                if ui.button("Cancel").clicked() {
                    self.confirm = false;
                }
            } else if ui.link("Revoke QR pairings…").clicked() {
                self.confirm = true;
            }
        }
        action
    }
}
