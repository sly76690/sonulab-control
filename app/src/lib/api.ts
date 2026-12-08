// Backend access. In the desktop app this calls Rust (Tauri commands); in a plain
// browser it serves the bundled fixture, which is what the UI tests and previews use.
import { Tree, isEditable, validateModel, validateWrite, type RawNode, type ValueChange } from "./model";
import { controllers as controllersOf, isLinkable } from "./midimap";
import { ROUTER, chainToValue, parseChain, moved, validateRouter } from "./chain";

import { t } from "./i18n.svelte";
export type Source = "usb" | "ble" | "wifi" | "sim";
export const sourceLabel = (s: Source | string | null) =>
  t(s === "usb" ? "source.usb" : s === "ble" ? "source.ble" : s === "wifi" ? "source.wifi" : "source.sim");
export interface Snapshot { source: Source; name: string; version: string; nodes: RawNode[] }

export const inTauri = () => typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

async function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<T>(cmd, args);
}

/** Browser demo: an in-memory stand-in for the device so editing can be tried and tested. */
let demo: Tree | null = null;
let demoBase = new Map<string, unknown>();

/** A pedal the start screen found and how to reach it (`address` is the USB port path or the Wi-Fi `host:port`). */
export interface Discovered { source: Exclude<Source, "sim">; name: string; address: string | null }

/** Look for pedals over USB and on the network, and over Bluetooth when `bluetooth` is set (the first
 * Bluetooth scan makes the system ask for permission, so it is only done on request). Empty in the browser build. */
export async function scan(bluetooth = false): Promise<Discovered[]> {
  return inTauri() ? invoke<Discovered[]>("scan", { bluetooth }) : [];
}

/** `address` (`host:port`) is only used for Wi-Fi; without it the pedal is found on the network. */
export async function connect(source: Source, address?: string): Promise<Snapshot> {
  if (inTauri()) return invoke<Snapshot>("connect", { source, address: address?.trim() || null });
  if (source !== "sim") throw new Error("USB, Bluetooth and Wi-Fi need the desktop app. Use the demo in the browser.");
  const res = await fetch("/tree.json");
  if (!res.ok) throw new Error(`demo data not found (${res.status})`);
  const data = await res.json();
  demo = new Tree(structuredClone(data.nodes));
  demoBase = new Map(Array.from(demo.nodes, ([p, n]) => [p, structuredClone(n.value)] as [string, unknown]));
  return { source, ...data };
}

/** What a connect in progress is doing: a new step (`stage`) or bytes of the current reply received so far (`bytes`). */
export type ConnectProgress = { stage?: string; bytes?: number };

/** Listen for `connect-progress` events (desktop app only); returns the function that stops listening. */
export async function onConnectProgress(cb: (p: ConnectProgress) => void): Promise<() => void> {
  if (!inTauri()) return () => {};
  const { listen } = await import("@tauri-apps/api/event");
  return listen<ConnectProgress>("connect-progress", (e) => cb(e.payload));
}

export async function recoveryStatus(): Promise<{ broken: boolean; generation: number | null }> {
  return inTauri() ? invoke("recovery_status") : { broken: false, generation: null };
}

export async function recoverConnection(expectedGeneration: number, address?: string): Promise<Snapshot> {
  return invoke("recover_connection", { expectedGeneration, address: address?.trim() || null });
}

export async function refresh(): Promise<ValueChange[]> {
  return inTauri() ? invoke<ValueChange[]>("refresh") : [];
}

/** Read-only: re-read a few `root\\app` parameters and return only those that changed (Live mode's dials). */
export async function refreshPaths(paths: string[]): Promise<ValueChange[]> {
  return inTauri() ? invoke<ValueChange[]>("refresh_paths", { paths }) : [];
}

/**
 * Live tuner samples. In the desktop app a Rust thread polls the pedal (~30 Hz, one read per tick)
 * and pushes `tuner` events; the browser demo has no signal. Returns a function that stops it.
 */
