//! Browser (`wasm32`) persistence, file picker/download, and IndexedDB helpers.

use gloo_storage::{LocalStorage, Storage as _};
use gms_core_public::settings::AppSettings;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast as _;

use super::{AUTOSAVE_KEY, IDB_STORE_AUTOSAVE};
use crate::import_presets::CustomImportPresetStore;

pub const SETTINGS_STORAGE_KEY: &str = "gms_studio.settings.v1";
pub const API_URL_STORAGE_KEY: &str = "gms_studio.api_url.v1";
pub const CUSTOM_IMPORT_PRESETS_STORAGE_KEY: &str = "gms_studio.import_presets.v1";
pub const TUTORIAL_SEEN_STORAGE_KEY: &str = "gms_studio.tutorial_seen.v1";
pub const IDB_NAME: &str = "gms_studio_db";
pub const IDB_VERSION: u32 = 1;
pub const IDB_STORE_SAMPLES: &str = "notes_cache";
pub const NOTES_ZIP_RAW_KEY: &str = "notes_zip_raw_v2";
pub const NOTES_ZIP_SHA_KEY: &str = "notes_zip_sha_v2";

/// Loads `AppSettings` from `localStorage` (`gms_studio.settings.v1`), falling back to defaults.
/// Supports both `gloo_storage` JSON-quoted strings and raw JSON objects.
pub fn load_settings() -> AppSettings {
    match LocalStorage::get::<serde_json::Value>(SETTINGS_STORAGE_KEY) {
        Ok(serde_json::Value::String(raw)) => {
            let mut s = AppSettings::from_json_str_lenient(&raw);
            s.validate();
            s
        }
        Ok(val @ serde_json::Value::Object(_)) => {
            let mut s = AppSettings::from_json_str_lenient(&val.to_string());
            s.validate();
            s
        }
        _ => AppSettings::default(),
    }
}

/// Persists `AppSettings` to `localStorage` (`gms_studio.settings.v1`).
pub fn save_settings(settings: &AppSettings) -> Result<(), String> {
    let json = settings
        .to_json_string_pretty()
        .map_err(|e| format!("Failed to serialize settings: {e}"))?;
    LocalStorage::set(SETTINGS_STORAGE_KEY, json)
        .map_err(|e| format!("Failed to save settings to localStorage: {e}"))
}

/// Loads persisted `gms-server` base URL from `localStorage`.
pub fn load_api_base_url() -> String {
    LocalStorage::get::<String>(API_URL_STORAGE_KEY)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| crate::api::DEFAULT_API_BASE_URL.to_string())
}

/// Persists `gms-server` base URL to `localStorage`.
pub fn save_api_base_url(url: &str) -> Result<(), String> {
    LocalStorage::set(API_URL_STORAGE_KEY, url.trim().to_string())
        .map_err(|e| format!("Failed to save server URL to localStorage: {e}"))
}

/// Loads user-defined MIDI Import Studio presets & pinned default from `localStorage`.
pub fn load_custom_import_presets() -> CustomImportPresetStore {
    match LocalStorage::get::<String>(CUSTOM_IMPORT_PRESETS_STORAGE_KEY) {
        Ok(raw) => CustomImportPresetStore::from_json_str(&raw).unwrap_or_default(),
        Err(_) => CustomImportPresetStore::default(),
    }
}

/// Persists user-defined MIDI Import Studio presets & pinned default to `localStorage`.
pub fn save_custom_import_presets(store: &CustomImportPresetStore) -> Result<(), String> {
    let json = store.to_json_pretty()?;
    LocalStorage::set(CUSTOM_IMPORT_PRESETS_STORAGE_KEY, json)
        .map_err(|e| format!("Failed to save custom import presets to localStorage: {e}"))
}

/// Loads whether the Quickstart Tutorial has already been dismissed/completed.
pub fn load_tutorial_seen() -> bool {
    LocalStorage::get::<bool>(TUTORIAL_SEEN_STORAGE_KEY).unwrap_or(false)
}

