//! Tests for the session and the commands, driven through the plain `*_in` functions.

#[test]
fn export_names_are_safe_and_never_overwrite() {
    assert_eq!(
        export_file_name("Brit Lead - HP42.stomppreset.json").unwrap(),
        "Brit Lead - HP42.stomppreset.json"
    );
    assert_eq!(
        export_file_name("../../etc/passwd").unwrap(),
        "_.._etc_passwd"
    );
    assert_eq!(export_file_name("..hidden").unwrap(), "hidden");
    assert_eq!(export_file_name("a\u{0}b").unwrap(), "a_b");
    assert!(export_file_name("   ").is_none());
    assert!(export_file_name("...").is_none());
    assert_eq!(export_file_name(&"x".repeat(500)).unwrap().len(), 120);

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let a = create_unique(dir, "p.json", b"one").unwrap();
    let b = create_unique(dir, "p.json", b"two").unwrap();
    assert_ne!(a, b);
    assert_eq!(b.file_name().unwrap().to_str().unwrap(), "p (2).json");
    assert_eq!(std::fs::read(&a).unwrap(), b"one");
}

#[test]
fn bluetooth_is_scanned_on_open_only_in_release_builds() {
    assert!(bluetooth_default_for(None, true, false));
    assert!(!bluetooth_default_for(None, false, false)); // debug
    assert!(!bluetooth_default_for(None, true, true)); // android
    assert!(!bluetooth_default_for(Some("0"), true, false));
    assert!(bluetooth_default_for(Some("1"), false, false));
    assert!(bluetooth_default_for(Some("other"), true, false));
}

use super::*;
use serde_json::json;
use std::sync::Arc;

fn session() -> Session {
    let mut client: Client<Boxed> =
        Client::new(Box::new(SimDevice::from_browse(SIM_TREE).unwrap()));
    let tree = client.browse("root").unwrap();
    Session {
        client,
        tree,
        source: "sim".into(),
        editing: true,
        broken: false,
    }
}

#[test]
fn not_connected_is_rejected() {
    assert_eq!(
        write_in(None, "root\\app\\gate\\on_off", &json!("ON")).unwrap_err(),
        "not connected"
    );
}

#[test]
fn accepted_write_updates_session_tree_and_returns_device_value() {
    let mut s = session();
    let r = write_in(Some(&mut s), "root\\app\\gate\\on_off", &json!("ON")).unwrap();
    assert_eq!(
        (r.path.as_str(), r.value),
        ("root\\app\\gate\\on_off", json!("ON"))
    );
    assert_eq!(
        s.tree.get("root\\app\\gate\\on_off").unwrap().value,
        json!("ON")
    );
    assert_eq!(
        s.client.read_value("root\\app\\gate\\on_off").unwrap(),
        json!("ON")
    );
}

#[test]
fn rejections() {
    let mut s = session();
    for (p, v) in [
        ("root\\app\\gate\\threshold", json!(1e9)),
        ("root\\app\\gate\\on_off", json!("MAYBE")),
        ("root\\sys\\_name", json!("x")),
        ("root\\presets", json!([])),
        ("root\\app\\router", json!([])),
        ("root\\app\\preset", json!("x")),
        ("root\\nope", json!(1)),
    ] {
        assert!(write_in(Some(&mut s), p, &v).is_err(), "{p}");
    }
}

#[test]
fn writes_are_refused_while_editing_is_off() {
    let mut s = session();
    s.editing = false;
    assert_eq!(
        write_in(Some(&mut s), "root\\app\\gate\\on_off", &json!("ON")).unwrap_err(),
        "editing is not enabled"
    );
    // switching preset is not an edit, so it works while the lock is on
    assert!(select_preset_in(Some(&mut s), "Ambient Clean - CR").is_ok());
    let chain = s.tree.get("root\\app\\router").unwrap().value.clone();
    assert!(set_chain_in(Some(&mut s), &chain).is_err());
    assert!(save_preset_in(Some(&mut s)).is_err());
    assert!(move_preset_in(Some(&mut s), 0, 1).is_err());
    assert!(store_preset_in(Some(&mut s), "X", None).is_err());
    assert!(delete_preset_in(Some(&mut s), 0).is_err());
    assert!(upload_ir_in(Some(&mut s), 40, "Locked", &click_wav()).is_err());
    assert!(assign_knob_in(Some(&mut s), "root\\app\\output\\pst\\ctl1", "").is_err());
    assert!(send_midi_in(Some(&mut s), "pc", 1, 1, 0).is_err());
    // controller assignment is allowed on a pedal (confirmed over USB 2026-12-06) but still validated
    let ctl = "root\\app\\output\\pst\\ctl1";
    assert!(assign_controller_in(Some(&mut s), ctl, 1, 40, "root\\sys\\key", 0.0, 100.0).is_err());
    assert!(assign_controller_in(
        Some(&mut s),
        "root\\settings\\misc\\ctl4",
        1,
        40,
        "root\\app\\reverb\\mix",
        0.0,
        100.0
    )
    .is_err()); // never set up
    assert!(swap_presets_in(Some(&mut s), 0, 1).is_err());
}