export async function startTuner(onSample: (s: import("./tuner").TunerSample) => void, onError: (msg: string) => void): Promise<() => void> {
  if (!inTauri()) return () => {};
  const { listen } = await import("@tauri-apps/api/event");
  const offs: (() => void)[] = [];
  try {
    offs.push(await listen<import("./tuner").TunerSample>("tuner", (e) => onSample(e.payload)));
    offs.push(await listen<string>("tuner-error", (e) => onError(String(e.payload))));
    await invoke("start_tuner");
  } catch (e) {
    offs.forEach((f) => f()); // do not leave listeners behind when the poll could not start
    throw e;
  }
  return () => {
    offs.forEach((f) => f());
    void invoke("stop_tuner").catch(() => {});
  };
}

interface QueuedWrite { path: string; value: unknown; resolve: (c: ValueChange) => void; reject: (e: unknown) => void }
let writeQueue: QueuedWrite[] = [];

/** Send what queued up this tick: one parameter as `write_value`, several as ONE `write_values` message to the pedal. */
function flushWrites() {
  const q = writeQueue;
  writeQueue = [];
  if (!q.length) return;
  if (q.length === 1) {
    invoke<ValueChange>("write_value", { path: q[0].path, value: q[0].value }).then(q[0].resolve, q[0].reject);
    return;
  }
  invoke<{ change: ValueChange | null; error: string | null }[]>("write_values", { items: q.map(({ path, value }) => ({ path, value })) }).then(
    (rs) => q.forEach((w, i) => (rs[i]?.change ? w.resolve(rs[i].change!) : w.reject(rs[i]?.error ?? "no answer from the pedal"))),
    (e) => q.forEach((w) => w.reject(e)),
  );
}

/**
 * Write one parameter. Resolves to the value the device reports back; rejects with a message. In the desktop app,
 * writes made in the same tick (a template, undo, A/B compare) are sent together, which the pedal answers in one
 * round trip (about 21 ms for a whole frame, the same as for one write). A path already waiting is never
 * queued twice in one message: the earlier one goes first.
 */
export async function writeValue(path: string, value: unknown): Promise<ValueChange> {
  if (inTauri()) {
    return new Promise<ValueChange>((resolve, reject) => {
      if (writeQueue.some((w) => w.path === path)) flushWrites();
      writeQueue.push({ path, value, resolve, reject });
      if (writeQueue.length === 1) queueMicrotask(flushWrites);
    });
  }
  if (!demo) throw new Error("not connected");
  const v = validateWrite(demo, path, value);
  demo.apply([{ path, value: v }]);
  return { path, value: demo.get(path)!.value };
}

const need = () => demo ?? (() => { throw new Error("not connected"); })();
const PRESET = "root\\app\\preset";

/** Tell the backend whether editing is unlocked; it refuses every write while locked. */
export async function setEditing(on: boolean): Promise<void> {
  if (inTauri()) await invoke("set_editing", { on });
}

/** Switch preset by name; resolves to every value that changed under root\app. */
export async function selectPreset(name: string): Promise<ValueChange[]> {
  if (inTauri()) return invoke<ValueChange[]>("select_preset", { name });
  const t = need();
  const list = t.get("root\\presets")?.value;
  const idx = Array.isArray(list) ? list.indexOf(name) : -1;
  if (!name || idx < 0) throw new Error(`unknown preset: ${name}`);
  const before = new Map([...t.nodes.entries()].map(([p, n]) => [p, JSON.stringify(n.value)]));
  // Same canned variants as the Rust simulator: reset to the capture, then tweak per preset.
  for (const [p, v] of demoBase) if (p.startsWith("root\\app\\") && p !== PRESET) t.apply([{ path: p, value: structuredClone(v) }]);
  t.apply([{ path: PRESET, value: name }]);
  if (idx > 0) {
    ["gate", "comp", "drive", "ir", "eq"].forEach((b, k) => t.apply([{ path: `root\\app\\${b}\\on_off`, value: (idx >> k) & 1 ? "ON" : "OFF" }]));
    if (idx % 2 === 1) { const c = parseChain(t); if (c) t.apply([{ path: ROUTER, value: chainToValue(moved(c, 0, 3)) }]); }
  }
  return [...t.nodes.entries()].filter(([p, n]) => before.get(p) !== JSON.stringify(n.value)).map(([path, n]) => ({ path, value: n.value }));
}

