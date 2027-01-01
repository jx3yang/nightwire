//! Pictures are loaded only for visible cards. Drafts keep the original
//! encoded bytes. Textures, file paths and host credentials aren't serialized.
mod intake;
mod preview;
use crate::{State, field};
use anyhow::{Context as _, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
pub(crate) use intake::{Input, Intake, paste};
use nightwire_mesh::{
    config,
    pictures::{self as wire, MAX_BYTES},
};
pub(crate) use preview::{draw, local_base, scope, tray, viewer, viewing};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::Cursor,
    path::{Path, PathBuf},
    sync::Arc,
};
use url::Url;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Upload {
    pub(crate) name: String,
    key: String,
    pub(crate) data: Arc<str>,
}
#[derive(Clone, PartialEq, Eq)]
pub enum Source {
    Upload(Upload),
    File(PathBuf),
    Stored(String),
    Transcript(String, usize),
    Discord(String),
    Embedded(Arc<str>),
    Mermaid(Arc<str>),
}

impl Source {
    pub fn label(&self) -> &str {
        match self {
            Source::Upload(file) => &file.name,
            Source::File(path) => path.file_name().and_then(|s| s.to_str()).unwrap_or("Image"),
            Source::Discord(link) => link
                .split('?')
                .next()
                .and_then(|s| s.rsplit('/').next())
                .unwrap_or("Image"),
            _ => "Image",
        }
    }
    fn id(&self) -> egui::Id {
        use egui::Id;
        match self {
            Source::Upload(f) => Id::new(("paste", &f.key)),
            Source::File(p) => Id::new(("disk", p)),
            Source::Stored(k) => Id::new(("saved", k)),
            Source::Transcript(mid, i) => Id::new(("turn", mid, i)),
            Source::Discord(link) => Id::new(("cdn", link.split('?').next())),
            Source::Embedded(s) => Id::new(("inline", s)),
            Source::Mermaid(s) => Id::new(("mermaid", s)),
        }
    }
}

fn discord_url(link: &str) -> Option<Url> {
    let u = Url::parse(link).ok()?;
    (u.scheme() == "https"
        && u.username().is_empty()
        && u.password().is_none()
        && u.port().is_none()
        && matches!(
            u.host_str(),
            Some("cdn.discordapp.com" | "media.discordapp.net")
        )
        && u.path().starts_with("/attachments/"))
    .then_some(u)
}

pub fn from_row(row: &Value) -> (&str, Vec<Source>) {
    let text = field(row, "text");
    if field(row, "role") == "You"
        && let Some((caption, files)) = wire::unpack(text)
    {
        return (
            caption,
            files
                .iter()
                .map(|f| Source::Stored(field(f, "nightwire_picture").into()))
                .collect(),
        );
    }
    let mut photos = vec![];
    if let Some(array) = row["pictures"].as_array() {
        for entry in array {
            if let Some(key) = entry["stored"].as_str() {
                photos.push(Source::Stored(key.into()));
            } else if let Some(url) = entry["discord"]
                .as_str()
                .filter(|v| discord_url(v).is_some())
            {
                photos.push(Source::Discord(url.into()));
            } else if let Some(index) = entry["index"].as_u64() {
                photos.push(Source::Transcript(field(row, "mid").into(), index as usize));
            }
        }
    }
    let text = if field(row, "role") == "You" && !photos.is_empty() {
        caption(text, photos.len())
    } else {
        text
    };
    (text, photos)
}

// The provider transcript hides paths, replacing a manifest with paperclips.
// Keep ordinary text and non-image attachments. The thumbnails stand in for
// the saved image names and the generated instructions on a text-only host.
fn caption(mut text: &str, count: usize) -> &str {
    for _ in 0..count {
        let (rest, last) = text.rsplit_once('\n').unwrap_or(("", text));
        let Some(name) = last.strip_prefix("📎 ") else {
            break;
        };
        let ext = name
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !matches!(
            ext.as_str(),
            "png" | "jpeg" | "jpg" | "bmp" | "gif" | "webp"
        ) {
            break;
        }
        text = rest.trim_end();
    }
    let text = text.strip_suffix(wire::OLD_HOST).unwrap_or(text).trim_end();
    if text == wire::NO_CAPTION { "" } else { text }
}