/// Persists whether the Quickstart Tutorial has been dismissed/completed.
pub fn save_tutorial_seen(seen: bool) -> Result<(), String> {
    LocalStorage::set(TUTORIAL_SEEN_STORAGE_KEY, seen)
        .map_err(|e| format!("Failed to save tutorial state to localStorage: {e}"))
}

/// Triggers a browser file download using a temporary Blob URL and `<a download>`.
pub fn trigger_file_download(filename: &str, bytes: &[u8], mime_type: &str) -> Result<(), String> {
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
    wasm_bindgen_futures::spawn_local(async move {
        gloo_timers::future::TimeoutFuture::new(10_000).await;
        let _ = web_sys::Url::revoke_object_url(&url);
    });
    Ok(())
}

const FILE_PICKER_INPUT_ID: &str = "gmsu_file_picker_input";

type ActiveFilePickerState = (
    web_sys::HtmlInputElement,
    Closure<dyn FnMut(web_sys::Event)>,
    Closure<dyn FnMut(web_sys::Event)>,
);

thread_local! {
    static ACTIVE_FILE_PICKER: std::cell::RefCell<Option<ActiveFilePickerState>> =
        const { std::cell::RefCell::new(None) };
}

/// Opens an invisible `<input type="file">` picker and invokes `on_loaded(filename, res)`.
/// Enforces `max_bytes` against `blob.size()` before allocating any JS/WASM `ArrayBuffer`.
pub fn open_file_picker<F>(accept: &str, max_bytes: usize, on_loaded: F)
where
    F: FnOnce(String, Result<Vec<u8>, String>) + 'static,
{
    use std::cell::RefCell;
    use std::rc::Rc;

    let Some(window) = web_sys::window() else {
        return;
    };
    let Some(document) = window.document() else {
        return;
    };
    let Some(body) = document.body() else {
        return;
    };

    // Remove any previous picker node before appending a new one (prevents DOM/closure leaks on cancel).
    ACTIVE_FILE_PICKER.with(|slot| {
        if let Some((old_input, old_change, old_cancel)) = slot.borrow_mut().take() {
            let _ = old_input
                .remove_event_listener_with_callback("change", old_change.as_ref().unchecked_ref());
            let _ = old_input
                .remove_event_listener_with_callback("cancel", old_cancel.as_ref().unchecked_ref());
            old_input.remove();
        }
    });
    if let Some(existing) = document.get_element_by_id(FILE_PICKER_INPUT_ID) {
        existing.remove();
    }

    let Ok(el) = document.create_element("input") else {
        return;
    };
    let Ok(input) = el.dyn_into::<web_sys::HtmlInputElement>() else {
        return;
    };
    input.set_id(FILE_PICKER_INPUT_ID);
    input.set_type("file");
    input.set_accept(accept);
    let _ = input.set_attribute("style", "display:none");

    let cb_cell = Rc::new(RefCell::new(Some(on_loaded)));
    let cb_cell_cancel = cb_cell.clone();
    let input_change = input.clone();
    let input_cancel = input.clone();

    let on_change = Closure::<dyn FnMut(web_sys::Event)>::new(move |_ev: web_sys::Event| {
        if let Some(files) = input_change.files() {
            if let Some(file) = files.get(0) {
                let fname = file.name();
                let blob: web_sys::Blob = file.into();
                let cb_opt = cb_cell.borrow_mut().take();
                if let Err(err) = super::validate_picker_blob_size(&fname, blob.size(), max_bytes) {
                    if let Some(cb) = cb_opt {
                        cb(fname, Err(err));
                    }
                    input_change.remove();
                    return;
                }
                let promise = blob.array_buffer();
                wasm_bindgen_futures::spawn_local(async move {
                    let res = match wasm_bindgen_futures::JsFuture::from(promise).await {
                        Ok(ab) => {
                            let arr = js_sys::Uint8Array::new(&ab);
                            Ok(arr.to_vec())
                        }
                        Err(err) => Err(format!("Failed to read {fname}: {err:?}")),
                    };
                    if let Some(cb) = cb_opt {
                        cb(fname, res);
                    }
                });
            }
        }
        input_change.remove();
    });

    let on_cancel = Closure::<dyn FnMut(web_sys::Event)>::new(move |_ev: web_sys::Event| {
        let _ = cb_cell_cancel.borrow_mut().take();
        input_cancel.remove();
    });

    let _ = input.add_event_listener_with_callback("change", on_change.as_ref().unchecked_ref());
    let _ = input.add_event_listener_with_callback("cancel", on_cancel.as_ref().unchecked_ref());
    let _ = body.append_child(&input);
    ACTIVE_FILE_PICKER.with(|slot| {
        *slot.borrow_mut() = Some((input.clone(), on_change, on_cancel));
    });
    input.click();
}

