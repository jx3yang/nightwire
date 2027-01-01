//! Provider context is distinct from billed totals and from account quotas.
use super::*;
use std::path::Path;

#[derive(Default)]
pub(crate) struct Limits {
    models: HashMap<String, Model>,
    window: Option<u64>,
    compact: Option<u64>,
    early_pct: Option<u64>,
    disabled: bool,
}

struct Model {
    total: u64,
    usable_pct: u64,
    compact: Option<u64>,
}

fn count(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str()?.parse().ok())
        .filter(|&n| n > 0)
}

fn pct(n: u64, p: u64) -> u64 {
    ((n as u128 * p as u128) / 100) as u64
}

impl Limits {
    pub fn configure_codex(&mut self, config: Option<&toml::Value>) {
        let Some(cfg) = config else { return };
        let profile = cfg
            .get("profile")
            .and_then(|v| cfg.get("profiles")?.get(v.as_str()?));
        let setting = |name: &str| {
            profile
                .and_then(|v| v.get(name))
                .or_else(|| cfg.get(name))
                .and_then(toml::Value::as_integer)
                .filter(|n| *n > 0)
                .map(|n| n as u64)
        };
        self.window = setting("model_context_window");
        self.compact = setting("model_auto_compact_token_limit");
    }
    pub fn codex(&mut self, id: &str, m: &Value) {
        if let Some(total) = count(&m["context_window"]).or_else(|| count(&m["max_context_window"]))
        {
            self.models.insert(
                id.into(),
                Model {
                    total,
                    usable_pct: count(&m["effective_context_window_percent"])
                        .filter(|n| *n <= 100)
                        .unwrap_or(95),
                    compact: count(&m["auto_compact_token_limit"]),
                },
            );
        }
    }
    pub fn configure_claude(&mut self, s: &Value) {
        let env = &s["env"];
        self.window = count(&env["CLAUDE_CODE_AUTO_COMPACT_WINDOW"]).filter(|&n| n >= 100_000);
        self.early_pct = count(&env["CLAUDE_AUTOCOMPACT_PCT_OVERRIDE"]).filter(|&n| n <= 100);
        self.disabled = s["autoCompactEnabled"] == false || env["DISABLE_AUTO_COMPACT"] == "1";
    }
    pub fn claude(&mut self, id: &str, mut total: u64, s: &Value) {
        if s["env"]["CLAUDE_CODE_DISABLE_1M_CONTEXT"] == "1" {
            total = total.min(200_000);
        }
        let setting = &s["modelSettings"][id]["autoCompactWindow"];
        let setting = if setting.is_null() {
            &s["autoCompactWindow"]
        } else {
            setting
        };
        self.models.insert(
            id.into(),
            Model {
                total,
                usable_pct: 100,
                compact: count(setting).filter(|&n| n >= 100_000),
            },
        );
    }
    pub fn enrich(&self, v: &mut Value, default: Option<&str>) {
        let agent = v["agent"].as_str().unwrap_or_default().to_owned();
        let mut window = count(&v["window"]);
        let model = v["model"].as_str().or(default);
        let entry = model.and_then(|s| self.models.get(s));
        let mut at = count(&v["compact_at"]);
        let mut source = if at.is_some() { "reported" } else { "unknown" };
        let mut total = None;
        match agent.as_str() {
            "codex" => {
                // Codex uses the usable window for token_count but the raw
                // model window for the auto-compact cap (openai_models.rs).
                let raw = self.window.or_else(|| entry.map(|e| e.total));
                let usable = entry.map_or(95, |e| e.usable_pct);
                if let Some(raw) =
                    raw.filter(|n| window.is_none_or(|w| pct(*n, usable) == w || w == *n))
                {
                    total = Some(raw);
                    window.get_or_insert(pct(raw, usable));
                    if at.is_none() {
                        let configured = self.compact.or_else(|| entry.and_then(|e| e.compact));
                        let cap = pct(raw, 90);
                        at = Some(configured.map_or(cap, |n| n.min(cap)));
                        source = if configured.is_some_and(|n| n <= cap) {
                            "configured"
                        } else {
                            "estimated"
                        };
                    }
                } else if at.is_none()
                    && let Some(n) = self
                        .compact
                        .filter(|n| window.is_some_and(|w| *n <= pct(w, 90)))
                {
                    at = Some(n);
                    source = "configured";
                }
            }
            "claude" => {
                window = window.or_else(|| entry.map(|e| e.total));
                if at.is_none() && self.disabled {
                    source = "disabled";
                } else if at.is_none()
                    && let Some(w) = window
                {
                    // Local native 1M sessions default to a 400K auto window.
                    // Claude can raise it on resume. Always label this an estimate.
                    let configured = self.window.or_else(|| entry.and_then(|e| e.compact));
                    let auto = if w == 1_000_000 && v["used"].as_u64().unwrap_or(0) < 400_000 {
                        400_000
                    } else {
                        w
                    };
                    let budget = configured.unwrap_or(auto).min(w);
                    v["compact_window"] = budget.into();
                    if budget >= 100_000 {
                        let trigger = budget - 33_000;
                        at = Some(
                            self.early_pct
                                .map_or(trigger, |p| trigger.min(pct(budget, p))),
                        );
                        source = "estimated";
                    }
                }
            }
            "koji" => {
                // Only the last bridge request is a single context reading.
                // Koji trims older tool output by byte count, not a token trigger.
                if window.is_none()
                    && let Some(m) = entry
                {
                    window = Some(m.total);
                    v["window_estimate"] = true.into();
                }
                if at.is_none() {
                    source = "replay"
                }
            }
            _ => return,
        }
        v["window"] = window.into();
        v["total_window"] = total.or(window).into();
        v["compact_at"] = at.into();
        v["compact_source"] = source.into();
        if let Some((used, window)) = v["used"].as_u64().zip(window.filter(|w| *w > 0)) {
            v["percent"] = json!(100. * used as f64 / window as f64);
        }
    }
}

