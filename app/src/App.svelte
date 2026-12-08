<script lang="ts">
  import { onMount } from "svelte";
  import { store } from "./lib/store.svelte";
  import { inTauri } from "./lib/api";
  import ConnectScreen from "./components/ConnectScreen.svelte";
  import Header from "./components/Header.svelte";
  import PresetList from "./components/PresetList.svelte";
  import ChainView from "./components/ChainView.svelte";
  import EditorDock from "./components/EditorDock.svelte";
  import BottomBar from "./components/BottomBar.svelte";
  import TunerView from "./components/TunerView.svelte";
  import LiveView from "./components/LiveView.svelte";
  import SettingsView from "./components/SettingsView.svelte";
  import UnsavedDialog from "./components/UnsavedDialog.svelte";
  import NameDialog from "./components/NameDialog.svelte";
  import DeleteDialog from "./components/DeleteDialog.svelte";
  import WriteError from "./components/WriteError.svelte";
  import ModelManager from "./components/ModelManager.svelte";
  import LibrarySheet from "./components/LibrarySheet.svelte";
  import { shortcutFor } from "./lib/shortcuts";
  import { librarySheet } from "./lib/librarysheet.svelte";
  import { models } from "./lib/models.svelte";
  import { updates } from "./lib/updates.svelte";

  onMount(() => {
    // Desktop app: try the pedal straight away; the connect screen shows if it is not there.
    if (inTauri()) void store.connect("usb");
    if (inTauri() && updates.auto) void updates.check(true);
    // Closing the window with unsaved edits asks first (desktop app), or lets the browser warn.
    let unlisten: (() => void) | undefined;
    let gone = false;
    if (inTauri()) {
      void import("@tauri-apps/api/window").then(async ({ getCurrentWindow }) => {
        if (gone || !inTauri()) return; // unmounted (or the runtime went away) while the module loaded
        const win = getCurrentWindow();
        let approving = false;
        const off = await win.onCloseRequested(async (e) => {
          e.preventDefault();
          if (approving) return;
          approving = true;
          try {
            if (!store.dirty || await store.confirmDiscard("quit")) {
              const { invoke } = await import("@tauri-apps/api/core");
              await invoke("request_app_exit");
            }
          } catch (error) {
            store.writeError = error instanceof Error ? error.message : String(error);
          } finally {
            approving = false;
          }
        });
        if (gone) off(); else unlisten = off;
      }).catch(() => {});
    }
    const warn = (e: BeforeUnloadEvent) => { if (!inTauri() && store.dirty) e.preventDefault(); };
    window.addEventListener("beforeunload", warn);
    return () => { gone = true; unlisten?.(); window.removeEventListener("beforeunload", warn); };
  });
</script>

<svelte:window onkeydown={(e) => {
  if (e.defaultPrevented || librarySheet.open || models.open) return; // a sheet is in front: leave the keys to it
  const a = shortcutFor(e);
  if (a && store.runShortcut(a)) e.preventDefault();
}} />

{#if store.status === "connected" && store.tree && store.view === "tuner"}
  <TunerView />
  <WriteError />
{:else if store.status === "connected" && store.tree && store.view === "live"}
  <LiveView />
  <WriteError />
  <UnsavedDialog />
  <NameDialog />
  <DeleteDialog />
{:else if store.status === "connected" && store.tree && store.view === "settings"}
  <SettingsView />
  <WriteError />
  <UnsavedDialog />
  <NameDialog />
  <DeleteDialog />
{:else if store.status === "connected" && store.tree}
  <div class="shell">
    <Header />
    <div class="body">
      <PresetList />
      <main>
        <div class="scroll">
          <ChainView />
          <EditorDock />
        </div>
        <BottomBar />
      </main>
    </div>
  </div>
  <WriteError />
  <UnsavedDialog />
  <NameDialog />
  <DeleteDialog />
{:else}
  <ConnectScreen />
{/if}
<ModelManager />
<LibrarySheet />

<style>
  .shell { display: flex; flex-direction: column; height: 100%; position: relative; }
  .body { flex: 1; display: flex; min-height: 0; position: relative; }
  main { flex: 1; display: flex; flex-direction: column; min-width: 0; min-height: 0; }
  .scroll { flex: 1; display: flex; flex-direction: column; min-height: 0; gap: 20px; overflow: hidden; }
</style>
