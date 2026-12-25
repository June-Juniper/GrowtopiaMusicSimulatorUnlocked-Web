//! GMSU Studio — 100%-Rust WASM SPA (`eframe`/`egui` + `egui-wgpu` + Web Audio).

mod api;
mod app;
mod dialogs;
mod import_presets;
mod legal;
mod midi_import;
mod storage;
mod ui_widgets;
mod web_audio;

use app::GmsWebStudioApp;

fn parse_gpu_preference(pref: &str) -> (wgpu::Backends, wgpu::PowerPreference) {
    let norm = pref.trim().to_ascii_lowercase();
    let backends = if norm.starts_with("webgpu") {
        wgpu::Backends::BROWSER_WEBGPU
    } else if norm.starts_with("webgl") {
        wgpu::Backends::GL
    } else {
        wgpu::Backends::all()
    };

    let power_preference = if norm.contains("high_performance") || norm.contains("high") {
        wgpu::PowerPreference::HighPerformance
    } else if norm.contains("low_power") || norm.contains("low") {
        wgpu::PowerPreference::LowPower
    } else {
        wgpu::PowerPreference::None
    };

    (backends, power_preference)
}

fn build_wgpu_options(pref: &str) -> egui_wgpu::WgpuConfiguration {
    let (backends, power_preference) = parse_gpu_preference(pref);
    let mut create_new = egui_wgpu::WgpuSetupCreateNew::default();
    create_new.instance_descriptor.backends = backends;
    create_new.power_preference = power_preference;
    // Clamp requested limits to the adapter's actual limits so WebGL2 adapters
    // (e.g. max_color_attachments=6 or MAX_TEXTURE_SIZE=4096) don't fail device creation.
    create_new.device_descriptor = std::sync::Arc::new(|adapter| {
        let adapter_limits = adapter.limits();
        let base_limits = if adapter.get_info().backend == wgpu::Backend::Gl {
            wgpu::Limits::downlevel_webgl2_defaults()
        } else {
            wgpu::Limits::default()
        };
        let mut required_limits = base_limits.using_resolution(adapter_limits.clone());
        required_limits.max_texture_dimension_2d =
            adapter_limits.max_texture_dimension_2d.min(8192);
        required_limits.max_color_attachments = required_limits
            .max_color_attachments
            .min(adapter_limits.max_color_attachments);
        required_limits.max_color_attachment_bytes_per_sample = required_limits
            .max_color_attachment_bytes_per_sample
            .min(adapter_limits.max_color_attachment_bytes_per_sample);
        required_limits.max_bind_groups = required_limits
            .max_bind_groups
            .min(adapter_limits.max_bind_groups);
        required_limits.max_uniform_buffer_binding_size = required_limits
            .max_uniform_buffer_binding_size
            .min(adapter_limits.max_uniform_buffer_binding_size);
        required_limits.max_storage_buffer_binding_size = required_limits
            .max_storage_buffer_binding_size
            .min(adapter_limits.max_storage_buffer_binding_size);
        required_limits.max_buffer_size = required_limits
            .max_buffer_size
            .min(adapter_limits.max_buffer_size);
        wgpu::DeviceDescriptor {
            label: Some("gmsu wgpu device"),
            required_features: wgpu::Features::default(),
            required_limits,
            memory_hints: wgpu::MemoryHints::default(),
        }
    });
    egui_wgpu::WgpuConfiguration {
        wgpu_setup: egui_wgpu::WgpuSetup::CreateNew(create_new),
        ..Default::default()
    }
}

