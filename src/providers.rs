//! Cloud models: OpenAI-compatible chat completions served by a provider
//! such as Together AI, rather than by Ollama on this computer.

use std::{
    collections::HashMap,
    fmt,
    io::{BufRead, BufReader},
    path::Path,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, anyhow, bail};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    ollama::{
        CallFilter, ChatEvent, ChatOptions, LAST_SEARCH, MAX_SEARCH_ROUNDS, MAX_SEARCHES_AT_ONCE,
        ModelInfo, SEARCH_TOOL, describe, retry_written_call, search_all, search_tool,
        title_prompt, wanted_search,
    },
    store::{self, AttachmentContent, Message, ReplyStats, Role},
    web::Exa,
};

/// Where Together AI keeps its API key.
pub const TOGETHER_ENV: &str = "TOGETHER_API_KEY";
/// The name Together AI goes by in the interface.
pub const TOGETHER_NAME: &str = "Together AI";
/// The root of Together AI's OpenAI-compatible API.
pub const TOGETHER_BASE: &str = "https://api.together.ai/v1";
/// The model the app offers out of the box.
pub const TOGETHER_MODEL: &str = "deepseek-ai/DeepSeek-V4.1-Flash-1214";
/// Where a key can be made.
pub const TOGETHER_KEYS: &str = "https://api.together.ai/settings/api-keys";
/// Where Together AI answers, subdomains included.
const TOGETHER_DOMAINS: [&str; 2] = ["together.ai", "together.xyz"];

/// The host in an API root, without its scheme, port and path.
fn host_of(base_url: &str) -> &str {
    let url = base_url.trim();
    let url = url.split_once("://").map_or(url, |(_, rest)| rest);
    let address = url.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let address = address.rsplit('@').next().unwrap_or_default();
    match address.rsplit_once(':') {
        Some((host, port)) if port.parse::<u16>().is_ok() => host,
        _ => address,
    }
}

/// Whether an API root is Together AI's own, over a connection that is private.
fn is_together(base_url: &str) -> bool {
    let host = host_of(base_url).to_lowercase();
    !base_url.trim().to_lowercase().starts_with("http://")
        && TOGETHER_DOMAINS.iter().any(|domain| {
            host.strip_suffix(domain)
                .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
        })
}

/// What to call the service at an API root.
fn provider_name(base_url: &str) -> String {
    match host_of(base_url) {
        "" => TOGETHER_NAME.into(),
        _ if is_together(base_url) => TOGETHER_NAME.into(),
        host => host.into(),
    }
}

/// Together AI settings, as saved next to the chats.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Together {
    /// Whether its models are offered. On by default, so a key in the
    /// environment is enough to get started. They are still only used once
    /// picked.
    pub enabled: bool,
    /// The API key. Empty means the key in `TOGETHER_API_KEY`.
    pub api_key: String,
    /// Root of the OpenAI-compatible API.
    pub base_url: String,
    /// The models to offer, as the provider names them.
    pub models: Vec<String>,
    /// The key found in `TOGETHER_API_KEY`, which is never saved.
    #[serde(skip)]
    pub env_key: Option<String>,
}

impl Default for Together {
    fn default() -> Self {
        Self {
            enabled: true,
            api_key: String::new(),
            base_url: TOGETHER_BASE.into(),
            models: vec![TOGETHER_MODEL.into()],
            env_key: None,
        }
    }
}

impl Together {
    /// What to call the service the endpoint belongs to.
    pub fn name(&self) -> String {
        provider_name(&self.base_url)
    }

    /// Whether the endpoint is Together AI's own.
    pub fn is_together(&self) -> bool {
        is_together(&self.base_url)
    }

    /// The key to use: the one saved in the app, or else the one from the
    /// environment. That one is Together AI's, so no other host gets it.
    pub fn key(&self) -> Option<String> {
        let saved = self.api_key.trim();
        if saved.is_empty() {
            self.env_key.clone().filter(|_| self.is_together())
        } else {
            Some(saved.to_string())
        }
    }

    /// Whether it can be used now.
    pub fn configured(&self) -> bool {
        self.enabled && self.key().is_some()
    }

    /// A client for it, if it can be used.
    pub fn client(&self) -> Option<Cloud> {
        let key = self.key()?;
        self.enabled.then(|| Cloud::new(&self.base_url, &key))
    }

