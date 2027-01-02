//! Staged choices for the selected host and conversation. Only changes travel
//! with a prompt, so ordinary sends don't overwrite another client's settings.
use crate::view::{AGENT, EFFORT, MODEL};
use serde_json::{Value, json};

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct Settings {
    pub(super) machine: usize,
    id: String,
    agent: String,
    #[serde(skip)]
    catalog: Value,
    saved: [String; 2],
    staged: [String; 2],
}

fn choice(v: &Value) -> &str {
    v.as_str().filter(|s| *s != "default").unwrap_or_default()
}

fn agent_label(value: &str) -> &str {
    match value {
        "codex" => "Codex",
        "claude" => "Claude",
        "koji" => "Koji",
        "qwen" => "Qwen Code",
        _ => value,
    }
}

impl Settings {
    // A draft remembers only its own unsent choices. All sessions use the
    // current machine catalog when reopened, even after a reconnect.
    pub fn take_staged(&mut self) -> Option<Self> {
        let mut old = std::mem::take(self);
        if old.saved == old.staged && (!old.new_session() || old.agent == "codex") {
            return None;
        }
        old.catalog = Value::Null;
        Some(old)
    }

    pub fn update(&mut self, machine: usize, session: &Value, catalog: &Value) {
        let id = choice(&session["id"]);
        let fresh = machine != self.machine
            || self.id != id
            || (!self.new_session() && self.agent != choice(&session["agent"]));
        if fresh {
            self.machine = machine;
            self.id = id.to_owned();
            self.agent = choice(&session["agent"]).to_owned();
        }
        if self.catalog != *catalog {
            self.catalog.clone_from(catalog);
        }
        for (i, key) in ["model", "effort"].iter().enumerate() {
            let current = choice(&session[*key]);
            if fresh || self.staged[i] == self.saved[i] {
                self.staged[i] = current.to_owned();
            }
            self.saved[i] = current.to_owned();
        }
        if self.staged[0] != self.saved[0] {
            self.reconcile_effort();
        }
    }

    fn new_session(&self) -> bool {
        self.id.starts_with("new:")
    }

    fn default_value(&self, id: usize) -> &str {
        let cat = &self.catalog[&self.agent];
        match id {
            MODEL => choice(&cat["default_model"]),
            EFFORT => {
                let model = &self.staged[0];
                let effort = if model.is_empty() || model == choice(&cat["default_model"]) {
                    choice(&cat["default_effort"])
                } else {
                    choice(&cat["defaults"][model])
                };
                if self
                    .levels()
                    .is_some_and(|levels| !levels.iter().any(|v| v == effort))
                {
                    ""
                } else {
                    effort
                }
            }
            _ => "",
        }
    }

    fn levels(&self) -> Option<&Vec<Value>> {
        let cat = &self.catalog[&self.agent];
        let model = if self.staged[0].is_empty() {
            self.default_value(MODEL)
        } else {
            &self.staged[0]
        };
        cat["by_model"][model]
            .as_array()
            .or_else(|| cat["efforts"].as_array())
    }

    fn reconcile_effort(&mut self) {
        if !self.staged[1].is_empty()
            && self
                .levels()
                .is_some_and(|levels| !levels.iter().any(|v| v == self.staged[1].as_str()))
        {
            self.staged[1].clear();
        }
    }

    fn current(&self, id: usize) -> &str {
        match id {
            AGENT => &self.agent,
            MODEL => &self.staged[0],
            EFFORT => &self.staged[1],
            _ => "",
        }
    }

    fn values(&self, id: usize) -> Vec<&str> {
        if id == AGENT {
            return if self.new_session() {
                vec!["codex", "claude", "koji", "qwen"]
            } else {
                vec![&self.agent]
            };
        }
        let source = match id {
            MODEL => self.catalog[&self.agent]["models"].as_array(),
            EFFORT => self.levels(),
            _ => return vec![],
        };
        let mut values = vec![""];
        for v in source
            .into_iter()
            .flatten()
            .map(choice)
            .chain([self.current(id)])
        {
            if !values.contains(&v) {
                values.push(v);
            }
        }
        values
    }