/** Choose a NAM/IR/drive model by name. Simulator only: the real write is unconfirmed. */
export async function selectModel(path: string, name: string): Promise<ValueChange[]> {
  if (inTauri()) return invoke<ValueChange[]>("select_model", { path, name });
  const t = need();
  const v = validateModel(t, path, name);
  t.apply([{ path, value: v }]);
  return [{ path, value: v }];
}

/** Write a whole new chain list. */
export async function setChain(value: unknown): Promise<ValueChange[]> {
  if (inTauri()) return invoke<ValueChange[]>("set_chain", { value });
  const t = need();
  const v = validateRouter(t, value);
  t.apply([{ path: ROUTER, value: v }]);
  return [{ path: ROUTER, value: v }];
}

/** Save the current state into the selected preset. Simulator only for now. */
export async function savePreset(): Promise<void> {
  if (inTauri()) return invoke<void>("save_preset");
  need();
}

/** Reorder presets (`dmove`). Simulator only: the real device's reply is unconfirmed. */
export async function movePreset(from: number, to: number): Promise<ValueChange[]> {
  if (inTauri()) return invoke<ValueChange[]>("move_preset", { from, to });
  const t = need();
  const list = [...(t.get("root\\presets")?.value as string[])];
  if (!(from >= 0 && to >= 0 && from < list.length && to < list.length)) throw new Error("preset index out of range");
  list.splice(to, 0, ...list.splice(from, 1));
  t.apply([{ path: "root\\presets", value: list }]);
  return [{ path: "root\\presets", value: list }];
}

/**
 * Store a new preset in `slot` (an empty one; the first empty slot when omitted) and make it the active preset.
 * With `blank` the sound starts blank (free chain slots emptied, what is left at its defaults, as VoidX's Clear
 * Chain does); without it the current sound is stored under the new name.
 */
export async function storePreset(name: string, slot?: number, blank = false): Promise<ValueChange[]> {
  if (inTauri()) return invoke<ValueChange[]>("store_preset", { name, slot: slot ?? null, blank });
  const t = need();
  const n = name.trim();
  if (!n || n.length > 32) throw new Error("a preset name must be 1 to 32 characters");
  const list = [...(t.get("root\\presets")?.value as string[])];
  if (list.some((p) => p.toLowerCase() === n.toLowerCase())) throw new Error(`a preset called "${n}" already exists`);
  const at = slot ?? list.indexOf("");
  if (at < 0) throw new Error("every preset slot is in use");
  if (list[at] !== "") throw new Error("that preset slot is not empty");
  list[at] = n;
  const out: ValueChange[] = [];
  if (blank) out.push(...blankChanges(t));
  out.push({ path: "root\\presets", value: list }, { path: PRESET, value: n });
  t.apply(out);
  return out;
}

/** What a blank sound changes in the demo tree: free chain slots emptied, the blocks that stay set to their defaults. */
function blankChanges(t: Tree): ValueChange[] {
  const c = parseChain(t);
  if (!c) return [];
  const out: ValueChange[] = [];
  const slots = c.slots.map((s, i) => (c.fixed[i] ? s : ""));
  if (slots.some((s, i) => s !== c.slots[i])) out.push({ path: ROUTER, value: chainToValue({ ...c, slots }) });
  for (const block of slots.filter(Boolean)) {
    for (const [path, node] of t.nodes) {
      if ((path === block || path.startsWith(`${block}\\`)) && "def" in node.meta && (node.type === "float" || node.type === "enum")) {
        if (JSON.stringify(node.value) !== JSON.stringify(node.meta.def)) out.push({ path, value: node.meta.def });
      }
    }
  }
  return out;
}