    /// Its models as the rest of the app sees them.
    pub fn model_list(&self) -> Vec<ModelInfo> {
        if !self.configured() {
            return Vec::new();
        }
        self.models
            .iter()
            .filter(|name| !name.trim().is_empty())
            .map(|name| ModelInfo {
                name: name.trim().to_string(),
                provider: Some(self.name()),
                // Together AI takes OpenAI-style tools for the models that
                // support them. Vision is left off, as it isn't known here.
                capabilities: vec!["tools".into()],
                ..ModelInfo::default()
            })
            .collect()
    }

    /// The models typed into the provider page, one per line or comma.
    pub fn parse_models(text: &str) -> Vec<String> {
        let mut models: Vec<String> = Vec::new();
        for name in text.split([',', '\n']) {
            let name = name.trim();
            if !name.is_empty() && !models.iter().any(|known| known == name) {
                models.push(name.to_string());
            }
        }
        if models.is_empty() {
            models.push(TOGETHER_MODEL.into());
        }
        models
    }
}

/// An OpenAI-compatible client for a cloud provider.
#[derive(Clone)]
pub struct Cloud {
    /// What to call the service in messages.
    name: String,
    base_url: String,
    api_key: String,
    agent: ureq::Agent,
}

#[derive(Default, Deserialize)]
struct StreamChunk {
    #[serde(default)]
    choices: Vec<Choice>,
    #[serde(default)]
    usage: Option<Usage>,
    #[serde(default)]
    error: Option<Value>,
}

#[derive(Default, Deserialize)]
struct Choice {
    #[serde(default)]
    delta: Delta,
    /// Only the last chunk of a reply says why it ended.
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Default, Deserialize)]
struct Delta {
    #[serde(default)]
    content: Option<String>,
    /// Sent by reasoning models before the answer; only its timing matters.
    /// Which of the two names it goes by depends on the model.
    #[serde(default)]
    reasoning: Option<String>,
    #[serde(default)]
    reasoning_content: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<ToolCallDelta>>,
}

impl Delta {
    /// Whether it carries any part of the reply, rather than only its role.
    fn has_output(&self) -> bool {
        [&self.content, &self.reasoning, &self.reasoning_content]
            .into_iter()
            .flatten()
            .any(|text| !text.is_empty())
            || self.tool_calls.as_ref().is_some_and(|c| !c.is_empty())
    }
}

/// A request the provider wouldn't take as it was written.
#[derive(Debug)]
struct Rejected(String);

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Rejected {}

/// The models of a provider: Together AI sends a bare list, and most others
/// wrap it the way OpenAI does.
#[derive(Deserialize)]
#[serde(untagged)]
enum Listing {
    Bare(Vec<Listed>),
    Wrapped { data: Vec<Listed> },
}

#[derive(Deserialize)]
struct Listed {
    id: String,
    #[serde(default)]
    context_length: Option<u64>,
}

#[derive(Default, Deserialize)]
struct ToolCallDelta {
    #[serde(default)]
    index: usize,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    function: Option<FunctionDelta>,
}

#[derive(Default, Deserialize)]
struct FunctionDelta {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    arguments: Option<String>,
}

#[derive(Default, Deserialize)]
struct Usage {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    completion_tokens: u64,
}

