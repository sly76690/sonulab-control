use crate::error::{Error, Result};
use crate::frame::{lenient_json, split_lines, split_path_json, split_records};
use crate::node::Tree;
use serde_json::Value;

mod controllers;
mod ir;
mod presets;
mod wifi;

pub use controllers::{ControllerLink, MidiMessage};
#[cfg(test)]
use presets::delete_line;
pub use presets::preset_names;
pub use wifi::{validate_wifi, WIFI_PASSWORD, WIFI_SSID, WIFI_STATE};

/// How long `store_preset` waits for the pedal to finish storing: this many looks, this far apart.
const STORE_POLLS: u32 = 20;
#[cfg(not(test))]
const STORE_POLL_EVERY: std::time::Duration = std::time::Duration::from_millis(250);
/// Tests that make the pedal never finish would otherwise wait the full five seconds.
#[cfg(test)]
const STORE_POLL_EVERY: std::time::Duration = std::time::Duration::from_millis(1);

/// One request/response exchange. Implementations: serial, simulator (BLE/TCP later).
pub trait Transport {
    /// Send `lines` as one frame and return the response frame's text (NUL removed).
    fn request(&mut self, lines: &[String]) -> Result<String>;

    /// Reserved cleanup operation, invoked only on a detached, healthy session.
    fn cleanup_tuner_off(&mut self) -> Result<String> {
        self.request(&[write_line(
            crate::policy::TUNER_ON,
            &Value::String("OFF".into()),
        )])
    }
}

impl<T: Transport + ?Sized> Transport for Box<T> {
    fn request(&mut self, lines: &[String]) -> Result<String> {
        (**self).request(lines)
    }

