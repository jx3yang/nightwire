use windows_sys::Win32::{Foundation::SYSTEMTIME, System::Time::SystemTimeToTzSpecificLocalTimeEx};

// Adapted from Reality Marble's local session timestamps.
fn utc_time(t: &str) -> Option<SYSTEMTIME> {
    let t = t.strip_suffix('Z').or_else(|| t.strip_suffix("+00:00"))?;
    let base = t.split_once('.').map_or(t, |p| p.0);
    if base.len() != 19 || !base.is_ascii() {
        return None;
    }
    Some(SYSTEMTIME {
        wYear: base[..4].parse().ok()?,
        wMonth: base[5..7].parse().ok()?,
        wDay: base[8..10].parse().ok()?,
        wHour: base[11..13].parse().ok()?,
        wMinute: base[14..16].parse().ok()?,
        wSecond: base[17..19].parse().ok()?,
        ..Default::default()
    })
}

pub fn unix_seconds(t: &str) -> Option<i64> {
    use windows_sys::Win32::{Foundation::FILETIME, System::Time::SystemTimeToFileTime};
    let utc = utc_time(t)?;
    let mut file = FILETIME::default();
    // SAFETY: the validated UTC date and output buffer live across the call.
    if unsafe { SystemTimeToFileTime(&utc, &mut file) } == 0 {
        return None;
    }
    let ticks = (u64::from(file.dwHighDateTime) << 32) | u64::from(file.dwLowDateTime);
    Some((ticks / 10_000_000) as i64 - 11_644_473_600)
}
fn local(utc: SYSTEMTIME) -> Option<String> {
    let mut local = SYSTEMTIME::default();
    // SAFETY: null selects the current Windows zone and both time buffers are valid.
    if unsafe { SystemTimeToTzSpecificLocalTimeEx(std::ptr::null(), &utc, &mut local) } == 0 {
        return None;
    }
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        local.wYear, local.wMonth, local.wDay, local.wHour, local.wMinute
    ))
}
pub fn stamp(v: &serde_json::Value) -> String {
    use windows_sys::Win32::{Foundation::FILETIME, System::Time::FileTimeToSystemTime};
    if let Some(t) = v["timestamp"].as_str() {
        return local_stamp(t);
    }
    if let Some(t) = v["unix"]
        .as_u64()
        .and_then(|s| s.checked_add(11_644_473_600))
        .and_then(|s| s.checked_mul(10_000_000))
    {
        let ticks = FILETIME {
            dwLowDateTime: t as u32,
            dwHighDateTime: (t >> 32) as u32,
        };
        let mut utc = SYSTEMTIME::default();
        // SAFETY: the two stack-allocated time buffers remain valid for the call.
        if unsafe { FileTimeToSystemTime(&ticks, &mut utc) } != 0 {
            return local(utc).unwrap_or_default();
        }
    }
    String::new()
}
fn local_stamp(t: &str) -> String {
    utc_time(t).and_then(local).unwrap_or_else(|| t.into())
}

#[test]
fn local_dates() {
    let stamp = local_stamp("2026-12-31T07:52:53.000Z");
    assert_eq!(stamp.len(), 16);
    assert_eq!(stamp, local_stamp("2026-12-31T07:52:53+00:00"));
    assert_eq!(local_stamp("unknown"), "unknown");
    assert_eq!(
        self::stamp(&serde_json::json!({"unix":0})),
        local_stamp("1970-01-01T00:00:00Z")
    );
}
