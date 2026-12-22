//! HTTP JSON transport (`gloo-net` + cancellable `AbortController` & non-leaking timeout on WASM, stub on native).

use serde::{Deserialize, Serialize};

use super::error::ApiError;

#[cfg(target_arch = "wasm32")]
const API_REQUEST_TIMEOUT_MS: u32 = 25_000;

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
extern "C" {
    type JsAbortController;
    #[wasm_bindgen(constructor, js_class = "AbortController")]
    fn new() -> JsAbortController;
    #[wasm_bindgen(method, getter, js_class = "AbortController")]
    fn signal(this: &JsAbortController) -> web_sys::AbortSignal;
    #[wasm_bindgen(method, js_class = "AbortController")]
    fn abort(this: &JsAbortController);
}

#[cfg(target_arch = "wasm32")]
struct CancelTokenInner {
    controller: JsAbortController,
    aborted: std::cell::Cell<bool>,
}

/// Cooperative cancellation token for HTTP API requests.
///
/// Wraps a browser `AbortController` on `wasm32` and an `Arc<AtomicBool>` stub on native.
#[derive(Clone)]
pub struct CancelToken {
    #[cfg(target_arch = "wasm32")]
    inner: std::rc::Rc<CancelTokenInner>,
    #[cfg(not(target_arch = "wasm32"))]
    aborted: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

impl CancelToken {
    pub fn new() -> Self {
        #[cfg(target_arch = "wasm32")]
        {
            Self {
                inner: std::rc::Rc::new(CancelTokenInner {
                    controller: JsAbortController::new(),
                    aborted: std::cell::Cell::new(false),
                }),
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            Self {
                aborted: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            }
        }
    }

    /// Cancels any in-flight request bound to this token.
    pub fn abort(&self) {
        #[cfg(target_arch = "wasm32")]
        {
            self.inner.aborted.set(true);
            self.inner.controller.abort();
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.aborted
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Returns `true` if `abort()` was called on this token.
    #[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
    pub fn is_aborted(&self) -> bool {
        #[cfg(target_arch = "wasm32")]
        {
            self.inner.aborted.get()
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.aborted.load(std::sync::atomic::Ordering::Relaxed)
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn abort_internal(&self) {
        self.inner.controller.abort();
    }

    #[cfg(target_arch = "wasm32")]
    fn signal(&self) -> web_sys::AbortSignal {
        self.inner.controller.signal()
    }
}

pub(super) async fn post_json<Req, Resp>(url: &str, body: &Req) -> Result<Resp, ApiError>
where
    Req: Serialize,
    Resp: for<'de> Deserialize<'de>,
{
    post_json_cancellable(url, body, None).await
}

#[cfg(target_arch = "wasm32")]
pub(super) async fn post_json_cancellable<Req, Resp>(
    url: &str,
    body: &Req,
    cancel: Option<&CancelToken>,
) -> Result<Resp, ApiError>
where
    Req: Serialize,
    Resp: for<'de> Deserialize<'de>,
{
    use gloo_net::http::Request;
    use gloo_timers::callback::Timeout;
    use std::cell::Cell;
    use std::rc::Rc;

    use super::error::format_http_error_body;

    if cancel.is_some_and(CancelToken::is_aborted) {
        return Err(ApiError::Aborted);
    }

    struct DoneGuard {
        done: Rc<Cell<bool>>,
        _timeout: Option<Timeout>,
    }
    impl Drop for DoneGuard {
        fn drop(&mut self) {
            self.done.set(true);
            self._timeout = None;
        }
    }

    let token = cancel.cloned().unwrap_or_else(CancelToken::new);
    let signal = token.signal();
    let req = Request::post(url)
        .abort_signal(Some(&signal))
        .json(body)
        .map_err(|e| ApiError::Decode(format!("Request JSON serialize failed: {e}")))?;

    let done = Rc::new(Cell::new(false));
    let timed_out = Rc::new(Cell::new(false));
    let done_c = done.clone();
    let timed_out_c = timed_out.clone();
    let token_c = token.clone();
    let timeout = Timeout::new(API_REQUEST_TIMEOUT_MS, move || {
        if !done_c.get() {
            timed_out_c.set(true);
            token_c.abort_internal();
        }
    });
    let _guard = DoneGuard {
        done,
        _timeout: Some(timeout),
    };

    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            if token.is_aborted() {
                return Err(ApiError::Aborted);
            }
            if timed_out.get() {
                return Err(ApiError::Network(
                    "Request timed out after 25s. Server may be busy.".to_string(),
                ));
            }
            return Err(ApiError::Network(format!("Unable to reach server: {e}")));
        }
    };
    let status = resp.status();
    if !(200..300).contains(&status) {
        let retry_after = resp.headers().get("Retry-After");
        let raw_text = match resp.text().await {
            Ok(t) => t,
            Err(_) if token.is_aborted() => return Err(ApiError::Aborted),
            Err(_) if timed_out.get() => {
                return Err(ApiError::Network(
                    "Request timed out after 25s while reading error response.".to_string(),
                ));
            }
            Err(_) => String::new(),
        };
        let formatted = format_http_error_body(status, &raw_text, retry_after.as_deref());
        return Err(ApiError::HttpStatus {
            status,
            body: formatted,
        });
    }
    match resp.json::<Resp>().await {
        Ok(v) => Ok(v),
        Err(e) => {
            if token.is_aborted() {
                Err(ApiError::Aborted)
            } else if timed_out.get() {
                Err(ApiError::Network(
                    "Request timed out after 25s while reading server response.".to_string(),
                ))
            } else {
                Err(ApiError::Decode(format!("Invalid server response: {e}")))
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[allow(dead_code)]
pub(super) async fn post_json_cancellable<Req, Resp>(
    _url: &str,
    _body: &Req,
    cancel: Option<&CancelToken>,
) -> Result<Resp, ApiError>
where
    Req: Serialize,
    Resp: for<'de> Deserialize<'de>,
{
    if cancel.is_some_and(CancelToken::is_aborted) {
        return Err(ApiError::Aborted);
    }
    Err(ApiError::NativeStub(
        "Server requests are only available in the web browser build".to_string(),
    ))
}