#[test]
fn preset_and_chain_commands_work_in_the_simulator() {
    let mut s = session();
    let ch = select_preset_in(Some(&mut s), "Arena Rock Stereo - CR").unwrap();
    assert!(ch.iter().any(|c| c.path == "root\\app\\router"));
    assert!(select_preset_in(Some(&mut s), "Nope").is_err());
    let moved = stomp_core::Chain::from_tree(&s.tree)
        .unwrap()
        .moved(8, 4)
        .unwrap();
    let ch = set_chain_in(Some(&mut s), &moved.to_value()).unwrap();
    assert_eq!(ch[0].value, moved.to_value());
    assert!(save_preset_in(Some(&mut s)).is_ok());
    assert!(move_preset_in(Some(&mut s), 0, 1).is_ok());
    let ch = store_preset_in(Some(&mut s), "Mine", None).unwrap();
    assert!(ch.iter().any(|c| c.path == "root\\presets"));
    assert!(store_preset_in(Some(&mut s), "Mine", None).is_err());
    assert!(store_preset_in(Some(&mut s), "Other", Some(0)).is_err());
    assert!(store_preset_in(Some(&mut s), "Far", Some(50)).is_ok());
    let ch = delete_preset_in(Some(&mut s), 50).unwrap();
    assert!(ch.iter().any(|c| c.path == "root\\presets"));
    assert!(delete_preset_in(Some(&mut s), 50).is_err());
    assert!(swap_presets_in(Some(&mut s), 0, 1).is_ok());
    assert!(swap_presets_in(Some(&mut s), 0, 9999).is_err());
    let r = send_midi_in(Some(&mut s), "pc", 1, 1, 0).unwrap();
    assert!(r.note.starts_with("switched"));
    assert!(send_midi_in(Some(&mut s), "cc", 1, 9, 127).is_ok());
    let ctl = "root\\app\\output\\pst\\ctl1";
    let ch = assign_controller_in(
        Some(&mut s),
        ctl,
        1,
        40,
        "root\\app\\reverb\\mix",
        0.0,
        100.0,
    )
    .unwrap();
    assert!(ch.iter().any(|c| c.path.ends_with("ctl1\\lnk1\\lnk")));
    assert!(assign_controller_in(Some(&mut s), ctl, 1, 40, "root\\sys\\key", 0.0, 100.0).is_err());
    assert!(send_midi_in(Some(&mut s), "xx", 1, 9, 127).is_err());
    assert!(send_midi_in(Some(&mut s), "cc", 0, 9, 127).is_err());
    let ctl = "root\\app\\output\\pst\\ctl1";
    assert!(assign_knob_in(Some(&mut s), ctl, "root\\app\\gate\\threshold").is_ok());
    assert!(assign_knob_in(Some(&mut s), ctl, "root\\sys\\key").is_err());
}

#[test]
fn a_new_preset_starts_blank_and_works_on_a_pedal_but_not_while_locked() {
    for src in ["sim", "usb", "ble", "wifi"] {
        let mut s = session();
        s.source = src.into();
        let ch = new_preset_in(Some(&mut s), "Blank One", Some(40)).unwrap();
        assert!(ch.iter().any(|c| c.path == "root\\presets"));
        let chain = stomp_core::chain::Chain::from_tree(&s.tree).unwrap();
        assert!(chain
            .slots
            .iter()
            .zip(&chain.fixed)
            .all(|(slot, fixed)| *fixed || slot.is_empty()));
        assert_eq!(
            s.tree.get("root\\app\\preset").unwrap().value,
            json!("Blank One")
        );
        // a taken name or a slot that is not empty is refused before anything is blanked
        assert!(new_preset_in(Some(&mut s), "Blank One", None).is_err());
        assert!(new_preset_in(Some(&mut s), "Other", Some(0)).is_err());
        s.editing = false;
        assert!(new_preset_in(Some(&mut s), "Locked", None).is_err());
    }
}