impl Cloud {
    pub fn new(base_url: &str, api_key: &str) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(10)))
            .http_status_as_error(false)
            .build()
            .into();
        Self {
            name: provider_name(base_url),
            base_url: base_url.trim().to_string(),
            api_key: api_key.trim().to_string(),
            agent,
        }
    }

    /// The root of the API, with a scheme and `/v1` filled in when missing.
    fn base(&self) -> String {
        let base = self.base_url.trim().trim_end_matches('/');
        let base = if base.contains("://") {
            base.to_string()
        } else if ["localhost", "127.", "0.0.0.0", "[::1]"]
            .iter()
            .any(|local| base.starts_with(local))
        {
            format!("http://{base}")
        } else {
            format!("https://{base}")
        };
        if base.ends_with("/v1") {
            base
        } else {
            format!("{base}/v1")
        }
    }

    /// The URL of an endpoint, whether or not the base ends in `/v1`.
    fn endpoint(&self, path: &str) -> String {
        format!("{}/{path}", self.base())
    }

    /// How many tokens each model takes in, for those the provider tells of.
    pub fn context_lengths(&self) -> Result<HashMap<String, u64>> {
        let mut response = self
            .agent
            .get(self.endpoint("models"))
            .config()
            .timeout_global(Some(Duration::from_secs(20)))
            .build()
            .header("Authorization", format!("Bearer {}", self.api_key))
            .call()
            .map_err(|err| self.unreachable(err))?;
        if !response.status().is_success() {
            bail!("{} returned {}", self.name, response.status());
        }
        let listing: Listing = response
            .body_mut()
            .read_json()
            .with_context(|| format!("{} sent an unexpected model list", self.name))?;
        let (Listing::Bare(models) | Listing::Wrapped { data: models }) = listing;
        Ok(models
            .into_iter()
            .filter_map(|model| Some((model.id, model.context_length.filter(|n| *n > 0)?)))
            .collect())
    }

    /// Send the conversation and pass each piece of the reply to `on_event`.
    /// Returning `false` from `on_event` hangs up, which stops the generation.
    /// Ends with how long the reply took.
    pub fn chat_with(
        &self,
        model: &str,
        messages: &[Message],
        images: Option<&Path>,
        exa: Option<&Exa>,
        options: &ChatOptions,
        mut on_event: impl FnMut(ChatEvent) -> bool,
    ) -> Result<ReplyStats> {
        let mut messages = request_messages(messages, images, exa.is_some());
        let system = options.system_prompt.trim();
        if !system.is_empty() {
            messages.insert(0, json!({ "role": "system", "content": system }));
        }
        let mut stats = ReplyStats::default();
        let mut round = 0;
        let can_search = exa.is_some();
        let mut retried = false;
        loop {
            // When it can't search again, the model is left to answer.
            let exa = exa.filter(|_| round < MAX_SEARCH_ROUNDS);
            let mut request = json!({
                "model": model,
                "messages": messages,
                "stream": true,
                "stream_options": { "include_usage": true },
            });
            if can_search {
                request["tools"] = json!([search_tool()]);
            }
            // Without the tool, DeepSeek asks for it anyway, as text.
            if can_search && exa.is_none() {
                request["tool_choice"] = json!("none");
            }
            if let Some(temperature) = options.temperature {
                request["temperature"] = json!(temperature);
            }
            if let Some(thinking) = options.thinking {
                request["reasoning"] = json!({ "enabled": thinking });
            }

            let mut reply = Reply {
                wanted: true,
                filter: CallFilter::new(can_search),
                ..Reply::default()
            };
            stats += self.stream(&request, |delta| {
                reply.take(delta, &mut on_event);
                reply.wanted
            })?;
            let rest = reply.filter.finish();
            if reply.wanted && !rest.is_empty() {
                reply.content.push_str(&rest);
                reply.wanted = on_event(ChatEvent::Text(rest));
            }
            let wanted = reply.wanted;
            if wanted && reply.filter.found_call && reply.tool_calls.is_empty() {
                if !retry_written_call(&mut retried, &reply.content, &mut on_event)? {
                    return Ok(stats);
                }
                continue;
            }
            reply.tool_calls.truncate(MAX_SEARCHES_AT_ONCE);
            let Some(exa) = exa.filter(|_| wanted && !reply.tool_calls.is_empty()) else {
                if wanted && round > 0 && reply.content.trim().is_empty() {
                    bail!("The model searched the web but gave no answer");
                }
                return Ok(stats);
            };

            let calls: Vec<Value> = reply
                .tool_calls
                .iter()
                .enumerate()
                .map(|(ix, call)| {
                    json!({
                        "id": call.id(ix),
                        "type": "function",
                        "function": { "name": call.name, "arguments": call.arguments },
                    })
                })
                .collect();
            messages.push(json!({
                "role": "assistant",
                "content": reply.content,
                "tool_calls": calls,
            }));
            let queries = reply.tool_calls.iter().map(|call| {
                let arguments = serde_json::from_str::<Value>(&call.arguments).ok();
                let query = arguments.as_ref().and_then(|args| args["query"].as_str());
                wanted_search(&call.name, query)
            });
            let started = Instant::now();
            let results = search_all(exa, queries.collect(), &mut on_event);
            stats.total_duration += started.elapsed().as_nanos() as u64;
            let Some(mut results) = results else {
                return Ok(stats);
            };
            round += 1;
            if round == MAX_SEARCH_ROUNDS
                && let Some(last) = results.last_mut()
            {
                last.push_str(LAST_SEARCH);
            }
            for ((ix, call), result) in reply.tool_calls.iter().enumerate().zip(results) {
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": call.id(ix),
                    "content": result,
                }));
            }
        }
    }

    /// Ask for a short title for a chat that began with this exchange.
    pub fn title(
        &self,
        model: &str,
        question: &str,
        answer: &str,
        mut wanted: impl FnMut() -> bool,
    ) -> Result<String> {
        let mut request = json!({
            "model": model,
            "messages": [{ "role": "user", "content": title_prompt(question, answer) }],
            "stream": true,
            "temperature": 0.3,
            // Counts the thinking of models that can't turn it off, so it only
            // guards against rambling.
            "max_tokens": 4096,
            "reasoning": { "enabled": false },
        });
        let mut title = String::new();
        let mut on_delta = |delta: Delta| {
            title.push_str(&delta.content.unwrap_or_default());
            wanted()
        };
        match self.stream(&request, &mut on_delta) {
            // Not every service knows how to turn thinking off.
            Err(err) if err.is::<Rejected>() => {
                request.as_object_mut().unwrap().remove("reasoning");
                self.stream(&request, &mut on_delta)?;
            }
            result => {
                result?;
            }
        }
        store::clean_title(&title).context("The model gave no title")
    }

    /// Read an SSE stream of chat chunks, calling `on_delta` for each one.
    fn stream(
        &self,
        request: &Value,
        mut on_delta: impl FnMut(Delta) -> bool,
    ) -> Result<ReplyStats> {
        let started = Instant::now();
        let mut response = self
            .agent
            .post(self.endpoint("chat/completions"))
            .header("Authorization", format!("Bearer {}", self.api_key))
            .header("Accept", "text/event-stream")
            .send_json(request)
            .map_err(|err| self.unreachable(err))?;

        let status = response.status();
        if !status.is_success() {
            let body = response.body_mut().read_to_string().unwrap_or_default();
            let message =
                api_error(&body).unwrap_or_else(|| format!("{} returned {status}", self.name));
            if matches!(status.as_u16(), 400 | 422) {
                return Err(Rejected(message).into());
            }
            bail!(message);
        }

        let mut stats = ReplyStats::default();
        let mut first_token = None;
        let mut usage = None;
        let mut finished = false;
        for line in BufReader::new(response.into_body().into_reader()).lines() {
            let line = match line {
                Ok(line) => line,
                // The whole reply is here; only the goodbye went missing.
                Err(_) if finished => break,
                Err(err) => {
                    return Err(err)
                        .with_context(|| format!("Lost the connection to {}", self.name));
                }
            };
            let Some(data) = line.trim().strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() {
                continue;
            }
            if data == "[DONE]" {
                finished = true;
                break;
            }
            let chunk: StreamChunk = serde_json::from_str(data)
                .with_context(|| format!("{} sent an unexpected reply", self.name))?;
            if let Some(error) = chunk.error {
                bail!(
                    error_message(&error)
                        .unwrap_or_else(|| format!("{} returned an error", self.name))
                );
            }
            if let Some(used) = chunk.usage {
                usage = Some(used);
            }
            for choice in chunk.choices {
                finished |= choice.finish_reason.is_some_and(|why| !why.is_empty());
                let delta = choice.delta;
                if first_token.is_none() && delta.has_output() {
                    first_token = Some(Instant::now());
                }
                if !on_delta(delta) {
                    fill_stats(&mut stats, started, first_token, usage);
                    return Ok(stats);
                }
            }
        }
        if !finished {
            bail!(
                "{} closed the connection before the reply was finished",
                self.name
            );
        }
        fill_stats(&mut stats, started, first_token, usage);
        Ok(stats)
    }

    fn unreachable(&self, err: ureq::Error) -> anyhow::Error {
        anyhow!("Can't reach {} at {} ({err})", self.name, self.base_url)
    }
}

