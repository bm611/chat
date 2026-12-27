//! Chat history on disk: one JSON file per conversation.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context as _, Result};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::attach::{Body, Draft};

const MAX_TITLE_CHARS: usize = 60;
/// In pixels, enough for a sharp tile in the library.
const THUMBNAIL_SIZE: u32 = 360;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    pub content: String,
    /// The files sent along with it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    /// What the model looked up on the web before answering.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub searches: Vec<Search>,
    /// What an image model made. Such a reply has no text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture: Option<Picture>,
    /// Only on replies that ran to their end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<ReplyStats>,
}

impl Message {
    pub fn is_empty(&self) -> bool {
        self.content.is_empty() && self.picture.is_none()
    }
}

/// A file that was sent with a message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// What the file was called.
    pub name: String,
    #[serde(flatten)]
    pub content: AttachmentContent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttachmentContent {
    /// The name of the app's own copy; see [`attachment_path`].
    Image(String),
    /// All there is to a text file, or the text of a PDF.
    Text(String),
}

impl Attachment {
    /// The app's copy of it, if it is an image.
    pub fn image(&self) -> Option<&str> {
        match &self.content {
            AttachmentContent::Image(file) => Some(file),
            AttachmentContent::Text(_) => None,
        }
    }
}

/// A generated image, kept as a file of its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picture {
    /// The name of its file; see [`Store::picture_path`].
    pub file: String,
    /// The model's name, as shown.
    pub model: String,
    pub width: u32,
    pub height: u32,
    pub duration_ms: u64,
}

impl Picture {
    /// For example `FLUX.2 Klein · 1024 × 768 · 32s`.
    pub fn label(&self) -> String {
        let seconds = (self.duration_ms as f64 / 1000.).round();
        format!(
            "{} · {} × {} · {seconds}s",
            self.model, self.width, self.height
        )
    }
}

/// A web search the model made, and what came of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Search {
    pub query: String,
    pub pages: Vec<Page>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Page {
    pub title: String,
    pub url: String,
    /// A date such as `2026-12-24`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<String>,
    /// The parts of the page that match the search.
    pub text: String,
}

impl Page {
    /// The site alone, such as `rust-lang.org`.
    pub fn site(&self) -> &str {
        let address = self.url.split_once("://").map_or(&*self.url, |(_, a)| a);
        let host = address.split(['/', '?', '#']).next().unwrap_or(address);
        host.strip_prefix("www.").unwrap_or(host)
    }
}

/// How long a reply took, under Ollama's names. Durations are in nanoseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReplyStats {
    /// The whole request, loading the model and reading the prompt included.
    pub total_duration: u64,
    pub eval_count: u64,
    /// Only the time spent writing, which is what the speed goes by.
    pub eval_duration: u64,
}

impl std::ops::AddAssign for ReplyStats {
    fn add_assign(&mut self, other: Self) {
        self.total_duration += other.total_duration;
        self.eval_count += other.eval_count;
        self.eval_duration += other.eval_duration;
    }
}

