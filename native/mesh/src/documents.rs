//! Windows document targets shared by the Discord controls and native client.
//! Constructing the target never opens a document or runs a command.
use anyhow::{Result, ensure};
use std::path::{Component, Path, Prefix};

pub fn local(path: &Path) -> bool {
    path.is_absolute()
        && matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)))
        && path.components().skip(1).all(|p| match p {
            Component::Normal(name) => {
                let s = name.to_string_lossy();
                !s.ends_with([' ', '.'])
                    && !s.contains([':', '*', '?', '"', '<', '>', '|'])
                    && !s.chars().any(char::is_control)
                    && !matches!(
                        s.split('.')
                            .next()
                            .unwrap_or("")
                            .to_ascii_uppercase()
                            .as_str(),
                        "CON" | "AUX" | "PRN" | "NUL" | "CONIN$" | "CONOUT$"
                    )
            }
            Component::RootDir => true,
            _ => false,
        })
}

pub fn html(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("html") || s.eq_ignore_ascii_case("htm"))
}

// Escape Markdown delimiters without changing query separators or existing escapes.
pub fn route(value: &str) -> String {
    let raw = value.trim().trim_end_matches('>');
    let Some(i) = raw.find(['?', '#']) else {
        return String::new();
    };
    const ESCAPE: &percent_encoding::AsciiSet = &percent_encoding::CONTROLS
        .add(b' ')
        .add(b'(')
        .add(b')')
        .add(b'<')
        .add(b'>')
        .add(b'"')
        .add(b'\\')
        .add(b'`');
    percent_encoding::utf8_percent_encode(&raw[i..], ESCAPE).to_string()
}

fn document_argument(path: &Path, suffix: &str) -> Result<Vec<u16>> {
    ensure!(local(path) && html(path) && suffix.starts_with(['?', '#']) && route(suffix) == suffix);
    let file =
        reqwest::Url::from_file_path(path).map_err(|_| anyhow::anyhow!("Invalid HTML path"))?;
    let args = format!("\"{file}{suffix}\"")
        .encode_utf16()
        .chain([0])
        .collect();
    Ok(args)
}

pub fn browser_target(path: &Path, suffix: &str) -> Result<(Vec<u16>, Vec<u16>)> {
    use windows_sys::Win32::UI::Shell::{
        ASSOCF_IS_PROTOCOL, ASSOCSTR_EXECUTABLE, AssocQueryStringW,
    };
    let args = document_argument(path, suffix)?;
    let mut exe = vec![0u16; 32768];
    let mut size = exe.len() as u32;
    // Windows drops query strings when opening a document by path. Give the
    // browser the complete file URI as one quoted argument instead.
    let hr = unsafe {
        AssocQueryStringW(
            ASSOCF_IS_PROTOCOL,
            ASSOCSTR_EXECUTABLE,
            windows_sys::w!("https"),
            std::ptr::null(),
            exe.as_mut_ptr(),
            &mut size,
        )
    };
    ensure!(hr == 0 && size > 1);
    Ok((exe, args))
}

#[test]
fn local_dashboard_opens_the_requested_tab_as_one_argument() -> Result<()> {
    let page = Path::new(r"C:\Work\Example Studio\Report.HTML");
    let suffix = route("file:///C:/Work/Example%20Studio/Report.HTML?content#discoveries");
    let wide = document_argument(page, &suffix)?;
    assert_eq!(
        String::from_utf16(&wide)?,
        "\"file:///C:/Work/Example%20Studio/Report.HTML?content#discoveries\"\0"
    );
    let odd = route("#two words (special)\"\\");
    assert_eq!(odd, "#two%20words%20%28special%29%22%5C");
    assert!(document_argument(page, &odd).is_ok());
    for bad in ["", "other", "#one\" --new", "#bad\\", "#bad\0"] {
        assert!(document_argument(page, bad).is_err());
    }
    for file in [
        r"C:\Work\program.exe",
        r"\\remote\sample\report.htm",
        r"C:\Work\NUL.htm",
    ] {
        assert!(document_argument(Path::new(file), "#a").is_err());
    }
    Ok(())
}
