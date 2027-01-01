//! Mermaid diagrams in replies, drawn by Pele.
//!
//! Pele is JavaScript that turns Mermaid into SVG, without a browser. It runs
//! in QuickJS on a thread of its own, as starting it and a large diagram both
//! take longer than a frame. GPUI draws the SVG like any other image. Until it
//! is there, and when the Mermaid has a mistake in it, the code is shown.

use std::{
    cell::Cell,
    collections::HashMap,
    rc::Rc,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use futures::channel::oneshot;
use gpui_kit::{
    component::{ActiveTheme as _, Colorize as _},
    *,
};
use rquickjs::{CatchResultExt as _, Context as JsContext, Function, Runtime};

use crate::widgets;

mod css;

/// The release is noted in `assets/pele/README.md`.
const PELE: &str = include_str!("../assets/pele/pele.global.js");

/// Draws a diagram, or gives nothing when Pele can't read it.
const DRAW: &str = include_str!("diagram/draw.js");

/// What Pele fits a diagram into, where it can: the width of a reply, less the
/// card's padding.
const WIDTH: f32 = 720.;
const FONT_SIZE: f32 = 14.;
/// Below this share of its size a diagram isn't shrunk, but scrolls.
const SMALLEST: f32 = 0.6;

/// The longest a diagram may take. Most need a few milliseconds.
const PATIENCE: Duration = Duration::from_secs(3);
const MEMORY: usize = 256 << 20;
/// Parsers call themselves for what is nested. QuickJS has to run out of stack
/// before its thread does.
const JS_STACK: usize = 2 << 20;
const THREAD_STACK: usize = 8 << 20;

/// Diagrams kept drawn. More than a long conversation shows.
const CACHE: usize = 256;

/// A finished diagram, and its size in pixels.
#[derive(Clone)]
struct Drawing {
    image: Arc<Image>,
    width: f32,
    height: f32,
}

struct Job {
    source: String,
    theme: Vec<(&'static str, String)>,
    done: oneshot::Sender<Option<Drawing>>,
}

/// The Mermaid, and whether it is drawn for the dark theme.
type Key = (SharedString, bool);

struct Diagrams {
    jobs: mpsc::Sender<Job>,
    /// `None` while a diagram is being drawn, and `Some(None)` when it can't be.
    drawn: HashMap<Key, Option<Option<Drawing>>>,
}

impl Global for Diagrams {}

/// Whether a code block in this language is a diagram.
pub fn is_mermaid(lang: &str) -> bool {
    lang.eq_ignore_ascii_case("mermaid")
}

/// The diagram written in `source`, if it is drawn. If not it is now being
/// drawn, and the windows are once it is there. `id` must be unique in the
/// reply.
pub fn render(
    id: usize,
    source: &SharedString,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let drawing = drawing(source, cx)?;
    let image = img(drawing.image)
        .w(px(drawing.width))
        .max_w_full()
        .min_w(px(drawing.width * SMALLEST))
        .aspect_ratio(drawing.width / drawing.height)
        .mx_auto();
    Some(
        widgets::sideways(("diagram", id), image, window, cx)
            .test_support()
            .role(Role::Image)
            .aria_label(format!("Diagram: {source}"))
            .px(px(12.))
            .pt(px(6.))
            .into_any_element(),
    )
}

fn drawing(source: &SharedString, cx: &mut App) -> Option<Drawing> {
    if !cx.has_global::<Diagrams>() {
        let jobs = start();
        cx.set_global(Diagrams {
            jobs,
            drawn: HashMap::new(),
        });
    }
    let dark = cx.theme().is_dark();
    let key = (source.clone(), dark);
    let diagrams = cx.global::<Diagrams>();
    if let Some(drawing) = diagrams.drawn.get(&key) {
        // When the theme changes, the old colors stay until the new are there.
        return drawing.clone().unwrap_or_else(|| {
            let other = diagrams.drawn.get(&(source.clone(), !dark));
            other.cloned().flatten().flatten()
        });
    }

    let (done, drawn) = oneshot::channel();
    let job = Job {
        source: source.to_string(),
        theme: theme(cx),
        done,
    };
    let diagrams = cx.global_mut::<Diagrams>();
    if diagrams.drawn.len() >= CACHE {
        diagrams.drawn.clear();
    }
    diagrams.drawn.insert(key.clone(), None);
    // Without the thread, `drawn` ends at once and the code stays.
    diagrams.jobs.send(job).ok();
    cx.spawn(async move |cx| {
        let drawing = drawn.await.ok().flatten();
        cx.update(|cx| {
            cx.global_mut::<Diagrams>().drawn.insert(key, Some(drawing));
            cx.refresh_windows();
        });
    })
    .detach();
    None
}

/// Pele's variables, in the colors of the app.
fn theme(cx: &App) -> Vec<(&'static str, String)> {
    let theme = cx.theme();
    // The bundled font is only known to GPUI's text system. Where the app is
    // set in it, diagrams are in the nearest the computer has.
    let font = format!("{}, Helvetica Neue, Arial, sans-serif", theme.font_family);
    let mut vars = vec![
        ("--pele-font", font),
        ("--pele-font-mono", "Menlo, monospace".into()),
        ("--pele-radius", "8px".into()),
    ];
    vars.extend(
        [
            ("--pele-bg", theme.background),
            ("--pele-fg", theme.foreground),
            ("--pele-muted", theme.muted_foreground),
            ("--pele-line", theme.muted_foreground),
            ("--pele-surface", theme.secondary),
            ("--pele-surface-alt", theme.muted),
            ("--pele-border", theme.muted_foreground.opacity(0.5)),
            ("--pele-accent", theme.primary),
        ]
        .map(|(name, color)| (name, theme.background.blend(color).to_hex())),
    );
    vars
}

/// Start the thread that draws.
fn start() -> mpsc::Sender<Job> {
    let (jobs, queue) = mpsc::channel::<Job>();
    let thread = std::thread::Builder::new()
        .name("diagrams".into())
        .stack_size(THREAD_STACK)
        .spawn(move || {
            let mut pele = None;
            for job in queue {
                if pele.is_none() {
                    pele = Pele::new()
                        .inspect_err(|err| eprintln!("could not start Pele: {err}"))
                        .ok();
                }
                let drawing = pele.as_ref().map(|pele| pele.draw(&job.source, &job.theme));
                let drawing = match drawing {
                    Some(Ok(drawing)) => drawing,
                    Some(Err(err)) => {
                        eprintln!("could not draw a diagram: {err}");
                        // It may have been stopped halfway through anything.
                        pele = None;
                        None
                    }
                    None => None,
                };
                job.done.send(drawing).ok();
            }
        });
    if let Err(err) = thread {
        eprintln!("could not start the thread for diagrams: {err}");
    }
    jobs
}

/// A JavaScript engine with Pele loaded.
struct Pele {
    context: JsContext,
    /// When to stop what is running.
    deadline: Rc<Cell<Instant>>,
}

impl Pele {
    fn new() -> anyhow::Result<Self> {
        let runtime = Runtime::new()?;
        runtime.set_memory_limit(MEMORY);
        runtime.set_max_stack_size(JS_STACK);
        let deadline = Rc::new(Cell::new(Instant::now() + PATIENCE));
        runtime.set_interrupt_handler(Some(Box::new({
            let deadline = deadline.clone();
            move || Instant::now() > deadline.get()
        })));
        let context = JsContext::full(&runtime)?;
        context.with(|js| {
            js.eval::<(), _>(PELE)
                .catch(&js)
                .map_err(|err| anyhow::anyhow!("{err}"))
        })?;
        Ok(Self { context, deadline })
    }

    /// Draw a diagram. `None` if it isn't one that Pele can read.
    fn draw(
        &self,
        source: &str,
        theme: &[(&'static str, String)],
    ) -> anyhow::Result<Option<Drawing>> {
        self.deadline.set(Instant::now() + PATIENCE);
        let drawn = self.context.with(|js| {
            js.eval::<Function, _>(DRAW)
                .and_then(|draw| draw.call::<_, Vec<String>>((source, WIDTH, FONT_SIZE)))
                .catch(&js)
                .map_err(|err| anyhow::anyhow!("{err}"))
        })?;
        let [svg, width, height] = drawn.as_slice() else {
            return Ok(None);
        };
        let (width, height) = (width.parse::<f32>()?, height.parse::<f32>()?);
        let sane = |length: f32| length.is_finite() && length >= 1.;
        if !sane(width) || !sane(height) {
            return Ok(None);
        }
        let svg = css::resolve(svg, theme);
        Ok(Some(Drawing {
            image: Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes())),
            width,
            height,
        }))
    }
}

#[cfg(test)]
mod tests {
    // Not `*`: that would bring in GPUI's own `test` macro.
    use super::{Duration, Instant, Pele, is_mermaid};

    /// What models write most.
    const DIAGRAMS: [&str; 10] = [
        "flowchart TD\nA[Start] --> B{Is it?}\nB -->|yes| C((Done))\nsubgraph S\nC\nend",
        "sequenceDiagram\nAlice->>Bob: Hi\nalt is well\nBob-->>Alice: Hello\nend",
        "classDiagram\nAnimal <|-- Duck\nAnimal : +int age",
        "stateDiagram-v2\n[*] --> Idle\nIdle --> [*]: stop",
        "erDiagram\nCUSTOMER ||--o{ ORDER : places",
        "pie title Pets\n\"Dogs\" : 3\n\"Cats\" : 1",
        "gantt\ndateFormat YYYY-MM-DD\nsection Build\nDesign :a, 2027-01-01, 9d",
        "mindmap\n  root((Ideas))\n    One\n    Two",
        "timeline\n2026 : First\n2027 : Second",
        "gitGraph\ncommit\nbranch next\ncommit",
    ];

    #[test]
    fn draws_what_models_write() {
        let pele = Pele::new().unwrap();
        let theme = [("--pele-font", "Arial".to_string())];
        for source in DIAGRAMS {
            let drawing = pele.draw(source, &theme).unwrap();
            let drawing = drawing.unwrap_or_else(|| panic!("not drawn: {source}"));
            let svg = str::from_utf8(drawing.image.bytes()).unwrap();
            for css in ["var(", "color-mix(", "--_", "style=\"rx"] {
                assert!(!svg.contains(css), "{css} is left of {source}:\n{svg}");
            }
            assert!(svg.contains("font-family:Arial"));
            gpui_kit::SvgRenderer::new(std::sync::Arc::new(()))
                .parse_svg(svg.as_bytes())
                .unwrap_or_else(|err| panic!("{err}: {source}"));
        }
    }

    #[test]
    fn gives_up_on_mistakes() {
        let pele = Pele::new().unwrap();
        for source in ["", "hello", "flowchart LR\nA[oops --> B", "pie\n\"A\" : x"] {
            assert!(pele.draw(source, &[]).unwrap().is_none(), "{source}");
        }
    }

    #[test]
    fn mends_labels() {
        let pele = Pele::new().unwrap();
        for (line, labels) in [
            (
                r#"A[See "Log in" / "Sign up"] --> B[Done]"#,
                &["See", "Done"][..],
            ),
            ("A --> B[Server (Apache/Nginx)]", &["Server (Apache/Nginx)"]),
            ("A --> B[Queue (Kafka)]:::busy", &["Queue (Kafka)"]),
            (
                "A{Valid (yes)?} -->|no (retry)| B(Try [again])",
                &["no (retry)"],
            ),
            ("A --> [Session active]", &["Session active"]),
            (
                "subgraph S [Back end (Go)]\nA --> B\nend",
                &["Back end (Go)"],
            ),
        ] {
            let source = format!("flowchart TD\n{line}");
            let drawing = pele.draw(&source, &[]).unwrap();
            let drawing = drawing.unwrap_or_else(|| panic!("not drawn: {line}"));
            let svg = str::from_utf8(drawing.image.bytes()).unwrap();
            for label in labels {
                assert!(svg.contains(label), "{label} isn't in {line}:\n{svg}");
            }
        }
    }

    #[test]
    fn leaves_out_links_and_images() {
        let source = "flowchart LR\nA@{ img: \"https://example.com/a.png\" }\nA --> B\n\
            click B \"https://example.com\"";
        let drawing = Pele::new().unwrap().draw(source, &[]).unwrap().unwrap();
        let svg = str::from_utf8(drawing.image.bytes()).unwrap();
        assert!(!svg.contains("example.com"), "{svg}");
    }

    #[test]
    fn stops_what_takes_too_long() {
        let pele = Pele::new().unwrap();
        let started = Instant::now();
        pele.deadline.set(started + Duration::from_millis(50));
        assert!(
            pele.context
                .with(|js| js.eval::<(), _>("for (;;) {}"))
                .is_err()
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn knows_mermaid() {
        assert!(is_mermaid("mermaid"));
        assert!(is_mermaid("Mermaid"));
        assert!(!is_mermaid("rust"));
    }
}