/// What has arrived of a cloud reply, and the tool calls it asked for.
#[derive(Default)]
struct Reply {
    content: String,
    tool_calls: Vec<ReplyCall>,
    filter: CallFilter,
    wanted: bool,
}

#[derive(Default)]
struct ReplyCall {
    id: String,
    name: String,
    arguments: String,
}

impl ReplyCall {
    fn id(&self, ix: usize) -> String {
        if self.id.is_empty() {
            format!("call_{ix}")
        } else {
            self.id.clone()
        }
    }
}

impl Reply {
    fn take(&mut self, delta: Delta, on_event: &mut impl FnMut(ChatEvent) -> bool) {
        let text = self.filter.take(&delta.content.unwrap_or_default());
        self.content.push_str(&text);
        for part in delta.tool_calls.unwrap_or_default() {
            let ix = part.index;
            if self.tool_calls.len() <= ix {
                self.tool_calls.resize_with(ix + 1, ReplyCall::default);
            }
            let call = &mut self.tool_calls[ix];
            if let Some(id) = part.id
                && !id.is_empty()
            {
                call.id = id;
            }
            if let Some(function) = part.function {
                if let Some(name) = function.name {
                    call.name.push_str(&name);
                }
                if let Some(arguments) = function.arguments {
                    call.arguments.push_str(&arguments);
                }
            }
        }
        self.wanted = on_event(ChatEvent::Text(text));
    }
}