fn koji_path(sid: &str) -> Result<PathBuf> {
    use sha2::{Digest, Sha256};
    ensure!(nightwire_transcript::koji::valid(sid));
    let folder = nightwire_mesh::config::root()?.join("koji-context");
    Ok(folder.join(format!("{:x}.json", Sha256::digest(sid))))
}
pub fn save_koji(
    sid: &str,
    model: Option<&str>,
    input: u64,
    window: Option<u64>,
    compact_at: Option<u64>,
) -> Result<()> {
    let path = koji_path(sid)?;
    fs::create_dir_all(path.parent().unwrap())?;
    let model = model.filter(|m| commands::valid_model(m));
    runner::atomic(
        &path,
        &serde_json::to_vec(
            &json!({"used":input,"model":model,"window":window,"compact_at":compact_at}),
        )?,
    )
}
pub fn load_koji(v: &mut Value, sid: &str) {
    if let Ok(path) = koji_path(sid)
        && let Ok(raw) = fs::read(path)
        && let Ok(data) = serde_json::from_slice::<Value>(&raw)
    {
        if let Some(n) = count(&data["used"]) {
            v["used"] = n.into();
        }
        if let Some(n) = count(&data["compact_at"]) {
            v["compact_at"] = n.into();
        }
        if let Some(n) = count(&data["window"]) {
            v["window"] = n.into();
        }
        if let Some(m) = data["model"].as_str().filter(|m| commands::valid_model(m)) {
            v["model"] = m.into();
        }
    }
}

pub fn read(agent: &str, sid: &str, cwd: &Path) -> Option<Value> {
    let lead = nightwire_transcript::Lead {
        tid: String::new(),
        agent: agent.into(),
        sid: sid.into(),
        cwd: cwd.into(),
    };
    let mut v = nightwire_transcript::context::for_lead(&lead).ok()?;
    if agent == "koji" {
        load_koji(&mut v, sid);
    }
    Some(v)
}

pub fn for_thread(store: &Store, tid: &str) -> Option<Value> {
    let db = store.db().ok()?;
    let (agent, session, cwd): (String, Option<String>, String) = db
        .query_row(
            "SELECT t.agent,t.session,t.cwd FROM threads t JOIN discord_cursor c ON c.tid=t.id
         WHERE t.id=? AND t.owner=? AND c.guild=? AND c.channel=?",
            rusqlite::params![tid, store.owner, store.guild, store.parent],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .ok()?;
    if let Some(sid) = session {
        read(&agent, &sid, Path::new(&cwd))
    } else if db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM context_clears WHERE chat=? AND fresh=1)",
            [tid],
            |r| r.get::<_, bool>(0),
        )
        .ok()?
    {
        Some(json!({"agent":agent,"cleared":true,"used":0,"percent":0.}))
    } else {
        None
    }
}