struct OpenCallbacksGuard {
    req: web_sys::IdbOpenDbRequest,
}

impl Drop for OpenCallbacksGuard {
    fn drop(&mut self) {
        self.req.set_onupgradeneeded(None);
        self.req.set_onsuccess(None);
        self.req.set_onerror(None);
        self.req.set_onblocked(None);
    }
}

async fn open_idb() -> Result<web_sys::IdbDatabase, String> {
    use futures_channel_oneshot::Receiver;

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

    let (tx, rx) = Receiver::new();
    let tx_ok = std::rc::Rc::new(std::cell::RefCell::new(Some(tx)));
    let tx_err = tx_ok.clone();
    let tx_blk = tx_ok.clone();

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

    let on_blocked = Closure::<dyn FnMut(web_sys::Event)>::new(move |_ev: web_sys::Event| {
        if let Some(sender) = tx_blk.borrow_mut().take() {
            let _ = sender.send(Err("IndexedDB open blocked by another tab".to_string()));
        }
    });

    // Declare guard after closures so Drop detaches callbacks from req before closures drop.
    let guard = OpenCallbacksGuard { req };
    guard
        .req
        .set_onupgradeneeded(Some(on_upgrade.as_ref().unchecked_ref()));
    guard
        .req
        .set_onsuccess(Some(on_success.as_ref().unchecked_ref()));
    guard
        .req
        .set_onerror(Some(on_error.as_ref().unchecked_ref()));
    guard
        .req
        .set_onblocked(Some(on_blocked.as_ref().unchecked_ref()));

    let result = rx.await_result().await;
    drop(guard);
    drop(on_upgrade);
    drop(on_success);
    drop(on_error);
    drop(on_blocked);
    result
}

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

struct CachedIdbHandle {
    db: web_sys::IdbDatabase,
    _on_close: Closure<dyn FnMut(web_sys::Event)>,
    _on_versionchange: Closure<dyn FnMut(web_sys::Event)>,
}

thread_local! {
    static CACHED_IDB: std::cell::RefCell<Option<CachedIdbHandle>> =
        const { std::cell::RefCell::new(None) };
}

fn clear_cached_idb() {
    let old = CACHED_IDB.with(|slot| slot.borrow_mut().take());
    if let Some(old) = old {
        old.db.set_onclose(None);
        old.db.set_onversionchange(None);
        old.db.close();
    }
}