/// A 48 kHz mono 32-bit float WAV of a decaying click, 3000 samples.
pub(crate) fn click_wav() -> Vec<u8> {
    let data: Vec<u8> = (0..3000)
        .flat_map(|i| (0.5 * (-(i as f32) / 300.0).exp()).to_le_bytes())
        .collect();
    let mut b = b"RIFF".to_vec();
    b.extend((36 + data.len() as u32).to_le_bytes());
    b.extend(b"WAVEfmt ");
    for v in [
        16u32.to_le_bytes().to_vec(),
        3u16.to_le_bytes().to_vec(),
        1u16.to_le_bytes().to_vec(),
        48_000u32.to_le_bytes().to_vec(),
        192_000u32.to_le_bytes().to_vec(),
        4u16.to_le_bytes().to_vec(),
        32u16.to_le_bytes().to_vec(),
    ] {
        b.extend(v);
    }
    b.extend(b"data");
    b.extend((data.len() as u32).to_le_bytes());
    b.extend(data);
    b
}

#[test]
fn an_ir_can_be_uploaded_in_the_simulator_and_is_listed() {
    let mut s = session();
    let list = s.tree.get("root\\ir_list").unwrap().value.clone();
    let free = list
        .as_array()
        .unwrap()
        .iter()
        .position(|n| n == "")
        .unwrap();
    let ch = upload_ir_in(Some(&mut s), free, "Uploaded IR", &click_wav()).unwrap();
    assert!(ch.iter().any(|c| c.path == "root\\ir_list"));
    assert_eq!(
        s.tree.get("root\\ir_list").unwrap().value[free],
        "Uploaded IR"
    );
    // the slot is now taken, and an unusable file is refused with the reason
    assert!(upload_ir_in(Some(&mut s), free, "Again", &click_wav())
        .unwrap_err()
        .contains("already holds"));
    let e = upload_ir_in(Some(&mut s), free + 1, "Bad", b"nope").unwrap_err();
    assert!(e.contains("not a WAV"), "{e}");
    assert!(upload_ir_in(None, 0, "X", &[]).is_err());
}

#[test]
fn models_can_be_chosen_in_the_simulator_but_not_on_usb() {
    let mut s = session();
    let ch = select_model_in(Some(&mut s), "root\\app\\amp\\model", "CR - Cali").unwrap();
    assert_eq!(ch[0].value, json!("CR - Cali"));
    assert!(select_model_in(Some(&mut s), "root\\app\\amp\\model", "Nope").is_err());
    s.source = "usb".into();
    assert!(
        select_model_in(Some(&mut s), "root\\app\\amp\\model", "CR - Cali")
            .unwrap_err()
            .contains("simulator")
    );
    s.source = "sim".into();
    s.editing = false;
    assert!(select_model_in(Some(&mut s), "root\\app\\amp\\model", "CR - Cali").is_err());
}

#[test]
fn tuner_power_and_reference_work_on_usb_and_while_locked_but_nothing_else_does() {
    let mut s = session();
    s.source = "usb".into();
    s.editing = false; // the padlock is on
    assert_eq!(
        write_in(Some(&mut s), TUNER_ON, &json!("ON"))
            .unwrap()
            .value,
        json!("ON")
    );
    assert_eq!(
        write_in(Some(&mut s), TUNER_REF, &json!("438"))
            .unwrap()
            .value,
        json!("438")
    );
    // every other write is still refused while locked, and read-only tuner values never go out
    assert!(write_in(Some(&mut s), "root\\app\\gate\\threshold", &json!(-40.0)).is_err());
    assert!(write_in(
        Some(&mut s),
        "root\\settings\\tuner\\tuner\\lvl",
        &json!(-3.0)
    )
    .is_err());
    s.editing = true;
    assert!(write_in(
        Some(&mut s),
        "root\\settings\\tuner\\tuner\\_freq",
        &json!(5.0)
    )
    .is_err());
    assert!(write_in(Some(&mut s), TUNER_REF, &json!("439")).is_err());
    assert!(write_in(Some(&mut s), TUNER_REF, &json!(438)).is_err());
}

