//! Web search through [Exa](https://exa.ai), for models that can call tools.

use std::{
    collections::HashMap,
    io::{BufRead as _, BufReader, IsTerminal as _},
    process::{Command, Stdio},
    sync::mpsc,
    time::Duration,
};

use anyhow::{Context as _, Result, bail};
use serde::Deserialize;
use serde_json::json;

use crate::store::Page;

const ENDPOINT: &str = "https://api.exa.ai/search";
/// Where the key for Exa is kept.
pub const KEY_VAR: &str = "EXA_API_KEY";

/// Ollama often gives a model only 4096 tokens of context. This many pages of
/// this length take up about a quarter of that.
const PAGES: usize = 5;
const PAGE_CHARS: usize = 800;

#[derive(Clone)]
pub struct Exa {
    url: String,
    key: String,
    agent: ureq::Agent,
}

#[derive(Deserialize)]
struct Found {
    results: Vec<FoundPage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FoundPage {
    title: Option<String>,
    url: String,
    published_date: Option<String>,
    highlights: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct Failure {
    error: String,
}

impl Exa {
    pub fn new(key: &str) -> Self {
        Self::at(ENDPOINT, key)
    }

    pub fn at(url: &str, key: &str) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(20)))
            .http_status_as_error(false)
            .build()
            .into();
        Self {
            url: url.into(),
            key: key.into(),
            agent,
        }
    }

    pub fn search(&self, query: &str) -> Result<Vec<Page>> {
        let mut response = self
            .agent
            .post(&self.url)
            .header("x-api-key", &self.key)
            .send_json(json!({
                "query": query,
                "type": "auto",
                "numResults": PAGES,
                "contents": { "highlights": { "maxCharacters": PAGE_CHARS } },
            }))
            .context("Can't reach Exa")?;
        let status = response.status();
        if !status.is_success() {
            let body = response.body_mut().read_to_string().unwrap_or_default();
            match serde_json::from_str::<Failure>(&body) {
                Ok(failure) => bail!("Exa: {}", failure.error),
                Err(_) => bail!("Exa returned {status}"),
            }
        }
        let found: Found = response
            .body_mut()
            .read_json()
            .context("Exa sent an unexpected answer")?;
        Ok(found.results.into_iter().map(Page::from).collect())
    }
}

impl From<FoundPage> for Page {
    fn from(found: FoundPage) -> Self {
        let title = found.title.filter(|title| !title.trim().is_empty());
        Self {
            title: title.unwrap_or_else(|| found.url.clone()),
            // The time of day is noise.
            published: found
                .published_date
                .and_then(|date| date.get(..10).map(str::to_string)),
            text: found.highlights.unwrap_or_default().join("\n"),
            url: found.url,
        }
    }
}

/// The keys in these environment variables. An app opened from the Dock or
/// Spotlight doesn't get what the shell's startup files export, so the shell is
/// asked for the ones that are missing. That can take a second or more: don't
/// call this on the main thread.
pub fn find_keys<const N: usize>(names: [&'static str; N]) -> [Option<String>; N] {
    let usable = |key: String| Some(key.trim().to_string()).filter(|key| !key.is_empty());
    let mut keys = names.map(|name| std::env::var(name).ok().and_then(usable));
    // In a terminal the environment is already the shell's, and an interactive
    // shell in the background would fight over the terminal.
    if keys.iter().all(Option::is_some) || !cfg!(unix) || std::io::stdin().is_terminal() {
        return keys;
    }
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let mut found = ask_shell(&shell, &names);
    for (key, name) in keys.iter_mut().zip(names) {
        if key.is_none() {
            *key = found.remove(name).and_then(usable);
        }
    }
    keys
}

fn ask_shell(shell: &str, names: &[&'static str]) -> HashMap<&'static str, String> {
    // Startup files print things too, so the answers are marked.
    let script: String = names
        .iter()
        .map(|name| format!("printf '\\nchat:{name}=%s\\n' \"${name}\"\n"))
        .collect();
    let Ok(mut child) = Command::new(shell)
        .args(["-ilc", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return HashMap::new();
    };
    let (tx, rx) = mpsc::channel();
    if let Some(output) = child.stdout.take() {
        let names = names.to_vec();
        std::thread::spawn(move || {
            let answers = BufReader::new(output)
                .lines()
                .map_while(Result::ok)
                .filter_map(|line| {
                    let (name, key) = line.strip_prefix("chat:")?.split_once('=')?;
                    let name = names.iter().find(|known| **known == name)?;
                    Some((*name, key.to_string()))
                })
                .take(names.len())
                .collect();
            tx.send(answers).ok();
        });
    }
    // A startup file that waits for something shouldn't leave a shell behind.
    let keys = rx.recv_timeout(Duration::from_secs(10));
    child.kill().ok();
    child.wait().ok();
    keys.unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;
    use crate::ollama::tests::{accept, respond, serve};

    #[test]
    fn searches() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (stream, request) = accept(&listener);
            respond(
                stream,
                (
                    "200 OK",
                    r#"{"results":[
                        {"title":"A","url":"https://a.com/","publishedDate":"2026-12-24T00:00:00.000Z","highlights":["one","two"]},
                        {"title":null,"url":"https://b.com/"}
                    ]}"#,
                ),
            );
            request
        });
        let pages = Exa::at(&url, "key").search("rust").unwrap();
        let request: serde_json::Value = serde_json::from_str(&server.join().unwrap()).unwrap();
        assert_eq!(request["query"], "rust");
        assert_eq!(
            pages,
            [
                Page {
                    title: "A".into(),
                    url: "https://a.com/".into(),
                    published: Some("2026-12-24".into()),
                    text: "one\ntwo".into(),
                },
                Page {
                    title: "https://b.com/".into(),
                    url: "https://b.com/".into(),
                    published: None,
                    text: String::new(),
                },
            ]
        );
    }

    #[test]
    fn reports_errors() {
        let fail = |status, body| {
            let url = format!("http://{}", serve(vec![(status, body)]));
            Exa::at(&url, "key").search("x").unwrap_err().to_string()
        };
        assert_eq!(
            fail("401 Unauthorized", r#"{"error":"Invalid API key"}"#),
            "Exa: Invalid API key"
        );
        assert!(fail("503 Service Unavailable", "busy").starts_with("Exa returned 503"));
    }

    #[cfg(unix)]
    #[test]
    fn finds_the_keys_among_other_shell_output() {
        use std::{fs::Permissions, os::unix::fs::PermissionsExt as _};

        let temp = tempfile::tempdir().unwrap();
        let shell = temp.path().join("shell");
        std::fs::write(
            &shell,
            "#!/bin/sh\nprintf 'Welcome!'\nEXA_API_KEY=secret\nOTHER_KEY=a=b\neval \"$2\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&shell, Permissions::from_mode(0o755)).unwrap();
        let names = [KEY_VAR, "OTHER_KEY", "CHAT_UNSET_KEY"];
        let keys = ask_shell(shell.to_str().unwrap(), &names);
        assert_eq!(keys[KEY_VAR], "secret");
        assert_eq!(keys["OTHER_KEY"], "a=b");
        assert_eq!(keys["CHAT_UNSET_KEY"], "");
        assert!(ask_shell("/no/such/shell", &names).is_empty());
    }
}
