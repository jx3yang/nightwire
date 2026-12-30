// Read the same on-disk catalog as the local Codex CLI. Never start a model
// process or make a network request for a Discord autocomplete keystroke.
use super::*;

#[derive(Default)]
pub(super) struct Catalog {
    models: Vec<(String, Vec<String>)>,
    configured: Option<String>,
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

pub(super) async fn load(codex: bool) -> Catalog {
    if !codex {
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
        let data = fs::read(home.join("models_cache.json")).ok()?;
        Some(Catalog::parse(
            &serde_json::from_slice(&data).ok()?,
            configured,
        ))
    })
    .await
    .ok()
    .flatten()
    .unwrap_or_default()
}

impl Catalog {
    fn parse(data: &Value, configured: Option<String>) -> Self {
        let mut models = vec![];
        for m in data["models"].as_array().into_iter().flatten() {
            let Some(slug) = m["slug"].as_str().filter(|s| valid_model(s)) else {
                continue;
            };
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
            models.push((slug.to_owned(), levels));
        }
        Self { models, configured }
    }

    pub(super) fn levels(&self, agent: &str, model: Option<&str>) -> Vec<&str> {
        match agent {
            "claude" => vec!["low", "medium", "high", "xhigh", "max", "ultracode"],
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

#[cfg(test)]
mod tests {
    use super::*;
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
