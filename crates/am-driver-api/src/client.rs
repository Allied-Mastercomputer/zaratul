//! The client: genai on a runtime of its own, behind the blocking [`ModelCall`].

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use am_backend_proto::{
    Auth, CallEnd, CallError, Cancel, DriverError, Env, Event, Health, InstanceId, ModelCall, ModelInfo, ModelRequest,
    Reply, Settings, Usage,
};
use futures::StreamExt;
use genai::adapter::AdapterKind;
use genai::chat::{ChatStreamEvent, ContentPart, FnSink};
use genai::resolver::{AuthData, Endpoint, ServiceTargetResolver};
use genai::{Client, ModelIden, ServiceTarget};

use crate::convert;
use crate::retry::RetryPolicy;
use crate::settings::{ApiSettings, Protocol};

/// How often a running call checks its cancel flag.
const TICK: Duration = Duration::from_millis(20);

/// `OpenAI`'s endpoint, for `protocol = "openai"` without a `base_url`.
const OPENAI_URL: &str = "https://api.openai.com/v1/";

/// Anthropic's endpoint, for `protocol = "anthropic"` without a `base_url`.
const ANTHROPIC_URL: &str = "https://api.anthropic.com/v1/";

/// One configured API endpoint. Calls may run at once from many threads.
pub struct ApiClient {
    id: InstanceId,
    settings: ApiSettings,
    key_present: bool,
    retry: RetryPolicy,
    client: Client,
    runtime: tokio::runtime::Runtime,
}

impl std::fmt::Debug for ApiClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiClient").field("id", &self.id).field("settings", &self.settings).finish_non_exhaustive()
    }
}

impl ApiClient {
    /// The client of instance `id` with its `settings`, the key read from `env`. A missing key is no error here:
    /// [`ApiClient::health`] reports it and calls fail with [`CallError::Auth`].
    ///
    /// # Errors
    /// A setting is wrong, or the HTTP client or its runtime cannot be built.
    pub fn new(id: InstanceId, settings: &Settings, env: &Env) -> Result<ApiClient, DriverError> {
        let settings = ApiSettings::read(&id, settings)?;
        let key = env.get(&settings.key_env).filter(|k| !k.is_empty()).map(str::to_string);
        let adapter = match settings.protocol {
            Protocol::OpenAi => AdapterKind::OpenAI,
            Protocol::Anthropic => AdapterKind::Anthropic,
        };
        let url = settings.base_url.clone().unwrap_or_else(|| {
            match settings.protocol {
                Protocol::OpenAi => OPENAI_URL,
                Protocol::Anthropic => ANTHROPIC_URL,
            }
            .to_string()
        });
        let key_present = key.is_some();
        let key = key.unwrap_or_default();
        let resolver = ServiceTargetResolver::from_resolver_fn(
            move |target: ServiceTarget| -> Result<ServiceTarget, genai::resolver::Error> {
                Ok(ServiceTarget {
                    endpoint: Endpoint::from_owned(url.clone()),
                    auth: AuthData::from_single(key.clone()),
                    model: ModelIden::new(adapter, target.model.model_name),
                })
            },
        );
        let fail = |what: &str, e: &dyn std::fmt::Display| DriverError::Protocol(format!("instance {id}: {what}: {e}"));
        let client =
            Client::builder().with_service_target_resolver(resolver).build().map_err(|e| fail("HTTP client", &e))?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("am-driver-api")
            .enable_all()
            .build()
            .map_err(|e| fail("runtime", &e))?;
        Ok(ApiClient { id, settings, key_present, retry: RetryPolicy::default(), client, runtime })
    }

    /// The same retrying by `retry`.
    #[must_use]
    pub fn with_retry(mut self, retry: RetryPolicy) -> ApiClient {
        self.retry = retry;
        self
    }

    /// Whether calls can be made: the key variable is set. Spends no call.
    #[must_use]
    pub fn health(&self) -> Health {
        if self.key_present {
            Health { auth: Auth::Ok, ..Health::installed(None) }
        } else {
            Health { auth: Auth::Missing, detail: Some(self.no_key()), ..Health::installed(None) }
        }
    }

    /// The models the settings offer.
    #[must_use]
    pub fn models(&self) -> Vec<ModelInfo> {
        self.settings.models.iter().map(|m| ModelInfo { id: m.clone(), label: None }).collect()
    }

    fn no_key(&self) -> String {
        format!("no key: set {} for instance {}", self.settings.key_env, self.id)
    }

