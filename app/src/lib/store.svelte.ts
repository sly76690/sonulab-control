import * as api from "./api";
import type { Looked, Transport } from "./transports";
import type { TunerSample } from "./tuner";
import { GLOBAL_EQ } from "./globalEq";
import { Tree, footswitchCount, currentPreset, presetList as presetListOf, presetSlots, isBlockOn, isEditable, validateWrite } from "./model";
import { lockedNotice, inParallel, leftParallel, parallelLane, ROUTER, chainToValue, inserted, insertedAt, moved, parseChain, removed, seriesGroup, swapped, withLink } from "./chain";
import { availability, effectiveBlock, freeInstance, type PickerEntry } from "./blocks";
import { applyAppearance, checkedAccent, loadAccent, loadControlStyle, loadDevMode, saveDevMode, loadChainView, saveChainView, type ChainView, type BridgeRule, loadSidebar, loadTheme, saveAccent, saveControlStyle, saveSidebar, saveTheme, type ControlStyle, type Theme, type TunerStyle } from "./prefs";
import { hardwareBlock } from "./policy";
import { t, type MessageKey } from "./i18n.svelte";
import { bandResetChanges, type BandReset } from "./eqBand";
import { UndoCompare } from "./undo.svelte";
import { pathLabel, type Snapshot } from "./snapshot";
import { loadSetlists } from "./library";
import type { LibraryEntry, Setlist, SetlistItem } from "./library";
import type { IncomingPdf } from "./transfer";
import { SnapshotLibrary } from "./library.svelte";
import { Templates } from "./templates.svelte";
import type { BlockTemplate, TemplateEntry } from "./blockTemplate";
import { Setlists } from "./setlists.svelte";
import { MidiBridge } from "./bridge.svelte";
import { KNOB_CONTROLLERS } from "./live";
import { TunerLive, type View } from "./tunerlive.svelte";
export { hardwareWritable } from "./policy";
const POLL_MS = 1500;
/** How often to look for other transports while connected (each look listens on the network for a few seconds). */
export const TRANSPORT_LOOK_MS = 45_000;
/** How long a notice stays on screen. */
export const NOTICE_MS = 3000;
/** At most this many notices show at once; the oldest goes first. */
export const MAX_NOTICES = 4;
export { LIVE_POLL_MS } from "./tunerlive.svelte";
/** Minimum gap between writes to one node while dragging (~25/s). */
export const WRITE_INTERVAL_MS = 40;

interface Pending {
  /** Latest wanted value (optimistic, already shown). */
  latest: unknown;
  /** Last value the device confirmed; restored on error. */
  confirmed: unknown;
  /** The value before the first edit of this burst (what undo goes back to). */
  origin: unknown;
  inflight: boolean;
  timer?: ReturnType<typeof setTimeout>;
}

/** Device-wide settings and the global Master volume/tempo/EQ are not part of the preset being edited. */
export const affectsPreset = (path: string) =>
  !path.startsWith("root\\settings\\") && path !== "root\\app\\output\\vol" && path !== "root\\app\\output\\tempo_bpm"
  && !path.startsWith(GLOBAL_EQ + "\\");

/**
 * The tuner's power and reference pitch are performance controls, like switching presets: they work
 * while the editing lock is on. Nothing else gets this exemption.
 */
export const LOCK_EXEMPT = new Set(["root\\settings\\tuner\\on_off", "root\\settings\\tuner\\tuner\\ref"]);

export type DiscardVerb = "switch" | "disconnect" | "reorder" | "create" | "quit";
export interface DiscardPrompt {
  preset: string;
  verb: DiscardVerb;
  /** The preset being switched to, for the "switch" message. */
  target?: string;
  /** Asked from Live mode: a plain "edits will be lost" warning with Discard / Cancel (never Save). */
  live?: boolean;
  /** Whether the Save option is offered (see `canSave`). */
  canSave: boolean;
}

/** The English phrase a caller gives `requireEditing` ("save presets") mapped to its translated phrase. */
const EDIT_PHRASE: Record<string, MessageKey> = {
  "run device actions": "editor.need.deviceActions", "change models": "editor.need.models", "rearrange effects": "editor.need.rearrange",
  "remove effects": "editor.need.remove", "change the routing": "editor.need.routing", "replace effects": "editor.need.replace",
  "add effects": "editor.need.add", "turn effects on or off": "editor.need.onOff", "tap the tempo": "editor.need.tap",
  "save presets": "editor.need.savePresets", "create presets": "editor.need.createPresets", "delete presets": "editor.need.deletePresets",
  "assign knobs": "editor.need.knobs", "assign controllers": "editor.need.controllers", "reorder presets": "editor.need.reorderPresets",
  "send MIDI": "editor.need.midi", "reset the band's gain": "editor.need.bandGain", "reset the band": "editor.need.band",
  undo: "editor.need.undo", redo: "editor.need.redo", save: "editor.need.save", compare: "editor.need.compare",
  "switch this block": "editor.need.switchBlock", "recall effect templates": "editor.need.recallTemplates",
  "flatten the Global EQ": "editor.need.flattenGeq", "flatten the EQ": "editor.need.flattenEq",
  "change the Wi-Fi network": "editor.need.wifi", "apply a preset": "editor.need.applyPreset",
};
/** What a user is turning editing on for, in the current language: a known phrase, or "change X" / "reset X" for a control. */
function editingPhrase(what: string): string {
  const key = EDIT_PHRASE[what];
  if (key) return t(key);
  const m = /^(change|reset) (.+)$/.exec(what);
  return m ? t(m[1] === "change" ? "editor.need.change" : "editor.need.reset", { name: m[2] }) : what;
}


class AppStore {
  status = $state<"idle" | "connecting" | "connected">("idle");
  error = $state("");
  source = $state<api.Source | null>(null);
  name = $state("");
  version = $state("");
  tree = $state.raw<Tree | null>(null);
  /** Bumped whenever values change so derived views re-read the (mutable) tree. */
  rev = $state(0);
  selected = $state<string | null>(null);
  /** The padlock: unlocked (true) at the start of every connection, never persisted; lock it for live use. */
  editing = $state(false);
  /** Sliders or dials; remembered across sessions. */
  controlStyle = $state<ControlStyle>(loadControlStyle());
  /** Appearance: remembered on this computer, applied to the page straight away. */
  theme = $state<Theme>(loadTheme());
  accent = $state<string>(loadAccent());
  /** Development features (e.g. editing MIDI assignments); off by default and remembered. */
  devMode = $state<boolean>(loadDevMode());
  setDevMode(on: boolean) { this.devMode = on; saveDevMode(on); }
  /** How the chain is shown: tile grid (default) or scrolling faceplates; remembered. */
  chainView = $state<ChainView>(loadChainView());
  setChainView(v: ChainView) { this.chainView = v; saveChainView(v); }
  get facesView(): boolean { return this.chainView === "faces"; }

