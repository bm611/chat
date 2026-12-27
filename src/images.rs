//! Image generation on this Mac, by a Python worker that runs MLX.
//!
//! The worker is a separate process, `worker/worker.py`, that takes one JSON
//! request per line and answers with JSON events. It keeps the model loaded
//! between requests, and killing it is how a request is cancelled.

use std::{
    fs::{self, File},
    io::{BufRead as _, BufReader, ErrorKind, Write as _},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError},
};

use anyhow::{Context as _, Result, anyhow, bail};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::store::Picture;

const WORKER: &str = include_str!("../worker/worker.py");
const CATALOG: &str = include_str!("../worker/catalog.json");
/// How many attached images the worker takes at a time.
pub const MAX_ATTACHED: usize = 3;
const MAX_LOG_BYTES: u64 = 2_000_000;

static MODELS: LazyLock<Vec<ImageModel>> =
    LazyLock::new(|| serde_json::from_str(CATALOG).expect("the bundled catalog is valid"));

/// A model from the catalog, pinned to one revision of its files.
#[derive(Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageModel {
    pub id: String,
    pub name: String,
    /// Who made it.
    pub lab: String,
    /// For example `4B · 4-bit · Fast image generation`.
    pub subtitle: String,
    pub description: String,
    pub badge: Option<String>,
    pub supports_editing: bool,
    pub size_bytes: u64,
    #[serde(rename = "recommendedMemoryGB")]
    pub recommended_memory_gb: u64,
    pub license: String,
    /// On Hugging Face.
    pub repo: String,
    pub default_steps: u32,
    revision: String,
    files: Vec<ModelFile>,
}

#[derive(Debug, PartialEq, Deserialize)]
struct ModelFile {
    path: String,
    size: u64,
}

impl ImageModel {
    /// What a chat keeps as its model. Ollama's names always have a tag, so
    /// they can't be mistaken for one of these.
    pub fn key(&self) -> String {
        format!("image/{}", self.id)
    }

    /// The download, for example `4.6 GB`.
    pub fn size_label(&self) -> String {
        bytes_label(self.size_bytes)
    }
}

/// A size on disk, counted the way Finder and Ollama do.
pub fn bytes_label(bytes: u64) -> String {
    match bytes as f64 {
        bytes if bytes >= 1e9 => format!("{:.1} GB", bytes / 1e9),
        bytes => format!("{:.0} MB", bytes / 1e6),
    }
}

/// How much memory this computer has, where that is known.
pub fn memory_gb() -> Option<u64> {
    static MEMORY: LazyLock<Option<u64>> = LazyLock::new(|| {
        if !cfg!(target_os = "macos") {
            return None;
        }
        let output = Command::new("/usr/sbin/sysctl")
            .args(["-n", "hw.memsize"])
            .output()
            .ok()?;
        let bytes: u64 = String::from_utf8(output.stdout).ok()?.trim().parse().ok()?;
        Some(bytes >> 30)
    });
    *MEMORY
}

pub fn models() -> &'static [ImageModel] {
    &MODELS
}

/// The image model a chat's model names, or `None` if it is one of Ollama's.
pub fn find(key: &str) -> Option<&'static ImageModel> {
    let id = key.strip_prefix("image/")?;
    MODELS.iter().find(|model| model.id == id)
}

/// The sizes the worker takes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shape {
    #[default]
    Square,
    Landscape,
    Portrait,
}

impl Shape {
    pub const ALL: [Self; 3] = [Self::Square, Self::Landscape, Self::Portrait];

    pub fn name(self) -> &'static str {
        match self {
            Self::Square => "Square",
            Self::Landscape => "Landscape",
            Self::Portrait => "Portrait",
        }
    }

    pub fn size(self) -> (u32, u32) {
        match self {
            Self::Square => (768, 768),
            Self::Landscape => (1024, 768),
            Self::Portrait => (768, 1024),
        }
    }

    pub fn of(picture: &Picture) -> Self {
        let size = (picture.width, picture.height);
        let mut shapes = Self::ALL.into_iter();
        shapes
            .find(|shape| shape.size() == size)
            .unwrap_or_default()
    }
}

/// A look that is added to the end of the prompt.
#[derive(Debug, PartialEq, Eq)]
pub struct Style {
    pub name: &'static str,
    prompt: &'static str,
}

