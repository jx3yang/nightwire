//! Reality Marble typography. Share the Windows fallback bytes between DPI
//! atlases and load large script fonts only when that script is displayed.
use ab_glyph::{Font, FontRef};
use egui::{Context, FontData, FontDefinitions, Id};
use std::{path::Path, sync::OnceLock};
const FAMILIES: [(&str, &[&str]); 8] = [
    ("windows", &["segoeui.ttf"]),
    ("symbols", &["seguisym.ttf", "consola.ttf"]),
    (
        "han",
        &["msyh.ttc", "NotoSansSC-VF.ttf", "msjh.ttc", "simsun.ttc"],
    ),
    (
        "kana",
        &[
            "meiryo.ttc",
            "YuGothM.ttc",
            "NotoSansJP-VF.ttf",
            "msgothic.ttc",
        ],
    ),
    ("hangul", &["malgun.ttf", "malgunsl.ttf"]),
    ("thai", &["LeelawUI.ttf"]),
    ("indic", &["Nirmala.ttc"]),
    ("emoji", &["seguiemj.ttf"]),
];
fn read(path: &Path) -> Option<Vec<u8>> {
    if std::fs::metadata(path).ok()?.len() > 24 * 1024 * 1024 {
        return None;
    }
    let data = std::fs::read(path).ok()?;
    FontRef::try_from_slice(&data).ok()?.units_per_em()?;
    Some(data)
}
fn scripts(text: &str) -> u8 {
    if text.is_ascii() {
        return 0;
    }
    let mut needs = 0;
    for c in text.chars() {
        needs |= match c as u32 {
            0x3400..=0x9fff | 0xf900..=0xfaff | 0x20000..=0x323af => 4,
            0x3040..=0x30ff | 0x31f0..=0x31ff | 0xff61..=0xff9f => 8,
            0x1100..=0x11ff | 0x3130..=0x318f | 0xac00..=0xd7af => 16,
            0xe00..=0xe7f => 32,
            0x900..=0xdff => 64,
            0x1f000..=0x1faff => 128,
            _ => 0,
        };
    }
    needs
}
pub fn observe(ctx: &Context, text: &str) {
    let needs = scripts(text);
    if needs != 0 {
        ctx.data_mut(|d| *d.get_temp_mut_or_default::<u8>(Id::new("script coverage")) |= needs);
    }
}
pub fn strong() -> egui::FontFamily {
    egui::FontFamily::Name("Nightwire Strong".into())
}
pub fn apply(ctx: &Context, current: &mut u8) -> bool {
    let requested =
        ctx.data(|d| d.get_temp::<u8>(Id::new("script coverage")).unwrap_or(0)) | 3 | *current;
    if requested == *current {
        return false;
    }
    *current = requested;
    let Some(root) = std::env::var_os("SystemRoot") else {
        return false;
    };
    let folder = Path::new(&root).join("Fonts");
    static BYTES: [OnceLock<Option<Vec<u8>>>; FAMILIES.len()] =
        [const { OnceLock::new() }; FAMILIES.len()];
    let mut defs = FontDefinitions::default();
    for (i, (name, files)) in FAMILIES.iter().copied().enumerate() {
        if requested & (1 << i) == 0 {
            continue;
        }
        if let Some(data) =
            BYTES[i].get_or_init(|| files.iter().find_map(|file| read(&folder.join(file))))
        {
            defs.font_data
                .insert(name.into(), FontData::from_static(data).into());
            for names in defs.families.values_mut() {
                names.push(name.into());
            }
        }
    }
    static BOLD: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    let mut family = defs.families[&egui::FontFamily::Proportional].clone();
    if let Some(data) = BOLD.get_or_init(|| read(&folder.join("segoeuib.ttf"))) {
        defs.font_data
            .insert("segoe-bold".into(), FontData::from_static(data).into());
        family.insert(0, "segoe-bold".into());
    }
    defs.families.insert(strong(), family);
    ctx.set_fonts(defs);
    true
}
#[test]
fn script_fallbacks_are_incremental() {
    assert_eq!(scripts("Nightwire · Codex"), 0);
    assert_eq!(scripts("中文"), 4);
    assert_eq!(scripts("テスト"), 8);
    assert_eq!(scripts("한글"), 16);
    assert_eq!(scripts("Thai ภาษา"), 32);
    assert_eq!(scripts("📎"), 128);
}
