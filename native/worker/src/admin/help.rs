use super::*;
include!("guide.rs");

pub fn render(query: &str, autocomplete: bool) -> String {
    let needle = query.trim().trim_start_matches('/').to_lowercase();
    let mut rows = Vec::new();
    let mut topics = Vec::new();
    for &(key, title, commands, keywords, body) in TOPICS {
        if !format!("{key} {title} {commands} {keywords}")
            .to_lowercase()
            .contains(&needle)
        {
            continue;
        }
        if !autocomplete
            && !needle.is_empty()
            && (key == needle || commands.split_whitespace().any(|c| c == needle))
        {
            return format!("**{title}**\n{body}\n\n`/help` · All topics");
        }
        rows.push(format!(
            "**{title}** · `{key}`\n{}",
            commands
                .split_whitespace()
                .map(|c| format!("/{c}"))
                .collect::<Vec<_>>()
                .join(" · ")
        ));
        topics.push(json!({"name":title,"value":key}));
    }
    if autocomplete {
        return Value::Array(topics).to_string();
    }
    if rows.len() == 1 {
        return render(topics[0]["value"].as_str().unwrap(), false);
    }
    if rows.is_empty() {
        return "No matching topic. Use `/help` to see all commands.".into();
    }
    format!(
        "**Nightwire · Quick guide**\nUse `/help topic:status` or search for a command.\n\n{}",
        rows.join("\n\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_topics_fit() {
        for &(key, _, _, _, _) in TOPICS {
            let reply = render(key, false);
            assert!(reply.encode_utf16().count() <= 2000, "{key}");
        }
        assert!(render("tokens", false).contains("/context"));
        assert!(render("/gpu", false).contains("CUDA"));
    }
}