#[test]
fn closing_or_losing_the_session_writes_off_if_the_tuner_is_on() {
    let mut s = session();
    write_in(Some(&mut s), TUNER_ON, &json!("ON")).unwrap();
    tuner_off_in(Some(&mut s));
    assert_eq!(s.tree.get(TUNER_ON).unwrap().value, json!("OFF"));
    // already off: nothing happens; no session: nothing happens
    tuner_off_in(Some(&mut s));
    tuner_off_in(None);
}

#[test]
fn tuner_sample_gives_note_and_cents_and_the_poll_is_fast_enough() {
    let mut s = session();
    write_in(Some(&mut s), TUNER_REF, &json!("440")).unwrap();
    let first = tuner_sample_in(Some(&mut s)).unwrap();
    assert_eq!(first.note, None); // no signal in the fixture
    let n = 500;
    let t0 = Instant::now();
    for _ in 0..n {
        tuner_sample_in(Some(&mut s)).unwrap();
    }
    let hz = n as f64 / t0.elapsed().as_secs_f64();
    eprintln!("simulator tuner poll: {hz:.0} reads/s");
    assert!(hz > 100.0, "simulator poll too slow: {hz}");
}

#[test]
fn reordering_presets_is_allowed_on_hardware_including_into_an_empty_slot() {
    let mut s = session();
    s.source = "usb".into();
    assert!(move_preset_in(Some(&mut s), 0, 1).is_ok());
    assert!(swap_presets_in(Some(&mut s), 0, 1).is_ok());
    let empty = stomp_core::client::preset_names(&s.tree)
        .iter()
        .position(String::is_empty)
        .unwrap();
    assert!(move_preset_in(Some(&mut s), 0, empty).is_ok());
    assert!(swap_presets_in(Some(&mut s), empty, 0).is_ok());
    // preset select stays available
    assert!(select_preset_in(Some(&mut s), "Arena Rock Stereo - CR").is_ok());
}

#[test]
fn save_as_into_any_empty_slot_is_allowed_on_a_pedal() {
    for src in ["usb", "ble", "wifi"] {
        let mut s = session();
        s.source = src.into();
        let first = s
            .tree
            .get("root\\presets")
            .and_then(|n| n.value.as_array())
            .and_then(|a| a.iter().position(|v| v.as_str() == Some("")))
            .unwrap();
        // naming the first empty slot is the same as not naming one
        assert!(store_preset_in(Some(&mut s), "Mine", Some(first)).is_ok());
        assert!(store_preset_in(Some(&mut s), "Mine Too", None).is_ok());
        // a later empty slot works too (save as, then a swap; confirmed 2026-12-05)
        assert!(store_preset_in(Some(&mut s), "Far", Some(first + 5)).is_ok());
    }
}

#[test]
fn every_unproven_write_kind_is_refused_on_usb_and_ble_and_nothing_reaches_the_device() {
    for src in ["usb", "ble", "wifi"] {
        let mut s = session();
        s.source = src.into();
        let before = s.tree.get("root\\app\\router").unwrap().value.clone();
        // model select
        assert!(
            select_model_in(Some(&mut s), "root\\app\\amp\\model", "CR - Cali")
                .unwrap_err()
                .contains("simulator")
        );
        // uploading an IR, with the file and slot fine
        let ir_before = s.tree.get("root\\ir_list").unwrap().value.clone();
        let free = ir_before
            .as_array()
            .unwrap()
            .iter()
            .position(|n| n == "")
            .unwrap();
        // (IR upload was confirmed on a pedal over USB 2026-12-06, so it is allowed here; models are not built)
        assert!(upload_ir_in(Some(&mut s), free, "Allowed", &click_wav()).is_ok());
        assert_eq!(s.tree.get("root\\ir_list").unwrap().value[free], "Allowed");
        // sys and settings values (other than the tuner)
        for p in [
            "root\\sys\\key",
            "root\\sys\\wifi\\password",
            "root\\settings\\misc\\x",
            "root\\settings\\tuner\\tuner\\lvl",
        ] {
            assert!(write_in(Some(&mut s), p, &json!("x")).is_err(), "{p}");
        }
        assert_eq!(s.tree.get("root\\app\\router").unwrap().value, before);
        // the verified writes still work
        assert!(write_in(Some(&mut s), "root\\app\\gate\\on_off", &json!("ON")).is_ok());
        assert!(write_in(Some(&mut s), "root\\app\\output\\vol", &json!(40.0)).is_ok());
        assert!(write_in(Some(&mut s), TUNER_ON, &json!("ON")).is_ok());
    }
}

