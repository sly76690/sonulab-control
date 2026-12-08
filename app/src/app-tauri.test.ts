// The desktop-app start-up path: App.svelte connects over USB and asks before the window closes with unsaved edits.
import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, waitFor } from "@testing-library/svelte";

const close = { handler: undefined as undefined | ((e: { preventDefault(): void }) => Promise<void>) };
const destroy = vi.fn();
const invoke = vi.hoisted(() => vi.fn(async (command: string) => {
  if (command === "request_app_exit") return;
  throw new Error("no pedal");
}));
const unlisten = vi.fn();
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => ({ onCloseRequested: async (h: typeof close.handler) => { close.handler = h; return unlisten; }, destroy }),
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

afterEach(() => { cleanup(); vi.unstubAllGlobals(); });

describe("App in the desktop shell", () => {
  it("tries USB on start, guards window close when dirty, and unlistens on teardown", async () => {
    vi.stubGlobal("__TAURI_INTERNALS__", {});
    const { store } = await import("./lib/store.svelte");
    const { default: App } = await import("./App.svelte");
    const connect = vi.spyOn(store, "connect").mockResolvedValue(undefined as never);
    render(App);
    expect(connect).toHaveBeenCalledWith("usb");
    await waitFor(() => expect(close.handler).toBeDefined());

    const e = { preventDefault: vi.fn() };
    store.dirty = false;
    await close.handler!(e);
    expect(e.preventDefault).toHaveBeenCalled();
    expect(invoke).toHaveBeenCalledWith("request_app_exit"); // clean: coordinated exit
    invoke.mockClear();

    store.dirty = true;
    vi.spyOn(store, "confirmDiscard").mockResolvedValueOnce(false);
    await close.handler!(e);
    expect(e.preventDefault).toHaveBeenCalled();
    expect(destroy).not.toHaveBeenCalled();
    expect(invoke).not.toHaveBeenCalledWith("request_app_exit"); // user cancelled

    vi.spyOn(store, "confirmDiscard").mockResolvedValueOnce(true);
    await close.handler!(e);
    expect(invoke).toHaveBeenCalledWith("request_app_exit");
    expect(destroy).not.toHaveBeenCalled(); // never bypass coordinated cleanup

    cleanup();
    expect(unlisten).toHaveBeenCalled();
    store.dirty = false;
  });
});