#[cfg(target_arch = "wasm32")]
fn install_browser_shortcut_guards() {
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast as _;

    let Some(window) = web_sys::window() else {
        return;
    };

    // Prevent browser defaults on Tab, Space (when canvas focused), Ctrl+S/O/D/N/W
    let doc_for_kd = window.document();
    let on_keydown =
        Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(move |ev: web_sys::KeyboardEvent| {
            let key = ev.key();
            let ctrl = ev.ctrl_key() || ev.meta_key();
            let lower = key.to_ascii_lowercase();

            let is_ctrl_reserved = ctrl && matches!(lower.as_str(), "s" | "o" | "d" | "n" | "w");
            let is_tab = key == "Tab";
            let is_f1 = key == "F1";
            let is_space_on_canvas = key == " "
                && doc_for_kd
                    .as_ref()
                    .and_then(|d| d.active_element())
                    .map(|el| {
                        let tag = el.tag_name();
                        tag != "INPUT" && tag != "TEXTAREA"
                    })
                    .unwrap_or(true);

            if is_tab || is_f1 || is_ctrl_reserved || is_space_on_canvas {
                ev.prevent_default();
            }
        });
    let _ = window.add_event_listener_with_callback("keydown", on_keydown.as_ref().unchecked_ref());
    on_keydown.forget();

    // Prevent browser page zoom on Ctrl+Wheel (requires passive: false)
    let on_wheel = Closure::<dyn FnMut(web_sys::WheelEvent)>::new(|ev: web_sys::WheelEvent| {
        if ev.ctrl_key() || ev.meta_key() {
            ev.prevent_default();
        }
    });
    let opts = web_sys::AddEventListenerOptions::new();
    opts.set_passive(false);
    let _ = window.add_event_listener_with_callback_and_add_event_listener_options(
        "wheel",
        on_wheel.as_ref().unchecked_ref(),
        &opts,
    );
    on_wheel.forget();

    // Reset any stray viewport scroll offset after orientation changes or virtual keyboard dismissal on mobile.
    let win_for_reset = window.clone();
    let on_reset_scroll = Closure::<dyn FnMut(web_sys::Event)>::new(move |_ev: web_sys::Event| {
        win_for_reset.scroll_to_with_x_and_y(0.0, 0.0);
    });
    let _ = window.add_event_listener_with_callback(
        "orientationchange",
        on_reset_scroll.as_ref().unchecked_ref(),
    );
    let _ = window
        .add_event_listener_with_callback("focusout", on_reset_scroll.as_ref().unchecked_ref());
    on_reset_scroll.forget();
}

