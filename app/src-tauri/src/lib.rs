//! Tauri shell: owns the device session and exposes read-only commands to the UI.
//! All protocol logic lives in `stomp-core`; this file is glue.

mod bridge;
mod device;
mod diagnostics;
mod discovery;
mod export;
mod session;
mod tone3000;
mod tuner;
mod updater;

use device::*;
use diagnostics::*;
use discovery::*;
use export::*;
use session::*;
use tuner::*;

use serde::Serialize;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
#[cfg(not(target_os = "android"))]
use stomp_core::ble::BleTransport;
use stomp_core::net::TcpTransport;
use stomp_core::policy::{TUNER_ON, TUNER_REF};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use stomp_core::serial::SerialTransport;
use stomp_core::tuner::note_from_freq;
use stomp_core::{
    hardware_write_allowed, Client, MidiMessage, SimDevice, Transport, Tree, WriteKind,
};
use tauri::{AppHandle, Emitter, Manager, Runtime, State, WindowEvent};

#[cfg(desktop)]
#[derive(Default)]
struct ExitGate {
    started: AtomicBool,
    released: AtomicBool,
}

#[cfg(desktop)]
const EXIT_GRACE: Duration = Duration::from_secs(20);

#[cfg(desktop)]
fn begin_exit<R: Runtime>(app: &AppHandle<R>) {
    let gate = app.state::<ExitGate>();
    if gate.started.swap(true, Ordering::SeqCst) {
        return;
    }
    app.state::<TunerPoll>().0.fetch_add(1, Ordering::SeqCst);
    if let Err(e) = shutdown_in(&app.state::<AppState>()) {
        stomp_core::diag::log("conn", format!("shutdown scheduling failed: {e}"));
    }

    // Stop MIDI independently: native MIDI cleanup must not prevent the exit deadline.
    let midi = app.clone();
    let _ = std::thread::Builder::new()
        .name("stomp-midi-shutdown".into())
        .spawn(move || {
            let _ = bridge::stop_in(&midi.state::<bridge::BridgeState>());
        });

    let handle = app.clone();
    if let Err(e) = std::thread::Builder::new()
        .name("stomp-exit-watchdog".into())
        .spawn(move || {
            let deadline = Instant::now() + EXIT_GRACE;
            while !shutdown_complete(&handle.state::<AppState>()) {
                if Instant::now() >= deadline {
                    stomp_core::diag::log(
                        "conn",
                        "exit deadline reached; transport release unconfirmed",
                    );
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            handle
                .state::<ExitGate>()
                .released
                .store(true, Ordering::SeqCst);
            handle.exit(0);
        })
    {
        stomp_core::diag::log("conn", format!("exit watchdog unavailable: {e}"));
        gate.released.store(true, Ordering::SeqCst);
        app.exit(0);
    }
}

#[tauri::command]
async fn request_app_exit<R: Runtime>(app: AppHandle<R>) -> Result<(), String> {
    #[cfg(desktop)]
    begin_exit(&app);
    #[cfg(not(desktop))]
    app.exit(0);
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    init_from_env(std::env::var("STOMPSTATION_DIAG").ok().as_deref());
    let builder = tauri::Builder::default();
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_dialog::init());
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_updater::Builder::new().build());
    #[cfg(desktop)]
    let builder = builder.manage(ExitGate::default());
    let app = builder
        .manage(AppState::default())
        .manage(TunerPoll::default())
        .manage(bridge::BridgeState::default())
        .manage(tone3000::Tone3000State::default())
        .manage(updater::UpdateState::default())
        .on_page_load(|webview, payload| {
            // A (re)load throws away the page's tuner and bridge listeners: stop the poll thread and the MIDI
            // bridge they fed, so nothing keeps writing to the pedal with no screen to show it.
            if matches!(payload.event(), tauri::webview::PageLoadEvent::Started) {
                let app = webview.app_handle();
                app.state::<TunerPoll>().0.fetch_add(1, Ordering::SeqCst);
                let _ = bridge::stop_in(&app.state::<bridge::BridgeState>());
            }
        })
        .on_window_event(|window, event| {
            // The frontend owns the unsaved-edit decision on desktop. It invokes
            // request_app_exit only after approval. Destruction is a fallback if
            // no frontend handler was installed.
            #[cfg(desktop)]
            if matches!(event, WindowEvent::Destroyed) {
                let app = window.app_handle();
                begin_exit(app);
            }
            // Mobile teardown is best effort; the OS controls process lifetime.
            #[cfg(not(desktop))]
            if matches!(
                event,
                WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed
            ) {
                let app = window.app_handle();
                app.state::<TunerPoll>().0.fetch_add(1, Ordering::SeqCst);
                if let Err(e) = shutdown_in(&app.state::<AppState>()) {
                    stomp_core::diag::log("conn", format!("shutdown scheduling failed: {e}"));
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            connect,
            diagnostics_set,
            diagnostics_enabled,
            diagnostics_report,
            diagnostics_clear,
            scan,
            bluetooth_default,
            available_sources,
            save_export,
            refresh,
            recovery_status,
            recover_connection,
            refresh_paths,
            start_tuner,
            stop_tuner,
            write_value,
            write_values,
            join_wifi,
            wifi_state,
            set_editing,
            select_preset,
            select_model,
            set_chain,
            save_preset,
            move_preset,
            swap_presets,
            store_preset,
            delete_preset,
            upload_ir,
            assign_knob,
            assign_controller,
            bridge::bridge_ports,
            bridge::bridge_start,
            bridge::bridge_set_rules,
            bridge::bridge_stop,
            tone3000::tone3000_status,
            tone3000::tone3000_sign_in,
            tone3000::tone3000_cancel_sign_in,
            tone3000::tone3000_sign_out,
            tone3000::tone3000_tones,
            tone3000::tone3000_tone,
            tone3000::tone3000_download,
            tone3000::tone3000_library,
            tone3000::tone3000_library_delete,
            tone3000::tone3000_open_library,
            tone3000::tone3000_open_url,
            updater::update_check,
            updater::update_install,
            send_midi,
            disconnect,
            request_app_exit
        ])
        .build(tauri::generate_context!())
        .expect("error while building StompStation Control");
    app.run(|app, event| {
        #[cfg(desktop)]
        if let tauri::RunEvent::ExitRequested { api, code, .. } = event {
            // Preserve explicit nonzero exit codes and updater restarts.
            if code.is_none() && !app.state::<ExitGate>().released.load(Ordering::SeqCst) {
                api.prevent_exit();
                begin_exit(app);
            }
        }
        #[cfg(not(desktop))]
        let _ = (app, event);
    });
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod command_tests;