#[test]
fn refresh_paths_reads_only_a_few_app_parameters() {
    let mut s = session();
    let ok = refresh_paths_in(
        Some(&mut s),
        &[
            "root\\app\\amp\\low".to_string(),
            "root\\app\\amp\\gain".to_string(),
        ],
    );
    assert!(ok.is_ok());
    for bad in ["root\\sys\\key", "root\\settings\\misc", "root"] {
        assert!(
            refresh_paths_in(Some(&mut s), &[bad.to_string()]).is_err(),
            "{bad}"
        );
    }
    assert!(refresh_paths_in(Some(&mut s), &vec!["root\\app\\amp\\low".to_string(); 9]).is_err());
    assert!(refresh_paths_in(None, &[]).is_err());
}

#[test]
fn joining_wifi_is_allowed_everywhere_but_other_system_writes_still_are_not() {
    for src in ["sim", "usb", "ble", "wifi"] {
        let mut s = session();
        s.source = src.into();
        assert_eq!(
            join_wifi_in(Some(&mut s), "Home", "correct horse").unwrap(),
            "CONNECTED",
            "{src}"
        );
        assert!(join_wifi_in(Some(&mut s), "Home", "short").is_err());
        s.editing = false;
        assert_eq!(
            join_wifi_in(Some(&mut s), "Home", "correct horse").unwrap_err(),
            "editing is not enabled"
        );
        // the generic write path still cannot touch the system nodes
        s.editing = true;
        for p in [
            "root\\sys\\wifi\\ssid",
            "root\\sys\\wifi\\state",
            "root\\sys\\key",
        ] {
            assert!(
                write_in(Some(&mut s), p, &Value::from("x")).is_err(),
                "{src} {p}"
            );
        }
    }
    assert_eq!(join_wifi_in(None, "a", "b").unwrap_err(), "not connected");
}

#[test]
fn secrets_never_reach_the_snapshot() {
    let mut fixture = SIM_TREE.to_string();
    fixture.push_str("\r\nroot\\sys\\wifi\\password:{\"desc\":\"Password\",\"value\":\"hunter2-wifi\",\"type\":\"item\",\"item_type\":\"string\",\"def\":\"\"}");
    let tree = Tree::from_browse(&fixture).unwrap();
    let json = serde_json::to_string(&snapshot_nodes(&tree)).unwrap();
    assert!(!json.contains("hunter2-wifi"));
    assert!(!json.contains("0000000000000000000000000000"));
    assert!(!json.contains("sspro")); // licence
    let id = snapshot_nodes(&tree)
        .into_iter()
        .find(|n| n.path == "root\\sys\\_id")
        .unwrap();
    assert_eq!(id.meta["value"], json!("•••• 0000"));
    let ver = snapshot_nodes(&tree)
        .into_iter()
        .find(|n| n.path == "root\\sys\\_ver")
        .unwrap();
    assert_eq!(ver.meta["value"], json!("2.2.4"));
    assert_eq!(
        mask_tail("héllo wörld"),
        "•••• wörld".replace("wörld", "örld")
    );
}

#[test]
fn a_broken_link_is_not_written_to_on_cleanup() {
    let mut s = session();
    write_in(Some(&mut s), TUNER_ON, &json!("ON")).unwrap();
    s.broken = true;
    tuner_off_in(Some(&mut s));
    assert_eq!(s.tree.get(TUNER_ON).unwrap().value, json!("ON"));
}

/// Fails every request like a pulled cable.
struct Dead(stomp_core::Error);
impl Transport for Dead {
    fn request(&mut self, _lines: &[String]) -> stomp_core::Result<String> {
        Err(match self.0 {
            stomp_core::Error::Timeout => stomp_core::Error::Timeout,
            _ => stomp_core::Error::Protocol("boom".into()),
        })
    }
}