/** Put a library IR (`irs/<file>.wav`) in the empty IR slot `slot` under `name`. SIMULATOR ONLY: the chunked upload was
 * captured from VoidX against the fake pedal, never against a real one. The browser demo only renames the slot. */
export async function uploadIr(slot: number, name: string, id: string, onProgress?: (done: number, total: number) => void): Promise<ValueChange[]> {
  if (inTauri()) {
    // Over Bluetooth the chunks take several seconds: the backend reports each one as an `ir-progress` event.
    let off: (() => void) | undefined;
    if (onProgress) {
      const { listen } = await import("@tauri-apps/api/event");
      off = await listen<{ done: number; total: number }>("ir-progress", (e) => onProgress(e.payload.done, e.payload.total));
    }
    try {
      return await invoke<ValueChange[]>("upload_ir", { slot, name, id });
    } finally {
      off?.();
    }
  }
  const t = need();
  const list = [...(t.get("root\\ir_list")?.value as string[])];
  if (slot < 0 || slot >= list.length) throw new Error(`there is no IR slot ${slot}`);
  if (list[slot]) throw new Error(`IR slot ${slot} already holds “${list[slot]}”; pick an empty slot`);
  if (!name || name.length > 32) throw new Error("a model name must be 1 to 32 plain characters (letters, digits, punctuation)");
  if (list.some((n) => n.toLowerCase() === name.toLowerCase())) throw new Error(`there is already an IR called “${name}”`);
  list[slot] = name;
  t.apply([{ path: "root\\ir_list", value: list }]);
  return [{ path: "root\\ir_list", value: list }];
}

/** Delete the preset in `slot`, leaving it empty. On the pedal it is a blank-record write, confirmed 2026-12-05. */
export async function deletePreset(slot: number): Promise<ValueChange[]> {
  if (inTauri()) return invoke<ValueChange[]>("delete_preset", { slot });
  const t = need();
  const list = [...(t.get("root\\presets")?.value as string[])];
  if (!list[slot]) throw new Error("that preset slot is already empty");
  if (list.filter(Boolean).length < 2) throw new Error("the last preset cannot be deleted");
  list[slot] = "";
  t.apply([{ path: "root\\presets", value: list }]);
  return [{ path: "root\\presets", value: list }];
}

/** Assign a parameter (path, "" to clear) to a Live knob's controller. Simulator only: where the pedal keeps it is a guess. */
export async function assignKnob(ctl: string, target: string): Promise<ValueChange[]> {
  if (inTauri()) return invoke<ValueChange[]>("assign_knob", { ctl, target });
  const t = need();
  const n = t.get(target);
  if (!t.get(`${ctl}\\lnk1`)) throw new Error(`${ctl}: not a controller`);
  if (target && !(n && n.type === "float" && target.startsWith("root\\app\\") && isEditable(n))) throw new Error(`${target}: not a parameter that can be assigned`);
  const out = ["lnk1", "lnk2", "lnk3"].map((k, i) => ({ path: `${ctl}\\${k}`, value: i === 0 ? target : "" })).filter((c) => t.get(c.path));
  t.apply(out);
  return out;
}

export interface ControllerLink { slot: number; cc: number; target: string; min: number; max: number }

/**
 * Point a MIDI CC at a parameter through one of the pedal's controllers: its source becomes MIDI CC, its address `cc`
 * (32-127) and link `slot` (1-3) gets `target` and the range `min`..`max` percent; a target of "" only clears that link.
 * A controller has one address, so another CC is refused while its other links are in use. Simulator only: the tree shows
 * these nodes but no write to them was tried on the pedal.
 */