    fn cleanup_tuner_off(&mut self) -> Result<String> {
        (**self).cleanup_tuner_off()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeviceInfo {
    pub name: String,
    pub version: String,
    pub id: String,
}

/// Paths go straight into a request line, so they must not contain line breaks or NUL
/// (which would start a second command or end the frame early).
fn check_path(path: &str) -> Result<()> {
    if path.contains(['\r', '\n', '\0']) {
        return Err(Error::Rejected("path contains control characters".into()));
    }
    Ok(())
}

pub struct Client<T: Transport> {
    transport: T,
}

impl<T: Transport> Client<T> {
    pub fn new(transport: T) -> Self {
        Self { transport }
    }

    pub fn into_inner(self) -> T {
        self.transport
    }

    /// Best-effort cleanup; no general cancellation bypass is exposed.
    pub fn cleanup_tuner_off(&mut self) -> Result<()> {
        let reply = self.transport.cleanup_tuner_off()?;
        write_reply(&reply, crate::policy::TUNER_ON)?;
        Ok(())
    }

    /// Read a single node value.
    pub fn read_value(&mut self, path: &str) -> Result<Value> {
        check_path(path)?;
        let resp = self.transport.request(&[format!("read {path}")])?;
        for line in split_lines(&resp) {
            let (p, json) = split_path_json(line);
            if p == path {
                let v: Value = lenient_json(json.unwrap_or("null"))?;
                return Ok(v.get("value").cloned().unwrap_or(Value::Null));
            }
        }
        Err(Error::NotFound(path.to_string()))
    }

    /// Read several single values in as few frames as possible (up to [`MAX_BATCH`] `read` lines each): one answer per
    /// path, in order, `None` where the pedal said nothing about it. A container read with nothing changed also
    /// answers nothing, so use this for leaf nodes. The outer `Err` is a transport failure.
    pub fn read_values(&mut self, paths: &[String]) -> Result<Vec<Option<Value>>> {
        for p in paths {
            check_path(p)?;
        }
        let mut out = Vec::with_capacity(paths.len());
        for chunk in paths.chunks(MAX_BATCH) {
            let lines: Vec<String> = chunk.iter().map(|p| format!("read {p}")).collect();
            let resp = self.transport.request(&lines)?;
            let records = split_records(&resp);
            for path in chunk {
                let found = records.iter().find_map(|r| {
                    let (p, json) = split_path_json(r);
                    (p == path).then(|| json.unwrap_or("null"))
                });
                out.push(match found {
                    Some(json) => Some(
                        lenient_json(json)?
                            .get("value")
                            .cloned()
                            .unwrap_or(Value::Null),
                    ),
                    None => None,
                });
            }
        }
        Ok(out)
    }

    pub fn info(&mut self) -> Result<DeviceInfo> {
        let paths = ["root\\sys\\_name", "root\\sys\\_ver", "root\\sys\\_id"].map(String::from);
        let mut v = self.read_values(&paths)?.into_iter();
        let mut text = |p: &str| -> Result<String> {
            let got = v
                .next()
                .flatten()
                .ok_or_else(|| Error::NotFound(p.into()))?;
            Ok(got.as_str().unwrap_or("").to_string())
        };
        Ok(DeviceInfo {
            name: text(&paths[0])?,
            version: text(&paths[1])?,
            id: text(&paths[2])?,
        })
    }

    /// Fetch a node and all descendants with metadata.
    pub fn browse(&mut self, path: &str) -> Result<Tree> {
        check_path(path)?;
        Tree::from_browse(&self.transport.request(&[format!("browse {path}")])?)
    }

    /// Send one request line and return the raw reply. Only for read-only diagnostics such as
    /// `stompctl timing`; it does not check the verb, so callers must pass `read` or `browse`.
    pub fn request_raw(&mut self, line: &str) -> Result<String> {
        if !(line.starts_with("read ") || line.starts_with("browse ")) {
            return Err(Error::Rejected(
                "only read and browse may be sent raw".into(),
            ));
        }
        check_path(line)?;
        self.transport.request(&[line.to_string()])
    }

    /// Send the read-only `list` verb (what VoidX's strings suggest is "changes since the last
    /// poll"), optionally with a numeric argument, and return the raw reply. For probing the
    /// pedal only: the reply format is unknown, so nothing in the app depends on it.
    pub fn list_raw(&mut self, arg: Option<u64>) -> Result<String> {
        let line = match arg {
            Some(n) => format!("list {n}"),
            None => "list".to_string(),
        };
        self.transport.request(&[line])
    }

    /// Refresh values of `path` and below in an existing tree; returns number of changes.
    pub fn refresh(&mut self, tree: &mut Tree, path: &str) -> Result<usize> {
        Ok(self.refresh_changes(tree, path)?.len())
    }

    /// Like [`Client::refresh`] but returns every changed `(path, new value)`.
    pub fn refresh_changes(&mut self, tree: &mut Tree, path: &str) -> Result<Vec<(String, Value)>> {
        check_path(path)?;
        let resp = self.transport.request(&[format!("read {path}")])?;
        tree.apply_values_changes(&resp)
    }

    /// Like [`Client::refresh_changes`] for several paths at once: one frame of `read` lines instead of one round trip
    /// each (Live mode's four dials: about 21 ms instead of about 80). Returns every changed `(path, new value)`.
    pub fn refresh_paths_changes(
        &mut self,
        tree: &mut Tree,
        paths: &[String],
    ) -> Result<Vec<(String, Value)>> {
        for p in paths {
            check_path(p)?;
        }
        let mut changed = Vec::new();
        for chunk in paths.chunks(MAX_BATCH) {
            let lines: Vec<String> = chunk.iter().map(|p| format!("read {p}")).collect();
            let resp = self.transport.request(&lines)?;
            changed.extend(tree.apply_values_changes(&resp)?);
        }
        Ok(changed)
    }

    /// Validate against `tree` (see [`Tree::validate_write`]), write, record the value the
    /// device reports in `tree`, and return it. Nothing is sent if validation fails.
    /// This is the only write entry point the app and CLI use.
    pub fn write_checked(&mut self, tree: &mut Tree, path: &str, value: &Value) -> Result<Value> {
        let v = tree.validate_write(path, value)?;
        let reported = self.write(path, &v)?;
        tree.set_value(path, reported.clone());
        Ok(reported)
    }

    /// Select a preset by name (`write root\app\preset`). The device then changes many
    /// values, so everything under `root\app` (router included) is re-read; returns the changes.
    pub fn select_preset(&mut self, tree: &mut Tree, name: &str) -> Result<Vec<(String, Value)>> {
        tree.validate_preset_select(name)?;
        self.write("root\\app\\preset", &Value::from(name))?;
        self.refresh_changes(tree, "root\\app")
    }

    /// Choose a NAM/IR/drive model by name (`write <plist path>:{"value":"<name>"}`).
    /// UNCONFIRMED for models; modelled on the preset plist. Callers keep it simulator-only.
    pub fn select_model(
        &mut self,
        tree: &mut Tree,
        path: &str,
        name: &str,
    ) -> Result<Vec<(String, Value)>> {
        let name = tree.validate_model_select(path, name)?;
        let reported = self.write(path, &Value::from(name))?;
        tree.set_value(path, reported.clone());
        Ok(vec![(path.to_string(), reported)])
    }

    /// Write a whole new chain (`write root\app\router`) after validating it.
    pub fn set_chain(&mut self, tree: &mut Tree, value: &Value) -> Result<Vec<(String, Value)>> {
        let v = tree.validate_router_write(value)?;
        self.write(crate::chain::ROUTER, &v)?;
        self.confirm_chain(tree)
    }

    /// A write's echo is NOT proof the pedal kept it: the firmware enforces the `fixed` slots
    /// and reverts a router write that moves one while still echoing it as accepted. So read
    /// the router back and record what the device actually holds. The returned change carries
    /// that value; callers compare it with what they asked for.
    pub fn confirm_chain(&mut self, tree: &mut Tree) -> Result<Vec<(String, Value)>> {
        let held = self.read_value(crate::chain::ROUTER)?;
        tree.set_value(crate::chain::ROUTER, held.clone());
        Ok(vec![(crate::chain::ROUTER.to_string(), held)])
    }

    /// Write several values in as few frames as possible (one frame of up to [`MAX_BATCH`] `write` lines each),
    /// validating every one first like [`Client::write_checked`]. The outer `Err` is a transport failure (nothing
    /// is known about the lines sent); otherwise there is one result per item, in order: a value that failed
    /// validation is never sent, one the pedal did not echo is `NotFound`, one it answered with an error is
    /// `Protocol`, and a path that appears twice is sent once (its later entries are rejected). Each value the
    /// device confirms is recorded in `tree`.
    pub fn write_many_checked(
        &mut self,
        tree: &mut Tree,
        items: &[(String, Value)],
    ) -> Result<Vec<Result<Value>>> {
        let mut results: Vec<Option<Result<Value>>> = items.iter().map(|_| None).collect();
        let mut send: Vec<(usize, Value)> = Vec::new();
        for (i, (path, value)) in items.iter().enumerate() {
            if items[..i].iter().any(|(p, _)| p == path) {
                results[i] = Some(Err(Error::Rejected(format!(
                    "{path}: written twice in one batch"
                ))));
                continue;
            }
            match check_path(path).and_then(|()| tree.validate_write(path, value)) {
                Ok(v) => send.push((i, v)),
                Err(e) => results[i] = Some(Err(e)),
            }
        }
        for chunk in send.chunks(MAX_BATCH) {
            let lines: Vec<String> = chunk
                .iter()
                .map(|(i, v)| write_line(&items[*i].0, v))
                .collect();
            let resp = self.transport.request(&lines)?;
            for (i, _) in chunk {
                let path = &items[*i].0;
                let r = write_reply(&resp, path);
                if let Ok(v) = &r {
                    tree.set_value(path, v.clone());
                }
                results[*i] = Some(r);
            }
        }
        Ok(results
            .into_iter()
            .map(|r| r.unwrap_or_else(|| Err(Error::Protocol("not sent".into()))))
            .collect())
    }

    /// Write a value without validation; returns the value the device reports afterwards.
    /// Prefer [`Client::write_checked`].
    pub fn write(&mut self, path: &str, value: &Value) -> Result<Value> {
        check_path(path)?;
        let resp = self.transport.request(&[write_line(path, value)])?;
        write_reply(&resp, path)
    }
}

/// How many `write` lines go in one frame. A bridge sweep touches a handful of parameters; this keeps a frame
/// (and the pedal's reply) small however many rules a user has.
pub const MAX_BATCH: usize = 16;

fn write_line(path: &str, value: &Value) -> String {
    format!("write {path}:{}", serde_json::json!({ "value": value }))
}

/// The value the device reports for `path` in a reply to `write` lines.
fn write_reply(resp: &str, path: &str) -> Result<Value> {
    for l in split_lines(resp) {
        let (p, json) = split_path_json(l);
        if p == path {
            let v: Value = lenient_json(json.unwrap_or("null"))?;
            if let Some(e) = v.get("error") {
                return Err(Error::Protocol(format!("device error for {path}: {e}")));
            }
            return Ok(v.get("value").cloned().unwrap_or(Value::Null));
        }
    }
    Err(Error::NotFound(path.to_string()))
}

#[cfg(test)]
mod tests;