fn dead_session(e: stomp_core::Error) -> Session {
    let mut s = session();
    s.client = Client::new(Box::new(Dead(e)));
    s
}

#[test]
fn sessions_open_for_the_simulator_and_refuse_unknown_sources() {
    let (s, snap) = open_session("sim", None).unwrap();
    assert!(s.editing && !s.broken);
    assert_eq!(
        (snap.source.as_str(), snap.name.as_str()),
        ("sim", "StompStation PRO")
    );
    assert!(!snap.version.is_empty() && snap.nodes.len() > 100);
    assert_eq!(
        open_session("bogus", None).err().unwrap(),
        "unknown source: bogus"
    );
}

#[test]
fn wifi_sessions_use_the_typed_address() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        let (mut st, _) = listener.accept().unwrap();
        let mut dev = SimDevice::from_browse(SIM_TREE).unwrap();
        let (mut pending, mut buf) = (Vec::new(), [0u8; 4096]);
        loop {
            let Ok(k) = st.read(&mut buf) else { return };
            if k == 0 {
                return;
            }
            pending.extend_from_slice(&buf[..k]);
            while let Some(i) = pending.iter().position(|&b| b == 0) {
                let req: Vec<u8> = pending.drain(..=i).collect();
                let mut out = dev
                    .handle_frame(&String::from_utf8_lossy(&req[..i]))
                    .into_bytes();
                out.push(0);
                if st.write_all(&out).is_err() {
                    return;
                }
            }
        }
    });
    // surrounding whitespace is ignored
    let (s, snap) = open_session("wifi", Some(&format!("  {addr} "))).unwrap();
    assert_eq!(s.source, "wifi");
    assert_eq!(snap.name, "StompStation PRO");
    // a bad address is reported, not panicked on
    assert!(open_session("wifi", Some("127.0.0.1")).is_err());
}

#[test]
fn the_first_pedal_found_is_used() {
    assert!(first_pedal(vec![]).unwrap_err().contains("No pedal found"));
    let f = |a: &str| stomp_core::net::Found {
        name: "voidx".into(),
        address: a.into(),
    };
    assert_eq!(
        first_pedal(vec![f("1.1.1.1:1"), f("2.2.2.2:2")]).unwrap(),
        "1.1.1.1:1"
    );
    assert_eq!(
        wifi_address(Some(" 10.0.0.1:5555 ")).unwrap(),
        "10.0.0.1:5555"
    );
}

#[test]
fn refresh_needs_a_session_and_marks_a_dead_link() {
    assert_eq!(refresh_in(None).unwrap_err(), "not connected");
    assert!(refresh_in(Some(&mut session())).is_ok());
    let mut s = dead_session(stomp_core::Error::Timeout);
    assert!(refresh_in(Some(&mut s)).is_err());
    assert!(s.broken);
    // a broken link is not written to on cleanup, and the tuner poll reports it
    let mut s = dead_session(stomp_core::Error::Timeout);
    assert!(tuner_sample_in(Some(&mut s)).is_err());
    assert!(s.broken);
    assert_eq!(tuner_sample_in(None).unwrap_err(), "not connected");
}

#[test]
fn uncertain_replies_and_link_failures_mark_the_link_broken() {
    let mut s = session();
    assert!(note_link(&mut s, stomp_core::Error::Rejected("locked".into())).contains("locked"));
    assert!(!s.broken);
    note_link(&mut s, stomp_core::Error::NotFound("path".into()));
    assert!(!s.broken);
    assert!(note_link(&mut s, stomp_core::Error::Protocol("x".into())).contains("x"));
    assert!(s.broken);
    let mut s = session();
    note_link(&mut s, stomp_core::Error::Timeout);
    assert!(s.broken);
    let mut s = session();
    note_link(&mut s, std::io::Error::other("gone").into());
    assert!(s.broken);
    // the commands that go through note_link report a failing device
    let mut s = dead_session(stomp_core::Error::Timeout);
    assert!(refresh_paths_in(Some(&mut s), &["root\\app\\gate".to_string()]).is_err());
    assert!(s.broken);
    let mut s = dead_session(stomp_core::Error::Protocol("x".into()));
    assert!(select_preset_in(Some(&mut s), "Arena Rock Stereo - CR").is_err());
    let chain = s.tree.get("root\\app\\router").unwrap().value.clone();
    assert!(set_chain_in(Some(&mut s), &chain).is_err());
    assert!(save_preset_in(Some(&mut s)).is_err());
    assert!(move_preset_in(Some(&mut s), 0, 1).is_err());
    assert!(select_model_in(Some(&mut s), "root\\app\\amp\\model", "CR - Cali").is_err());
    assert!(write_in(Some(&mut s), "root\\app\\gate\\on_off", &json!("ON")).is_err());
}

