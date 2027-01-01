//! Manual API grant snapshots. Organization cost estimates require a local credential.
use super::*;
use rusqlite::{OptionalExtension, params};
const GRANTS: &str =
    "[Credit grants](https://platform.openai.com/settings/organization/billing/credit-grants)";

fn amount(data: &Value, start: i64, end: i64) -> Result<f64> {
    ensure!(data["has_more"] == false && data["next_page"].is_null());
    let mut total = 0.;
    for row in data["data"].as_array().context("cost data")? {
        let a = row["start_time"].as_i64().context("start")?;
        let b = row["end_time"].as_i64().context("end")?;
        ensure!(start <= a && a < b && b <= end);
        for result in row["results"].as_array().context("costs")? {
            let price = &result["amount"];
            ensure!(price["currency"] == "usd");
            let value = price["value"]
                .as_f64()
                .or_else(|| price["value"].as_str()?.parse().ok())
                .context("amount")?;
            ensure!(value.abs() <= 1_000_000.);
            total += value;
        }
    }
    Ok(total)
}

async fn spend(path: PathBuf, start: i64, end: i64) -> Result<f64> {
    let key = private_read(&path)?;
    let key = key.trim();
    ensure!(!key.is_empty() && key.bytes().all(|c| c.is_ascii_graphic()));
    let data = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()?
        .get("https://api.openai.com/v1/organization/costs")
        .bearer_auth(key)
        .query(&[("start_time", start), ("end_time", end), ("limit", 180)])
        .send()
        .await?
        .error_for_status()?
        .json::<Value>()
        .await?;
    amount(&data, start, end)
}

pub async fn line(s: &Store, opts: &Value) -> Result<String> {
    let now = epoch();
    let snapshot = !opts["api_balance"].is_null() || !opts["renews"].is_null();
    if !snapshot
        && opts["clear_api"] != true
        && let Some(v) = crate::usage::openai::current(now)
        && let (Some(cents), Some(at)) = (v["cents"].as_u64(), v["at"].as_i64())
    {
        let stale = if now - at > 7200 { " · stale" } else { "" };
        return Ok(format!(
            "**OpenAI API credits** · ${}.{:02} left · {GRANTS} <t:{at}:R>{stale}",
            cents / 100,
            cents % 100
        ));
    }
    let db = s.db()?;
    let key = [&s.owner, &s.guild, &s.parent];
    if opts["clear_api"] == true {
        if snapshot {
            return Ok("Use clear_api alone.".into());
        }
        db.execute(
            "DELETE FROM api_grants WHERE owner=? AND guild=? AND channel=?",
            key,
        )?;
    } else if snapshot {
        let (Some(balance), Some(renews)) = (opts["api_balance"].as_f64(), opts["renews"].as_str())
        else {
            return Ok("Pair api_balance with renews.".into());
        };
        let cents = balance * 100.;
        if !(0.0..=1_000_000.).contains(&balance)
            || (cents.round() - cents).abs() > 1e-7
            || !db.query_row(
                "SELECT coalesce(date(?1,'+0 days')=?1 AND ?1>=date('now','localtime'),0)",
                [renews],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Ok("Use a nonnegative USD amount with up to two decimals and a current or future YYYY-MM-DD renewal date.".into());
        }
        db.execute("INSERT OR REPLACE INTO api_grants(owner,guild,channel,cents,recorded,renews) VALUES(?,?,?,?,?,?)",params![s.owner,s.guild,s.parent,cents.round() as i64,now,renews])?;
    }
    let row=db.query_row("SELECT cents,recorded,renews,cast(julianday(renews)-julianday(date('now','localtime')) as integer) FROM api_grants WHERE owner=? AND guild=? AND channel=?",key,|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,i64>(3)?))).optional()?;
    drop(db);
    let Some((cents, recorded, renews, days)) = row else {
        return Ok(format!(
            "**OpenAI API credits** · {GRANTS} · Set `/usage api_balance:… renews:YYYY-MM-DD`."
        ));
    };
    if days <= 0 {
        let when = if days == 0 { "due today" } else { "passed" };
        return Ok(format!(
            "**OpenAI API credits** · Renewal {when} ({renews}) · Check {GRANTS} and refresh `/usage`."
        ));
    }
    let amount = cents as f64 / 100.;
    let mut label = format!("${amount:.2} left as of <t:{recorded}:f> (manual)");
    let path = s.file.with_file_name("openai_costs_key");
    if now > recorded && path.exists() {
        match spend(path, recorded, now).await {
            Ok(cost) => {
                label = format!(
                    "estimated **${:.2} left** · reported org costs since <t:{recorded}:d>",
                    (amount - cost.max(0.)).max(0.)
                )
            }
            Err(_) => label += " · costs unavailable",
        }
    }
    let remaining = if days == 1 {
        "tomorrow".into()
    } else {
        format!("in {days} days")
    };
    Ok(format!(
        "**OpenAI API credits** · {label}\nExpected renewal **{renews}** ({remaining}) · {GRANTS}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn costs_require_complete_snapshot() {
        let mut d = json!({"has_more":false,"data":[{"start_time":9,"end_time":11,"results":[{"amount":{"value":"1.25","currency":"usd"}}]}]});
        assert_eq!(amount(&d, 9, 12).unwrap(), 1.25);
        assert!(amount(&d, 10, 12).is_err());
        d["has_more"] = json!(true);
        assert!(amount(&d, 9, 12).is_err());
    }
}