#[cfg(target_arch = "wasm32")]
fn set_status(doc: &web_sys::Document, msg: Option<&str>) {
    if let Some(status_el) = doc.get_element_by_id("gmsu_status") {
        match msg {
            Some(text) => status_el.set_text_content(Some(text)),
            None => status_el.remove(),
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn show_fatal_gpu_error(doc: &web_sys::Document, win: &web_sys::Window, msg: &str) {
    use wasm_bindgen::JsCast as _;

    let Some(status_el) = doc.get_element_by_id("gmsu_status") else {
        return;
    };
    status_el.set_class_name("gmsu_fatal");
    let _ = status_el.set_attribute("style", "pointer-events: auto;");
    status_el.set_text_content(None);

    if let Ok(msg_div) = doc.create_element("div") {
        msg_div.set_text_content(Some(msg));
        let _ = status_el.append_child(&msg_div);
    } else {
        status_el.set_text_content(Some(msg));
    }

    if let Ok(btn) = doc.create_element("button") {
        btn.set_id("gmsu_reset_gpu_btn");
        btn.set_text_content(Some("Reset GPU Settings & Reload"));
        let win_c = win.clone();
        let on_click = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::Event)>::new(
            move |_ev: web_sys::Event| {
                let mut s = storage::load_settings();
                s.gpu.preferred_gpu = "auto".to_string();
                let _ = storage::save_settings(&s);
                let _ = win_c.location().reload();
            },
        );
        let _ = btn.add_event_listener_with_callback("click", on_click.as_ref().unchecked_ref());
        on_click.forget();
        let _ = status_el.append_child(&btn);
    }
}

#[cfg(target_arch = "wasm32")]
fn replace_canvas_with_fresh(
    document: &web_sys::Document,
    old_canvas: &web_sys::HtmlCanvasElement,
) -> Option<web_sys::HtmlCanvasElement> {
    use wasm_bindgen::JsCast as _;

    let new_el = document.create_element("canvas").ok()?;
    let new_canvas = new_el.dyn_into::<web_sys::HtmlCanvasElement>().ok()?;
    new_canvas.set_id("gmsu_canvas");
    if old_canvas.replace_with_with_node_1(&new_canvas).is_err() {
        if let Some(root) = document.get_element_by_id("gmsu_root") {
            let _ = root.append_child(&new_canvas);
        } else if let Some(body) = document.body() {
            let _ = body.append_child(&new_canvas);
        }
    }
    Some(new_canvas)
}

#[cfg(target_arch = "wasm32")]
async fn start_with_webgl_fallback(
    document: &web_sys::Document,
    window: &web_sys::Window,
    canvas: web_sys::HtmlCanvasElement,
    mut settings: gms_core_public::settings::AppSettings,
    norm_pref: &str,
) {
    let fallback_pref = if norm_pref.contains("low") {
        "webgl:low_power"
    } else {
        "webgl:high_performance"
    };
    set_status(
        document,
        Some(&format!(
            "GPU backend ({}) failed to initialize; retrying with WebGL2 fallback...",
            settings.gpu.preferred_gpu
        )),
    );
    settings.gpu.preferred_gpu = fallback_pref.to_string();
    let _ = storage::save_settings(&settings);
    let Some(fresh_canvas) = replace_canvas_with_fresh(document, &canvas) else {
        show_fatal_gpu_error(
            document,
            window,
            "Failed to create fresh fallback <canvas> element for WebGL2.",
        );
        return;
    };
    let fallback_options = eframe::WebOptions {
        wgpu_options: build_wgpu_options(fallback_pref),
        ..Default::default()
    };
    let fallback_runner = eframe::WebRunner::new();
    match fallback_runner
        .start(
            fresh_canvas,
            fallback_options,
            Box::new(|cc| {
                let mut app = GmsWebStudioApp::new(cc);
                app.set_status("Preferred GPU backend failed; switched to WebGL2 fallback.");
                Ok(Box::new(app))
            }),
        )
        .await
    {
        Ok(()) => {
            set_status(document, None);
        }
        Err(fallback_err) => {
            web_sys::console::error_2(
                &"WebGL2 fallback WebRunner::start failed:".into(),
                &fallback_err,
            );
            let msg = format!(
                "Failed to start GMSU Studio renderer (tried {} and WebGL2 fallback):\n{:?}\n\nCheck browser DevTools console for details.",
                norm_pref, fallback_err
            );
            show_fatal_gpu_error(document, window, &msg);
        }
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {
    use wasm_bindgen::JsCast as _;

    install_browser_shortcut_guards();

    wasm_bindgen_futures::spawn_local(async {
        let Some(window) = web_sys::window() else {
            web_sys::console::error_1(&"No browser window".into());
            return;
        };
        let Some(document) = window.document() else {
            web_sys::console::error_1(&"No browser document".into());
            return;
        };
        let Some(el) = document.get_element_by_id("gmsu_canvas") else {
            web_sys::console::error_1(&"Canvas #gmsu_canvas not found".into());
            return;
        };
        let Ok(canvas) = el.dyn_into::<web_sys::HtmlCanvasElement>() else {
            web_sys::console::error_1(&"#gmsu_canvas is not an HtmlCanvasElement".into());
            return;
        };

        let settings = storage::load_settings();
        let norm_pref = settings.gpu.preferred_gpu.trim().to_ascii_lowercase();
        let web_options = eframe::WebOptions {
            wgpu_options: build_wgpu_options(&settings.gpu.preferred_gpu),
            ..Default::default()
        };
        let runner = eframe::WebRunner::new();
        match runner
            .start(
                canvas.clone(),
                web_options,
                Box::new(|cc| Ok(Box::new(GmsWebStudioApp::new(cc)))),
            )
            .await
        {
            Ok(()) => {
                set_status(&document, None);
            }
            Err(err) => {
                web_sys::console::error_2(&"eframe::WebRunner::start failed:".into(), &err);
                if !norm_pref.starts_with("webgl") {
                    start_with_webgl_fallback(&document, &window, canvas, settings, &norm_pref)
                        .await;
                    return;
                }
                let msg = format!(
                    "Failed to start GMSU Studio renderer (WebGPU/WebGL2):\n{:?}\n\nCheck browser DevTools console for details.",
                    err
                );
                show_fatal_gpu_error(&document, &window, &msg);
            }
        }
    });
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result<()> {
    let settings = storage::load_settings();
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1480.0, 920.0])
            .with_title("GMSU Studio — Compact 5.1"),
        wgpu_options: build_wgpu_options(&settings.gpu.preferred_gpu),
        ..Default::default()
    };
    eframe::run_native(
        "GMSU Studio — Compact 5.1",
        native_options,
        Box::new(|cc| Ok(Box::new(GmsWebStudioApp::new(cc)))),
    )
}