async fn get_or_open_idb() -> Result<web_sys::IdbDatabase, String> {
    if let Some(db) = CACHED_IDB.with(|slot| slot.borrow().as_ref().map(|h| h.db.clone())) {
        return Ok(db);
    }
    let db = open_idb().await?;

    // If a concurrent open already populated CACHED_IDB while we awaited, close this
    // duplicate handle (which has no closures attached) and return the live cached DB.
    if let Some(existing) = CACHED_IDB.with(|slot| slot.borrow().as_ref().map(|h| h.db.clone())) {
        db.close();
        return Ok(existing);
    }

    let on_close = Closure::<dyn FnMut(web_sys::Event)>::new(|_ev: web_sys::Event| {
        clear_cached_idb();
    });
    let db_for_vc = db.clone();
    let on_versionchange = Closure::<dyn FnMut(web_sys::Event)>::new(move |_ev: web_sys::Event| {
        clear_cached_idb();
        db_for_vc.close();
    });
    db.set_onclose(Some(on_close.as_ref().unchecked_ref()));
    db.set_onversionchange(Some(on_versionchange.as_ref().unchecked_ref()));

    clear_cached_idb();
    CACHED_IDB.with(|slot| {
        *slot.borrow_mut() = Some(CachedIdbHandle {
            db: db.clone(),
            _on_close: on_close,
            _on_versionchange: on_versionchange,
        });
    });
    Ok(db)
}

async fn open_transaction(
    store_name: &str,
    mode: web_sys::IdbTransactionMode,
) -> Result<web_sys::IdbTransaction, String> {
    let db = get_or_open_idb().await?;
    match db.transaction_with_str_and_mode(store_name, mode) {
        Ok(tx) => Ok(tx),
        Err(_) => {
            clear_cached_idb();
            let fresh_db = get_or_open_idb().await?;
            fresh_db
                .transaction_with_str_and_mode(store_name, mode)
                .map_err(|e| format!("IDB transaction error: {e:?}"))
        }
    }
}

fn slices_to_uint8_array(slices: &[&[u8]]) -> Result<js_sys::Uint8Array, String> {
    let total_len: usize = slices.iter().map(|s| s.len()).sum();
    let total_u32 =
        u32::try_from(total_len).map_err(|_| "IDB payload exceeds 4 GiB limit".to_string())?;
    let arr = js_sys::Uint8Array::new_with_length(total_u32);
    let mut offset = 0u32;
    for &slice in slices {
        if slice.is_empty() {
            continue;
        }
        let end = offset + slice.len() as u32;
        arr.subarray(offset, end).copy_from(slice);
        offset = end;
    }
    Ok(arr)
}

struct PutCallbacksGuard {
    tx: web_sys::IdbTransaction,
    reqs: Vec<web_sys::IdbRequest>,
}

impl Drop for PutCallbacksGuard {
    fn drop(&mut self) {
        for req in &self.reqs {
            req.set_onerror(None);
        }
        self.tx.set_oncomplete(None);
        self.tx.set_onabort(None);
        self.tx.set_onerror(None);
    }
}

