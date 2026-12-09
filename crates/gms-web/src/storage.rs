//! Browser & native persistence (`localStorage` for `AppSettings`, `IndexedDB` for `notes.zip`
//! cache and `.GMSU` autosave, HTML5 `<input type="file">` open, and `<a download>` Blob export).

use crate::api::CustomImportPresetStore;
use gms_core_public::settings::AppSettings;
use serde::{Deserialize, Serialize};

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub const SETTINGS_STORAGE_KEY: &str = "gms_studio.settings.v1";
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub const API_URL_STORAGE_KEY: &str = "gms_studio.api_url.v1";
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub const CUSTOM_IMPORT_PRESETS_STORAGE_KEY: &str = "gms_studio.import_presets.v1";
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub const IDB_NAME: &str = "gms_studio_db";
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub const IDB_VERSION: u32 = 1;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub const IDB_STORE_SAMPLES: &str = "notes_cache";
pub const IDB_STORE_AUTOSAVE: &str = "autosave";
pub const AUTOSAVE_KEY: &str = "latest_project";
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub const NOTES_ZIP_RAW_KEY: &str = "notes_zip_raw";
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub const NOTES_ZIP_SHA_KEY: &str = "notes_zip_sha";

/// Metadata + raw `.GMSU` bytes stored in IndexedDB autosave.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AutosaveRecord {
    pub filename: String,
    pub gmsu_bytes: Vec<u8>,
}