#[test]
fn editing_lock_and_session_helpers() {
    assert!(editable(None).is_err());
    let mut s = session();
    assert!(editable(Some(&mut s)).is_ok());
    s.editing = false;
    assert_eq!(
        editable(Some(&mut s)).err().unwrap(),
        "editing is not enabled"
    );
    assert_eq!(mask_tail(""), "");
    assert_eq!(mask_tail("ab"), "•••• ab");
    assert!(is_secret("ROOT\\SYS\\Wifi\\ssid"));
    assert!(!is_secret("root\\sys\\_name"));
    close_session(None);
    close_session(Some(session()));
    assert_eq!(err("x"), "x");
}

fn state_with_session() -> AppState {
    AppState::from_session(Some(session()))
}

#[test]
fn connect_disconnect_and_editing_work_on_the_shared_state() {
    let (state, poll) = (AppState::default(), TunerPoll::default());
    let snap = connect_in(&state, &poll, "sim", None).unwrap();
    assert_eq!(snap.source, "sim");
    assert!(!snap.nodes.is_empty());
    assert_eq!(poll.0.load(Ordering::SeqCst), 1);
    // connecting again replaces the session
    connect_in(&state, &poll, "sim", None).unwrap();
    assert_eq!(poll.0.load(Ordering::SeqCst), 2);
    with_state(&state, |s| set_editing_in(s, false)).unwrap();
    assert!(!state.0.lock().unwrap().as_ref().unwrap().editing);
    assert!(with_state(&state, wifi_state_in).is_ok());
    disconnect_in(&state).unwrap();
    assert!(state.0.lock().unwrap().is_none());
    assert_eq!(
        with_state(&state, wifi_state_in).unwrap_err(),
        "not connected"
    );
    assert!(with_state(&state, |s| set_editing_in(s, true)).is_ok());
    assert!(connect_in(&state, &poll, "nonsense", None).is_err());
}

#[test]
fn a_poisoned_session_lock_is_reported_not_propagated() {
    let state = Arc::new(AppState::default());
    let s2 = state.clone();
    let _ = std::thread::spawn(move || {
        let _g = s2.0.lock().unwrap();
        panic!("poison");
    })
    .join();
    assert!(with_state(&state, |_| Ok(())).is_err());
    assert!(disconnect_in(&state).is_err());
    assert!(connect_in(&state, &TunerPoll::default(), "sim", None).is_err());
    let mut events = Vec::new();
    tuner_poll_loop(&state, &TunerPoll::default(), 0, |e| events.push(e));
    assert!(matches!(events.as_slice(), [TunerEvent::Error(m)] if m.contains("unavailable")));
}

#[test]
fn only_one_connect_runs_at_a_time_and_the_flag_is_always_cleared() {
    let flag = AtomicBool::new(false);
    let r = connect_guarded(&flag, || {
        assert_eq!(
            connect_guarded(&flag, || Ok(())).unwrap_err(),
            "already connecting"
        );
        Ok(5)
    });
    assert_eq!(r.unwrap(), 5);
    assert!(!flag.load(Ordering::SeqCst));
    assert!(connect_guarded(&flag, || Err::<(), _>("x".into())).is_err());
    assert!(!flag.load(Ordering::SeqCst));
    let panicked = std::panic::catch_unwind(|| {
        let f = AtomicBool::new(false);
        let _ = connect_guarded(&f, || -> Result<(), String> { panic!("boom") });
    });
    assert!(panicked.is_err());
}