  /** MIDI bridge (desktop app); see bridge.svelte.ts. The members below forward to it. */
  readonly #bridge = new MidiBridge({ connected: () => !!this.tree, applyChanges: (c) => this.#applyChanges(c), setNotice: (t) => { this.notice = t; } });
  get bridgeOff() { return this.#bridge.off; }
  set bridgeOff(v) { this.#bridge.off = v; }
  get bridgeRules() { return this.#bridge.rules; }
  set bridgeRules(v) { this.#bridge.rules = v; }
  get bridgeOn() { return this.#bridge.on; }
  set bridgeOn(v) { this.#bridge.on = v; }
  get bridgeError() { return this.#bridge.error; }
  set bridgeError(v) { this.#bridge.error = v; }
  get bridgeSeen() { return this.#bridge.seen; }
  set bridgeSeen(v) { this.#bridge.seen = v; }
  /** The rule being learned: the next CC seen on the port fills in its channel and CC. */
  get bridgeLearn() { return this.#bridge.learn; }
  set bridgeLearn(v) { this.#bridge.learn = v; }
  setBridgeRules(rules: BridgeRule[]) { return this.#bridge.setRules(rules); }
  setBridgePortOn(port: string, on: boolean) { this.#bridge.setPortOn(port, on); }
  exportBridgeRules() { return this.#bridge.exportRules(); }
  importBridgeRules(text: string) { return this.#bridge.importRules(text); }
  startBridge() { return this.#bridge.start(); }
  stopBridge() { return this.#bridge.stop(); }
  /**
   * Whether to show features that are not confirmed on a real pedal yet (model select, Settings actions, the MIDI test,
   * knob assignment). They work in the simulator and the demo, so they show there; on a pedal they stay hidden until
   * "Development features" is on, and `hardwareBlock` still refuses what the pedal has not been shown to take.
   */
  get unconfirmedUi(): boolean { return this.devMode || this.source === "sim"; }
  /** Sidebar visibility on wide/medium screens; remembered per device. */
  sidebarOpen = $state(true);
  /** Sidebar drawer on narrow screens; never remembered. */
  drawerOpen = $state(false);
  /**
   * Hints (not errors), e.g. "turn on editing", "Undid: ...". They stack, newest last, and each hides itself after
   * `NOTICE_MS`; saying the same thing again restarts that one's clock instead of adding a copy. Errors (`writeError`)
   * stay until dismissed.
   */
  notices = $state<{ id: number; text: string }[]>([]);
  #noticeId = 0;
  #noticeTimers = new Map<number, ReturnType<typeof setTimeout>>();
  /** The newest notice's text ("" when none). Assigning adds a notice; assigning "" clears them all. */
  get notice() { return this.notices[this.notices.length - 1]?.text ?? ""; }
  set notice(v: string) {
    if (!v) { this.dismissNotice(); return; }
    const same = this.notices.find((n) => n.text === v);
    const id = same?.id ?? ++this.#noticeId;
    clearTimeout(this.#noticeTimers.get(id));
    const rest = this.notices.filter((n) => n.id !== id);
    this.notices = [...rest, { id, text: v }].slice(-MAX_NOTICES);
    this.#noticeTimers.set(id, setTimeout(() => this.dismissNotice(id), NOTICE_MS));
  }

  /** True while a preset switch or chain write is in flight; only one runs at a time. */
  busy = $state(false);
  /** Last failed write, shown dismissibly. */
  writeError = $state("");
  /**
   * Unsaved edits on the current preset. The pedal has no dirty flag, so this is tracked here:
   * set by any successful parameter, chain or model write; cleared by a preset load, a save or (dis)connecting.
   */
  dirty = $state(false);
  /** The "Save changes?" question while one is open. */
  prompt = $state<DiscardPrompt | null>(null);
  /** The name box for creating a preset in an empty slot while one is open. */
  /** `copyOf` set: Save as (a copy of that preset, with any unsaved edits if it is the active one); otherwise a blank new preset. */
  nameDialog = $state<{ slot: number; value: string; copyOf?: string } | null>(null);
  /** The "Delete this preset?" question while one is open. */
  deleteDialog = $state<{ slot: number; name: string } | null>(null);
  /** Main view or the full-screen Settings sheet, and which of its sections is open. */
  view = $state<View>("main");
  settingsSection = $state(0);

  // ---- Undo, redo, A/B compare and snapshot apply (undo.svelte.ts) ----
  readonly #undo = new UndoCompare({
    tree: () => this.tree, version: () => this.version, source: () => this.source,
    busy: () => this.busy, dirty: () => this.dirty, setDirty: (v) => { this.dirty = v; },
    setNotice: (t) => { this.notice = t; }, notice: () => this.notice,
    writeError: () => this.writeError, setWriteError: (t) => { this.writeError = t; },
    requireEditing: (w) => this.requireEditing(w),
    writeChain: (build) => this.#writeChain(build),
    selectModel: (p, n) => this.selectModel(p, n),
    setValue: (p, v) => this.setValue(p, v),
    idle: () => this.#idle(),
    confirmDiscard: (v) => this.confirmDiscard(v),
    exclusive: (fn) => this.#exclusive(fn),
    applyChanges: (c) => this.#applyChanges(c),
    savePreset: () => this.savePreset(),
    markStored: () => { this.dirty = false; this.#resetHistory(); },
    rev: () => this.rev,
  });
  readonly history = this.#undo.history;
  get canUndo() { return this.#undo.canUndo; }
  get canRedo() { return this.#undo.canRedo; }
  get undoLabel() { return this.#undo.undoLabel; }
  get redoLabel() { return this.#undo.redoLabel; }
  get compare() { return this.#undo.compare; }
  set compare(v) { this.#undo.compare = v; }
  get applyReport() { return this.#undo.applyReport; }
  set applyReport(v) { this.#undo.applyReport = v; }
  undo() { return this.#undo.undo(); }
  redo() { return this.#undo.redo(); }
  toggleCompare() { return this.#undo.toggleCompare(); }
  diffFromSaved() { return this.#undo.diffFromSaved(); }
  currentSnapshot(name?: string) { return this.#undo.currentSnapshot(name); }
  diffWithCurrent(snap: Snapshot) { return this.#undo.diffWithCurrent(snap); }
  applySnapshot(snap: Snapshot) { return this.#undo.applySnapshot(snap); }
  importAsNew(snap: Snapshot) { return this.#undo.importAsNew(snap); }
  /** Run a keyboard shortcut chosen by `shortcutFor`; true when it did something that should stop the key's default. */
  runShortcut(a: "undo" | "redo" | "save" | "compare"): boolean {
    if (this.status !== "connected" || this.view !== "main" || this.prompt || this.nameDialog || this.deleteDialog) return false;
    if (a === "undo") void this.undo();
    else if (a === "redo") void this.redo();
    else if (a === "save") void this.savePreset();
    else void this.toggleCompare();
    return true;
  }
  #resetHistory() { this.#undo.reset(); }
  #idleWaiters: (() => void)[] = [];
  #notifyIdle() {
    if (this.#pending.size) return;
    const w = this.#idleWaiters.splice(0);
    for (const f of w) f();
  }
  /** Resolves once every queued parameter write has been confirmed or has failed. */
  #idle(): Promise<void> {
    if (!this.#pending.size) return Promise.resolve();
    return new Promise((r) => this.#idleWaiters.push(r));
  }

  /** Docked editor height in px once dragged (null = fill the space). Session-only. */
  editorHeight = $state<number | null>(null);
  
  recovering = $state(false);
  #generation = 0;
  #connecting: Promise<void> | null = null;
  #disconnecting: Promise<void> | null = null;
  #lock: Promise<void> = Promise.resolve();
  #pending = new Map<string, Pending>();
  /** When each node was last written, kept after confirmation so throttling spans drags. */
  #lastSent = new Map<string, number>();
  #timer: ReturnType<typeof setInterval> | undefined;
  #busy = false;
  /** When the last preset/chain/model operation finished; a poll that started earlier may be stale. */
  #lastExclusiveEnd = 0;

  /** Which kind of connection is being made, for the progress indicator. */
  connectingSource = $state<api.Source | null>(null);

  /** The step a connect is on and how much of the pedal's reply has arrived, from the desktop app's events. */
  connectStage = $state("");
  connectBytes = $state(0);
  /** `Date.now()` of the last sign of life from the pedal's side, so the screen can say when it goes quiet. */
  connectHeard = $state(0);

  /** Where the last connect went (the Wi-Fi `host:port` or USB port), so a failed switch can go back. */
  #connAddress: string | undefined;
  /** What the last look for pedals found, and which transports it covered. */
  looked = $state<Looked>({ found: [], checked: false, bluetooth: false });
  /** When the last look for other transports finished (ms since the epoch; 0 before one). */
  lastLookAt = 0;
  #looking = false;
  /** The transport being switched to; set from the click until the new connection is up or has failed. */
  switching = $state<Transport | null>(null);
  supportedSources = $state<string[]>(["usb", "ble", "wifi"]);

  async connect(source: api.Source, address?: string) {
    if (this.recovering) return;
    const requested = this.#generation;
    if (this.#disconnecting) {
      await this.#disconnecting;
      if (requested !== this.#generation) return;
    }
    if (this.#connecting) {
      await this.#connecting;
      if (requested !== this.#generation || this.#disconnecting || this.tree) return;
    }
    const task = this.#connectOnce(source, address);
    this.#connecting = task;
    try {
      await task;
    } finally {
      if (this.#connecting === task) this.#connecting = null;
    }
  }

  async #connectOnce(source: api.Source, address?: string) {
    const generation = ++this.#generation;
    this.#connAddress = address;
    this.status = "connecting";
    this.connectingSource = source;
    this.error = "";
    this.connectStage = "";
    this.connectBytes = 0;
    this.connectHeard = Date.now();
    const off = await api
      .onConnectProgress((p) => {
        if (generation !== this.#generation) return;
        this.connectHeard = Date.now();
        if (p.stage !== undefined) {
          this.connectStage = p.stage;
          this.connectBytes = 0;
        }
        if (p.bytes !== undefined) this.connectBytes = p.bytes;
      })
      .catch(() => () => {});
    try {
      if (generation !== this.#generation) return;
      const snap = await api.connect(source, address);
      if (generation !== this.#generation) return;
      const tree = new Tree(snap.nodes);
      this.source = snap.source;
      this.name = snap.name;
      this.version = snap.version;
      this.tree = tree;
      this.sidebarOpen = loadSidebar(snap.name);
      this.drawerOpen = false;
      this.selected = null; // nothing selected: the chain fills the screen until a block is clicked
      this.dirty = false;
      this.#resetHistory();
      this.setlists = loadSetlists(snap.name);
      this.editing = true;
      this.status = "connected";
      this.#startPolling();
    } catch (e) {
      if (generation !== this.#generation) return;
      this.status = "idle";
      this.error = e instanceof Error ? e.message : String(e);
    } finally {
      off();
      if (generation === this.#generation) {
        this.connectingSource = null;
        this.connectStage = "";
        this.connectBytes = 0;
      }
    }
  }

  /** Look again for the pedal over each transport (Bluetooth only where the build scans it on its own). */
  async refreshTransports() {
    if (this.status !== "connected" || this.source === "sim" || this.switching || this.#looking) return;
    this.#looking = true; // a look takes seconds: never start a second one on top of it
    try {
      const bluetooth = this.source !== "ble" && (await api.bluetoothDefault()) === true;
      const found = await api.scan(bluetooth).catch(() => null);
      if (found === null || this.status !== "connected" || this.switching) return;
      this.looked = { found, checked: true, bluetooth };
      this.lastLookAt = Date.now();
    } finally {
      this.#looking = false;
    }
  }

  /**
   * Move to another transport by disconnecting and connecting again. Nothing is written to the pedal and
   * nothing switches by itself. If the new connection fails the previous one is reopened when possible.
   */
  async switchTo(target: Transport) {
    const prev = this.source;
    if (this.status !== "connected" || this.switching || prev === null || prev === "sim" || prev === target) return;
    const address = this.looked.found.find((d) => d.source === target)?.address ?? undefined;
    const before = this.#connAddress;
    if (!(await this.confirmDiscard("disconnect"))) return;
    this.switching = target;
    try {
      await this.disconnect();
      await this.connect(target, address);
      if (this.status === "connected") return;
      const why = this.error || t("editor.msg.noReply");
      await this.connect(prev, before);
      const back = this.status === "connected";
      const is = (t: string) => api.sourceLabel(t as api.Source);
      if (back) this.notice = t("editor.msg.switchFailBack", { target: is(target), why, prev: is(prev) });
      else this.error = t("editor.msg.switchFail", { target: is(target), why, prev: is(prev), error: this.error });
    } finally {
      this.switching = null;
    }
  }

  async disconnect() {
    if (this.#disconnecting) return this.#disconnecting;
    const task = this.#disconnectOnce();
    this.#disconnecting = task;
    try {
      await task;
    } finally {
      if (this.#disconnecting === task) this.#disconnecting = null;
    }
  }

  async #disconnectOnce() {
    ++this.#generation;
    this.recovering = false;
    this.#busy = false;
    this.tree = null;
    this.#stopPolling();
    this.#clearPending();
    this.editing = false;
    this.writeError = "";
    this.notice = "";
    this.busy = false;
    this.dirty = false;
    this.#undo.clear();
    this.backup = null;
    this.midiLog = [];
    this.nameDialog = null;
    this.deleteDialog = null;
    this.#tl.stopTunerPoll();
    this.#tl.stopLive();
    await this.stopBridge().catch(() => {});
    this.view = "main";
    this.settingsSection = 0;
    this.editorHeight = null;
    this.#answer("cancel");
    await api.disconnect().catch(() => {});
    this.status = "idle";
    this.tree = null;
    this.selected = null;
    this.connectingSource = null;
    this.connectStage = "";
    this.connectBytes = 0;
  }

  /** Saving writes the current preset slot; allowed on every connection (the pedal is read back after). */
  /** Footswitches on the connected unit (3 on the PRO: banks of A, B, C; 1 on the Core: no banks). */
  get footswitches(): 1 | 3 {
    void this.rev;
    return footswitchCount(this.tree);
  }

  get canSave() {
    return this.source !== null;
  }

  /**
   * Call before anything that would throw away unsaved edits. Resolves true when it is fine to go on
   * (nothing to lose, or the user saved / chose to discard), false when they cancelled or saving failed.
   */
  async confirmDiscard(verb: DiscardVerb, target?: string): Promise<boolean> {
    if (!this.dirty || !this.tree) return true;
    if (this.prompt) return false;
    this.prompt = { preset: currentPreset(this.tree), verb, target, canSave: this.canSave && this.view !== "live", live: this.view === "live" };
    const choice = await new Promise<"save" | "discard" | "cancel">((r) => (this.#resolvePrompt = r));
    this.prompt = null;
    if (choice === "cancel") return false;
    if (choice === "save") return this.savePreset();
    return true;
  }
  #resolvePrompt: ((c: "save" | "discard" | "cancel") => void) | null = null;
  #answer(c: "save" | "discard" | "cancel") {
    const r = this.#resolvePrompt;
    this.#resolvePrompt = null;
    r?.(c);
  }
  answerPrompt(c: "save" | "discard" | "cancel") {
    if (c === "save" && !this.prompt?.canSave) return;
    this.#answer(c);
  }

  // ---- Tuner and Live mode (tunerlive.svelte.ts) ----
  readonly #tl = new TunerLive({
    view: () => this.view, setView: (v) => { this.view = v; },
    connected: () => this.status === "connected",
    tree: () => this.tree,
    editing: () => this.editing, setEditing: (on) => this.setEditing(on),
    writing: () => this.busy,
    tryLock: () => { if (this.#busy) return false; this.#busy = true; return true; },
    unlock: () => { this.#busy = false; },
    applyChanges: (c) => this.#applyChanges(c),
    setNotice: (t) => { this.notice = t; },
    setValue: (p, v) => this.setValue(p, v),
  });
  readonly tuner = this.#tl.tuner;
  get tunerStyle() { return this.#tl.tunerStyle; }
  set tunerStyle(v) { this.#tl.tunerStyle = v; }
  openTuner() { this.#tl.openTuner(); }
  tunerSample(s: TunerSample, now = performance.now()) { this.#tl.tunerSample(s, now); }
  setTunerStyle(v: TunerStyle) { this.#tl.setTunerStyle(v); }
  closeTuner() { this.#tl.closeTuner(); }
  enterLive() { this.#tl.enterLive(); }
  exitLive() { this.#tl.exitLive(); }
  openSettings() { this.view = "settings"; }
  closeSettings() { this.view = "main"; }

  /**
   * Device actions (Clear Chain, Load Default Chain, Factory reset). Not enabled yet in the simulator
   * or on hardware: the real action protocol is unconfirmed, so nothing is written.
   */
  runAction(_path: string): boolean {
    if (!this.requireEditing("run device actions")) return false;
    const why = hardwareBlock(this.source, "action");
    this.notice = why ?? t("editor.msg.notEnabled");
    return false;
  }

  /** Disconnect from the title bar; asks first if there are unsaved edits. */
  async requestDisconnect() {
    if (await this.confirmDiscard("disconnect")) await this.disconnect();
  }

  select(path: string) {
    this.selected = path;
  }

  /** Close the editor pane: nothing stays selected and the chain takes the whole screen again. */
  closeEditor() {
    this.selected = null;
  }

  setTheme(v: Theme) {
    this.theme = v;
    saveTheme(v);
    applyAppearance(this.theme, this.accent);
  }

  /** The design's swatches apply as they are; any other colour white text cannot be read on is darkened (or replaced by the default). */
  setAccent(hex: string) {
    this.accent = checkedAccent(hex);
    saveAccent(this.accent);
    applyAppearance(this.theme, this.accent);
  }

  setControlStyle(v: ControlStyle) {
    this.controlStyle = v;
    saveControlStyle(v);
  }

  toggleSidebar(narrow: boolean) {
    if (narrow) { this.drawerOpen = !this.drawerOpen; return; }
    this.sidebarOpen = !this.sidebarOpen;
    saveSidebar(this.name, this.sidebarOpen);
  }

  setEditing(on: boolean) {
    // Turning editing off leaves queued writes to finish; their final values are still sent.
    this.editing = on && this.status === "connected";
    if (this.status !== "connected") return;
    // The backend keeps its own lock; writes wait for it to be in step with the UI.
    this.#lock = api.setEditing(this.editing).catch((e) => {
      this.editing = false;
      this.writeError = e instanceof Error ? e.message : String(e);
    });
  }

  /** Hide one notice, or all of them without an id. */
  dismissNotice(id?: number) {
    for (const [k, t] of this.#noticeTimers) if (id === undefined || k === id) { clearTimeout(t); this.#noticeTimers.delete(k); }
    this.notices = id === undefined ? [] : this.notices.filter((n) => n.id !== id);
  }

  /** Tell the user why something is locked; returns true if editing is on. */
  requireEditing(what: string): boolean {
    if (this.editing) return true;
    this.notice = t("editor.msg.needEditing", { what: editingPhrase(what) });
    return false;
  }

  /** Run one preset/chain operation at a time; extra requests while busy are ignored. */
  async #exclusive(fn: () => Promise<void>): Promise<boolean> {
    if (this.busy || !this.tree || this.#disconnecting) return false;
    const generation = this.#generation;
    this.busy = true;
    try {
      await this.#lock;
      if (generation !== this.#generation) return false;
      await fn();
    } finally {
      if (generation === this.#generation) {
        this.busy = false;
        this.#lastExclusiveEnd = Date.now();
      }
    }
    return generation === this.#generation;
  }

  /** Apply device-reported changes to the tree. */
  #applyChanges(changes: { path: string; value: unknown }[]) {
    if (this.tree?.apply(changes)) this.rev++;
  }

  async selectPreset(name: string) {
    const tree = this.tree;
    if (!tree || tree.get("root\\app\\preset")?.value === name) return;
    if (!(await this.confirmDiscard("switch", name))) return;
    await this.#exclusive(async () => {
      const generation = this.#generation;
      const previous = tree.get("root\\app\\preset")?.value;
      this.#showValue(tree, "root\\app\\preset", name);
      try {
        this.#clearPending();
        const changes = await api.selectPreset(name);
        if (generation !== this.#generation) return;
        this.#applyChanges(changes);
        this.dirty = false;
        this.#resetHistory();
      } catch (e) {
        if (generation !== this.#generation) return;
        this.#showValue(tree, "root\\app\\preset", previous);
        this.writeError = e instanceof Error ? e.message : String(e);
      }
    });
  }

  /** Choose a model/IR by name. Simulator only until the write is confirmed on hardware. */
  async selectModel(path: string, name: string) {
    if (!this.requireEditing("change models")) return;
    const blocked = hardwareBlock(this.source, "model", path);
    if (blocked) { this.notice = blocked; return; }
    const tree = this.tree;
    const previous = tree?.get(path)?.value;
    if (!tree || previous === name) return;
    await this.#exclusive(async () => {
      const generation = this.#generation;
      this.#showValue(tree, path, name);
      try {
        const changes = await api.selectModel(path, name);
        if (generation !== this.#generation) return;
        this.#applyChanges(changes);
        this.dirty = true;
        if (!this.#undo.replaying) { this.history.record(path, previous, name, pathLabel(tree, path)); this.#undo.recorded(); }
      } catch (e) {
        if (generation !== this.#generation) return;
        this.#showValue(tree, path, previous);
        this.writeError = e instanceof Error ? e.message : String(e);
      }
    });
  }

  /** Step to the previous/next stored preset (title-bar arrows). */
  async stepPreset(dir: -1 | 1) {
    const tree = this.tree;
    if (!tree) return;
    const names = (Array.isArray(tree.get("root\\presets")?.value) ? (tree.get("root\\presets")!.value as string[]) : []).filter(Boolean);
    const i = names.indexOf(String(tree.get("root\\app\\preset")?.value));
    const next = names[i + dir];
    if (next) await this.selectPreset(next);
  }

  /** Apply a new chain optimistically; roll back if the device refuses it. */
  async #writeChain(build: (c: NonNullable<ReturnType<typeof parseChain>>, tree: Tree) => ReturnType<typeof parseChain>, then?: () => void) {
    const tree = this.tree;
    if (!tree) return false;
    const blocked = hardwareBlock(this.source, "chain");
    if (blocked) { this.notice = blocked; return false; }
    const current = parseChain(tree);
    if (!current) return false;
    let next;
    try {
      next = build(current, tree);
    } catch (e) {
      this.writeError = e instanceof Error ? e.message : String(e);
      return false;
    }
    if (!next) return false;
    const value = chainToValue(next);
    const before = tree.get(ROUTER)!.value;
    return this.#exclusive(async () => {
      const generation = this.#generation;
      this.#showValue(tree, ROUTER, value);
      try {
        const changes = await api.setChain(value);
        if (generation !== this.#generation) return;
        this.#applyChanges(changes);
        // The echo is not proof: the firmware enforces fixed slots and reverts such writes.
        // The backend reads the router back, so what it reports is what the pedal holds.
        const held = changes.find((c) => c.path === ROUTER)?.value;
        if (held !== undefined && JSON.stringify(held) !== JSON.stringify(value)) {
          this.notice = t("editor.msg.pedalKeptFixed");
          if (JSON.stringify(held) !== JSON.stringify(before)) { this.dirty = true; this.#recordChain(before, held); }
          return;
        }
        this.dirty = true;
        this.#recordChain(before, value);
        then?.();
      } catch (e) {
        if (generation !== this.#generation) return;
        this.#showValue(tree, ROUTER, before);
        this.writeError = e instanceof Error ? e.message : String(e);
      }
    });
  }

  #recordChain(before: unknown, after: unknown) {
    if (this.#undo.replaying) return;
    this.history.recordMany([{ path: ROUTER, before, after }], t("editor.undo.chain"));
    this.#undo.recorded();
  }

  moveBlock(from: number, to: number) {
    if (!this.requireEditing("rearrange effects")) return Promise.resolve(false);
    return this.#writeChain((c) => (from === to ? null : moved(c, from, to)), () => {
      const p = this.#chainPath(to);
      if (p && this.selected !== null) this.selected = p;
    });
  }

  removeBlock(slot: number) {
    if (!this.requireEditing("remove effects")) return Promise.resolve(false);
    const gone = this.tree && parseChain(this.tree)?.slots[slot];
    return this.#writeChain((c) => removed(c, slot), () => {
      if (gone && this.selected === gone) this.selected = null; // its editor goes with it
    });
  }

  /** Run the block in `slot` in parallel with the next block, or put that link back to Series. */
  setLink(slot: number, parallel: boolean) {
    if (!this.requireEditing("change the routing")) return Promise.resolve(false);
    return this.#writeChain((c) => withLink(c, slot, parallel));
  }

  /** Drop a block onto another: they trade places (the routing stays as it is). */
  swapBlocks(a: number, b: number) {
    if (!this.requireEditing("rearrange effects")) return Promise.resolve(false);
    return this.#writeChain((c) => swapped(c, a, b));
  }

  /** Open a new lane after the group that ends at `last` and put the block from `from` in it (parallel). */
  parallelLane(from: number, last: number) {
    if (!this.requireEditing("change the routing")) return Promise.resolve(false);
    return this.#writeChain((c, t) => parallelLane(c, from, last, t));
  }

  /** Every link inside a parallel group back to Series. */
  splitGroup(group: number[]) {
    if (!this.requireEditing("change the routing")) return Promise.resolve(false);
    return this.#writeChain((c) => seriesGroup(c, group));
  }

  /** Drop a block on a wire: take it out of its slot and insert it there (blocks shift, locked ones stay). */
  moveToWire(from: number, wire: number) {
    if (!this.requireEditing("rearrange effects")) return Promise.resolve(false);
    const tree = this.tree, chain = tree && parseChain(tree);
    const path = chain?.slots[from];
    if (!tree || !chain || !path) return Promise.resolve(false);
    if (chain.fixed[from]) { this.notice = lockedNotice(); return Promise.resolve(false); }
    if (wire === from || wire === from + 1) {
      // Already in that place: a block of a parallel group dropped beside its own group leaves the group (it stays here, in series).
      return inParallel(chain, from) ? this.#writeChain((c) => leftParallel(c, from)) : Promise.resolve(false);
    }
    try { insertedAt(removed(chain, from), wire, path, tree); } catch (e) {
      this.notice = e instanceof Error ? e.message : String(e);
      return Promise.resolve(false);
    }
    return this.#writeChain((c, t) => insertedAt(removed(c, from), wire, path, t), () => { if (this.selected !== null) this.selected = path; });
  }

  /**
   * Insert a picker entry into an empty slot (or, with `wire`, on that wire: later blocks shift along),
   * then apply its settings (mode, folder on/off).
   */
  async addBlock(slot: number, entry: PickerEntry, wire?: number, replace = false) {
    if (!this.requireEditing(replace ? "replace effects" : "add effects")) return false;
    const tree = this.tree;
    const chain = tree && parseChain(tree);
    if (!tree || !chain) return false;
    if (replace && chain.fixed[slot]) { this.notice = lockedNotice(); return false; }
    // Replacing swaps in one write: the old block's instance counts as free for the new one.
    const placed = replace ? chain.slots.map((p, i) => (i === slot ? "" : p)) : chain.slots;
    const av = availability(tree, placed, entry);
    if (!av.enabled) return false;
    if (wire !== undefined) {
      // Refuse politely (a notice, not a write error) when the wire cannot take a block.
      const candidate = freeInstance(tree, entry, placed);
      try { if (candidate) insertedAt(chain, wire, candidate, tree); } catch (e) {
        this.notice = e instanceof Error ? e.message : String(e);
        return false;
      }
    }
    let path: string | null = null;
    const ok = await this.#writeChain((c, tr) => {
      const base = replace ? removed(c, slot) : c;
      path = freeInstance(tr, entry, base.slots);
      if (!path) throw new Error(t("editor.msg.alreadyInChain", { label: entry.label }));
      return wire === undefined ? inserted(base, slot, path, tr) : insertedAt(base, wire, path, tr);
    });
    if (ok && path) {
      this.selected = path;
      if (entry.simOnly && this.source !== "sim") {
        this.notice = t("editor.msg.simOnlyOnOff", { label: entry.label });
        return ok;
      }
      for (const [rel, v] of entry.sets ?? []) this.setValue(`${path}\\${rel}`, v);
    }
    return ok;
  }

  #chainPath(slot: number): string | null {
    const c = this.tree && parseChain(this.tree);
    return c?.slots[slot] || null;
  }

  #taps: number[] = [];
  /**
   * Tap tempo: the average of the last few tap intervals becomes the global tempo (a tap after >2 s starts over).
   * The pedal has no tap action in its tree, so this just writes `tempo_bpm` like any slider (editing lock applies).
   */
  /**
   * Turn a chain block on or off, the same write as the editor's power switch (so the same editing
   * gate and hardware rules). Fixed slots can be toggled: only their position is fixed.
   */
  toggleBlock(path: string) {
    const tree = this.tree;
    if (!tree) return;
    const target = effectiveBlock(tree, path);
    const on = isBlockOn(tree, target);
    if (on === null || !this.requireEditing("turn effects on or off")) return;
    this.setValue(`${target}\\on_off`, on ? "OFF" : "ON");
  }

  tapTempo(now = Date.now()) {
    if (!this.requireEditing("tap the tempo")) return;
    if (this.#taps.length && now - this.#taps[this.#taps.length - 1] > 2000) this.#taps = [];
    this.#taps.push(now);
    this.#taps = this.#taps.slice(-5);
    if (this.#taps.length < 2) return;
    const span = this.#taps[this.#taps.length - 1] - this.#taps[0];
    const bpm = 60000 / (span / (this.#taps.length - 1));
    const node = this.tree?.get("root\\app\\output\\tempo_bpm");
    if (!node) return;
    const lo = Number(node.meta.min ?? 30), hi = Number(node.meta.max ?? 240);
    this.setValue(node.path, Math.round(Math.min(hi, Math.max(lo, bpm)) * 10) / 10);
  }

  async savePreset(): Promise<boolean> {
    if (!this.requireEditing("save presets")) return false;
    if (!this.canSave) {
      this.notice = hardwareBlock(this.source, "presetSave") ?? t("editor.msg.nothingToSave");
      return false;
    }
    if (!(await this.#undo.bringBackEdits())) return false;
    let ok = false;
    await this.#exclusive(async () => {
      const generation = this.#generation;
      try {
        await api.savePreset();
        if (generation !== this.#generation) return;
        this.dirty = false;
        this.#undo.saved();
        ok = true;
        this.notice = this.source === "sim" ? t("editor.msg.savedSim") : t("editor.msg.savedPedal");
      } catch (e) {
        if (generation !== this.#generation) return;
        this.writeError = e instanceof Error ? e.message : String(e);
      }
    });
    return ok;
  }

  /** A free name based on `base` ("X copy", "X copy 2", ...), at most 32 characters. */
  uniquePresetName(base: string): string {
    const taken = new Set((this.tree ? presetListOf(this.tree) : []).map((p) => p.name.toLowerCase()));
    for (let n = 1; ; n++) {
      const sfx = n === 1 ? " copy" : ` copy ${n}`;
      const name = base.slice(0, 32 - sfx.length).trimEnd() + sfx;
      if (!taken.has(name.toLowerCase())) return name;
    }
  }

  /** Open the name box for an empty slot: the name comes first, and the new preset starts blank (not as a copy of the current sound). */
  beginStore(slot: number) {
    if (!this.tree || !this.requireEditing("create presets")) return;
    const list = presetSlots(this.tree).map((p) => p.name);
    if (list[slot] !== "") return; // not an empty slot
    const blocked = hardwareBlock(this.source, "presetNew")
      ?? hardwareBlock(this.source, slot === list.indexOf("") ? "presetStore" : "presetStoreAt");
    if (blocked) { this.notice = blocked; return; }
    this.nameDialog = { slot, value: "" };
  }
  /** Save as: open the name box to store a copy of the preset `name` in the first empty slot. */
  beginSaveAs(name: string) {
    if (!this.tree || !this.requireEditing("save presets")) return;
    const list = presetSlots(this.tree).map((p) => p.name);
    if (!list.includes(name)) return;
    const slot = list.indexOf("");
    if (slot < 0) { this.notice = t("editor.msg.slotsFull"); return; }
    const blocked = hardwareBlock(this.source, "presetStore");
    if (blocked) { this.notice = blocked; return; }
    this.nameDialog = { slot, value: this.uniquePresetName(name), copyOf: name };
  }
  cancelStore() { this.nameDialog = null; }

  /** Create a blank preset called `name` in the chosen empty slot and make it the active preset. The current sound's unsaved edits are not carried over, so they are asked about first. */
  async confirmStore(name: string): Promise<boolean> {
    const d = this.nameDialog;
    const tree = this.tree;
    if (!d || !tree) return false;
    const clean = name.trim();
    const taken = presetListOf(tree).some((p) => p.name.toLowerCase() === clean.toLowerCase());
    if (!clean || clean.length > 32) { this.writeError = t("editor.msg.nameLength"); return false; }
    if (taken) { this.writeError = t("editor.msg.nameTaken", { name: clean }); return false; }
    if (d.copyOf) {
      // Save as: the copy is the sound of that preset, so load it first (asking about edits to another one).
      if (currentPreset(tree) !== d.copyOf) {
        this.nameDialog = null;
        await this.selectPreset(d.copyOf);
        if (currentPreset(this.tree ?? tree) !== d.copyOf) return false;
      } else this.nameDialog = null;
    } else {
      if (!(await this.confirmDiscard("create"))) return false;
      this.nameDialog = null;
    }
    let ok = false;
    await this.#exclusive(async () => {
      const generation = this.#generation;
      try {
        const changes = await api.storePreset(clean, d.slot, !d.copyOf);
        if (generation !== this.#generation) return;
        this.#applyChanges(changes);
        this.dirty = false;
        this.#resetHistory();
        ok = true;
        this.notice = d.copyOf ? t("editor.msg.savedAs", { from: d.copyOf, name: clean }) : t("editor.msg.created", { name: clean });
      } catch (e) {
        if (generation !== this.#generation) return;
        this.writeError = e instanceof Error ? e.message : String(e);
      }
    });
    return ok;
  }

  /** Ask before deleting the preset in `slot`. The last preset is never deleted. */
  beginDelete(slot: number) {
    if (!this.tree || !this.requireEditing("delete presets")) return;
    const blocked = hardwareBlock(this.source, "presetDelete");
    if (blocked) { this.notice = blocked; return; }
    const names = presetSlots(this.tree).map((p) => p.name);
    if (!names[slot]) return;
    if (names.filter(Boolean).length < 2) { this.notice = t("editor.msg.lastPreset"); return; }
    this.deleteDialog = { slot, name: names[slot] };
  }
  cancelDelete() { this.deleteDialog = null; }

  /** Delete it. If it was the active preset, the next one (else the previous one) is selected instead. */
  /** Send a library IR to an empty IR slot (confirmed on a pedal over USB 2026-12-06; see docs/tone3000.md). Resolves to an error message, or null when it worked. */
  async uploadIr(slot: number, name: string, id: string, onProgress?: (done: number, total: number) => void): Promise<string | null> {
    if (!this.tree) return t("editor.msg.notConnected");
    const block = hardwareBlock(this.source, "irUpload");
    if (block) return block;
    let err: string | null = null;
    const ran = await this.#exclusive(async () => {
      const generation = this.#generation;
      try {
        const changes = await api.uploadIr(slot, name, id, onProgress);
        if (generation !== this.#generation) return;
        this.#applyChanges(changes);
        this.notice = t("editor.msg.sentIr", { name });
      } catch (e) {
        if (generation !== this.#generation) return;
        err = e instanceof Error ? e.message : String(e);
      }
    });
    return ran ? err : t("editor.msg.busy");
  }

  async confirmDelete(): Promise<boolean> {
    const d = this.deleteDialog;
    const tree = this.tree;
    this.deleteDialog = null;
    if (!d || !tree) return false;
    const wasActive = currentPreset(tree) === d.name;
    const names = presetSlots(tree).map((p) => p.name);
    const neighbour = wasActive
      ? (names.slice(d.slot + 1).find(Boolean) ?? [...names.slice(0, d.slot)].reverse().find(Boolean))
      : undefined;
    let ok = false;
    await this.#exclusive(async () => {
      const generation = this.#generation;
      try {
        const changes = await api.deletePreset(d.slot);
        if (generation !== this.#generation) return;
        this.#applyChanges(changes);
        ok = true;
        this.notice = t("editor.msg.deleted", { name: d.name });
      } catch (e) {
        if (generation !== this.#generation) return;
        this.writeError = e instanceof Error ? e.message : String(e);
      }
    });
    if (ok && neighbour) {
      this.dirty = false; // the edits belonged to the preset that was just deleted
      this.#resetHistory();
      await this.selectPreset(neighbour);
    }
    return ok;
  }

  /** Point Live knob `n` (1-4) at a parameter ("" resets it to the default mapping). Simulator only: the storage is a guess. */
  async assignKnob(n: number, target: string) {
    if (!this.requireEditing("assign knobs")) return;
    const ctl = KNOB_CONTROLLERS[n - 1];
    const blocked = hardwareBlock(this.source, "knobAssign", ctl);
    if (blocked) { this.notice = blocked; return; }
    if (!ctl || !this.tree) return;
    await this.#exclusive(async () => {
      const generation = this.#generation;
      try {
        const changes = await api.assignKnob(ctl, target);
        if (generation !== this.#generation) return;
        this.#applyChanges(changes);
        this.dirty = true;
        this.#undo.unrecorded();
      } catch (e) {
        if (generation !== this.#generation) return;
        this.writeError = e instanceof Error ? e.message : String(e);
      }
    });
  }

  /** Point a controller's link at a parameter so MIDI CC `link.cc` drives it ("" target clears the link). Simulator only: no write to the pedal's controllers has been tried. */
  async assignController(ctl: string, link: api.ControllerLink) {
    if (!this.requireEditing("assign controllers")) return;
    const blocked = hardwareBlock(this.source, "controllerAssign", ctl);
    if (blocked) { this.notice = blocked; return; }
    if (!this.tree) return;
    await this.#exclusive(async () => {
      const generation = this.#generation;
      try {
        const changes = await api.assignController(ctl, link);
        if (generation !== this.#generation) return;
        this.#applyChanges(changes);
        this.dirty = true;
        this.#undo.unrecorded();
      } catch (e) {
        if (generation !== this.#generation) return;
        this.writeError = e instanceof Error ? e.message : String(e);
      }
    });
  }

  /** Swap two presets' slots (two moves); an Empty slot may be one of them. */
  async swapPreset(a: number, b: number) {
    if (!this.requireEditing("reorder presets")) return;
    if (!this.tree || a === b) return;
    const blocked = hardwareBlock(this.source, "presetMove");
    if (blocked) { this.notice = blocked; return; }
    if (!(await this.confirmDiscard("reorder"))) return;
    await this.#exclusive(async () => {
      const generation = this.#generation;
      try {
        const changes = await api.swapPresets(a, b);
        if (generation !== this.#generation) return;
        this.#applyChanges(changes);
        this.dirty = false;
      } catch (e) {
        if (generation !== this.#generation) return;
        this.writeError = e instanceof Error ? e.message : String(e);
      }
    });
  }

  /** What the MIDI test screen sent and what the pedal did, newest first. Not remembered. */
  midiLog = $state<{ sent: string; note: string }[]>([]);

  /** Send a MIDI test message (channel 1-16). Simulator only; changes are applied like any other. */
  async sendMidi(kind: "pc" | "cc", channel: number, number: number, value = 0) {
    if (!this.requireEditing("send MIDI")) return;
    const blocked = hardwareBlock(this.source, "midiSend");
    if (blocked) { this.notice = blocked; return; }
    const sent = kind === "pc" ? `PC ${number} on channel ${channel}` : `CC ${number} = ${value} on channel ${channel}`;
    await this.#exclusive(async () => {
      const generation = this.#generation;
      try {
        const r = await api.sendMidi(kind, channel, number, value);
        if (generation !== this.#generation) return;
        this.#applyChanges(r.changes);
        if (r.changes.some((c) => affectsPreset(c.path))) {
          const switched = r.changes.some((c) => c.path === "root\\app\\preset");
          this.dirty = !switched;
          if (switched) this.#resetHistory(); else this.#undo.unrecorded();
        }
        this.midiLog = [{ sent, note: r.note }, ...this.midiLog].slice(0, 20);
      } catch (e) {
        if (generation !== this.#generation) return;
        this.writeError = e instanceof Error ? e.message : String(e);
      }
    });
  }

  /** Reorder presets (confirmed on a pedal, including into an Empty slot). */
  async movePreset(from: number, to: number) {
    if (!this.requireEditing("reorder presets")) return;
    const tree = this.tree;
    if (!tree || from === to) return;
    const blocked = hardwareBlock(this.source, "presetMove");
    if (blocked) { this.notice = blocked; return; }
    if (!(await this.confirmDiscard("reorder"))) return;
    await this.#exclusive(async () => {
      const generation = this.#generation;
      try {
        const changes = await api.movePreset(from, to);
        if (generation !== this.#generation) return;
        this.#applyChanges(changes);
        this.dirty = false;
      } catch (e) {
        if (generation !== this.#generation) return;
        this.writeError = e instanceof Error ? e.message : String(e);
      }
    });
  }

  // ---- Library of snapshots, preset files and backups (library.svelte.ts) ----
  readonly #library = new SnapshotLibrary({
    tree: () => this.tree, version: () => this.version, deviceName: () => this.name,
    setNotice: (t) => { this.notice = t; }, setWriteError: (t) => { this.writeError = t; },
    dirty: () => this.dirty,
    markClean: () => { this.dirty = false; this.#resetHistory(); },
    currentSnapshot: (n) => this.currentSnapshot(n),
    selectPreset: (n) => this.selectPreset(n),
    importAsNew: (snap) => this.importAsNew(snap),
    exclusive: (fn) => this.#exclusive(fn),
    applyChanges: (c) => this.#applyChanges(c),
  });
  replaceLibrary(items: LibraryEntry[]) { return this.#library.replaceEntries(items); }
  get library() { return this.#library.entries; }
  set library(v) { this.#library.entries = v; }
  get libraryError() { return this.#library.error; }
  set libraryError(v) { this.#library.error = v; }
  get libraryLimit() { return this.#library.limit; }
  get backup() { return this.#library.backup; }
  set backup(v) { this.#library.backup = v; }
  saveToLibrary(name?: string) { return this.#library.saveCurrent(name); }
  addToLibrary(snaps: Snapshot[]) { return this.#library.add(snaps); }
  removeFromLibrary(id: string) { this.#library.remove(id); }
  setLibraryNote(id: string, note: string) { this.#library.setNote(id, note); }
  exportSnapshot(snap: Snapshot) { return this.#library.exportSnapshot(snap); }
  exportPreset(name: string) { return this.#library.exportPreset(name); }
  importPresetFiles(files: { name: string; text: () => Promise<string> }[]) { return this.#library.importPresetFiles(files); }
  cancelBackup() { this.#library.cancelBackup(); }
  backupAll() { return this.#library.backupAll(); }
  exportPresets(names: string[]) { return this.#library.exportPresets(names); }
  exportBackup() { return this.#library.exportBackup(); }

  // ---- Effect templates (templates.svelte.ts) ----
  readonly #templates = new Templates({
    tree: () => this.tree, version: () => this.version, source: () => this.source, editing: () => this.editing,
    setNotice: (t) => { this.notice = t; },
    requireEditing: (what) => this.requireEditing(what),
    addBlock: (slot, entry, wire) => this.addBlock(slot, entry, wire),
    recall: (entry, target) => this.#undo.recallTemplate(entry, target),
  });
  replaceTemplates(items: TemplateEntry[]) { return this.#templates.replaceEntries(items); }
  get templates() { return this.#templates.entries; }
  set templates(v) { this.#templates.entries = v; }
  get templateError() { return this.#templates.error; }
  set templateError(v) { this.#templates.error = v; }
  get templateLimit() { return this.#templates.limit; }
  saveTemplate(path: string, name: string, includePower = false) { return this.#templates.save(path, name, includePower); }
  addTemplates(items: BlockTemplate[]) { return this.#templates.add(items); }
  deleteTemplate(id: string) { this.#templates.delete(id); }
  renameTemplate(id: string, name: string) { this.#templates.rename(id, name); }
  exportTemplate(t: BlockTemplate) { return this.#templates.export(t); }
  templateBlocked() { return this.#templates.blocked(); }
  /** Reset one EQ band: just its gain to 0 dB, or the whole band to its defaults. One undo step (not for the device-wide Global EQ). */
  async resetEqBand(base: string, index: number, what: BandReset): Promise<boolean> {
    const tree = this.tree;
    if (!tree || !this.requireEditing(what === "gain" ? "reset the band's gain" : "reset the band")) return false;
    const changes = bandResetChanges(tree, base, index, what);
    if (!changes.length) { this.notice = what === "gain" ? t("editor.msg.bandNoGain", { n: index + 1 }) : t("editor.msg.bandDefaults", { n: index + 1 }); return true; }
    const label = what === "gain" ? t("editor.undo.resetGain", { n: index + 1 }) : t("editor.undo.resetBand", { n: index + 1 });
    const ok = await this.#undo.applyGroup(label, changes, affectsPreset(changes[0].path));
    this.notice = t(ok ? (what === "gain" ? "editor.msg.resetGainOk" : "editor.msg.resetBandOk") : what === "gain" ? "editor.msg.resetGainStopped" : "editor.msg.resetBandStopped", { n: index + 1 });
    return ok;
  }
  recallTemplate(entry: TemplateEntry, target: string) { return this.#undo.recallTemplate(entry, target); }
  placeTemplate(entry: TemplateEntry, slot: number, wire?: number) { return this.#templates.place(entry, slot, wire); }

  // ---- Setlists (setlists.svelte.ts) ----
  readonly #setlists = new Setlists({
    tree: () => this.tree, deviceName: () => this.name,
    setNotice: (t) => { this.notice = t; },
    selectPreset: (n) => this.selectPreset(n),
  });
  collectSetlistPdfs(lists: Setlist[]) { return this.#setlists.collectPdfs(lists); }
  restoreSetlists(lists: Setlist[], pdfs: Map<SetlistItem, IncomingPdf>) { this.#setlists.restoreLists(lists, pdfs); }
  get setlists() { return this.#setlists.state; }
  set setlists(v) { this.#setlists.state = v; }
  get activeSetlist() { return this.#setlists.active; }
  createSetlist(name: string) { return this.#setlists.create(name); }
  deleteSetlist(id: string) { this.#setlists.delete(id); }
  renameSetlist(id: string, name: string) { this.#setlists.rename(id, name); }
  setActiveSetlist(id: string | null) { this.#setlists.setActive(id); }
  addToSetlist(id: string, preset: string, song = "") { this.#setlists.add(id, preset, song); }
  setSetlistSong(id: string, index: number, song: string) { this.#setlists.setSong(id, index, song); }
  removeFromSetlist(id: string, index: number) { this.#setlists.remove(id, index); }
  moveInSetlist(id: string, from: number, to: number) { this.#setlists.move(id, from, to); }
  setSetlistNote(id: string, index: number, note: string) { this.#setlists.setNote(id, index, note); }
  attachSetlistPdf(id: string, index: number, file: File) { return this.#setlists.attachPdf(id, index, file); }
  removeSetlistPdf(id: string, index: number) { this.#setlists.removePdf(id, index); }
  stepSetlist(dir: -1 | 1) { return this.#setlists.step(dir); }
  exportSetlists(ids?: string[]) { return this.#setlists.exportFile(ids); }
  importSetlists(text: string) { return this.#setlists.importText(text); }

  dismissWriteError() {
    this.writeError = "";
  }

  /** Is a write for this path still unconfirmed? */
  isPending(path: string) {
    return this.#pending.has(path);
  }

  /**
   * Optimistically set a parameter and send it to the device, coalescing rapid calls
   * (at most one write per WRITE_INTERVAL_MS per node; the final value is always sent).
   */
  setValue(path: string, value: unknown) {
    const tree = this.tree;
    const node = tree?.get(path);
    if (!tree || !node || !isEditable(node) || !(this.editing || LOCK_EXEMPT.has(path))) return;
    const blocked = hardwareBlock(this.source, "value", path);
    if (blocked) { this.notice = blocked; return; }
    let v: unknown;
    try {
      v = validateWrite(tree, path, value);
    } catch (e) {
      this.writeError = e instanceof Error ? e.message : String(e);
      return;
    }
    let p = this.#pending.get(path);
    if (!p) {
      p = { latest: v, confirmed: node.value, origin: node.value, inflight: false };
      this.#pending.set(path, p);
    }
    p.latest = v;
    this.#showValue(tree, path, v);
    this.#schedule(tree, path, p);
  }

  #showValue(tree: Tree, path: string, v: unknown) {
    if (tree.apply([{ path, value: v }])) this.rev++;
  }

  #schedule(tree: Tree, path: string, p: Pending) {
    if (p.inflight || p.timer) return;
    const wait = Math.max(0, (this.#lastSent.get(path) ?? 0) + WRITE_INTERVAL_MS - Date.now());
    if (wait === 0) void this.#send(tree, path, p);
    else p.timer = setTimeout(() => { p.timer = undefined; void this.#send(tree, path, p); }, wait);
  }

  async #send(tree: Tree, path: string, p: Pending) {
    const sent = p.latest;
    p.inflight = true;
    const generation = this.#generation;
    await this.#lock;
    if (generation !== this.#generation || this.tree !== tree || this.#pending.get(path) !== p) return;
    this.#lastSent.set(path, Date.now());
    try {
      const reply = await api.writeValue(path, sent);
      if (generation !== this.#generation || this.tree !== tree || this.#pending.get(path) !== p) return; // disconnected or reset
      p.inflight = false;
      p.confirmed = reply.value;
      if (affectsPreset(path)) this.dirty = true;
      if (JSON.stringify(p.latest) !== JSON.stringify(sent)) return this.#schedule(tree, path, p);
      this.#pending.delete(path);
      this.#showValue(tree, path, reply.value); // the device's answer wins
      if (affectsPreset(path) && !this.#undo.replaying) { this.history.record(path, p.origin, reply.value, pathLabel(tree, path)); this.#undo.recorded(); }
      this.#notifyIdle();
    } catch (e) {
      if (generation !== this.#generation || this.tree !== tree || this.#pending.get(path) !== p) return;
      if (p.timer) clearTimeout(p.timer);
      this.#pending.delete(path);
      this.#showValue(tree, path, p.confirmed);
      this.writeError = e instanceof Error ? e.message : String(e);
      this.#notifyIdle();
    }
  }

  /** Forget queued writes (on disconnect). */
  #clearPending() {
    for (const p of this.#pending.values()) if (p.timer) clearTimeout(p.timer);
    this.#pending.clear();
    this.#lastSent.clear();
    this.#notifyIdle();
  }


  /** A hardware failure is recovered only when Rust confirms that the current generation is broken. */
  async #recoverLostLink(generation: number): Promise<boolean> {
    if (!api.inTauri() || !this.source || this.source === "sim" || this.recovering) return false;
    const health = await api.recoveryStatus().catch(() => null);
    if (generation !== this.#generation) return true;
    if (!health?.broken || health.generation === null) return false;
    const source = this.source;
    const address = this.#connAddress;
    const hadDirty = this.dirty;
    const ticket = ++this.#generation;
    this.recovering = true;
    this.status = "connecting";
    this.connectingSource = source;
    this.connectStage = "Recovering connection";
    this.connectHeard = Date.now();
    this.tree = null;
    this.editing = false;
    this.#busy = false;
    this.busy = false;
    this.#stopPolling();
    this.#clearPending();
    this.#tl.stopTunerPoll();
    this.#tl.stopLive();
    this.view = "main";
    this.#answer("cancel");
    let off: () => void = () => {};
    try {
      await this.stopBridge().catch(() => {});
      if (ticket !== this.#generation) return true;
      off = await api.onConnectProgress((p) => {
        if (ticket !== this.#generation) return;
        this.connectHeard = Date.now();
        if (p.stage) this.connectStage = p.stage;
      }).catch(() => () => {});
      if (ticket !== this.#generation) return true;
      const snap = await api.recoverConnection(health.generation, address);
      if (ticket !== this.#generation) return true;
      this.tree = new Tree(snap.nodes);
      this.name = snap.name;
      this.version = snap.version;
      this.source = snap.source;
      this.selected = null;
      this.backup = null;
      this.#resetHistory();
      // Preserve the warning that an unsaved preset may need saving, never replay local edits.
      this.dirty = hadDirty;
      this.editing = false;
      this.status = "connected";
      this.error = "";
      this.notice = "Connection restored. Device state reloaded; editing remains locked.";
      this.#startPolling();
    } catch (e) {
      if (ticket === this.#generation) {
        this.error = e instanceof Error ? e.message : String(e);
        await this.disconnect();
      }
    } finally {
      off();
      if (ticket === this.#generation) {
        this.recovering = false;
        this.connectingSource = null;
        this.connectStage = "";
        this.connectBytes = 0;
      }
    }
    return true;
  }

  #startPolling() {
    this.#stopPolling();
    this.#timer = setInterval(() => void this.#poll(), POLL_MS);
    // Polling pauses while the window is hidden; read at once when it comes back.
    if (typeof document !== "undefined") document.addEventListener("visibilitychange", this.#onVisible);
  }
  #stopPolling() {
    if (this.#timer) clearInterval(this.#timer);
    this.#timer = undefined;
    if (typeof document !== "undefined") document.removeEventListener("visibilitychange", this.#onVisible);
  }
  #onVisible = () => { if (!document.hidden) void this.#poll(); };
  async #poll() {
    // The tuner view polls the pedal itself; skip the big `root\\app` read so it can't delay it.
    if (this.#busy || !this.tree || this.view === "tuner" || this.view === "live") return;
    if (typeof document !== "undefined" && document.hidden) return; // nobody is looking: leave the link alone
    this.#busy = true;
    const generation = this.#generation;
    const started = Date.now();
    try {
      const fetched = await api.refresh();
      if (generation !== this.#generation) return;
      // The reply describes the device as of the request. Drop values for anything written since
      // (they would roll a fresh edit back), and the whole batch if a preset/chain operation ran.
      if (this.busy || this.#lastExclusiveEnd >= started) return;
      const changes = fetched.filter((c) => !this.#pending.has(c.path) && (this.#lastSent.get(c.path) ?? 0) < started);
      if (this.tree?.apply(changes)) this.rev++;
    } catch (e) {
      if (generation !== this.#generation) return;
      this.error = t("editor.msg.lostConnection", { why: e instanceof Error ? e.message : String(e) });
      if (!(await this.#recoverLostLink(generation)) && generation === this.#generation) {
        await this.disconnect();
      }
    } finally {
      if (generation === this.#generation) this.#busy = false;
    }
  }
}

export const store = new AppStore();