    /// One attempt; `streamed` turns true once anything reached `sink`, after which the attempt is not repeated.
    async fn attempt(
        &self,
        request: &ModelRequest,
        cancel: &Cancel,
        sink: &mut dyn FnMut(Event),
        streamed: &mut bool,
    ) -> Result<CallEnd, (CallError, Option<Duration>)> {
        let cancelled = || (CallError::Cancelled, None);
        let (chat, options) = convert::request(request, &self.settings);
        // a gateway names the provider that served the call in its first frames
        let provider: Arc<Mutex<Option<String>>> = Arc::default();
        let seen = Arc::clone(&provider);
        let options = options.with_raw_frame_sink(FnSink::new(move |_, frame| {
            let mut seen = seen.lock().unwrap_or_else(PoisonError::into_inner);
            if seen.is_none() {
                *seen = frame.json().and_then(|v| v.get("provider")?.as_str().map(str::to_string));
            }
        }));
        let start = self.client.exec_chat_stream(&request.model, chat, Some(&options));
        let response = tokio::select! {
            r = start => r.map_err(|e| convert::error(&e))?,
            () = until_cancelled(cancel) => return Err(cancelled()),
        };
        let model = response.model_iden.model_name.to_string();
        let mut stream = response.stream;
        let mut text = String::new();
        loop {
            let next = tokio::select! {
                next = stream.next() => next,
                () = until_cancelled(cancel) => return Err(cancelled()),
            };
            let Some(next) = next else {
                let message = "the stream ended before its end event".to_string();
                return Err((CallError::Protocol { message }, None));
            };
            match next.map_err(|e| convert::error(&e))? {
                ChatStreamEvent::Chunk(c) => {
                    *streamed = true;
                    text.push_str(&c.content);
                    sink(Event::Text { text: c.content });
                }
                ChatStreamEvent::ReasoningChunk(c) => {
                    *streamed = true;
                    sink(Event::Thinking { text: c.content });
                }
                ChatStreamEvent::End(end) => {
                    let calls: Vec<_> = end.captured_content.map_or_else(Vec::new, |content| {
                        content
                            .into_parts()
                            .into_iter()
                            .filter_map(|p| {
                                if let ContentPart::ToolCall(c) = p {
                                    Some(convert::tool_call(c))
                                } else {
                                    None
                                }
                            })
                            .collect()
                    });
                    for c in &calls {
                        sink(Event::ToolCall { id: Some(c.id.clone()), name: c.name.clone(), input: c.input.clone() });
                    }
                    let stop = convert::stop(end.captured_stop_reason.as_ref(), !calls.is_empty());
                    let usage = end.captured_usage.as_ref().map_or_else(Usage::default, convert::usage);
                    let provider = provider.lock().unwrap_or_else(PoisonError::into_inner).clone();
                    return Ok(CallEnd { reply: Reply { text, calls }, stop, usage, model, provider });
                }
                _ => {}
            }
        }
    }
}

impl ModelCall for ApiClient {
    fn call(&self, request: &ModelRequest, cancel: &Cancel, sink: &mut dyn FnMut(Event)) -> Result<CallEnd, CallError> {
        if !self.key_present {
            return Err(CallError::Auth { message: self.no_key() });
        }
        self.runtime.block_on(async {
            let mut attempt = 0;
            loop {
                if cancel.is_cancelled() {
                    return Err(CallError::Cancelled);
                }
                let mut streamed = false;
                let (error, retry_after) = match self.attempt(request, cancel, sink, &mut streamed).await {
                    Ok(end) => return Ok(end),
                    Err(failed) => failed,
                };
                attempt += 1;
                let wait = if streamed { None } else { self.retry.wait(attempt, &error, retry_after, jitter()) };
                let Some(wait) = wait else { return Err(error) };
                let why = error.to_string().lines().next().unwrap_or_default().chars().take(200).collect();
                let delay_ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
                sink(Event::Retry { attempt, of: Some(self.retry.max_retries), delay_ms, why });
                tokio::select! {
                    () = tokio::time::sleep(wait) => {}
                    () = until_cancelled(cancel) => return Err(CallError::Cancelled),
                }
            }
        })
    }
}

/// Resolves once `cancel` is set.
async fn until_cancelled(cancel: &Cancel) {
    while !cancel.is_cancelled() {
        tokio::time::sleep(TICK).await;
    }
}

/// A number in `[0, 1)` that differs between calls, to spread retries.
fn jitter() -> f64 {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    f64::from(nanos % 1000) / 1000.0
}