pub fn legacy_title(text: &str) -> Option<&str> {
    let i = text.find("Please view the")?;
    let label = text[..i].trim_end();
    let suffix = text[i..].trim_end();
    if !wire::OLD_HOST.starts_with(suffix) && !suffix.starts_with(wire::OLD_HOST) {
        return None;
    }
    Some(if label == wire::NO_CAPTION || label.is_empty() {
        "Image"
    } else {
        label
    })
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Scope {
    url: String,
    session: String,
    native: bool,
    workspace: Option<PathBuf>,
}
impl Scope {
    fn active(s: &State) -> Self {
        Self {
            url: s.endpoints.get(s.target.0).cloned().unwrap_or_default(),
            session: s.target.1.clone(),
            native: s.native_images,
            workspace: s.history.workspace.clone(),
        }
    }
    fn local(&self) -> bool {
        self.url == config::LOCAL
    }
    fn fetch(&self, source: &Source) -> Result<Vec<u8>> {
        match source {
            Source::Upload(file) => Ok(STANDARD.decode(file.data.as_bytes())?),
            Source::File(path) => {
                ensure!(self.local());
                local_file(path)
            }
            Source::Embedded(uri) => {
                let (mime, data) = uri.split_once(',').context("Invalid image")?;
                ensure!(matches!(
                    mime,
                    "data:image/png;base64"
                        | "data:image/jpeg;base64"
                        | "data:image/webp;base64"
                        | "data:image/gif;base64"
                        | "data:image/bmp;base64"
                ));
                Ok(STANDARD.decode(data)?)
            }
            Source::Stored(key) if self.local() => wire::read(&wire::folder()?, key),
            Source::Transcript(mid, index)
                if self.local()
                    && (!self.native
                        || (nightwire_transcript::compatible::desktop::external(
                            &self.session,
                        ) && nightwire_transcript::compatible::desktop::has_entry(
                            &self.session,
                        ))) =>
            {
                nightwire_transcript::compatible::picture(
                    &config::root()?.with_file_name("sessions.sqlite"),
                    &self.session,
                    mid,
                    *index,
                )
            }
            Source::Stored(_) | Source::Transcript(_, _) | Source::Mermaid(_) => {
                ensure!(self.native);
                let machine = config::machines()?
                    .into_iter()
                    .find(|m| m.url == self.url)
                    .context("Host unavailable")?;
                let body = match source {
                    Source::Mermaid(text) => {
                        json!({"op":"picture","id":self.session,"mermaid":text})
                    }
                    Source::Stored(key) => json!({"op":"picture","id":self.session,"stored":key}),
                    Source::Transcript(mid, index) => {
                        json!({"op":"picture","id":self.session,"mid":mid,"index":index})
                    }
                    _ => unreachable!(),
                };
                let reply = runtime()?.block_on(nightwire_mesh::request(
                    &machine.url,
                    &machine.secret,
                    body,
                ))?;
                Ok(STANDARD.decode(reply["data"].as_str().context("No image")?)?)
            }
            Source::Discord(link) => {
                let url = discord_url(link).context("Invalid Discord attachment")?;
                runtime()?.block_on(async {
                    let mut response = reqwest::Client::builder()
                        .redirect(reqwest::redirect::Policy::none())
                        .timeout(std::time::Duration::from_secs(25))
                        .build()?
                        .get(url)
                        .send()
                        .await?;
                    ensure!(response.status().is_success());
                    let mut bytes = vec![];
                    while let Some(chunk) = response.chunk().await? {
                        ensure!(bytes.len() + chunk.len() <= MAX_BYTES);
                        bytes.extend_from_slice(&chunk);
                    }
                    Ok(bytes)
                })
            }
        }
    }
}

fn runtime() -> Result<&'static tokio::runtime::Runtime> {
    static BACKGROUND: std::sync::OnceLock<Option<tokio::runtime::Runtime>> =
        std::sync::OnceLock::new();
    BACKGROUND
        .get_or_init(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .ok()
        })
        .as_ref()
        .context("Image transport unavailable")
}

fn local_file(path: &Path) -> Result<Vec<u8>> {
    use std::{
        io::Read,
        os::windows::fs::MetadataExt,
        path::{Component, Prefix},
    };
    ensure!(
        matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)))
            && path.is_absolute()
    );
    // Don't traverse device paths, ADS, network shares or reparse points.
    ensure!(path.components().all(|p| match p {
        Component::Normal(os) => !os.to_string_lossy().contains(':'),
        Component::ParentDir => false,
        _ => true,
    }));
    for part in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        ensure!(part.symlink_metadata()?.file_attributes() & 0x400 == 0);
    }
    let f = std::fs::File::open(path)?;
    let meta = f.metadata()?;
    ensure!(meta.is_file() && meta.len() <= MAX_BYTES as u64);
    let mut bytes = Vec::new();
    f.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX_BYTES);
    Ok(bytes)
}

fn decode(bytes: &[u8]) -> Result<image::DynamicImage> {
    use image::ImageDecoder;
    let mut reader = image::ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(256 << 20);
    limits.max_image_width = Some(32768);
    limits.max_image_height = Some(32768);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    ensure!(decoder.total_bytes() <= 256 << 20);
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut image = image::DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}