impl ReplyStats {
    /// For example `19.3s · 1155.3 tok/s`, or `None` if nothing was measured.
    pub fn label(&self) -> Option<String> {
        const SECOND: f64 = 1e9;
        let mut parts = Vec::new();
        if self.total_duration > 0 {
            let seconds = self.total_duration as f64 / SECOND;
            // 59.95 and up would round to 60.0.
            parts.push(if seconds < 59.95 {
                format!("{seconds:.1}s")
            } else {
                let seconds = seconds.round() as u64;
                format!("{}m {}s", seconds / 60, seconds % 60)
            });
        }
        if self.eval_count > 0 && self.eval_duration > 0 {
            let speed = self.eval_count as f64 / (self.eval_duration as f64 / SECOND);
            parts.push(format!("{speed:.1} tok/s"));
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub model: String,
    /// Milliseconds since the Unix epoch; the sidebar sorts by this.
    pub updated_at: u64,
    /// Whether the model has named the chat. Until then the title comes from
    /// the first message, and another is asked for after the next reply.
    #[serde(default)]
    pub titled: bool,
    pub messages: Vec<Message>,
}

impl Conversation {
    /// Start a conversation, titled after the first line of its first message.
    pub fn new(first_message: &str, model: String) -> Self {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Self {
            id: now.as_nanos().to_string(),
            title: title_from(first_message),
            model,
            updated_at: now.as_millis() as u64,
            titled: false,
            messages: Vec::new(),
        }
    }

    pub fn push(&mut self, role: Role, content: String) {
        self.messages.push(Message {
            role,
            content,
            attachments: Vec::new(),
            searches: Vec::new(),
            picture: None,
            stats: None,
        });
        self.updated_at = now_millis();
    }

    pub fn pictures(&self) -> impl DoubleEndedIterator<Item = &Picture> {
        self.messages.iter().filter_map(|m| m.picture.as_ref())
    }
}

pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Write a small, square copy of a picture for the library.
pub fn make_thumbnail(picture: &Path, thumbnail: &Path) -> Result<()> {
    let image = image::open(picture)?.into_rgb8();
    let side = image.width().min(image.height());
    let (x, y) = ((image.width() - side) / 2, (image.height() - side) / 2);
    let square = image::imageops::crop_imm(&image, x, y, side, side).to_image();
    let small = image::imageops::thumbnail(&square, THUMBNAIL_SIZE, THUMBNAIL_SIZE);

    fs::create_dir_all(thumbnail.parent().context("no folder for it")?)?;
    // Under another name until it is whole, as its being there means it is.
    let draft = thumbnail.with_extension(Timestamp::now().as_nanosecond().to_string());
    small.save_with_format(&draft, image::ImageFormat::Png)?;
    fs::rename(&draft, thumbnail)?;
    Ok(())
}

/// Where an attached image is. Only ever a file in `dir`, whatever a chat's
/// file says.
pub fn attachment_path(dir: &Path, file: &str) -> PathBuf {
    dir.join(Path::new(file).file_name().unwrap_or_default())
}

fn title_from(message: &str) -> String {
    cap_title(message.trim().lines().next().unwrap_or_default().trim())
}

fn cap_title(line: &str) -> String {
    if line.chars().count() <= MAX_TITLE_CHARS {
        return line.to_string();
    }
    let cut: String = line.chars().take(MAX_TITLE_CHARS).collect();
    format!("{}…", cut.trim_end())
}

/// Cut a model's answer down to a bare title. Models add reasoning, quotes and
/// markdown even when asked not to. `None` if no title is left.
pub fn clean_title(answer: &str) -> Option<String> {
    strip_thinking(answer)
        .lines()
        .map(clean_title_line)
        .find(|line| line.chars().any(char::is_alphanumeric))
        .map(|line| cap_title(&line))
}

/// Remove `<think>` blocks, which some models write into the answer itself.
pub fn strip_thinking(text: &str) -> String {
    const OPEN: &str = "<think>";
    const CLOSE: &str = "</think>";
    let mut kept = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once(OPEN) {
        kept.push_str(before);
        // A block that never closes is reasoning that was cut off.
        rest = after.split_once(CLOSE).map_or("", |(_, after)| after);
    }
    kept.push_str(rest);
    // Some chat templates open the block themselves, leaving only its end.
    match kept.rsplit_once(CLOSE) {
        Some((_, after)) => after.to_string(),
        None => kept,
    }
}

fn clean_title_line(line: &str) -> String {
    const WRAPPERS: [(&str, &str); 10] = [
        ("\"", "\""),
        ("'", "'"),
        ("“", "”"),
        ("‘", "’"),
        ("«", "»"),
        ("**", "**"),
        ("__", "__"),
        ("~~", "~~"),
        ("*", "*"),
        ("_", "_"),
    ];
    let line = line.replace('`', "");
    let mut title = line.split_whitespace().collect::<Vec<_>>().join(" ");
    // One layer can hide another, as in `**"Title."**`.
    loop {
        let before = title.len();
        let mut rest = title.trim();
        let unmarked = rest.trim_start_matches('#');
        if unmarked.starts_with(' ') {
            rest = unmarked.trim_start();
        }
        rest = rest.strip_prefix("- ").unwrap_or(rest);
        let label = rest.trim_start_matches(['*', '_']);
        if label
            .get(..6)
            .is_some_and(|start| start.eq_ignore_ascii_case("title:"))
        {
            rest = label[6..].trim_start_matches(['*', '_']).trim_start();
        }
        rest = rest.strip_suffix('.').unwrap_or(rest);
        for (open, close) in WRAPPERS {
            if let Some(inner) = rest
                .strip_prefix(open)
                .and_then(|rest| rest.strip_suffix(close))
                // `"a" or "b"` starts and ends with quotes that aren't a pair.
                && !inner.contains(&format!(" {open}"))
            {
                rest = inner.trim();
            }
        }
        title = rest.to_string();
        if title.len() == before {
            return title;
        }
    }
}

/// Preferences saved next to the chats.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Where Ollama listens. Empty falls back to `OLLAMA_HOST` or the default.
    pub ollama_host: String,
}

pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// The per-user data folder, or `CHAT_DATA_DIR` when it is set.
    pub fn default_dir() -> PathBuf {
        if let Some(dir) = std::env::var_os("CHAT_DATA_DIR") {
            return dir.into();
        }
        dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("chat")
            .join("conversations")
    }