/// Loads `AppSettings` from `localStorage` (`gms_studio.settings.v1`), falling back to defaults.
#[cfg(target_arch = "wasm32")]
pub fn load_settings() -> AppSettings {
    use gloo_storage::{LocalStorage, Storage as _};
    match LocalStorage::get::<String>(SETTINGS_STORAGE_KEY) {
        Ok(raw) => {
            let mut s = AppSettings::from_json_str_lenient(&raw);
            s.validate();
            s
        }
        Err(_) => AppSettings::default(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn load_settings() -> AppSettings {
    AppSettings::default()
}

/// Persists `AppSettings` to `localStorage` (`gms_studio.settings.v1`).
#[cfg(target_arch = "wasm32")]
pub fn save_settings(settings: &AppSettings) -> Result<(), String> {
    use gloo_storage::{LocalStorage, Storage as _};
    let json = settings
        .to_json_string_pretty()
        .map_err(|e| format!("Failed to serialize settings: {e}"))?;
    LocalStorage::set(SETTINGS_STORAGE_KEY, json)
        .map_err(|e| format!("Failed to save settings to localStorage: {e}"))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn save_settings(_settings: &AppSettings) -> Result<(), String> {
    Ok(())
}

/// Loads persisted backend server base URL from `localStorage`.
#[cfg(target_arch = "wasm32")]
pub fn load_api_base_url() -> String {
    use gloo_storage::{LocalStorage, Storage as _};
    LocalStorage::get::<String>(API_URL_STORAGE_KEY)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| crate::api::DEFAULT_API_BASE_URL.to_string())
}

#[cfg(not(target_arch = "wasm32"))]
pub fn load_api_base_url() -> String {
    crate::api::DEFAULT_API_BASE_URL.to_string()
}

/// Persists backend server base URL to `localStorage`.
#[cfg(target_arch = "wasm32")]
pub fn save_api_base_url(url: &str) {
    use gloo_storage::{LocalStorage, Storage as _};
    let _ = LocalStorage::set(API_URL_STORAGE_KEY, url.trim().to_string());
}

#[cfg(not(target_arch = "wasm32"))]
pub fn save_api_base_url(_url: &str) {}

/// Loads user-defined MIDI Import Studio presets & pinned default from `localStorage`.
#[cfg(target_arch = "wasm32")]
pub fn load_custom_import_presets() -> CustomImportPresetStore {
    use gloo_storage::{LocalStorage, Storage as _};
    match LocalStorage::get::<String>(CUSTOM_IMPORT_PRESETS_STORAGE_KEY) {
        Ok(raw) => CustomImportPresetStore::from_json_str(&raw).unwrap_or_default(),
        Err(_) => CustomImportPresetStore::default(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn load_custom_import_presets() -> CustomImportPresetStore {
    CustomImportPresetStore::default()
}

/// Persists user-defined MIDI Import Studio presets & pinned default to `localStorage`.
#[cfg(target_arch = "wasm32")]
pub fn save_custom_import_presets(store: &CustomImportPresetStore) -> Result<(), String> {
    use gloo_storage::{LocalStorage, Storage as _};
    let json = store.to_json_pretty()?;
    LocalStorage::set(CUSTOM_IMPORT_PRESETS_STORAGE_KEY, json)
        .map_err(|e| format!("Failed to save custom import presets to localStorage: {e}"))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn save_custom_import_presets(_store: &CustomImportPresetStore) -> Result<(), String> {
    Ok(())
}

// ============================================================================
// HTML5 File Download (<a download> Blob) & Open (<input type="file">)
// ============================================================================

/// Triggers a browser file download using a temporary Blob URL and `<a download>`.
#[cfg(target_arch = "wasm32")]
pub fn trigger_file_download(filename: &str, bytes: &[u8], mime_type: &str) -> Result<(), String> {
    use wasm_bindgen::JsCast as _;

    let window = web_sys::window().ok_or("No window")?;
    let document = window.document().ok_or("No document")?;
    let body = document.body().ok_or("No document.body")?;

    let u8_arr = js_sys::Uint8Array::from(bytes);
    let parts = js_sys::Array::new();
    parts.push(&u8_arr.buffer());

    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type(mime_type);
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &opts)
        .map_err(|e| format!("Blob::new failed: {e:?}"))?;
    let url = web_sys::Url::create_object_url_with_blob(&blob)
        .map_err(|e| format!("URL.createObjectURL failed: {e:?}"))?;

    let el = document
        .create_element("a")
        .map_err(|e| format!("createElement('a') failed: {e:?}"))?;
    let anchor: web_sys::HtmlAnchorElement = el
        .dyn_into()
        .map_err(|_| "Element is not HtmlAnchorElement".to_string())?;
    anchor.set_href(&url);
    anchor.set_download(filename);
    let _ = anchor.set_attribute("style", "display:none");
    let _ = body.append_child(&anchor);
    anchor.click();
    let _ = body.remove_child(&anchor);
    let _ = web_sys::Url::revoke_object_url(&url);
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub fn trigger_file_download(_filename: &str, _bytes: &[u8], _mime_type: &str) -> Result<(), String> {
    Err("File download dialog is only available in the browser".to_string())
}

/// Opens an invisible `<input type="file">` picker and invokes `on_loaded(filename, bytes)`.
#[cfg(target_arch = "wasm32")]
pub fn open_file_picker<F>(accept: &str, on_loaded: F)
where
    F: FnOnce(String, Vec<u8>) + 'static,
{
    use std::cell::RefCell;
    use std::rc::Rc;
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast as _;

    let Some(window) = web_sys::window() else {
        return;
    };
    let Some(document) = window.document() else {
        return;
    };
    let Some(body) = document.body() else {
        return;
    };
    let Ok(el) = document.create_element("input") else {
        return;
    };
    let Ok(input) = el.dyn_into::<web_sys::HtmlInputElement>() else {
        return;
    };
    input.set_type("file");
    input.set_accept(accept);
    let _ = input.set_attribute("style", "display:none");

    let cb_cell = Rc::new(RefCell::new(Some(on_loaded)));
    let input_clone = input.clone();
    let body_clone = body.clone();

    let closure = Closure::<dyn FnMut(web_sys::Event)>::new(move |_ev: web_sys::Event| {
        if let Some(files) = input_clone.files() {
            if let Some(file) = files.get(0) {
                let fname = file.name();
                let blob: web_sys::Blob = file.into();
                let promise = blob.array_buffer();
                let cb_opt = cb_cell.borrow_mut().take();
                wasm_bindgen_futures::spawn_local(async move {
                    if let Ok(ab) = wasm_bindgen_futures::JsFuture::from(promise).await {
                        let arr = js_sys::Uint8Array::new(&ab);
                        let bytes = arr.to_vec();
                        if let Some(cb) = cb_opt {
                            cb(fname, bytes);
                        }
                    }
                });
            }
        }
        let _ = body_clone.remove_child(&input_clone);
    });

    input.set_onchange(Some(closure.as_ref().unchecked_ref()));
    closure.forget();
    let _ = body.append_child(&input);
    input.click();
}

#[cfg(not(target_arch = "wasm32"))]
pub fn open_file_picker<F>(_accept: &str, _on_loaded: F)
where
    F: FnOnce(String, Vec<u8>) + 'static,
{
}

// ============================================================================
// IndexedDB (`gms_studio_db`) for `notes.zip` Cache & `.GMSU` Autosave
// ============================================================================

#[cfg(target_arch = "wasm32")]
async fn open_idb() -> Result<web_sys::IdbDatabase, String> {
    use futures_channel_oneshot::Receiver;
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast as _;

    let window = web_sys::window().ok_or("No window")?;
    let factory = window
        .indexed_db()
        .map_err(|e| format!("indexedDB access error: {e:?}"))?
        .ok_or("IndexedDB unavailable in this browser context")?;

    let req = factory
        .open_with_u32(IDB_NAME, IDB_VERSION)
        .map_err(|e| format!("indexedDB.open failed: {e:?}"))?;

    let on_upgrade = Closure::<dyn FnMut(web_sys::Event)>::new(|ev: web_sys::Event| {
        let Some(target) = ev.target() else { return };
        let Ok(open_req) = target.dyn_into::<web_sys::IdbOpenDbRequest>() else {
            return;
        };
        let Ok(res) = open_req.result() else { return };
        let Ok(db) = res.dyn_into::<web_sys::IdbDatabase>() else {
            return;
        };
        let names = db.object_store_names();
        if !names.contains(IDB_STORE_SAMPLES) {
            let _ = db.create_object_store(IDB_STORE_SAMPLES);
        }
        if !names.contains(IDB_STORE_AUTOSAVE) {
            let _ = db.create_object_store(IDB_STORE_AUTOSAVE);
        }
    });
    req.set_onupgradeneeded(Some(on_upgrade.as_ref().unchecked_ref()));

    let (tx, rx) = Receiver::new();
    let tx_ok = std::rc::Rc::new(std::cell::RefCell::new(Some(tx)));
    let tx_err = tx_ok.clone();

    let req_ok = req.clone();
    let on_success = Closure::<dyn FnMut(web_sys::Event)>::new(move |_ev: web_sys::Event| {
        if let Some(sender) = tx_ok.borrow_mut().take() {
            let res = req_ok
                .result()
                .map_err(|e| format!("IDB open result error: {e:?}"))
                .and_then(|v| {
                    v.dyn_into::<web_sys::IdbDatabase>()
                        .map_err(|_| "Not IdbDatabase".to_string())
                });
            let _ = sender.send(res);
        }
    });

    let on_error = Closure::<dyn FnMut(web_sys::Event)>::new(move |_ev: web_sys::Event| {
        if let Some(sender) = tx_err.borrow_mut().take() {
            let _ = sender.send(Err("IndexedDB open failed".to_string()));
        }
    });

    req.set_onsuccess(Some(on_success.as_ref().unchecked_ref()));
    req.set_onerror(Some(on_error.as_ref().unchecked_ref()));

    let result = rx.await_result().await;
    req.set_onupgradeneeded(None);
    req.set_onsuccess(None);
    req.set_onerror(None);
    drop(on_upgrade);
    drop(on_success);
    drop(on_error);
    result
}

#[cfg(target_arch = "wasm32")]
mod futures_channel_oneshot {
    use std::cell::RefCell;
    use std::future::Future;
    use std::pin::Pin;
    use std::rc::Rc;
    use std::task::{Context, Poll, Waker};

    struct State<T> {
        val: Option<T>,
        waker: Option<Waker>,
    }

    pub struct Sender<T>(Rc<RefCell<State<T>>>);
    pub struct Receiver<T>(Rc<RefCell<State<T>>>);

    impl<T> Sender<T> {
        pub fn send(self, val: T) -> Result<(), T> {
            let mut st = self.0.borrow_mut();
            st.val = Some(val);
            if let Some(w) = st.waker.take() {
                w.wake();
            }
            Ok(())
        }
    }

    impl<T> Receiver<T> {
        pub fn new() -> (Sender<T>, Self) {
            let st = Rc::new(RefCell::new(State {
                val: None,
                waker: None,
            }));
            (Sender(st.clone()), Self(st))
        }

        pub async fn await_result(self) -> T {
            struct Waiter<T>(Rc<RefCell<State<T>>>);
            impl<T> Future for Waiter<T> {
                type Output = T;
                fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
                    let mut st = self.0.borrow_mut();
                    if let Some(v) = st.val.take() {
                        Poll::Ready(v)
                    } else {
                        st.waker = Some(cx.waker().clone());
                        Poll::Pending
                    }
                }
            }
            Waiter(self.0).await
        }
    }
}

/// Stores raw bytes under `key` inside IndexedDB `store_name`.
#[cfg(target_arch = "wasm32")]
pub async fn idb_put_bytes(store_name: &str, key: &str, bytes: &[u8]) -> Result<(), String> {
    use futures_channel_oneshot::Receiver;
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast as _;

    let db = open_idb().await?;
    let tx = db
        .transaction_with_str_and_mode(store_name, web_sys::IdbTransactionMode::Readwrite)
        .map_err(|e| format!("IDB transaction error: {e:?}"))?;
    let store = tx
        .object_store(store_name)
        .map_err(|e| format!("IDB object_store error: {e:?}"))?;

    let val = js_sys::Uint8Array::from(bytes);
    let req = store
        .put_with_key(&val.into(), &wasm_bindgen::JsValue::from_str(key))
        .map_err(|e| format!("IDB put error: {e:?}"))?;

    let (sender, rx) = Receiver::new();
    let s_ok = std::rc::Rc::new(std::cell::RefCell::new(Some(sender)));
    let s_err = s_ok.clone();

    let on_ok = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
        if let Some(s) = s_ok.borrow_mut().take() {
            let _ = s.send(Ok(()));
        }
    });
    let on_err = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
        if let Some(s) = s_err.borrow_mut().take() {
            let _ = s.send(Err("IDB put failed".to_string()));
        }
    });

    req.set_onsuccess(Some(on_ok.as_ref().unchecked_ref()));
    req.set_onerror(Some(on_err.as_ref().unchecked_ref()));
    let res = rx.await_result().await;
    req.set_onsuccess(None);
    req.set_onerror(None);
    db.close();
    res
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn idb_put_bytes(_store_name: &str, _key: &str, _bytes: &[u8]) -> Result<(), String> {
    Ok(())
}

/// Loads raw bytes for `key` from IndexedDB `store_name`.
#[cfg(target_arch = "wasm32")]
pub async fn idb_get_bytes(store_name: &str, key: &str) -> Result<Option<Vec<u8>>, String> {
    use futures_channel_oneshot::Receiver;
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast as _;

    let db = open_idb().await?;
    let tx = db
        .transaction_with_str_and_mode(store_name, web_sys::IdbTransactionMode::Readonly)
        .map_err(|e| format!("IDB transaction error: {e:?}"))?;
    let store = tx
        .object_store(store_name)
        .map_err(|e| format!("IDB object_store error: {e:?}"))?;
    let req = store
        .get(&wasm_bindgen::JsValue::from_str(key))
        .map_err(|e| format!("IDB get error: {e:?}"))?;

    let (sender, rx) = Receiver::new();
    let s_ok = std::rc::Rc::new(std::cell::RefCell::new(Some(sender)));
    let s_err = s_ok.clone();

    let req_ok = req.clone();
    let on_ok = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
        if let Some(s) = s_ok.borrow_mut().take() {
            let val = req_ok.result().unwrap_or(wasm_bindgen::JsValue::UNDEFINED);
            if val.is_undefined() || val.is_null() {
                let _ = s.send(Ok(None));
            } else if let Ok(arr) = val.dyn_into::<js_sys::Uint8Array>() {
                let _ = s.send(Ok(Some(arr.to_vec())));
            } else {
                let _ = s.send(Ok(None));
            }
        }
    });
    let on_err = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
        if let Some(s) = s_err.borrow_mut().take() {
            let _ = s.send(Err("IDB get failed".to_string()));
        }
    });

    req.set_onsuccess(Some(on_ok.as_ref().unchecked_ref()));
    req.set_onerror(Some(on_err.as_ref().unchecked_ref()));
    let res = rx.await_result().await;
    req.set_onsuccess(None);
    req.set_onerror(None);
    db.close();
    res
}

#[cfg(not(target_arch = "wasm32"))]
pub async fn idb_get_bytes(_store_name: &str, _key: &str) -> Result<Option<Vec<u8>>, String> {
    Ok(None)
}

/// Saves the current `.GMSU` project bytes and filename to IndexedDB autosave.
pub async fn save_autosave(filename: &str, gmsu_bytes: &[u8]) -> Result<(), String> {
    let rec = AutosaveRecord {
        filename: filename.to_string(),
        gmsu_bytes: gmsu_bytes.to_vec(),
    };
    let encoded = serde_json::to_vec(&rec).map_err(|e| format!("Autosave encode error: {e}"))?;
    idb_put_bytes(IDB_STORE_AUTOSAVE, AUTOSAVE_KEY, &encoded).await
}

/// Loads the last autosaved `.GMSU` project from IndexedDB, if any.
pub async fn load_autosave() -> Result<Option<AutosaveRecord>, String> {
    let Some(bytes) = idb_get_bytes(IDB_STORE_AUTOSAVE, AUTOSAVE_KEY).await? else {
        return Ok(None);
    };
    let rec: AutosaveRecord =
        serde_json::from_slice(&bytes).map_err(|e| format!("Autosave decode error: {e}"))?;
    Ok(Some(rec))
}