    pub fn options(&self, id: usize) -> Vec<String> {
        self.values(id)
            .into_iter()
            .map(|v| {
                if id == AGENT {
                    agent_label(v).to_owned()
                } else if v.is_empty() {
                    match self.default_value(id) {
                        "" => "Use agent default".into(),
                        default => format!("Use agent default ({default})"),
                    }
                } else {
                    v.to_owned()
                }
            })
            .collect()
    }

    pub fn selected(&self, id: usize) -> usize {
        self.values(id)
            .iter()
            .position(|v| *v == self.current(id))
            .unwrap_or(0)
    }

    pub fn choose(&mut self, id: usize, index: usize) {
        let Some(value) = self.values(id).get(index).map(|s| s.to_string()) else {
            return;
        };
        if value == self.current(id) {
            return;
        }
        match id {
            AGENT if self.new_session() => {
                self.agent = value;
                self.staged = Default::default();
            }
            MODEL => {
                self.staged[0] = value;
                self.reconcile_effort();
            }
            EFFORT => self.staged[1] = value,
            _ => {}
        }
    }

    pub fn label(&self, id: usize) -> String {
        let mut value = self.current(id);
        if value.is_empty() {
            value = self.default_value(id);
        }
        match id {
            AGENT => agent_label(value).to_owned(),
            MODEL if value.is_empty() => "Auto model".into(),
            EFFORT if value.is_empty() => "Auto effort".into(),
            EFFORT => format!("{value} effort"),
            _ => value.to_owned(),
        }
    }

    pub fn apply(&self, body: &mut Value) {
        if self.id.is_empty() || body["id"] != self.id {
            return;
        }
        if self.new_session() {
            body["id"] = json!(format!("new:{}", self.agent));
        }
        for (i, key) in ["model", "effort"].iter().enumerate() {
            if self.saved[i] != self.staged[i] {
                body[*key] = json!(self.staged[i]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn catalog() -> Value {
        json!({
            "codex":{"models":["alpha","beta"],"default_model":"alpha","default_effort":"high",
                "by_model":{"alpha":["high","low"],"beta":["low"]}},
            "claude":{"models":["gamma"],"efforts":["medium"]},
            "koji":{}
        })
    }

    #[test]
    fn model_filtering_refresh_and_reset() {
        let mut s = Settings::default();
        let session = json!({"id":"one","agent":"codex","effort":"high"});
        s.update(0, &session, &catalog());
        assert_eq!(s.label(MODEL), "alpha");
        assert_eq!(s.options(AGENT), ["Codex"]);
        s.choose(MODEL, 2);
        s.update(0, &session, &catalog());
        assert_eq!(s.selected(MODEL), 2);
        assert_eq!(s.options(EFFORT), ["Use agent default", "low"]);
        let mut body = json!({"id":"one"});
        s.apply(&mut body);
        assert_eq!(body, json!({"id":"one","model":"beta","effort":""}));
        s.update(1, &session, &catalog());
        assert_eq!(s.label(EFFORT), "high effort");
        let mut body = json!({"id":"one"});
        s.apply(&mut body);
        assert_eq!(body, json!({"id":"one"}));
    }

    #[test]
    fn starter_agent_controls_request_and_survives_polling() {
        let mut s = Settings::default();
        let row = json!({"id":"new:codex","agent":"codex"});
        s.update(0, &row, &catalog());
        assert_eq!(s.options(AGENT), ["Codex", "Claude", "Koji", "Qwen Code"]);
        s.choose(MODEL, 2);
        s.choose(AGENT, 1);
        s.choose(EFFORT, 1);
        s.update(0, &row, &catalog());
        let mut body = json!({"id":"new:codex"});
        s.apply(&mut body);
        assert_eq!(body, json!({"id":"new:claude","effort":"medium"}));
        s.choose(AGENT, 2);
        assert_eq!(s.label(MODEL), "Auto model");
        assert_eq!(s.selected(EFFORT), 0);
    }
}
