// Hardware-only tests for bridge.rs (real MIDI loopback, real pedal); all #[ignore]d, included into its test module
// and left out of the coverage numbers (scripts/coverage-rust.sh).
    /// The loopback tests share one OS MIDI port, so they must not overlap.
    static LOOPBACK: Mutex<()> = Mutex::new(());

    /// Real MIDI through the OS: send a CC to a loopback port (macOS: the IAC Driver bus, which must be enabled in
    /// Audio MIDI Setup) and see the bridge write the parameter. Skipped by default: CI machines have no MIDI ports.
    /// Run with `cargo test -p stompstation-control -- --ignored loopback`.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    #[ignore = "needs a loopback MIDI port (macOS IAC Driver)"]
    fn loopback_a_real_cc_through_the_os_moves_the_parameter() {
        let _one = LOOPBACK.lock().unwrap_or_else(|e| e.into_inner());
        let port = input_names()
            .unwrap()
            .into_iter()
            .find(|n| n.to_lowercase().contains("iac"))
            .expect("no IAC port");
        let (shared, st) = (Arc::new(Shared::default()), state(true));
        shared.bind_session(&st).unwrap();
        shared.set_rules(vec![rule(40, "root\\app\\delay\\fdbk", 0.0, 100.0)]);
        let _conn = connect(&port, shared.clone()).unwrap();
        let out = midir::MidiOutput::new("bridge-test").unwrap();
        let p = out
            .ports()
            .into_iter()
            .find(|p| out.port_name(p).is_ok_and(|n| n == port))
            .unwrap();
        let mut o = out.connect(&p, "bridge-test-out").unwrap();
        o.send(&[0xB0, 40, 64]).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(run(&shared, &st)
            .iter()
            .any(|o| matches!(o, Out::Changes(_))));
        let v = value(&st, "root\\app\\delay\\fdbk").as_f64().unwrap();
        assert!((v - 100.0 * 64.0 / 127.0).abs() < 0.01, "{v}");
    }

    /// The whole chain on this computer, with the simulated pedal standing in for the real one: a burst of five CCs
    /// through the OS MIDI loopback, the 20 ms worker loop, and the preset-change rule. Needs the IAC Driver.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    #[ignore = "needs a loopback MIDI port (macOS IAC Driver)"]
    fn loopback_a_burst_of_five_ccs_lands_quickly_and_a_preset_change_drops_what_waits() {
        let _one = LOOPBACK.lock().unwrap_or_else(|e| e.into_inner());
        let port = input_names()
            .unwrap()
            .into_iter()
            .find(|n| n.to_lowercase().contains("iac"))
            .expect("no IAC port");
        let (shared, st) = (Arc::new(Shared::default()), state(true));
        shared.bind_session(&st).unwrap();
        let targets = [
            "root\\app\\delay\\fdbk",
            "root\\app\\delay\\mix",
            "root\\app\\reverb\\mix",
            "root\\app\\reverb\\decay",
            "root\\app\\chorus\\depth",
        ];
        shared.set_rules(
            targets
                .iter()
                .enumerate()
                .map(|(i, t)| rule(40 + i as u8, t, 0.0, 100.0))
                .collect(),
        );
        let _conn = connect(&port, shared.clone()).unwrap();
        let out = midir::MidiOutput::new("bridge-test").unwrap();
        let p = out
            .ports()
            .into_iter()
            .find(|p| out.port_name(p).is_ok_and(|n| n == port))
            .unwrap();
        let mut o = out.connect(&p, "bridge-test-out").unwrap();
        let before: Vec<f64> = targets
            .iter()
            .map(|t| value(&st, t).as_f64().unwrap())
            .collect();

        // the worker loop, as `spawn_worker` runs it
        let tick = |ms: u64| {
            std::thread::sleep(Duration::from_millis(ms));
            run(&shared, &st)
        };
        let t0 = std::time::Instant::now();
        for i in 0..5u8 {
            o.send(&[0xB0, 40 + i, 127]).unwrap(); // all at once
        }
        let mut written = 0;
        while written < 5 && t0.elapsed() < Duration::from_secs(2) {
            for out in tick(20) {
                if let Out::Changes(c) = out {
                    written += c.len();
                }
            }
        }
        let took = t0.elapsed();
        assert_eq!(written, 5, "all five parameters written");
        assert!(took < Duration::from_millis(500), "burst took {took:?}");
        for (t, b) in targets.iter().zip(&before) {
            assert_ne!(value(&st, t).as_f64().unwrap(), *b, "{t} moved");
        }
        eprintln!("burst of 5 CCs written in {took:?}");

        // a CC that is still waiting when the preset changes is never written
        let held = value(&st, targets[0]);
        o.send(&[0xB0, 40, 0]).unwrap();
        std::thread::sleep(Duration::from_millis(100)); // received, not flushed
        shared.clear(); // what `select_preset` does first
        assert!(tick(40).iter().all(|o| !matches!(o, Out::Changes(_))));
        assert_eq!(value(&st, targets[0]), held);
    }

    /// REAL PEDAL over USB (nothing else may be connected to it): a CC through the OS loopback moves reverb mix on the
    /// pedal, timed, and the original value is always put back. Run: `cargo test -- --ignored real_pedal --nocapture`.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    #[test]
    #[ignore = "writes to a real pedal on USB and needs the IAC Driver"]
    fn real_pedal_a_cc_through_the_os_moves_reverb_mix_and_it_is_put_back() {
        use stomp_core::serial::SerialTransport;
        let _one = LOOPBACK.lock().unwrap_or_else(|e| e.into_inner());
        let mix = "root\\app\\reverb\\mix";
        let mut client: Client<crate::Boxed> = Client::new(Box::new(
            SerialTransport::open_first().expect("no pedal on USB"),
        ));
        let tree = client.browse("root\\app\\reverb").unwrap();
        let original = tree.get(mix).unwrap().value.clone();
        let st = AppState::from_session(Some(Session {
            client,
            tree,
            source: "usb".into(),
            editing: true,
            broken: false,
        }));
        let restore = |st: &AppState| {
            let mut g = st.0.lock().unwrap();
            let s = g.as_mut().unwrap();
            s.client
                .write_checked(&mut s.tree, mix, &original)
                .expect("restore");
        };
        let port = input_names()
            .unwrap()
            .into_iter()
            .find(|n| n.to_lowercase().contains("iac"))
            .expect("no IAC port");
        let shared = Arc::new(Shared::default());
        shared.bind_session(&st).unwrap();
        shared.set_rules(vec![rule(40, mix, 0.0, 100.0)]);
        let _conn = connect(&port, shared.clone()).unwrap();
        let out = midir::MidiOutput::new("bridge-test").unwrap();
        let p = out
            .ports()
            .into_iter()
            .find(|p| out.port_name(p).is_ok_and(|n| n == port))
            .unwrap();
        let mut o = out.connect(&p, "bridge-test-out").unwrap();

        let mut result = Vec::new();
        for cc_value in [127u8, 0, 64] {
            let t0 = std::time::Instant::now();
            o.send(&[0xB0, 40, cc_value]).unwrap();
            let mut err = None;
            let mut wrote = false;
            while !wrote && t0.elapsed() < Duration::from_secs(2) {
                std::thread::sleep(Duration::from_millis(20));
                for out in run(&shared, &st) {
                    match out {
                        Out::Changes(_) => wrote = true,
                        Out::Error(e) => err = Some(e),
                        _ => {}
                    }
                }
            }
            result.push((cc_value, t0.elapsed(), wrote, err, value(&st, mix)));
        }
        restore(&st);
        let after = value(&st, mix);
        for (cc, took, wrote, err, v) in &result {
            eprintln!("CC {cc} -> reverb mix {v} on the pedal in {took:?} (written: {wrote}, error: {err:?})");
        }
        eprintln!("restored: {after} (was {original})");
        assert_eq!(after, original);
        assert!(result.iter().all(|r| r.2 && r.3.is_none()), "{result:?}");
        assert!(result[0].4.as_f64().unwrap() > result[1].4.as_f64().unwrap());
    }

    /// REAL PEDAL over USB (nothing else may be connected to it): five CCs queued at once are written as ONE message by
    /// a single flush; a fresh read of each parameter agrees and every original value is put back.
    /// Run: `cargo test -- --ignored real_pedal_a_sweep --nocapture`.
    #[test]
    #[ignore = "writes to a real pedal on USB"]
    fn real_pedal_a_sweep_of_five_parameters_is_one_message_and_is_put_back() {
        use stomp_core::serial::SerialTransport;
        let targets = [
            "root\\app\\delay\\fdbk",
            "root\\app\\delay\\mix",
            "root\\app\\reverb\\mix",
            "root\\app\\reverb\\decay",
            "root\\app\\chorus\\depth",
        ];
        let mut client: Client<crate::Boxed> = Client::new(Box::new(
            SerialTransport::open_first().expect("no pedal on USB"),
        ));
        let tree = client.browse("root").unwrap();
        let original: Vec<Value> = targets
            .iter()
            .map(|t| tree.get(t).unwrap().value.clone())
            .collect();
        let st = AppState::from_session(Some(Session {
            client,
            tree,
            source: "usb".into(),
            editing: true,
            broken: false,
        }));
        let shared = Shared::default();
        shared.bind_session(&st).unwrap();
        shared.set_rules(
            targets
                .iter()
                .enumerate()
                .map(|(i, t)| rule(40 + i as u8, t, 20.0, 60.0))
                .collect(),
        );
        for i in 0..5u8 {
            shared.on_message(&[0xB0, 40 + i, 64 + i]);
        }
        let t0 = std::time::Instant::now();
        let out = run(&shared, &st);
        let took = t0.elapsed();
        let wrote: usize = out
            .iter()
            .map(|o| if let Out::Changes(c) = o { c.len() } else { 0 })
            .sum();
        // an independent read of every parameter from the pedal itself, not the echo
        let held: Vec<Value> = {
            let mut g = st.0.lock().unwrap();
            let s = g.as_mut().unwrap();
            targets
                .iter()
                .map(|t| s.client.read_value(t).unwrap())
                .collect()
        };
        {
            let mut g = st.0.lock().unwrap();
            let s = g.as_mut().unwrap();
            let items: Vec<(String, Value)> = targets
                .iter()
                .map(|t| t.to_string())
                .zip(original.iter().cloned())
                .collect();
            for r in s.client.write_many_checked(&mut s.tree, &items).unwrap() {
                r.expect("restore");
            }
        }
        let after: Vec<Value> = {
            let mut g = st.0.lock().unwrap();
            let s = g.as_mut().unwrap();
            targets
                .iter()
                .map(|t| s.client.read_value(t).unwrap())
                .collect()
        };
        eprintln!("flush of 5 parameters: {wrote} written in {took:?}; pedal held {held:?}; restored: {after:?}");
        assert_eq!(wrote, 5);
        for (h, o) in held.iter().zip(&original) {
            assert_ne!(h, o, "the pedal still has the old value");
        }
        for (a, o) in after.iter().zip(&original) {
            assert_eq!(a.as_f64(), o.as_f64());
        }
    }

    /// REAL PEDAL over USB (nothing else may be connected to it): a template-sized group of 20 writes through
    /// `write_many_in` (what the `write_values` command runs) against the same writes through `write_in` one by one,
    /// timed, with every original value put back. Run: `cargo test -- --ignored real_pedal_a_group --nocapture`.
    #[test]
    #[ignore = "writes to a real pedal on USB"]
    fn real_pedal_a_group_of_twenty_writes_is_one_round_trip_and_is_put_back() {
        use stomp_core::serial::SerialTransport;
        let targets = [
            "delay\\fdbk", "delay\\mix", "delay\\lvl", "delay2\\fdbk", "delay2\\mix", "delay2\\lvl",
            "reverb\\mix", "reverb\\decay", "reverb\\lvl", "reverb\\pre_dly", "chorus\\depth", "chorus\\rate",
            "mod\\mix", "mod\\dpth", "mod\\lvl", "comp\\makeup", "comp\\ratio", "gate\\threshold", "eq\\hi_cut",
            "eq2\\hi_cut",
        ]
        .map(|t| format!("root\\app\\{t}"));
        let mut client: Client<crate::Boxed> = Client::new(Box::new(
            SerialTransport::open_first().expect("no pedal on USB"),
        ));
        let tree = client.browse("root").unwrap();
        let original: Vec<Value> = targets.iter().map(|t| tree.get(t).unwrap().value.clone()).collect();
        let mut session = Session {
            client,
            tree,
            source: "usb".into(),
            editing: true,
            broken: false,
        };
        // A: each value moved 0.01 into its range (away from whichever limit it sits at); the "one by one" rounds
        // write the original back, so every write is a real change
        let moved: Vec<(String, Value)> = targets
            .iter()
            .zip(&original)
            .map(|(t, o)| {
                let o = o.as_f64().unwrap();
                let max = match session.tree.get(t).map(|n| n.kind.clone()) {
                    Some(stomp_core::Kind::Float { max, .. }) => max,
                    _ => panic!("{t} is not a float"),
                };
                (t.clone(), serde_json::json!(if o + 0.01 <= max { o + 0.01 } else { o - 0.01 }))
            })
            .collect();
        let back: Vec<(String, Value)> = targets.iter().cloned().zip(original.iter().cloned()).collect();
        let (mut batch_ms, mut single_ms, mut failures) = (Vec::new(), Vec::new(), Vec::new());
        'rounds: for _ in 0..5 {
            let t0 = std::time::Instant::now();
            let r = write_many_in(Some(&mut session), &moved);
            batch_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            failures.extend(r.into_iter().filter_map(Result::err));
            let t0 = std::time::Instant::now();
            for (p, v) in &back {
                if let Err(e) = crate::write_in(Some(&mut session), p, v) {
                    failures.push(e);
                    break 'rounds;
                }
            }
            single_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        }
        // always put everything back, then look at what happened
        let restored = write_many_in(Some(&mut session), &back);
        let held: Vec<Option<f64>> = targets
            .iter()
            .map(|t| session.client.read_value(t).unwrap().as_f64())
            .collect();
        assert!(failures.is_empty(), "{failures:?}");
        assert!(restored.iter().all(|x| x.is_ok()), "{restored:?}");
        batch_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
        single_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
        eprintln!(
            "20 writes: one group median {:.0} ms (max {:.0}); one by one median {:.0} ms",
            batch_ms[2],
            batch_ms[4],
            single_ms[2]
        );
        for (h, o) in held.iter().zip(&original) {
            assert_eq!(*h, o.as_f64(), "not restored");
        }
    }

    /// REAL PEDAL over USB, read-only: re-reading Live mode's four dials, and the connect-time `info`, as one frame
    /// against the same reads one at a time. Run: `cargo test -- --ignored real_pedal_batched_reads --nocapture`.
    #[test]
    #[ignore = "talks to a real pedal on USB (reads only)"]
    fn real_pedal_batched_reads_agree_with_single_reads_and_are_one_round_trip() {
        use stomp_core::serial::SerialTransport;
        let paths: Vec<String> = [
            "delay\\fdbk", "reverb\\mix", "delay\\mix", "reverb\\decay", "mod\\mix", "chorus\\depth",
            "comp\\makeup", "gate\\threshold",
        ]
        .map(|t| format!("root\\app\\{t}"))
        .to_vec();
        let mut client: Client<crate::Boxed> = Client::new(Box::new(
            SerialTransport::open_first().expect("no pedal on USB"),
        ));
        let mut tree = client.browse("root").unwrap();
        // make the tree stale on purpose so a refresh has something to report
        for p in &paths {
            tree.set_value(p, serde_json::json!(-1.0));
        }
        let time = |f: &mut dyn FnMut()| {
            let t0 = std::time::Instant::now();
            f();
            t0.elapsed().as_secs_f64() * 1000.0
        };
        let mut batch = Vec::new();
        let mut single = Vec::new();
        let mut agree = true;
        for _ in 0..10 {
            let mut one = None;
            batch.push(time(&mut || {
                one = Some(client.read_values(&paths).unwrap());
            }));
            let one = one.unwrap();
            let mut each = Vec::new();
            single.push(time(&mut || {
                each = paths.iter().map(|p| client.read_value(p).unwrap()).collect();
            }));
            agree &= one.iter().zip(&each).all(|(a, b)| a.as_ref() == Some(b));
        }
        let changed = client.refresh_paths_changes(&mut tree, &paths).unwrap();
        let info_ms = time(&mut || {
            client.info().unwrap();
        });
        batch.sort_by(|a, b| a.partial_cmp(b).unwrap());
        single.sort_by(|a, b| a.partial_cmp(b).unwrap());
        eprintln!(
            "8 reads: one frame median {:.0} ms; one by one median {:.0} ms; same values: {agree}; stale tree refreshed {} of 8; info in {info_ms:.0} ms",
            batch[5], single[5], changed.len()
        );
        assert!(agree);
        assert_eq!(changed.len(), 8);
    }