pub const STYLES: [Style; 8] = [
    Style {
        name: "Cinematic",
        prompt: "cinematic film still, anamorphic lens, dramatic lighting, shallow depth of field, teal and orange color grade",
    },
    Style {
        name: "Vintage film",
        prompt: "shot on 35mm film, soft grain, warm faded colors, nostalgic 1980s snapshot",
    },
    Style {
        name: "Monochrome",
        prompt: "black and white photograph, high contrast, deep shadows, fine grain, dramatic chiaroscuro",
    },
    Style {
        name: "Neon noir",
        prompt: "neon-lit night scene, rain reflections, magenta and cyan glow, moody cyberpunk atmosphere",
    },
    Style {
        name: "Oil painting",
        prompt: "oil painting on canvas, visible brushstrokes, rich impasto texture, classical fine art lighting",
    },
    Style {
        name: "Watercolor",
        prompt: "delicate watercolor illustration, soft washes, textured paper, loose ink outlines",
    },
    Style {
        name: "Clay",
        prompt: "claymation style, handmade plasticine figures, soft studio lighting, stop-motion miniature set",
    },
    Style {
        name: "Anime",
        prompt: "anime key visual, cel shading, vibrant colors, detailed painted background",
    },
];

impl Style {
    fn apply(&self, prompt: &str) -> String {
        let joint = if prompt.ends_with(['.', ',']) {
            " "
        } else {
            ", "
        };
        format!("{prompt}{joint}{}", self.prompt)
    }
}

pub struct ImageRequest {
    pub model: &'static ImageModel,
    pub prompt: String,
    pub style: Option<&'static Style>,
    pub shape: Shape,
    /// The picture to change, rather than starting from nothing.
    pub edit: Option<Picture>,
    /// Images to work from, which come before `edit`.
    pub attached: Vec<PathBuf>,
}

/// How far along a request is.
#[derive(Clone, Debug, PartialEq)]
pub struct Progress {
    pub message: String,
    /// From 0 to 1, where the worker can tell.
    pub fraction: Option<f32>,
}

/// Where images are made. Cheap to clone; clones share one worker.
#[derive(Clone)]
pub struct Studio(Arc<Inner>);

struct Inner {
    python: PathBuf,
    /// Holds the worker's `Images`, `Logs` and `Cache`.
    root: PathBuf,
    models: PathBuf,
    /// The worker that makes images, with its model loaded. It is locked for
    /// as long as a request runs, so requests wait for each other.
    worker: Mutex<Option<Worker>>,
}

/// A running request. Dropping it cancels the request.
pub struct Job(Arc<Mutex<JobState>>);

#[derive(Default)]
struct JobState {
    cancelled: bool,
    child: Option<Arc<Mutex<Child>>>,
}

impl Drop for Job {
    fn drop(&mut self) {
        let mut state = lock(&self.0);
        state.cancelled = true;
        // The worker can't stop in the middle of a step, so it has to go.
        if let Some(child) = state.child.take() {
            lock(&child).kill().ok();
        }
    }
}

struct Worker {
    child: Arc<Mutex<Child>>,
    requests: ChildStdin,
    events: BufReader<ChildStdout>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        let mut child = lock(&self.child);
        child.kill().ok();
        child.wait().ok();
    }
}