export async function assignController(ctl: string, link: ControllerLink): Promise<ValueChange[]> {
  if (inTauri()) return invoke<ValueChange[]>("assign_controller", { ctl, ...link });
  const t = need();
  const { slot, cc, target, min, max } = link;
  if (!/\\ctl\d+$/.test(ctl) || !t.get(`${ctl}\\src`) || !t.get(`${ctl}\\opt1_address`)) throw new Error(`${ctl}: not a controller`);
  const srcNode = t.get(`${ctl}\\src`)!;
  if (!Array.isArray(srcNode.meta.options) || !srcNode.meta.options.includes(srcNode.value)) throw new Error(`${ctl} has not been set up (its source is not valid): set it up in VoidX first`);
  const lnk = `${ctl}\\lnk${slot}\\lnk`;
  if (!Number.isInteger(slot) || slot < 1 || slot > 3 || !t.get(lnk)) throw new Error(`${ctl}: no link ${slot}`);
  const out: ValueChange[] = [];
  if (target) {
    if (!Number.isInteger(cc) || cc < 32 || cc > 127) throw new Error("a controller listens to CC 32 to 127");
    if (![min, max].every((x) => Number.isFinite(x) && x >= 0 && x <= 100)) throw new Error("a link's range goes from 0 to 100 percent");
    const n = t.get(target);
    if (!(n && isLinkable(n) && target.startsWith("root\\app\\") && !/\\ctl\d+\\/.test(target) && isEditable(n))) throw new Error(`${target}: not a parameter that can be assigned`);
    const busy = [1, 2, 3].some((k) => k !== slot && typeof t.get(`${ctl}\\lnk${k}\\lnk`)?.value === "string" && t.get(String(t.get(`${ctl}\\lnk${k}\\lnk`)?.value)));
    if (busy && Math.round(Number(t.get(`${ctl}\\opt1_address`)?.value)) !== cc) throw new Error(`${ctl} already answers to another CC for its other links; clear them first`);
    out.push({ path: `${ctl}\\src`, value: "MIDI CC" }, { path: `${ctl}\\opt1_address`, value: cc });
  }
  out.push({ path: lnk, value: target });
  if (target) out.push({ path: `${ctl}\\lnk${slot}\\min`, value: min }, { path: `${ctl}\\lnk${slot}\\max`, value: max });
  t.apply(out);
  return out;
}

export interface MidiResult { note: string; changes: ValueChange[] }

/**
 * Send a MIDI test message (channel 1-16). Simulator only: a real pedal takes MIDI on its own input,
 * which the app cannot reach yet. The note says what the pedal did with it.
 */
