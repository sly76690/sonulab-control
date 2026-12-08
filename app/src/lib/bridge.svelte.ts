// The MIDI bridge (desktop app), split out of the main store. CCs arriving on a computer MIDI port move parameters
// live. Changes are applied to the tree but never mark the preset as edited and are never saved: choosing a preset
// brings back what is stored.
import * as api from "./api";
import { bridgeRulesFileName, mergeBridgeRules, parseBridgeRules, serializeBridgeRules } from "./transfer";
import { loadBridge, saveBridge, type BridgeRule } from "./prefs";

/** What the bridge needs from the store. */
export interface BridgeHost {
  connected(): boolean;
  /** Apply device-reported changes to the tree (not `dirty`: a live change is not an edit of the preset). */
  applyChanges(changes: { path: string; value: unknown }[]): void;
  setNotice(text: string): void;
}

export class MidiBridge {
  /** Input ports switched off; every other port is listened on (so a controller plugged in later is included). */
  off = $state<string[]>(loadBridge().off);
  rules = $state<BridgeRule[]>(loadBridge().rules);
  on = $state(false);
  error = $state("");
  seen = $state<api.MidiSeen | null>(null);
  /** The rule being learned: the next CC seen on the port fills in its channel and CC. */
  learn = $state<number | null>(null);
  #off: (() => void) | null = null;
  #generation = 0;
  #starting = false;
  #host: BridgeHost;
  constructor(host: BridgeHost) { this.#host = host; }

  #save() { saveBridge({ off: [...this.off], rules: this.rules.map((r) => ({ ...r })) }); }
  #dto() { return this.rules.filter((r) => r.target).map((r) => ({ ...r })); }
  async setRules(rules: BridgeRule[]) {
    this.rules = rules;
    this.#save();
    if (!this.on) return;
    try { await api.bridgeSetRules(this.#dto()); this.error = ""; } catch (e) { this.error = e instanceof Error ? e.message : String(e); }
  }
  /** Write the rules (not the ports, which are specific to this device) to a file the user chooses. */
  async exportRules(): Promise<string | null> {
    if (!this.rules.length) { this.#host.setNotice("There are no rules to export."); return null; }
    const where = await api.saveTextFile(bridgeRulesFileName(), serializeBridgeRules(this.rules));
    if (where) this.#host.setNotice(`Saved ${this.rules.length} rule${this.rules.length === 1 ? "" : "s"}: ${where}`);
    return where;
  }
  /** Add the rules in a file after the current ones (identical rules are skipped). Throws a readable error for a bad file. */
  async importRules(text: string): Promise<number> {
    const { rules, added } = mergeBridgeRules(this.rules, parseBridgeRules(text));
    await this.setRules(rules);
    this.#host.setNotice(added ? `Added ${added} rule${added === 1 ? "" : "s"}. Check each parameter: a rule for a block this pedal lacks does nothing.` : "Those rules are already here.");
    return added;
  }
  setPortOn(port: string, on: boolean) {
    this.off = on ? this.off.filter((p) => p !== port) : this.off.includes(port) ? this.off : [...this.off, port];
    this.#save();
  }
  async start() {
    if (!this.#host.connected() || this.on || this.#starting) return;
    const generation = ++this.#generation;
    this.#starting = true;
    const current = () => generation === this.#generation && this.#host.connected();
    this.error = "";
    try {
      const off = await api.bridgeStart(this.off, this.#dto(), {
        change: (c) => { if (current()) this.#host.applyChanges(c); },
        seen: (s) => {
          if (!current()) return;
          this.seen = s;
          if (this.learn !== null && this.rules[this.learn]) {
            const rules = this.rules.map((r, i) => (i === this.learn ? { ...r, channel: s.channel, cc: s.cc } : r));
            this.learn = null;
            void this.setRules(rules);
          }
        },
        error: (m) => { if (current()) this.error = m; },
        skipped: (p) => { if (current()) this.error = `Could not open: ${p.join(", ")}`; },
      });
      if (!current()) { off(); return; }
      this.#off = off;
      this.on = true;
    } catch (e) {
      if (current()) this.error = e instanceof Error ? e.message : String(e);
    } finally {
      if (generation === this.#generation) this.#starting = false;
    }
  }
  async stop() {
    ++this.#generation;
    this.#starting = false;
    this.#off?.(); this.#off = null;
    this.on = false; this.learn = null;
    try { await api.bridgeStop(); } catch (e) { this.error = e instanceof Error ? e.message : String(e); }
  }
}