async fn idb_put_entries_inner(
    store_name: &str,
    entries: &[(&str, &[&[u8]])],
) -> Result<(), String> {
    let _ = AUTOSAVE_KEY;
    if entries.is_empty() {
        return Ok(());
    }
    use futures_channel_oneshot::Receiver;

    // Materialize all Uint8Array values before opening/binding the IDB transaction so
    // errors never leave callbacks attached and the transaction cannot auto-commit early.
    let mut prepared: Vec<(&str, js_sys::Uint8Array)> = Vec::with_capacity(entries.len());
    for &(key, slices) in entries {
        let val = if slices.len() == 1 {
            js_sys::Uint8Array::from(slices[0])
        } else {
            slices_to_uint8_array(slices)?
        };
        prepared.push((key, val));
    }

    let tx = open_transaction(store_name, web_sys::IdbTransactionMode::Readwrite).await?;
    let store = tx
        .object_store(store_name)
        .map_err(|e| format!("IDB object_store error: {e:?}"))?;

    let (sender, rx) = Receiver::new();
    let s_complete = std::rc::Rc::new(std::cell::RefCell::new(Some(sender)));
    let s_req_err = s_complete.clone();
    let s_tx_abort = s_complete.clone();
    let s_tx_err = s_complete.clone();

    let on_tx_complete = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
        if let Some(s) = s_complete.borrow_mut().take() {
            let _ = s.send(Ok(()));
        }
    });
    let on_req_err = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
        if let Some(s) = s_req_err.borrow_mut().take() {
            let _ = s.send(Err("IDB put failed".to_string()));
        }
    });
    let on_tx_abort = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
        if let Some(s) = s_tx_abort.borrow_mut().take() {
            let _ = s.send(Err(
                "IDB transaction aborted (possible storage quota limit)".to_string(),
            ));
        }
    });
    let on_tx_err = Closure::<dyn FnMut(web_sys::Event)>::new(move |_| {
        if let Some(s) = s_tx_err.borrow_mut().take() {
            let _ = s.send(Err(
                "IDB transaction error (possible storage quota limit)".to_string()
            ));
        }
    });

    // Declare guard after closures so Drop detaches callbacks from tx/reqs before closures drop.
    let mut guard = PutCallbacksGuard {
        tx,
        reqs: Vec::with_capacity(prepared.len()),
    };
    guard
        .tx
        .set_oncomplete(Some(on_tx_complete.as_ref().unchecked_ref()));
    guard
        .tx
        .set_onabort(Some(on_tx_abort.as_ref().unchecked_ref()));
    guard
        .tx
        .set_onerror(Some(on_tx_err.as_ref().unchecked_ref()));

    for (key, val) in prepared {
        let req = store
            .put_with_key(&val.into(), &wasm_bindgen::JsValue::from_str(key))
            .map_err(|e| format!("IDB put error: {e:?}"))?;
        req.set_onerror(Some(on_req_err.as_ref().unchecked_ref()));
        guard.reqs.push(req);
    }

    let res = rx.await_result().await;
    drop(guard);
    drop(on_tx_complete);
    drop(on_req_err);
    drop(on_tx_abort);
    drop(on_tx_err);
    res
}

/// Stores raw bytes under `key` inside IndexedDB `store_name`.
pub async fn idb_put_bytes(store_name: &str, key: &str, bytes: &[u8]) -> Result<(), String> {
    idb_put_entries_inner(store_name, &[(key, &[bytes])]).await
}

/// Stores multiple `(key, bytes)` entries atomically in a single IndexedDB transaction.
pub async fn idb_put_batch(store_name: &str, entries: &[(&str, &[u8])]) -> Result<(), String> {
    let mut wrapped: Vec<(&str, [&[u8]; 1])> = Vec::with_capacity(entries.len());
    for &(k, v) in entries {
        wrapped.push((k, [v]));
    }
    let slice_entries: Vec<(&str, &[&[u8]])> =
        wrapped.iter().map(|(k, v)| (*k, v.as_slice())).collect();
    idb_put_entries_inner(store_name, &slice_entries).await
}

/// Stores concatenated byte slices under `key` inside a single `Uint8Array` without intermediate copies.
pub async fn idb_put_slices(store_name: &str, key: &str, slices: &[&[u8]]) -> Result<(), String> {
    idb_put_entries_inner(store_name, &[(key, slices)]).await
}

struct GetCallbacksGuard {
    req: web_sys::IdbRequest,
}

impl Drop for GetCallbacksGuard {
    fn drop(&mut self) {
        self.req.set_onsuccess(None);
        self.req.set_onerror(None);
    }
}

/// Loads raw bytes for `key` from IndexedDB `store_name`.
pub async fn idb_get_bytes(store_name: &str, key: &str) -> Result<Option<Vec<u8>>, String> {
    use futures_channel_oneshot::Receiver;

    let tx = open_transaction(store_name, web_sys::IdbTransactionMode::Readonly).await?;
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

    // Declare guard after closures so Drop detaches callbacks from req before closures drop.
    let guard = GetCallbacksGuard { req };
    guard
        .req
        .set_onsuccess(Some(on_ok.as_ref().unchecked_ref()));
    guard.req.set_onerror(Some(on_err.as_ref().unchecked_ref()));
    let res = rx.await_result().await;
    drop(guard);
    drop(on_ok);
    drop(on_err);
    res
}