export async function sendMidi(kind: "pc" | "cc", channel: number, number: number, value = 0): Promise<MidiResult> {
  if (inTauri()) return invoke<MidiResult>("send_midi", { kind, channel, number, value });
  const t = need();
  if (!Number.isInteger(channel) || channel < 1 || channel > 16) throw new Error("MIDI channel must be 1 to 16");
  if (![number, value].every((x) => Number.isInteger(x) && x >= 0 && x <= 127)) throw new Error("MIDI numbers and values must be 0 to 127");
  const listens = Number(t.get("root\\settings\\misc\\midi_a")?.value ?? 0);
  if (channel - 1 !== listens) return { note: `ignored: the pedal listens on channel ${listens + 1}`, changes: [] };
  const ctrls = [...t.nodes.values()].filter((n) => n.type === "ctrl");
  const switched = async (name: string): Promise<MidiResult> => ({ note: `switched to preset ${name}`, changes: await selectPreset(name) });
  const list = ((t.get("root\\presets")?.value as string[]) ?? []);
  if (kind === "pc") {
    const prog = ctrls.find((n) => n.meta.src === "midipc")?.value;
    const slot = Array.isArray(prog) ? prog.findIndex((p: number, i: number) => p === number && (i === 0 || number !== 0)) : -1;
    return list[slot] ? switched(list[slot]) : { note: `ignored: no preset answers to PC ${number}`, changes: [] };
  }
  const target = ctrls.find((n) => n.meta.src === "midicc" && Number(n.value) === number)?.meta.ref as string | undefined;
  if (!target) {
    const changes: ValueChange[] = [];
    for (const c of controllersOf(t)) {
      if (c.source !== "MIDI CC" || c.cc !== number) continue; // `cc` is already rounded
      for (const l of c.links) {
        const p = t.get(l.path);
        const frac = (l.min + (l.max - l.min) * (value / 127)) / 100;
        if (p?.type === "float") { const { min = 0, max = 1 } = p.meta; changes.push({ path: l.path, value: min + (max - min) * frac }); }
        else if (p && isLinkable(p)) changes.push({ path: l.path, value: frac >= 0.5 ? "ON" : "OFF" });
      }
    }
    if (!changes.length) return { note: `ignored: no control is mapped to CC ${number}`, changes: [] };
    t.apply(changes);
    return { note: changes.map((c) => `set ${c.path} ${typeof c.value === "number" ? `to ${c.value.toFixed(2)}` : c.value}`).join("; "), changes };
  }
  if (target === "root\\pst_up" || target === "root\\pst_down") {
    const names = list.filter(Boolean);
    const i = names.indexOf(String(t.get(PRESET)?.value));
    const next = names[(i + (target.endsWith("up") ? 1 : -1) + names.length) % names.length];
    return switched(next);
  }
  const n = t.get(target);
  let v: unknown;
  if (n?.type === "enum" && Array.isArray(n.meta.options) && n.meta.options.includes("ON") && n.meta.options.includes("OFF")) v = value >= 64 ? "ON" : "OFF";
  else if (n?.type === "float") { const { min = 0, max = 1 } = n.meta; v = min + (max - min) * (value / 127); }
  else return { note: `ignored: CC ${number} targets something it cannot set`, changes: [] };
  t.apply([{ path: target, value: v }]);
  return { note: `set ${target} ${typeof v === "number" ? `to ${v.toFixed(2)}` : v}`, changes: [{ path: target, value: v }] };
}

/** Swap two presets' slots. Simulator only, like reorder. */
export async function swapPresets(a: number, b: number): Promise<ValueChange[]> {
  if (inTauri()) return invoke<ValueChange[]>("swap_presets", { a, b });
  const t = need();
  const list = [...(t.get("root\\presets")?.value as string[])];
  if (!(a >= 0 && b >= 0 && a < list.length && b < list.length)) throw new Error("preset index out of range");
  [list[a], list[b]] = [list[b], list[a]];
  t.apply([{ path: "root\\presets", value: list }]);
  return [{ path: "root\\presets", value: list }];
}

/** Browser demo only: stands in for the pedal's Wi-Fi state. */
let demoWifi = "DISCONNECTED";

/** Give the pedal a Wi-Fi network; resolves to the pedal's state afterwards. Values are never kept. */
export async function joinWifi(ssid: string, password: string): Promise<string> {
  if (inTauri()) return invoke<string>("join_wifi", { ssid, password });
  if (!ssid || ssid.length > 32) throw new Error("the network name must be 1 to 32 characters");
  if (password && (password.length < 8 || password.length > 63)) throw new Error("the password must be 8 to 63 characters (or empty for an open network)");
  return (demoWifi = "CONNECTED");
}

export async function wifiState(): Promise<string> {
  return inTauri() ? invoke<string>("wifi_state") : demoWifi;
}

export async function disconnect(): Promise<void> {
  demo = null;
  demoWifi = "DISCONNECTED";
  if (inTauri()) await invoke("disconnect");
}

/** The connection types this build can open (the iPad and Android builds have no USB; Android has no Bluetooth). */
export async function availableSources(): Promise<string[]> {
  const all = ["usb", "ble", "wifi", "sim"];
  return inTauri() ? invoke<string[]>("available_sources").then((s) => (Array.isArray(s) ? s : all)).catch(() => all) : all;
}

