// Read the same on-disk catalog as the local agent CLI. Never start a model
// process or make a network request for a Discord autocomplete keystroke.
use super::*;
use std::{collections::HashMap, env};

#[derive(Default)]
pub(crate) struct Catalog {
    limits: crate::context::Limits,
    aliases: HashMap<String, String>,
    efforts: HashMap<String, String>,
    models: Vec<(String, Vec<String>)>,
    configured: Option<String>,
    suggested: Option<String>,
    default_effort: Option<String>,
}

fn valid_level(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 100
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-.".contains(&c))
}

pub(super) fn allowed(agent: &str, levels: &[&str], e: &str) -> bool {
    e == "default"
        || levels.contains(&e)
        || (agent == "codex" && levels.is_empty() && valid_level(e))
}

pub(crate) async fn load(agent: &str) -> Catalog {
    if agent == "claude" {
        if cfg!(test) {
            return Catalog::claude(
                &json!({"state":{"model":"claude-fixture","thinking":{"effort":"medium"}}}),
                &Value::Null,
            );
        }
        return tokio::task::spawn_blocking(|| {
            let root = PathBuf::from(env::var_os("USERPROFILE")?).join(".claude");
            Catalog::local(&root)
        })
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
    }
    if agent != "codex" {
        return Catalog::default();
    }
    tokio::task::spawn_blocking(|| {
        let home = history::home().ok()?;
        let config = fs::read_to_string(home.join("config.toml"))
            .ok()
            .and_then(|s| s.parse::<toml::Value>().ok());
        let configured = config
            .as_ref()
            .and_then(|v| card::config_value(v, "model"))
            .map(str::to_owned);
        let data = fs::read(home.join("models_cache.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let mut cat = Catalog::parse(&data, configured.filter(|m| valid_model(m)));
        cat.limits.configure_codex(config.as_ref());
        cat.default_effort = config
            .as_ref()
            .and_then(|v| card::config_value(v, "model_reasoning_effort"))
            .filter(|e| valid_level(e))
            .map(str::to_owned);
        Some(cat)
    })
    .await
    .ok()
    .flatten()
    .unwrap_or_default()
}

impl Catalog {
    fn local(root: &Path) -> Option<Self> {
        let settings: Value = fs::read(root.join("settings.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut files: Vec<_> = fs::read_dir(root.join("cache/model-catalog"))
            .ok()?
            .flatten()
            .filter_map(|f| Some((f.metadata().ok()?.modified().ok()?, f.path())))
            .collect();
        files.sort_unstable_by(|a, b| b.cmp(a));
        let mut fallback = None;
        for (_, file) in files {
            let Some(data) = fs::read(file)
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            else {
                continue;
            };
            let c = &data["catalog"];
            if c["surface"] != "cc" {
                continue;
            }
            let cat = Self::claude(c, &settings);
            if cat.models.is_empty() {
                continue;
            }
            if c["state"]["model"].is_string() {
                return Some(cat);
            }
            fallback.get_or_insert(cat);
        }
        fallback
    }
    fn claude(c: &Value, settings: &Value) -> Self {
        let mut cat = Self::default();
        cat.limits.configure_claude(settings);
        let config = &c["config"];
        for m in config["models"].as_array().into_iter().flatten() {
            let Some(id) = m["id"].as_str().filter(|s| valid_model(s)) else {
                continue;
            };
            if m["deprecated"] == true || m["section"] == "deprecated" {
                continue;
            }
            let levels = m["thinking"]["effort_options"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| {
                    v["id"]
                        .as_str()
                        .filter(|s| crate::claude::level(s))
                        .map(str::to_owned)
                })
                .collect();
            if let Some(window) = m["runtime"]["max_input_tokens"].as_u64().filter(|n| *n > 0) {
                cat.limits.claude(id, window, settings);
            }
            if let Some(e) = m["runtime"]["default_effort"]
                .as_str()
                .filter(|e| crate::claude::level(e))
            {
                cat.efforts.insert(id.into(), e.into());
            }
            cat.models.push((id.into(), levels));
        }
        for (name, item) in config["provider_alias_targets"]
            .as_object()
            .into_iter()
            .flatten()
        {
            if let Some(id) = item["default"].as_str().filter(|s| valid_model(s)) {
                cat.aliases.insert(name.clone(), id.into());
            }
        }
        let state = &c["state"];
        cat.configured = settings["model"]
            .as_str()
            .or_else(|| state["model"].as_str())
            .filter(|m| valid_model(m))
            .map(str::to_owned);
        for item in state["thinking_by_model"].as_array().into_iter().flatten() {
            if let (Some(id), Some(e)) = (
                item["id"].as_str(),
                item["thinking"]["effort"]
                    .as_str()
                    .filter(|e| crate::claude::level(e)),
            ) {
                cat.efforts.insert(id.into(), e.into());
            }
        }
        if let (Some(id), Some(e)) = (
            state["model"].as_str(),
            state["thinking"]["effort"]
                .as_str()
                .filter(|e| crate::claude::level(e)),
        ) {
            cat.efforts.insert(id.into(), e.into());
        }
        if let Some(e) = settings["effortLevel"]
            .as_str()
            .filter(|e| crate::claude::level(e))
        {
            for (id, options) in &cat.models {
                if options.iter().any(|v| v == e) {
                    cat.efforts.insert(id.clone(), e.into());
                }
            }
        }
        cat
    }
    pub(crate) fn effective<'a>(
        &'a self,
        model: Option<&'a str>,
        effort: Option<&'a str>,
    ) -> (Option<&'a str>, Option<&'a str>) {
        let id = model
            .filter(|m| *m != "default")
            .or(self.configured.as_deref())
            .map(|m| self.aliases.get(m).map_or(m, String::as_str));
        (
            id,
            effort
                .filter(|e| *e != "default")
                .or_else(|| self.efforts.get(id?).map(String::as_str)),
        )
    }

    fn parse(data: &Value, configured: Option<String>) -> Self {
        let suggested = data["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["visibility"] == "list" && m["slug"].as_str().is_some_and(valid_model))
            .min_by_key(|m| {
                (
                    m["is_default"] != true,
                    m["priority"].as_i64().unwrap_or(i64::MAX),
                )
            })
            .and_then(|m| m["slug"].as_str())
            .map(str::to_owned);
        let mut models = vec![];
        let mut efforts = HashMap::new();
        let mut limits = crate::context::Limits::default();
        for m in data["models"].as_array().into_iter().flatten() {
            let Some(slug) = m["slug"].as_str().filter(|s| valid_model(s)) else {
                continue;
            };
            limits.codex(slug, m);
            let mut levels = vec![];
            for l in m["supported_reasoning_levels"]
                .as_array()
                .into_iter()
                .flatten()
            {
                if let Some(e) = l["effort"]
                    .as_str()
                    .filter(|e| valid_level(e) && *e != "default")
                    && !levels.iter().any(|v| v == e)
                {
                    levels.push(e.to_owned());
                }
            }
            if let Some(e) = m["default_reasoning_level"]
                .as_str()
                .filter(|e| valid_level(e))
            {
                efforts.insert(slug.to_owned(), e.to_owned());
            }
            models.push((slug.to_owned(), levels));
        }
        Self {
            limits,
            models,
            configured,
            efforts,
            suggested,
            ..Default::default()
        }
    }

    pub(super) fn levels(&self, agent: &str, model: Option<&str>) -> Vec<&str> {
        match agent {
            "claude" => self
                .effective(model, None)
                .0
                .and_then(|id| self.models.iter().find(|(slug, _)| slug == id))
                .map(|(_, levels)| levels.iter().map(String::as_str).collect())
                .unwrap_or_else(|| crate::claude::LEVELS.to_vec()),
            "koji" => vec!["none", "minimal", "low", "medium", "high", "xhigh"],
            "codex" => model
                .filter(|m| *m != "default")
                .or(self.configured.as_deref())
                .and_then(|id| self.models.iter().find(|(slug, _)| slug == id))
                .map(|(_, values)| values.iter().map(String::as_str).collect())
                .unwrap_or_default(),
            _ => vec![],
        }
    }

    pub(super) fn choices(&self, agent: &str, v: &Value, saved: Option<&str>) -> Vec<Value> {
        let Some(focus) = v["data"]["options"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|o| o["focused"] == true)
        else {
            return vec![];
        };
        let query = focus["value"].as_str().unwrap_or("").to_ascii_lowercase();
        let mut options = vec!["default"];
        if focus["name"] == "model" {
            if agent == "claude" && self.models.is_empty() {
                options.extend(["opus", "sonnet", "haiku"]);
            }
            options.extend(self.models.iter().map(|(id, _)| id.as_str()));
        } else if focus["name"] == "effort" {
            let levels = self.levels(agent, option(v, "model").as_str().or(saved));
            if levels.is_empty() && agent == "codex" {
                // No known model (e.g. a resumed session). Suggest the union,
                // but leave validation to Codex when its capabilities are unknown.
                for (_, items) in &self.models {
                    for item in items {
                        if !options.contains(&item.as_str()) {
                            options.push(item);
                        }
                    }
                }
            } else {
                options.extend(levels);
            }
        }
        options
            .into_iter()
            .filter(|s| s.len() <= 100 && s.to_ascii_lowercase().contains(&query))
            .take(25)
            .map(|s| json!({"name":s,"value":s}))
            .collect()
    }
}

// One snapshot per host. The native client refreshes frequently while an
// agent works. Never reparse provider files for every poll.
pub(crate) struct Profiles {
    codex: Catalog,
    claude: Catalog,
    koji: Catalog,
    pub menu: Value,
}
pub(crate) async fn profiles() -> Arc<Profiles> {
    type Cache = tokio::sync::Mutex<Option<(Instant, Arc<Profiles>)>>;
    static CACHE: Cache = tokio::sync::Mutex::const_new(None);
    let mut cache = CACHE.lock().await;
    if let Some((at, value)) = cache.as_ref()
        && at.elapsed() < Duration::from_secs(60)
    {
        return value.clone();
    }
    let (mut codex, claude) = tokio::join!(load("codex"), load("claude"));
    if codex.configured.is_none() {
        codex.configured = codex.suggested.take();
    }
    // Koji bridge defaults from api::DEFAULT_MODEL and agent::Chat.
    let koji = Catalog {
        configured: Some("gpt-6.3-astra".into()),
        default_effort: Some("medium".into()),
        ..Default::default()
    };
    let menu = json!({
        "codex":codex.menu("codex"),
        "claude":claude.menu("claude"),
        "koji":koji.menu("koji"),
        "qwen": (Catalog { configured:Some("qwen4".into()), ..Default::default() }).menu("qwen")
    });
    let value = Arc::new(Profiles {
        codex,
        claude,
        koji,
        menu,
    });
    *cache = Some((Instant::now(), value.clone()));
    value
}
impl Catalog {
    fn menu(&self, agent: &str) -> Value {
        let mut models: Vec<&str> = self.models.iter().map(|(m, _)| m.as_str()).collect();
        match agent {
            "claude" if models.is_empty() => models.extend(["opus", "sonnet", "haiku"]),
            "koji" => models.extend(["gpt-6.3-astra", "gpt-5-mini", "gpt-5-nano", "qwen4"]),
            _ => {}
        }
        let (model, effort) = self.effective(None, None);
        if let Some(id) = model
            && !models.contains(&id)
        {
            models.insert(0, id);
        }
        let mut efforts = self.levels(agent, None);
        if efforts.is_empty() && agent == "codex" {
            for (_, items) in &self.models {
                for item in items {
                    if !efforts.contains(&item.as_str()) {
                        efforts.push(item)
                    }
                }
            }
        }
        let mut by_model = json!({});
        for id in &models {
            by_model[*id] = json!(self.levels(agent, Some(id)));
        }
        json!({"models":models,"efforts":efforts,"by_model":by_model,"default_model":model,"default_effort":self.default_effort.as_deref().or(effort),"defaults":self.efforts})
    }
}
impl Profiles {
    pub(crate) fn context(&self, sample: &mut Value) {
        let cat = match sample["agent"].as_str() {
            Some("codex" | "koji") => &self.codex,
            Some("claude") => &self.claude,
            _ => return,
        };
        let fallback = if sample["agent"] == "koji" {
            None
        } else {
            cat.effective(None, None).0
        };
        cat.limits.enrich(sample, fallback);
    }

    pub fn resolve(
        &self,
        agent: &str,
        body: &Value,
        saved: (Option<String>, Option<String>),
    ) -> Result<(Option<String>, Option<String>)> {
        if agent == "qwen" {
            ensure!(
                choice(body, "model", saved.0)?
                    .as_deref()
                    .is_none_or(|m| m == "qwen4")
                    && choice(body, "effort", saved.1)?.is_none(),
                "Qwen Code uses local qwen4 only"
            );
            return Ok((Some("qwen4".into()), None));
        }
        let catalog = match agent {
            "codex" => &self.codex,
            "claude" => &self.claude,
            "koji" => &self.koji,
            _ => anyhow::bail!("Unknown agent"),
        };
        fn choice(body: &Value, key: &str, saved: Option<String>) -> Result<Option<String>> {
            match body.get(key) {
                None => Ok(saved),
                Some(Value::String(v)) if v.is_empty() || v == "default" => Ok(None),
                Some(Value::String(v)) => Ok(Some(v.clone())),
                _ => anyhow::bail!("Invalid setting"),
            }
        }
        let model = choice(body, "model", saved.0)?;
        if let Some(m) = model.as_deref() {
            ensure!(
                valid_model(m)
                    && !(agent == "claude" && m.starts_with("gpt-"))
                    && !(agent == "codex" && m.starts_with("claude-")),
                "Invalid model"
            );
        }
        let mut effort = choice(body, "effort", saved.1)?;
        if let Some(e) = effort.as_deref()
            && !allowed(agent, &catalog.levels(agent, model.as_deref()), e)
        {
            ensure!(
                body.get("model").is_some() && body.get("effort").is_none(),
                "Unsupported effort"
            );
            effort = None;
        }
        Ok((model, effort))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_menu_preserves_provider_defaults() {
        let cat = Catalog::parse(
            &json!({"models":[
                {"slug":"internal","priority":0,"visibility":"hide"},
                {"slug":"test","priority":1,"visibility":"list","default_reasoning_level":"high","supported_reasoning_levels":[{"effort":"high"}]}
            ]}),
            None,
        );
        assert_eq!(cat.suggested.as_deref(), Some("test"));
        let menu = cat.menu("codex");
        assert_eq!(menu["defaults"]["test"], "high");
        assert_eq!(menu["by_model"]["test"], json!(["high"]));
    }
    #[test]
    fn claude_catalog_resolves_aliases_and_efforts() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("cache/model-catalog");
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("test.json"),json!({"catalog":{"surface":"cc","state":{"model":"claude-test","thinking":{"effort":"medium"}},"config":{"provider_alias_targets":{"opus":{"default":"claude-test"}},"models":[{"id":"claude-test","runtime":{"max_input_tokens":100000},"thinking":{"effort_options":[{"id":"medium"},{"id":"max"}]}},{"id":"simple"},{"id":"retired","section":"deprecated"}]}}}).to_string())?;
        let cat = Catalog::local(root.path()).unwrap();
        let mut snapshot = json!({"agent":"claude","model":"claude-test"});
        cat.limits.enrich(&mut snapshot, None);
        assert_eq!(snapshot["window"], 100000);
        assert_eq!(
            cat.effective(None, None),
            (Some("claude-test"), Some("medium"))
        );
        assert_eq!(cat.levels("claude", Some("opus")), ["medium", "max"]);
        assert!(cat.levels("claude", Some("simple")).is_empty());
        let v = json!({"data":{"options":[{"name":"model","focused":true}]}});
        assert_eq!(cat.choices("claude", &v, None).len(), 3);
        assert!(!allowed(
            "claude",
            &cat.levels("claude", None),
            "persistent"
        ));
        Ok(())
    }
    #[test]
    fn suggestions_and_validation_follow_model_changes() -> Result<()> {
        let cat = Catalog::parse(
            &json!({"models":[
                {"slug":"astra","supported_reasoning_levels":[{"effort":"persistent"},{"effort":"future-mode"}]},
                {"slug":"small","supported_reasoning_levels":[{"effort":"low"}]}
            ]}),
            Some("small".into()),
        );
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE prefs(tid TEXT,strategy TEXT,model TEXT,effort TEXT,persona TEXT,notify INTEGER);INSERT INTO prefs VALUES('1','solo',NULL,NULL,'default',0)")?;
        let request = |m: &str, e: &str| json!({"data":{"options":[{"name":"model","value":m},{"name":"effort","value":e,"focused":true}]}});
        let matches = cat.choices("codex", &request("astra", "FUT"), Some("small"));
        assert_eq!(
            matches,
            vec![json!({"name":"future-mode","value":"future-mode"})]
        );
        assert!(
            tune(&db, &request("astra", "persistent"), "1", "codex", &cat)?
                .contains("effort persistent")
        );
        assert!(
            tune(&db, &request("small", "persistent"), "1", "codex", &cat)?.contains("Unsupported")
        );
        assert!(settings(&db, "1")?.contains("model astra"));
        let switch = json!({"data":{"options":[{"name":"model","value":"small"}]}});
        assert!(tune(&db, &switch, "1", "codex", &cat)?.contains("effort default"));
        assert_eq!(cat.levels("codex", Some("default")), vec!["low"]);
        assert!(!allowed(
            "claude",
            &cat.levels("claude", None),
            "persistent"
        ));
        assert!(allowed("codex", &[], "future-mode"));
        assert!(!allowed("codex", &[], "bad value"));
        Ok(())
    }
}
