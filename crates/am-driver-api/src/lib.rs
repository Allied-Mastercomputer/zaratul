//! A model reached over an HTTP API: an OpenAI-compatible endpoint (`OpenAI`, `OpenRouter`, `DeepSeek`, a local
//! server)
//! or Anthropic's own protocol. [`ApiClient`] implements [`am_backend_proto::ModelCall`] over the genai crate; its
//! async runtime stays inside the client, so callers block on a plain function call. A failed request is sent again
//! by its [`RetryPolicy`], each wait reported as an [`am_backend_proto::Event::Retry`].
//!
//! Settings ([`ApiSettings`]): `protocol` (`openai`, the default, or `anthropic`), `base_url` (else the
//! protocol's own endpoint), `key_env` (the variable holding the key, read from the harness's
//! [`am_backend_proto::Env`], never the process environment), `models` (the model ids offered) and `cache_control`
//! (ask the provider to cache the prompt prefix; off by default). A request's `cache_key` is sent as
//! `prompt_cache_key` on the `OpenAI` protocol.

mod client;
mod convert;
mod retry;
mod settings;

pub use client::ApiClient;
pub use retry::RetryPolicy;
pub use settings::{ApiSettings, Protocol, INFO, KIND};