/// Keep working cards compact. The full accounting remains in /context.
pub fn card_line(v: &Value) -> Option<String> {
    if v["cleared"] == true {
        return None;
    }
    if v["compacted"] == true {
        return Some("Context summarized · Waiting for next reading".into());
    }
    let p = v["percent"].as_f64()?;
    let n = v["used"].as_u64()?;
    let w = v["window"].as_u64()?;
    let estimate = if v["window_estimate"] == true {
        "≈"
    } else {
        ""
    };
    let mut line = format!("Context {estimate}{p:.1}% · {n} / {estimate}{w} tokens");
    if let Some(at) = v["compact_at"].as_u64() {
        let prefix = if v["compact_source"] == "estimated" {
            "≈"
        } else {
            ""
        };
        line += &format!(" · Auto-compact {prefix}{at}");
    }
    Some(line)
}

pub fn describe(v: &Value, detail: bool) -> String {
    let mut title = card::label(v["agent"].as_str().unwrap_or_default()).to_string();
    if detail {
        if let Some(m) = v["model"].as_str() {
            title += &format!(" · {m}")
        }
        if let Some(e) = v["effort"].as_str() {
            title += &format!(" · {e} effort")
        }
    }
    let mut body = match (
        v["used"].as_u64(),
        v["window"].as_u64(),
        v["percent"].as_f64(),
    ) {
        (Some(n), Some(w), Some(p)) => {
            let fill = (p / 10.).round().min(10.) as usize;
            let estimate = if v["window_estimate"] == true {
                "≈"
            } else {
                ""
            };
            let mut text = format!(
                "{title} · {}{} {estimate}{p:.1}% used · {n} / {estimate}{w} tokens",
                "█".repeat(fill),
                "░".repeat(10 - fill)
            );
            if detail {
                text += &format!(
                    " · {} free ({:.1}% left)",
                    w.saturating_sub(n),
                    (100. - p).max(0.)
                );
                if let Some(raw) = v["total_window"].as_u64().filter(|&raw| raw != w) {
                    text += &format!("\n{w} usable · {raw} total");
                }
            }
            text
        }
        (Some(n), _, _) => format!("{title} · {n} tokens · window unknown"),
        _ if v["compacted"] == true => format!("{title} · Compacted · awaiting next reading"),
        _ => format!("{title} · No current context reading"),
    };
    body += if detail {
        "\nAuto-compact "
    } else {
        " · Auto-compact "
    };
    body += &match v["compact_source"].as_str() {
        Some("replay") => "uses tool-output trimming".into(),
        Some("disabled") => "off".into(),
        _ => {
            if let Some(at) = v["compact_at"].as_u64() {
                let prefix = if v["compact_source"] == "estimated" {
                    "≈"
                } else {
                    ""
                };
                let mut text = format!("{prefix}{at} tokens");
                if detail && let Some(w) = v["window"].as_u64().filter(|&w| w > 0) {
                    text += &format!(" ({:.1}% of usable window)", at as f64 * 100. / w as f64);
                    if let Some(n) = v["used"].as_u64() {
                        text += &format!(" · {} until threshold", at.saturating_sub(n));
                    }
                }
                text
            } else {
                "unknown".into()
            }
        }
    };
    if detail {
        let counts = [
            ("input", "input"),
            ("cached", "cached"),
            ("cache_write", "cache write"),
            ("output", "output"),
            ("reasoning", "reasoning"),
        ]
        .iter()
        .filter_map(|(k, l)| v[*k].as_u64().map(|n| format!("{n} {l}")))
        .collect::<Vec<_>>();
        if !counts.is_empty() {
            body += &format!("\n{}", counts.join(" · "));
        }
        if let Some(total) = v["cumulative"].as_u64() {
            body += &format!("\nSession total · {total} tokens including repeated context");
        }
        if let Some((i, o)) = v["cumulative_input"]
            .as_u64()
            .zip(v["cumulative_output"].as_u64())
        {
            body += &format!("\nAPI session total · {i} input · {o} output tokens");
        }
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn codex_uses_distinct_raw_and_effective_limits_and_session_override() {
        let mut limits = Limits::default();
        limits.codex("astra",&json!({"context_window":272000,"max_context_window":872000,"effective_context_window_percent":95}));
        let mut v = json!({"agent":"codex","model":"astra","window":258400,"used":129200});
        limits.enrich(&mut v, None);
        assert_eq!(v["percent"], 50.);
        assert_eq!(v["total_window"], 272000);
        assert_eq!(v["compact_at"], 244800);
        assert_eq!(v["compact_source"], "estimated");
        assert_eq!(
            card_line(&v).as_deref(),
            Some("Context 50.0% · 129200 / 258400 tokens · Auto-compact ≈244800")
        );
        let card = describe(&v, true);
        assert!(
            card.contains("50.0% used")
                && card.contains("272000 total")
                && card.contains("≈244800")
        );
        let mut custom = json!({"agent":"codex","window":100000,"used":50000,"compact_at":82000});
        limits.enrich(&mut custom, Some("astra"));
        assert_eq!(custom["window"], 100000);
        assert_eq!(custom["compact_at"], 82000);
        assert_eq!(custom["compact_source"], "reported");
    }
    #[test]
    fn profile_threshold_overrides_global_and_clamps_to_model_cap() {
        let mut limits = Limits::default();
        limits.configure_codex(Some(&toml::from_str("profile='p'\nmodel_auto_compact_token_limit=10000\n[profiles.p]\nmodel_context_window=100000\nmodel_auto_compact_token_limit=88000").unwrap()));
        let mut v = json!({"agent":"codex","used":1});
        limits.enrich(&mut v, None);
        assert_eq!(v["compact_at"], 88000);
        assert_eq!(v["window"], 95000);
        limits.compact = Some(500000);
        let mut v = json!({"agent":"codex","used":1});
        limits.enrich(&mut v, None);
        assert_eq!(v["compact_at"], 90000);
        let mut unknown = json!({"agent":"codex","used":15000,"window":0});
        Limits::default().enrich(&mut unknown, None);
        assert!(unknown["percent"].is_null() && unknown["compact_at"].is_null());
        assert!(card_line(&unknown).is_none());
    }
    #[test]
    fn claude_thresholds_are_qualified_and_respect_model_settings() {
        let mut limits = Limits::default();
        let settings =
            json!({"autoCompactWindow":200000,"modelSettings":{"x":{"autoCompactWindow":600000}}});
        for (s, expected) in [(&Value::Null, 367000), (&settings, 567000)] {
            limits.claude("x", 1_000_000, s);
            let mut v = json!({"agent":"claude","model":"x","used":162000});
            limits.enrich(&mut v, None);
            assert_eq!(v["percent"], 16.2);
            assert_eq!(v["compact_at"], expected);
            assert_eq!(v["compact_source"], "estimated");
        }
        limits.configure_claude(&json!({"autoCompactEnabled":false}));
        let mut v = json!({"agent":"claude","model":"x"});
        limits.enrich(&mut v, None);
        assert!(v["compact_at"].is_null());
        assert_eq!(v["compact_source"], "disabled");
    }
    #[test]
    fn koji_does_not_treat_session_totals_as_live_usage() {
        let mut limits = Limits::default();
        limits.codex("m", &json!({"context_window":200000}));
        let mut v = json!({"agent":"koji","model":"m","cumulative_input":3_000_000,"cumulative_output":8000});
        limits.enrich(&mut v, None);
        assert!(v["percent"].is_null() && v["compact_at"].is_null());
        assert_eq!(v["compact_source"], "replay");
        v["compact_at"] = json!(250000);
        limits.enrich(&mut v, None);
        assert_eq!(v["compact_source"], "reported");
        assert_eq!(v["compact_at"], 250000);
        v["used"] = 40000.into();
        limits.enrich(&mut v, None);
        assert_eq!(v["percent"], 20.);
        assert_eq!(v["window_estimate"], true);
    }
}