#[test]
fn the_tuner_poll_sends_a_changed_reading_once_and_stops_on_a_new_generation() {
    let state = Arc::new(state_with_session());
    let poll = Arc::new(TunerPoll::default());
    let gen = poll.0.fetch_add(1, Ordering::SeqCst) + 1;
    let p2 = poll.clone();
    let stopper = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        p2.0.fetch_add(1, Ordering::SeqCst);
    });
    let mut samples = 0;
    tuner_poll_loop(&state, &poll, gen, |e| {
        if matches!(e, TunerEvent::Sample(_)) {
            samples += 1;
        }
    });
    stopper.join().unwrap();
    // the simulator reports the same reading every tick, so only the first is sent
    assert_eq!(samples, 1);
}

#[test]
fn the_tuner_poll_reports_a_failed_read_and_ends() {
    let state = AppState::default(); // not connected
    let poll = TunerPoll::default();
    let mut events = Vec::new();
    tuner_poll_loop(&state, &poll, 0, |e| events.push(e));
    assert!(matches!(events.as_slice(), [TunerEvent::Error(m)] if m == "not connected"));
}

#[test]
fn scanning_without_bluetooth_lists_usb_and_wifi_only() {
    let found = scan_devices(false);
    assert!(found
        .iter()
        .all(|d| d.source == "usb" || d.source == "wifi"));
    // the default follows the build type and platform (an unset override)
    let _ = bluetooth_default();
}

// SLY-R01 phase 2: characterize actual session locking using a gated transport.
#[test]
fn sly_r01_disconnect_waits_for_inflight_session_request() {
    use std::sync::mpsc;
    struct GatedTransport {
        entered: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
    }
    impl Transport for GatedTransport {
        fn request(&mut self, _: &[String]) -> stomp_core::Result<String> {
            self.entered.send(()).unwrap();
            let _ = self.release.recv_timeout(Duration::from_secs(5));
            Err(stomp_core::Error::Timeout)
        }
    }
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let state = Arc::new(AppState::from_session(Some(Session {
        client: Client::new(Box::new(GatedTransport {
            entered: entered_tx,
            release: release_rx,
        }) as Boxed),
        tree: Tree::from_browse(SIM_TREE).unwrap(),
        source: "sim".into(),
        editing: false,
        broken: false,
    })));
    let reader_state = state.clone();
    let reader = std::thread::spawn(move || with_state(&reader_state, refresh_in));
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    // Deterministic proof of the lock being held during I/O.
    assert!(matches!(
        state.0.try_lock(),
        Err(std::sync::TryLockError::WouldBlock)
    ));
    let (done_tx, done_rx) = mpsc::channel();
    let closer_state = state.clone();
    let closer = std::thread::spawn(move || {
        done_tx.send(disconnect_in(&closer_state)).unwrap();
    });
    let early = done_rx.recv_timeout(Duration::from_millis(50));
    release_tx.send(()).unwrap();
    assert!(reader.join().unwrap().is_err());
    assert!(matches!(early, Err(mpsc::RecvTimeoutError::Timeout)));
    done_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    closer.join().unwrap();
    assert!(state.0.lock().unwrap().is_none());
    connect_in(&state, &TunerPoll::default(), "sim", None).unwrap();
    assert!(state.0.lock().unwrap().is_some());
}

#[test]
fn sly_r01_connect_guard_does_not_cancel_in_progress_connection() {
    use std::sync::mpsc;
    let state = Arc::new(AppState::default());
    let poll = Arc::new(TunerPoll::default());
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let worker_state = state.clone();
    let worker_poll = poll.clone();
    let worker = std::thread::spawn(move || {
        connect_guarded(&worker_poll.1, || {
            // R01 characterization: gate BEFORE lifecycle admission (connect_in).
            // No session generation exists yet; the atomic guard is not cancellation.
            // R02-A tests gate the real opener AFTER generation allocation.
            entered_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            connect_in(&worker_state, &worker_poll, "sim", None)
        })
    });
    entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(
        connect_guarded(&poll.1, || Ok(())).unwrap_err(),
        "already connecting"
    );
    disconnect_in(&state).unwrap();
    assert!(state.0.lock().unwrap().is_none());
    release_tx.send(()).unwrap();
    assert!(worker.join().unwrap().is_ok());
    // Characterization retained: a connect admitted AFTER disconnect is a fresh attempt.
    // This does not characterize an open already admitted into the lifecycle.
    assert!(state.0.lock().unwrap().is_some());
    disconnect_in(&state).unwrap();
}