/// Fill in the timing and token counts from what the provider reported.
fn fill_stats(
    stats: &mut ReplyStats,
    started: Instant,
    first_token: Option<Instant>,
    usage: Option<Usage>,
) {
    stats.total_duration = started.elapsed().as_nanos() as u64;
    let Some(usage) = usage else {
        return;
    };
    stats.prompt_eval_count = usage.prompt_tokens;
    stats.eval_count = usage.completion_tokens;
    let first = first_token.unwrap_or(started);
    stats.prompt_eval_duration = first.saturating_duration_since(started).as_nanos() as u64;
    stats.eval_duration = stats
        .total_duration
        .saturating_sub(stats.prompt_eval_duration);
}

/// The messages as an OpenAI-compatible API takes them.
fn request_messages(
    messages: &[Message],
    images: Option<&Path>,
    with_searches: bool,
) -> Vec<Value> {
    // Follow-up questions are mostly about the latest reply. What older ones
    // were based on would only crowd the context.
    let latest = messages.iter().rposition(|m| m.role == Role::Assistant);
    let mut request = Vec::new();
    for (ix, message) in messages.iter().enumerate() {
        if with_searches && Some(ix) == latest && !message.searches.is_empty() {
            let calls: Vec<_> = message
                .searches
                .iter()
                .enumerate()
                .map(|(index, search)| {
                    json!({
                        "id": format!("call_{index}"),
                        "type": "function",
                        "function": {
                            "name": SEARCH_TOOL,
                            "arguments": json!({ "query": search.query }).to_string(),
                        },
                    })
                })
                .collect();
            request.push(json!({ "role": "assistant", "content": "", "tool_calls": calls }));
            request.extend(message.searches.iter().enumerate().map(|(index, search)| {
                json!({
                    "role": "tool",
                    "tool_call_id": format!("call_{index}"),
                    "content": describe(search),
                })
            }));
        }
        // A text model can't see a picture, but it should know there was one.
        let mut content = match &message.picture {
            Some(_) => "(An image made from the message above.)".to_string(),
            None => message.content.clone(),
        };
        let mut seen = Vec::new();
        let mut files = String::new();
        for attachment in &message.attachments {
            let name = attachment.name.replace('"', "'");
            match &attachment.content {
                AttachmentContent::Text(text) => {
                    files.push_str(&format!("<file name=\"{name}\">\n{text}\n</file>\n\n"));
                }
                AttachmentContent::Image(file) => {
                    let image = images
                        .and_then(|dir| std::fs::read(store::attachment_path(dir, file)).ok());
                    match image {
                        Some(image) => {
                            let mime = if file.ends_with(".jpg") || file.ends_with(".jpeg") {
                                "image/jpeg"
                            } else {
                                "image/png"
                            };
                            let data = BASE64_STANDARD.encode(image);
                            seen.push(json!({
                                "type": "image_url",
                                "image_url": { "url": format!("data:{mime};base64,{data}") },
                            }));
                        }
                        None => files.push_str(&format!(
                            "(An image was attached here, “{name}”, but you can't see it.)\n\n"
                        )),
                    }
                }
            }
        }
        // The question goes last, where models heed it most.
        content.insert_str(0, &files);
        let sent = if seen.is_empty() {
            json!({ "role": message.role, "content": content })
        } else {
            let mut parts = vec![json!({ "type": "text", "text": content })];
            parts.extend(seen);
            json!({ "role": message.role, "content": parts })
        };
        request.push(sent);
    }
    request
}