/// An event from the worker. It sends others too, which aren't needed here.
#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "lowercase")]
enum Event {
    Progress {
        message: String,
        progress: Option<f32>,
    },
    Result {
        image: ImageRecord,
    },
    Done,
    Error {
        message: String,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImageRecord {
    id: String,
    model_name: String,
    width: u32,
    height: u32,
    duration_seconds: f64,
}

impl Studio {
    /// The Python that `scripts/setup-images.sh` installs, or
    /// `CHAT_IMAGE_RUNTIME` when it is set.
    pub fn default_runtime() -> PathBuf {
        if let Some(dir) = std::env::var_os("CHAT_IMAGE_RUNTIME") {
            return dir.into();
        }
        data_dir().join("chat").join("image-runtime")
    }

    fn openpixel_models() -> PathBuf {
        data_dir().join("OpenPixel").join("Models")
    }

    /// OpenPixel's models if it is there, as they are the same files, or else
    /// a folder of the app's own.
    fn default_models() -> PathBuf {
        let shared = Self::openpixel_models();
        if shared.is_dir() {
            return shared;
        }
        data_dir().join("chat").join("image-models")
    }

    /// `None` until image generation has been set up. Pictures go in `root`.
    pub fn open(root: PathBuf) -> Option<Self> {
        let python = Self::default_runtime().join("bin").join("python3.12");
        python
            .is_file()
            .then(|| Self::new(python, root, Self::default_models()))
    }

    pub fn new(python: PathBuf, root: PathBuf, models: PathBuf) -> Self {
        Self(Arc::new(Inner {
            python,
            root,
            models,
            worker: Mutex::new(None),
        }))
    }

    pub fn models_dir(&self) -> &Path {
        &self.0.models
    }

    /// Whether the models are OpenPixel's too.
    pub fn shares_models(&self) -> bool {
        self.0.models == Self::openpixel_models()
    }

    /// Whether a download of the model has at least been started.
    pub fn has_some_of(&self, model: &ImageModel) -> bool {
        self.0.models.join(&model.id).is_dir()
    }

    /// Delete a model's files, including those of an unfinished download.
    pub fn remove(&self, model: &ImageModel) -> Result<()> {
        // The worker may have the model in memory.
        self.rest();
        let dir = self.0.models.join(&model.id);
        match fs::remove_dir_all(&dir) {
            Err(err) if err.kind() != ErrorKind::NotFound => {
                Err(err).with_context(|| format!("could not remove {}", dir.display()))
            }
            _ => Ok(()),
        }
    }

    /// Whether every file of the model is there, at the size it should be.
    pub fn is_installed(&self, model: &ImageModel) -> bool {
        let dir = self.0.models.join(&model.id);
        let marker = fs::read(dir.join("installed.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        marker.is_some_and(|marker| marker["revision"] == *model.revision)
            && model.files.iter().all(|file| {
                fs::metadata(dir.join(&file.path)).is_ok_and(|found| found.len() == file.size)
            })
    }

    /// Make a picture on another thread. `on_progress` and then `on_finish`
    /// are called from there, unless the job is dropped first.
    pub fn generate(
        &self,
        request: ImageRequest,
        on_progress: impl FnMut(Progress) + Send + 'static,
        on_finish: impl FnOnce(Result<Picture>) + Send + 'static,
    ) -> Job {
        let studio = self.0.clone();
        spawn_job(on_finish, move |job| {
            let mut worker = lock(&studio.worker);
            studio.generate(&mut worker, job, &request, on_progress)
        })
    }

    /// Download a model, picking up where an earlier try stopped. It has a
    /// worker to itself, so images can be made meanwhile.
    pub fn download(
        &self,
        model: &'static ImageModel,
        on_progress: impl FnMut(Progress) + Send + 'static,
        on_finish: impl FnOnce(Result<()>) + Send + 'static,
    ) -> Job {
        let studio = self.0.clone();
        spawn_job(on_finish, move |job| {
            let request = json!({ "action": "download", "modelID": model.id });
            studio.run(&mut None, job, request, on_progress).map(|_| ())
        })
    }

    /// Stop an idle worker, which frees the gigabytes its model takes up. The
    /// next request starts it again.
    pub fn rest(&self) {
        let worker = match self.0.worker.try_lock() {
            Ok(mut worker) => worker.take(),
            Err(_) => return,
        };
        if worker.is_some() {
            // Waiting for the process to end would hold up the window.
            std::thread::spawn(move || drop(worker));
        }
    }
}

impl Inner {
    fn generate(
        &self,
        worker: &mut Option<Worker>,
        job: &Mutex<JobState>,
        request: &ImageRequest,
        on_progress: impl FnMut(Progress),
    ) -> Result<Picture> {
        let (width, height) = request.shape.size();
        let prompt = match request.style {
            Some(style) => style.apply(&request.prompt),
            None => request.prompt.clone(),
        };
        let mut message = json!({
            "action": "generate",
            "modelID": request.model.id,
            "prompt": prompt,
            "width": width,
            "height": height,
            "steps": request.model.default_steps,
        });
        // The worker only reads pictures from its own inputs folder.
        let sources = match &request.edit {
            Some(picture) if request.attached.is_empty() => {
                vec![self.root.join("Images").join(&picture.file)]
            }
            _ => request.attached.clone(),
        };
        let mut copies = Vec::new();
        if !sources.is_empty() {
            let inputs = self.root.join("Cache").join("Inputs");
            fs::create_dir_all(&inputs)?;
            for source in &sources {
                let copy = inputs.join(source.file_name().unwrap_or_default());
                fs::copy(source, &copy).context("The picture to edit is missing")?;
                copies.push(copy);
            }
            message["images"] = json!(copies);
        }
        let result = self.run(worker, job, message, on_progress);
        for copy in copies {
            fs::remove_file(copy).ok();
        }
        let image = result?.context("The image worker sent no image")?;
        Ok(Picture {
            file: format!("{}.png", image.id),
            model: image.model_name,
            width: image.width,
            height: image.height,
            duration_ms: (image.duration_seconds * 1000.) as u64,
        })
    }

    /// Send a request and follow it to its end.
    fn run(
        &self,
        slot: &mut Option<Worker>,
        job: &Mutex<JobState>,
        mut request: Value,
        mut on_progress: impl FnMut(Progress),
    ) -> Result<Option<ImageRecord>> {
        // A worker that ended since the last request is replaced.
        slot.take_if(|worker| !matches!(lock(&worker.child).try_wait(), Ok(None)));
        if lock(job).cancelled {
            bail!("Cancelled");
        }
        let worker = match slot {
            Some(worker) => worker,
            None => slot.insert(self.start()?),
        };
        {
            let mut job = lock(job);
            if job.cancelled {
                bail!("Cancelled");
            }
            job.child = Some(worker.child.clone());
        }
        // Requests are told apart by their time, as they never overlap.
        let id = jiff::Timestamp::now().as_nanosecond().to_string();
        request["requestID"] = json!(id);
        let result = worker.follow(&request, &id, &mut on_progress);
        // From here on the worker may be on another request.
        lock(job).child = None;
        match result {
            Ok(answer) => answer.map_err(|message| anyhow!(message)),
            Err(err) => {
                *slot = None;
                Err(err)
            }
        }
    }

    fn start(&self) -> Result<Worker> {
        let logs = self.root.join("Logs");
        let code = self.root.join("Cache").join("Worker");
        for dir in [&logs, &code] {
            fs::create_dir_all(dir)
                .with_context(|| format!("could not create {}", dir.display()))?;
        }
        let script = code.join("worker.py");
        fs::write(&script, WORKER)?;
        fs::write(code.join("catalog.json"), CATALOG)?;

        let log = logs.join("worker.log");
        let is_long = fs::metadata(&log).is_ok_and(|log| log.len() > MAX_LOG_BYTES);
        let log = File::options()
            .create(true)
            .write(true)
            .truncate(is_long)
            .append(!is_long)
            .open(&log)?;

        let mut child = Command::new(&self.python)
            .args(["-I", "-B", "-u"])
            .arg(&script)
            .arg("--root")
            .arg(&self.root)
            .arg("--models")
            .arg(&self.models)
            .env_remove("PYTHONHOME")
            .env_remove("PYTHONPATH")
            .env_remove("VIRTUAL_ENV")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(log)
            .spawn()
            .context("could not start the image worker")?;
        let requests = child.stdin.take().context("no way to reach the worker")?;
        let events = child.stdout.take().context("no way to hear the worker")?;
        Ok(Worker {
            child: Arc::new(Mutex::new(child)),
            requests,
            events: BufReader::new(events),
        })
    }
}

impl Worker {
    /// The outer error means the worker is gone or can't be understood, the
    /// inner one that it is fine but turned this request down.
    fn follow(
        &mut self,
        request: &Value,
        id: &str,
        on_progress: &mut impl FnMut(Progress),
    ) -> Result<Result<Option<ImageRecord>, String>> {
        const GONE: &str = "The image worker stopped. Try again to restart it.";
        writeln!(self.requests, "{request}").context(GONE)?;
        let mut image = None;
        let mut line = String::new();
        loop {
            line.clear();
            if self.events.read_line(&mut line).context(GONE)? == 0 {
                bail!(GONE);
            }
            let event: Value = serde_json::from_str(&line).context("The image worker misspoke")?;
            if event["requestID"] != id {
                continue;
            }
            match serde_json::from_value(event).context("The image worker misspoke")? {
                Event::Progress { message, progress } => on_progress(Progress {
                    message,
                    fraction: progress,
                }),
                Event::Result { image: made } => image = Some(made),
                Event::Done => return Ok(Ok(image)),
                Event::Error { message } => return Ok(Err(message)),
                Event::Other => {}
            }
        }
    }
}

fn spawn_job<T>(
    on_finish: impl FnOnce(Result<T>) + Send + 'static,
    run: impl FnOnce(&Mutex<JobState>) -> Result<T> + Send + 'static,
) -> Job {
    let state = Arc::new(Mutex::new(JobState::default()));
    let job = Job(state.clone());
    std::thread::spawn(move || {
        let result = run(&state);
        if !lock(&state).cancelled {
            on_finish(result);
        }
    });
    job
}

fn data_dir() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// A thread that panicked leaves nothing here half-changed.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(all(test, unix))]
pub mod tests {
    use std::{
        os::unix::fs::PermissionsExt as _,
        sync::mpsc,
        time::{Duration, Instant},
    };

    use super::*;

    /// Stands in for Python: a shell script that answers like the worker. A
    /// prompt with "slow" in it never finishes, and one with "bad" fails.
    const FAKE_WORKER: &str = r#"#!/bin/sh
root="$6"; models="$8"
mkdir -p "$root/Images"
echo start >> "$root/starts"
echo '{"event":"ready","requestID":""}'
while read -r line; do
    printf '%s\n' "$line" >> "$root/requests"
    id=$(printf '%s' "$line" | sed 's/.*"requestID":"\([0-9]*\)".*/\1/')
    say() { printf '{"requestID":"%s",%s}\n' "$id" "$1"; }
    say '"event":"progress","message":"Step 1 of 4","progress":0.25'
    case "$line" in
        *slow*) exec sleep 60 ;;
        *bad*) say '"event":"status","models":[]'; say '"event":"error","message":"No luck."'; continue ;;
        *download*) mkdir -p "$models/z-image-turbo" ;;
        *) cp "$0" "$root/Images/pic-$id.png"
           say '"event":"result","image":{"id":"pic-'"$id"'","modelName":"FLUX.2 Klein","width":768,"height":768,"durationSeconds":1.5}' ;;
    esac
    say '"event":"done","message":"ok"'
done
"#;