    /// Load every conversation, most recent first. A file that can't be read
    /// is reported and skipped, so it never hides the rest of the history.
    pub fn load(&self) -> Vec<Conversation> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Vec::new();
        };
        let mut conversations: Vec<Conversation> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .filter(|path| path.file_name().is_none_or(|name| name != "settings.json"))
            .filter_map(|path| {
                let parsed = fs::read(&path)
                    .map_err(anyhow::Error::from)
                    .and_then(|bytes| Ok(serde_json::from_slice(&bytes)?));
                parsed
                    .inspect_err(|err| eprintln!("skipping {}: {err}", path.display()))
                    .ok()
            })
            .collect();
        conversations.sort_by_key(|c| std::cmp::Reverse(c.updated_at));
        conversations
    }

    pub fn save(&self, conversation: &Conversation) -> Result<()> {
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("could not create {}", self.dir.display()))?;
        // Write beside the target and rename, so a crash can't truncate a chat.
        let path = self.path(&conversation.id);
        let temp = path.with_extension("tmp");
        fs::write(&temp, serde_json::to_vec_pretty(conversation)?)
            .and_then(|_| fs::rename(&temp, &path))
            .with_context(|| format!("could not save {}", path.display()))
    }

    pub fn load_settings(&self) -> Settings {
        fs::read(self.settings_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save_settings(&self, settings: &Settings) -> Result<()> {
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("could not create {}", self.dir.display()))?;
        let path = self.settings_path();
        let temp = path.with_extension("tmp");
        fs::write(&temp, serde_json::to_vec_pretty(settings)?)
            .and_then(|_| fs::rename(&temp, &path))
            .with_context(|| format!("could not save {}", path.display()))
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        match fs::remove_file(self.path(id)) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => {
                Err(err).context("could not delete the chat")
            }
            _ => Ok(()),
        }
    }

    /// The image worker's folder, which has the pictures in `Images`.
    pub fn studio_dir(&self) -> PathBuf {
        self.dir.join("images")
    }

    pub fn picture_path(&self, picture: &Picture) -> PathBuf {
        // Only ever a file in that folder, whatever a chat's file says.
        let name = Path::new(&picture.file).file_name().unwrap_or_default();
        self.pictures_dir().join(name)
    }

    pub fn pictures_dir(&self) -> PathBuf {
        self.studio_dir().join("Images")
    }

    /// Where a small copy of a picture goes; see [`make_thumbnail`].
    pub fn thumbnail_path(&self, picture: &Picture) -> PathBuf {
        let name = Path::new(&picture.file).file_name().unwrap_or_default();
        self.studio_dir()
            .join("Cache")
            .join("Thumbnails")
            .join(name)
    }

    pub fn attachments_dir(&self) -> PathBuf {
        self.dir.join("attachments")
    }

    /// Keep files that are about to be sent, with a copy of each image.
    pub fn keep_attachments(&self, drafts: &[Draft]) -> Result<Vec<Attachment>> {
        let dir = self.attachments_dir();
        let now = Timestamp::now().as_nanosecond();
        let keep = |(ix, draft): (usize, &Draft)| {
            let content = match &draft.body {
                Body::Text(text) => AttachmentContent::Text(text.clone()),
                Body::Image(image) => {
                    let extension = match image.format {
                        gpui_kit::ImageFormat::Jpeg => "jpg",
                        _ => "png",
                    };
                    let file = format!("{now}-{ix}.{extension}");
                    fs::create_dir_all(&dir)
                        .and_then(|_| fs::write(dir.join(&file), &image.bytes))
                        .with_context(|| format!("could not keep “{}”", draft.name))?;
                    AttachmentContent::Image(file)
                }
            };
            Ok(Attachment {
                name: draft.name.clone(),
                content,
            })
        };
        drafts.iter().enumerate().map(keep).collect()
    }

    /// Delete what a chat has outside its own file: attached images, pictures,
    /// and the records the worker keeps with those.
    pub fn delete_files(&self, conversation: &Conversation) {
        let attachments = conversation.messages.iter().flat_map(|m| &m.attachments);
        for file in attachments.filter_map(Attachment::image) {
            let path = attachment_path(&self.attachments_dir(), file);
            if let Err(err) = fs::remove_file(&path)
                && err.kind() != io::ErrorKind::NotFound
            {
                eprintln!("could not delete {}: {err}", path.display());
            }
        }
        for picture in conversation.pictures() {
            let path = self.picture_path(picture);
            let thumbnail = self.thumbnail_path(picture);
            for path in [path.with_extension("json"), path, thumbnail] {
                if let Err(err) = fs::remove_file(&path)
                    && err.kind() != io::ErrorKind::NotFound
                {
                    eprintln!("could not delete {}: {err}", path.display());
                }
            }
        }
    }

    fn path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    fn settings_path(&self) -> PathBuf {
        self.dir.join("settings.json")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnails_are_square_and_small() {
        let temp = tempfile::tempdir().unwrap();
        let (picture, thumbnail) = (temp.path().join("a.png"), temp.path().join("b/a.png"));
        image::RgbImage::new(1024, 768).save(&picture).unwrap();
        make_thumbnail(&picture, &thumbnail).unwrap();
        assert_eq!(image::image_dimensions(&thumbnail).unwrap(), (360, 360));
        assert_eq!(fs::read_dir(temp.path().join("b")).unwrap().count(), 1);

        fs::write(&picture, "not an image").unwrap();
        assert!(make_thumbnail(&picture, &temp.path().join("c.png")).is_err());
    }

    #[test]
    fn saves_loads_and_deletes() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path().join("nested"));
        assert!(store.load().is_empty());

        let mut old = Conversation::new("old", "m".into());
        old.push(Role::User, "old".into());
        old.updated_at = 1;
        let mut new = Conversation::new("new", "m".into());
        new.push(Role::User, "héllo\n```rust\n```".into());
        new.push(Role::Assistant, "hi".into());
        store.save(&old).unwrap();
        store.save(&new).unwrap();
        assert_eq!(store.load(), vec![new.clone(), old.clone()]);

        store.delete(&new.id).unwrap();
        store.delete(&new.id).unwrap(); // already gone is fine
        assert_eq!(store.load(), vec![old]);
    }

    #[test]
    fn saves_settings_alongside_chats() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path().join("chats"));
        assert_eq!(store.load_settings(), Settings::default());

        let chat = Conversation::new("ok", "m".into());
        store.save(&chat).unwrap();
        let settings = Settings {
            ollama_host: "box.local:11434".into(),
        };
        store.save_settings(&settings).unwrap();
        assert_eq!(store.load_settings(), settings);
        assert_eq!(store.load(), vec![chat]);
    }

    #[test]
    fn a_corrupt_file_does_not_hide_the_others() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path().to_path_buf());
        let chat = Conversation::new("ok", "m".into());
        store.save(&chat).unwrap();
        fs::write(temp.path().join("bad.json"), "{").unwrap();
        assert_eq!(store.load(), vec![chat]);
    }

    #[test]
    fn labels_reply_stats() {
        let label = |total_duration, eval_count, eval_duration| {
            let stats = ReplyStats {
                total_duration,
                eval_count,
                eval_duration,
            };
            stats.label()
        };
        let second = 1_000_000_000;
        for (stats, expected) in [
            (
                label(19_300_000_000, 20_796, 18 * second),
                Some("19.3s · 1155.3 tok/s"),
            ),
            (label(59_960_000_000, 0, 0), Some("1m 0s")),
            (label(83 * second, 83, second), Some("1m 23s · 83.0 tok/s")),
            (label(second, 5, 0), Some("1.0s")),
            (label(0, 0, 0), None),
        ] {
            assert_eq!(stats.as_deref(), expected);
        }
    }

    #[test]
    fn cleans_model_titles() {
        for (answer, title) in [
            ("Sorting a List", "Sorting a List"),
            (
                "<think>\nHmm.\n</think>\n\nSorting a List\nMore",
                "Sorting a List",
            ),
            ("Hmm.\n</think>\nSorting a List", "Sorting a List"),
            ("\"Sorting a List.\"", "Sorting a List"),
            ("'Ohm's Law Basics'", "Ohm's Law Basics"),
            ("“Sorting a List”.", "Sorting a List"),
            ("‘Sorting a List’", "Sorting a List"),
            ("## **Sorting a List**", "Sorting a List"),
            ("**Title:** \"Sorting a List\"", "Sorting a List"),
            ("title: _Sorting a List_", "Sorting a List"),
            ("Title:\nSorting   a\tList", "Sorting a List"),
            ("\"Rust\" vs \"Go\"", "\"Rust\" vs \"Go\""),
            ("C# and snake_case", "C# and snake_case"),
            ("# Filtering by `created_at`", "Filtering by created_at"),
            ("- Wie koche ich Reis?", "Wie koche ich Reis?"),
        ] {
            assert_eq!(clean_title(answer).as_deref(), Some(title), "{answer:?}");
        }
        for answer in ["", "  \n ", "\"\"", "**Title:**", "<think>cut off"] {
            assert_eq!(clean_title(answer), None, "{answer:?}");
        }
        let long = clean_title(&"é".repeat(200)).unwrap();
        assert_eq!(long, title_from(&"é".repeat(200)));
    }

    #[test]
    fn loads_chats_saved_by_older_versions() {
        let temp = tempfile::tempdir().unwrap();
        fs::write(
            temp.path().join("1.json"),
            r#"{"id":"1","title":"hi","model":"m","updated_at":1,"messages":[{"role":"assistant","content":"hi"}]}"#,
        )
        .unwrap();
        let chats = Store::new(temp.path().into()).load();
        assert_eq!(chats.len(), 1);
        assert!(!chats[0].titled);
        assert_eq!(chats[0].messages[0].stats, None);
        assert!(chats[0].messages[0].searches.is_empty());
    }

    #[test]
    fn deletes_only_a_chats_own_pictures() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path().join("chats"));
        let picture = |file: &str| Picture {
            file: file.into(),
            model: "FLUX.2 Klein".into(),
            width: 1024,
            height: 768,
            duration_ms: 31_600,
        };
        let label = picture("a.png").label();
        assert_eq!(label, "FLUX.2 Klein · 1024 × 768 · 32s");

        let images = store.studio_dir().join("Images");
        fs::create_dir_all(&images).unwrap();
        let outside = temp.path().join("outside.png");
        for path in ["a.png", "a.json", "b.png"].map(|name| images.join(name)) {
            fs::write(path, "").unwrap();
        }
        fs::write(&outside, "").unwrap();

        let mut chat = Conversation::new("Hi", "image/m".into());
        for file in ["a.png", "gone.png", "../../../outside.png"] {
            chat.push(Role::Assistant, String::new());
            chat.messages.last_mut().unwrap().picture = Some(picture(file));
        }
        store.save(&chat).unwrap();
        assert_eq!(store.load(), vec![chat.clone()]);

        store.delete_files(&chat);
        assert!(!images.join("a.png").exists() && !images.join("a.json").exists());
        assert!(images.join("b.png").exists() && outside.exists());
    }

    #[test]
    fn keeps_and_deletes_attachments() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path().join("chats"));
        let image = |bytes: &[u8]| {
            let image = gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, bytes.to_vec());
            Body::Image(image.into())
        };
        let draft = |name: &str, body| Draft {
            name: name.into(),
            body,
        };
        // Two of the same name stay apart.
        let drafts = [
            draft("a.png", image(b"one")),
            draft("a.png", image(b"two")),
            draft("a.pdf", Body::Text("hi".into())),
        ];
        let mut chat = Conversation::new("Hi", "m".into());
        chat.push(Role::User, String::new());
        chat.messages[0].attachments = store.keep_attachments(&drafts).unwrap();
        store.save(&chat).unwrap();
        assert_eq!(store.load(), vec![chat.clone()]);

        let files: Vec<_> = chat.messages[0]
            .attachments
            .iter()
            .filter_map(Attachment::image)
            .map(|file| attachment_path(&store.attachments_dir(), file))
            .collect();
        assert_eq!(files.len(), 2);
        assert_eq!(fs::read(&files[1]).unwrap(), b"two");

        let outside = temp.path().join("outside.png");
        fs::write(&outside, "").unwrap();
        chat.messages[0].attachments.push(Attachment {
            name: "outside.png".into(),
            content: AttachmentContent::Image("../../outside.png".into()),
        });
        store.delete_files(&chat);
        assert!(files.iter().all(|file| !file.exists()) && outside.exists());
    }

    #[test]
    fn names_the_site_of_a_page() {
        for (url, site) in [
            ("https://www.rust-lang.org/learn", "rust-lang.org"),
            ("http://a.com?b=c", "a.com"),
            ("a.com", "a.com"),
        ] {
            let page = Page {
                title: String::new(),
                url: url.into(),
                published: None,
                text: String::new(),
            };
            assert_eq!(page.site(), site);
        }
    }

    #[test]
    fn titles_use_a_short_first_line() {
        assert_eq!(title_from("  \n hello \nworld"), "hello");
        let title = title_from(&"é".repeat(200));
        assert_eq!(title.chars().count(), MAX_TITLE_CHARS + 1);
        assert!(title.ends_with('…'));
    }
}