/** Switch the diagnostics log on or off (desktop and mobile app only; the browser build has none). */
export async function setDiagnostics(on: boolean): Promise<void> {
  if (inTauri()) await invoke<void>("diagnostics_set", { on });
}

/** The recorded diagnostics log as text (empty in the browser build). */
export async function diagnosticsReport(): Promise<string> {
  return inTauri() ? invoke<string>("diagnostics_report") : "";
}

export async function clearDiagnostics(): Promise<void> {
  if (inTauri()) await invoke<void>("diagnostics_clear");
}

/** Whether the start screen should include Bluetooth in its first scan (release builds). */
export async function bluetoothDefault(): Promise<boolean> {
  return inTauri() ? invoke<boolean>("bluetooth_default").catch(() => false) : false;
}

/**
 * Save text as a file, asking the user where. The desktop app shows the system Save dialog (it starts in Downloads with
 * `fileName`); a browser with the File System Access API shows its own; any other browser downloads the file the way the
 * browser is set up to. Resolves to the path or file name, or `null` when the user cancelled.
 */
export async function saveTextFile(fileName: string, text: string): Promise<string | null> {
  if (inTauri()) return invoke<string | null>("save_export", { fileName, contents: text });
  const picker = (window as unknown as { showSaveFilePicker?: (o: unknown) => Promise<{ name: string; createWritable(): Promise<{ write(t: string): Promise<void>; close(): Promise<void> }> }> }).showSaveFilePicker;
  if (picker) {
    try {
      const h = await picker.call(window, { suggestedName: fileName, types: [{ description: "JSON", accept: { "application/json": [".json"] } }] });
      const w = await h.createWritable();
      await w.write(text);
      await w.close();
      return h.name;
    } catch (e) {
      if (e instanceof DOMException && e.name === "AbortError") return null;
      throw e;
    }
  }
  const url = URL.createObjectURL(new Blob([text], { type: "application/json" }));
  try {
    const a = document.createElement("a");
    a.href = url;
    a.download = fileName;
    a.click();
  } finally {
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  }
  return fileName;
}

export interface MidiSeen { channel: number; cc: number; value: number }
export interface BridgeRuleDto { channel: number | null; cc: number; target: string; min: number; max: number }

/** MIDI input ports of this computer (desktop app only). */
export async function bridgePorts(): Promise<string[]> {
  return inTauri() ? invoke<string[]>("bridge_ports") : [];
}

/**
 * Listen on every MIDI input port except those named in `exclude` and write each CC that matches a rule straight to its
 * parameter. Live only: nothing is stored on the pedal. `on.skipped` gets the ports that could not be opened. Returns a
 * function that stops listening for the events (the bridge itself is stopped with `bridgeStop`).
 */
export async function bridgeStart(exclude: string[], rules: BridgeRuleDto[], on: { change: (c: ValueChange[]) => void; seen: (s: MidiSeen) => void; error: (m: string) => void; skipped?: (ports: string[]) => void }): Promise<() => void> {
  if (!inTauri()) throw new Error("The MIDI bridge needs the desktop app");
  const { listen } = await import("@tauri-apps/api/event");
  const offs: (() => void)[] = [];
  try {
    offs.push(await listen<ValueChange[]>("bridge-change", (e) => on.change(e.payload)));
    offs.push(await listen<MidiSeen>("bridge-midi", (e) => on.seen(e.payload)));
    offs.push(await listen<string>("bridge-error", (e) => on.error(String(e.payload))));
    const skipped = await invoke<string[] | undefined>("bridge_start", { exclude, rules });
    if (skipped?.length) on.skipped?.(skipped);
  } catch (e) {
    offs.forEach((f) => f());
    throw e;
  }
  return () => offs.forEach((f) => f());
}
export const bridgeSetRules = (rules: BridgeRuleDto[]) => (inTauri() ? invoke<void>("bridge_set_rules", { rules }) : Promise.resolve());
export const bridgeStop = () => (inTauri() ? invoke<void>("bridge_stop") : Promise.resolve());
