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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    init_from_env(std::env::var("STOMPSTATION_DIAG").ok().as_deref());
    let builder = tauri::Builder::default();
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_dialog::init());
    #[cfg(desktop)]
    let builder = builder.plugin(tauri_plugin_updater::Builder::new().build());
    builder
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
            // Closing or quitting: stop polling and make sure the tuner is off.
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
            disconnect
        ])
        .run(tauri::generate_context!())
        .expect("error while running StompStation Control");
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod command_tests;