/// The message in an error body, whatever shape the provider used.
fn api_error(body: &str) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    error_message(&value["error"])
}

fn error_message(error: &Value) -> Option<String> {
    let message = error["message"].as_str().or_else(|| error.as_str())?;
    Some(message.to_string())
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;

    use super::*;
    use crate::{
        ollama::tests::{PAGES, accept, respond, serve},
        store::{Attachment, Search},
    };

    fn user(content: &str) -> Message {
        Message {
            role: Role::User,
            content: content.into(),
            attachments: Vec::new(),
            searches: Vec::new(),
            picture: None,
            stats: None,
            model: None,
        }
    }

    const STREAM: (&str, &str) = (
        "200 OK",
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n\
         data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n\
         data: {\"choices\":[],\"usage\":{\"prompt_tokens\":7,\"completion_tokens\":2}}\n\n\
         data: [DONE]\n\n",
    );

    #[test]
    fn parses_models_and_endpoints() {
        assert_eq!(
            Together::parse_models(" a, b\n a ,, c "),
            vec!["a", "b", "c"]
        );
        assert_eq!(Together::parse_models("  "), vec![TOGETHER_MODEL]);
        let cloud = Cloud::new("https://api.together.ai/v1/", "k");
        assert_eq!(
            cloud.endpoint("chat/completions"),
            "https://api.together.ai/v1/chat/completions"
        );
        let cloud = Cloud::new("https://api.together.ai", "k");
        assert_eq!(
            cloud.endpoint("chat/completions"),
            "https://api.together.ai/v1/chat/completions"
        );
    }

    #[test]
    fn lists_cloud_models() {
        let together = Together {
            enabled: true,
            api_key: "test-key".into(),
            models: vec![TOGETHER_MODEL.into()],
            ..Together::default()
        };
        let models = together.model_list();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].name, TOGETHER_MODEL);
        assert_eq!(models[0].provider.as_deref(), Some(TOGETHER_NAME));
        assert!(models[0].can_use_tools());
    }

    #[test]
    fn streams_a_reply() {
        let host = serve(vec![STREAM]);
        let cloud = Cloud::new(&host, "test-key");
        let mut text = String::new();
        let stats = cloud
            .chat_with(
                TOGETHER_MODEL,
                &[user("Hi")],
                None,
                None,
                &ChatOptions::default(),
                |event| {
                    if let ChatEvent::Text(chunk) = event {
                        text.push_str(&chunk);
                    }
                    true
                },
            )
            .unwrap();
        assert_eq!(text, "Hello");
        assert_eq!(stats.prompt_eval_count, 7);
        assert_eq!(stats.eval_count, 2);
        assert_eq!(
            request_messages(&[user("Hi")], None, false),
            vec![json!({ "role": "user", "content": "Hi" })]
        );
    }

    #[test]
    fn reports_errors() {
        let host = serve(vec![(
            "401 Unauthorized",
            r#"{"error":{"message":"invalid api key"}}"#,
        )]);
        let cloud = Cloud::new(&host, "bad-key");
        let err = cloud
            .chat_with(
                TOGETHER_MODEL,
                &[user("Hi")],
                None,
                None,
                &ChatOptions::default(),
                |_| true,
            )
            .unwrap_err();
        assert!(err.to_string().contains("invalid api key"), "{err}");
    }

    /// Answer each request with the next of `responses`, and return what the
    /// requests were.
    fn record(
        responses: Vec<(&'static str, &'static str)>,
    ) -> (String, std::thread::JoinHandle<Vec<Value>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let host = listener.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            let answer = |response| {
                let (stream, request) = accept(&listener);
                respond(stream, response);
                serde_json::from_str(&request).unwrap()
            };
            responses.into_iter().map(answer).collect()
        });
        (host, server)
    }

    #[test]
    fn sends_the_thinking_option() {
        for (thinking, sent) in [
            (None, Value::Null),
            (Some(true), json!({ "enabled": true })),
            (Some(false), json!({ "enabled": false })),
        ] {
            let (host, server) = record(vec![STREAM]);
            let options = ChatOptions {
                thinking,
                ..ChatOptions::default()
            };
            Cloud::new(&host, "k")
                .chat_with("m", &[user("Hi")], None, None, &options, |_| true)
                .unwrap();
            assert_eq!(server.join().unwrap()[0]["reasoning"], sent);
        }
    }

    #[test]
    fn titles_do_without_thinking() {
        let (host, server) = record(vec![STREAM]);
        let title = Cloud::new(&host, "k").title("m", "Hi", "Hey", || true);
        assert_eq!(title.unwrap(), "Hello");
        let requests = server.join().unwrap();
        assert_eq!(requests[0]["reasoning"], json!({ "enabled": false }));

        // A service that doesn't know the option is asked again without it.
        let rejected = ("400 Bad Request", r#"{"error":"unknown field: reasoning"}"#);
        let (host, server) = record(vec![rejected, STREAM]);
        let title = Cloud::new(&host, "k").title("m", "Hi", "Hey", || true);
        assert_eq!(title.unwrap(), "Hello");
        assert_eq!(server.join().unwrap()[1]["reasoning"], Value::Null);
    }

    #[test]
    fn a_reply_that_is_cut_off_is_an_error() {
        let chat = |body| {
            let host = serve(vec![("200 OK", body)]);
            Cloud::new(&host, "k").chat_with(
                "m",
                &[user("Hi")],
                None,
                None,
                &ChatOptions::default(),
                |_| true,
            )
        };
        let err = chat("data: {\"choices\":[{\"delta\":{\"content\":\"Half\"}}]}\n\n").unwrap_err();
        assert!(err.to_string().contains("before the reply was finished"));
        // Some services leave out `[DONE]`, but say that the reply has ended.
        chat("data: {\"choices\":[{\"delta\":{\"content\":\"All\"},\"finish_reason\":\"stop\"}]}\n\n")
            .unwrap();
    }

    #[test]
    fn times_either_kind_of_reasoning() {
        for (delta, output) in [
            (r#"{"role":"assistant","content":""}"#, false),
            (r#"{"reasoning":"Hmm"}"#, true),
            (r#"{"reasoning_content":"Hmm"}"#, true),
            (r#"{"reasoning":"Hmm","reasoning_content":"Hmm"}"#, true),
            (r#"{"content":"Hi","reasoning":null}"#, true),
        ] {
            let parsed: Delta = serde_json::from_str(delta).unwrap();
            assert_eq!(parsed.has_output(), output, "{delta}");
        }
    }

    #[test]
    fn reads_context_lengths() {
        for body in [
            r#"[{"id":"a","context_length":1000},{"id":"b"},{"id":"c","context_length":0}]"#,
            r#"{"object":"list","data":[{"id":"a","context_length":1000},{"id":"b","context_length":null}]}"#,
        ] {
            let host = serve(vec![("200 OK", body)]);
            let lengths = Cloud::new(&format!("http://{host}/api"), "k").context_lengths();
            assert_eq!(lengths.unwrap(), HashMap::from([("a".into(), 1000)]));
        }
    }

    #[test]
    fn keeps_the_key_from_the_environment_to_together() {
        let key = |base_url: &str| {
            let together = Together {
                base_url: base_url.into(),
                env_key: Some("env".into()),
                ..Together::default()
            };
            together.key()
        };
        for own in [
            TOGETHER_BASE,
            "api.together.ai",
            "https://API.together.xyz:443/v1",
        ] {
            assert_eq!(key(own).as_deref(), Some("env"), "{own}");
        }
        for other in [
            "https://openrouter.ai/api/v1",
            "https://nottogether.ai/v1",
            "https://together.ai.example.com/v1",
            "https://api.together.ai@example.com/v1",
            "https://example.com/api.together.ai",
            "http://api.together.ai/v1",
        ] {
            assert_eq!(key(other), None, "{other}");
        }
        // One typed into the app is meant for the endpoint beside it.
        let together = Together {
            base_url: "https://openrouter.ai/api/v1".into(),
            api_key: "typed".into(),
            env_key: Some("env".into()),
            ..Together::default()
        };
        assert_eq!(together.key().as_deref(), Some("typed"));
        assert_eq!(together.name(), "openrouter.ai");
        assert!(!serde_json::to_string(&together).unwrap().contains("env"));
    }

    #[test]
    fn ends_with_an_answer_after_the_last_search() {
        const CALL: (&str, &str) = (
            "200 OK",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c\",\"function\":{\"name\":\"web_search\",\"arguments\":\"{\\\"query\\\":\\\"rust\\\"}\"}}]}}]}\n\ndata: [DONE]\n\n",
        );
        // The marker arrives in two pieces, after some text.
        const WRITTEN: (&str, &str) = (
            "200 OK",
            "data: {\"choices\":[{\"delta\":{\"content\":\"One more.\\n<｜DS\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"ML｜ calls>\"}}]}\n\ndata: [DONE]\n\n",
        );
        let chat = |last: [(&'static str, &'static str); 2]| {
            let exa = Exa::at(&format!("http://{}", serve(vec![PAGES; 3])), "key");
            let (host, server) = record([vec![CALL; 3], last.to_vec()].concat());
            let mut text = String::new();
            let options = ChatOptions::default();
            let result = Cloud::new(&host, "k").chat_with(
                "m",
                &[user("Rust?")],
                None,
                Some(&exa),
                &options,
                |event| {
                    if let ChatEvent::Text(piece) = event {
                        text.push_str(&piece);
                    }
                    true
                },
            );
            (server.join().unwrap(), text, result)
        };

        let (requests, text, result) = chat([WRITTEN, STREAM]);
        result.unwrap();
        assert_eq!(text, "One more.\n\n\nHello");
        let told = |request: &Value| {
            let last = request["messages"].as_array().unwrap().last().unwrap();
            last["content"].as_str().unwrap().ends_with(LAST_SEARCH)
        };
        assert!(requests[2].get("tool_choice").is_none() && !told(&requests[2]));
        for request in &requests[3..] {
            assert_eq!(request["tools"][0]["function"]["name"], SEARCH_TOOL);
            assert_eq!(request["tool_choice"], "none");
            assert!(told(request));
        }

        let (_, text, result) = chat([WRITTEN, WRITTEN]);
        assert!(result.unwrap_err().to_string().contains("kept asking"));
        assert!(!text.contains("DSML"), "{text}");
    }

    #[test]
    fn collects_streamed_tool_calls() {
        let mut reply = Reply::default();
        let mut keep = |_: ChatEvent| true;
        for chunk in [
            r#"{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"web_search","arguments":"{\"query\":"}}]}"#,
            r#"{"tool_calls":[{"index":0,"function":{"arguments":"\"rust\"}"}}],"content":null}"#,
        ] {
            let delta: Delta = serde_json::from_str(chunk).unwrap();
            reply.take(delta, &mut keep);
        }
        assert_eq!(reply.tool_calls.len(), 1);
        assert_eq!(reply.tool_calls[0].name, SEARCH_TOOL);
        assert_eq!(reply.tool_calls[0].arguments, r#"{"query":"rust"}"#);
        assert_eq!(reply.tool_calls[0].id(0), "call_1");
    }

    #[test]
    fn replays_searches_as_tool_calls() {
        let answer = Message {
            role: Role::Assistant,
            content: "Done".into(),
            searches: vec![Search {
                query: "rust".into(),
                pages: Vec::new(),
                error: Some("offline".into()),
            }],
            ..user("Hi")
        };
        let sent = request_messages(&[user("Hi"), answer], None, true);
        assert_eq!(sent[1]["tool_calls"][0]["id"], "call_0");
        assert_eq!(
            sent[1]["tool_calls"][0]["function"]["arguments"],
            r#"{"query":"rust"}"#
        );
        assert_eq!(sent[2]["role"], "tool");
        assert_eq!(sent[2]["tool_call_id"], "call_0");
        assert!(sent[2]["content"].as_str().unwrap().contains("offline"));
    }

    #[test]
    fn sends_text_attachments() {
        let message = Message {
            attachments: vec![Attachment {
                name: "notes.txt".into(),
                content: AttachmentContent::Text("remember this".into()),
            }],
            ..user("Read this")
        };
        let sent = request_messages(&[message], None, false);
        let content = sent[0]["content"].as_str().unwrap();
        assert!(content.contains("<file name=\"notes.txt\">"));
        assert!(content.contains("remember this"));
    }
}