    /// A studio in `dir` with a stand-in worker and FLUX.2 Klein installed.
    pub fn fake_studio(dir: &Path) -> Studio {
        let python = dir.join("python");
        fs::write(&python, FAKE_WORKER).unwrap();
        fs::set_permissions(&python, fs::Permissions::from_mode(0o755)).unwrap();
        let models = dir.join("models");
        install(&models, &MODELS[0]);
        Studio::new(python, dir.join("images"), models)
    }

    /// Files of the right size, which take no room on disk.
    fn install(models: &Path, model: &ImageModel) {
        let dir = models.join(&model.id);
        for file in &model.files {
            let path = dir.join(&file.path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            File::create(path).unwrap().set_len(file.size).unwrap();
        }
        let marker = json!({ "revision": model.revision }).to_string();
        fs::write(dir.join("installed.json"), marker).unwrap();
    }

    fn request(prompt: &str) -> ImageRequest {
        ImageRequest {
            model: &MODELS[0],
            prompt: prompt.into(),
            style: None,
            shape: Shape::Square,
            edit: None,
            attached: Vec::new(),
        }
    }

    fn generate(studio: &Studio, request: ImageRequest) -> Result<Picture> {
        let (tx, rx) = mpsc::channel();
        let _job = studio.generate(request, |_| {}, move |result| tx.send(result).unwrap());
        rx.recv_timeout(Duration::from_secs(10)).unwrap()
    }

    fn lines(studio: &Studio, file: &str) -> Vec<String> {
        let text = fs::read_to_string(studio.0.root.join(file)).unwrap_or_default();
        text.lines().map(Into::into).collect()
    }

    #[test]
    fn finds_models_by_key() {
        for model in models() {
            assert_eq!(find(&model.key()), Some(model));
        }
        for other in ["flux2-klein-4b", "image/nope", "llama3.2:latest"] {
            assert_eq!(find(other), None);
        }
    }

    #[test]
    fn styles_follow_the_prompt() {
        let style = &STYLES[7];
        assert!(style.apply("a cat").starts_with("a cat, anime"));
        assert!(style.apply("A cat.").starts_with("A cat. anime"));
    }

    #[test]
    fn knows_which_models_are_whole() {
        let temp = tempfile::tempdir().unwrap();
        let studio = fake_studio(temp.path());
        assert!(studio.is_installed(&MODELS[0]));
        assert!(!studio.is_installed(&MODELS[1]));
        let file = &MODELS[0].files[0];
        let path = studio.models_dir().join(&MODELS[0].id).join(&file.path);
        File::create(path).unwrap();
        assert!(!studio.is_installed(&MODELS[0]));
    }

    #[test]
    fn removes_only_the_model_asked_for() {
        let temp = tempfile::tempdir().unwrap();
        let studio = fake_studio(temp.path());
        install(studio.models_dir(), &MODELS[1]);
        studio.remove(&MODELS[0]).unwrap();
        assert!(!studio.has_some_of(&MODELS[0]));
        assert!(studio.is_installed(&MODELS[1]));
        // One that is already gone is no error.
        studio.remove(&MODELS[0]).unwrap();
        assert!(!studio.shares_models());
    }

    #[test]
    fn labels_sizes() {
        assert_eq!(MODELS[0].size_label(), "4.6 GB");
        assert_eq!(bytes_label(274_302_450), "274 MB");
    }

    #[test]
    fn keeps_the_worker_between_requests() {
        let temp = tempfile::tempdir().unwrap();
        let studio = fake_studio(temp.path());
        let first = generate(&studio, request("a cat")).unwrap();
        assert_eq!((first.width, first.duration_ms), (768, 1500));
        assert_eq!(first.model, "FLUX.2 Klein");

        // A request that is turned down doesn't end the worker either.
        let err = generate(&studio, request("bad")).unwrap_err();
        assert_eq!(err.to_string(), "No luck.");

        let edit = ImageRequest {
            edit: Some(first.clone()),
            style: Some(&STYLES[5]),
            shape: Shape::Portrait,
            ..request("make it blue")
        };
        generate(&studio, edit).unwrap();
        let sent: Value = serde_json::from_str(&lines(&studio, "requests")[2]).unwrap();
        assert!(sent["prompt"].as_str().unwrap().contains("watercolor"));
        assert_eq!(
            (&sent["width"], &sent["height"]),
            (&json!(768), &json!(1024))
        );
        let input = sent["images"][0].as_str().unwrap();
        assert!(input.ends_with(&format!("Cache/Inputs/{}", first.file)));
        assert!(!Path::new(input).exists());
        assert_eq!(lines(&studio, "starts").len(), 1);

        // Attached images are used instead.
        let photos = ["a.jpg", "b.jpg"].map(|name| temp.path().join(name));
        for photo in &photos {
            fs::write(photo, "").unwrap();
        }
        let attached = ImageRequest {
            edit: Some(first.clone()),
            attached: photos.to_vec(),
            ..request("make them blue")
        };
        generate(&studio, attached).unwrap();
        let sent: Value = serde_json::from_str(&lines(&studio, "requests")[3]).unwrap();
        let inputs = sent["images"].as_array().unwrap();
        assert_eq!(inputs.len(), 2);
        assert!(inputs[1].as_str().unwrap().ends_with("Cache/Inputs/b.jpg"));

        studio.rest();
        generate(&studio, request("a dog")).unwrap();
        assert_eq!(lines(&studio, "starts").len(), 2);
    }

    #[test]
    fn dropping_a_job_stops_it_at_once() {
        let temp = tempfile::tempdir().unwrap();
        let studio = fake_studio(temp.path());
        let (progress, steps) = mpsc::channel();
        let (finish, finished) = mpsc::channel();
        let job = studio.generate(
            request("slow"),
            move |step| progress.send(step).unwrap(),
            move |result| finish.send(result).unwrap(),
        );
        let step = steps.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(step.fraction, Some(0.25));

        let started = Instant::now();
        drop(job);
        // The next request gets a new worker, and the old one never reports.
        generate(&studio, request("a cat")).unwrap();
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(finished.recv_timeout(Duration::from_secs(5)).is_err());
        assert_eq!(lines(&studio, "starts").len(), 2);
    }

    #[test]
    fn says_when_the_worker_is_missing() {
        let temp = tempfile::tempdir().unwrap();
        let studio = Studio::new(
            temp.path().join("nope"),
            temp.path().into(),
            temp.path().into(),
        );
        let err = generate(&studio, request("a cat")).unwrap_err();
        assert_eq!(err.to_string(), "could not start the image worker");
    }
}
