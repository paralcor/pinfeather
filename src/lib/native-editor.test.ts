import { beforeEach, expect, it, vi } from "vitest";
import { parseNativeEditorOpenResult, parseNativeEditorState } from "./native-editor";

const mocks = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: mocks.invoke, isTauri: () => true }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn() }));
import { nativeEditorControl } from "./desktop";

beforeEach(() => mocks.invoke.mockReset());

it("accepts a closed response shape for availability and window discovery", () => {
  for (const status of ["missing", "invalid", "reparse_in_path", "busy", "host_path_unsupported", "disabled_by_mode"]) {
    expect(parseNativeEditorState({ status })).toEqual({ status });
    expect(parseNativeEditorState({ status, window: "ready" })).toBeNull();
  }
  for (const window of ["not_found", "ready", "conflict", "unknown"]) {
    expect(parseNativeEditorState({ status: "paired", window })).toEqual({ status: "paired", window });
  }
  for (const value of [
    null, ["paired"], { status: "paired" }, { status: "paired", window: true }, { status: "new" },
    { status: "paired", window: "ready", path: "D:\\Internal" },
    Object.create({ status: "missing" }),
  ]) {
    expect(parseNativeEditorState(value)).toBeNull();
  }
});

it("requires a known open outcome with a reason only when the path is unavailable", () => {
  for (const status of ["focused", "already_open_unfocused", "starting_not_ready", "conflict", "changed_since_discovery", "stopped", "start_failed", "busy"]) {
    expect(parseNativeEditorOpenResult({ status })).toEqual({ status });
    expect(parseNativeEditorOpenResult({ status, reason: "busy" })).toBeNull();
  }
  expect(parseNativeEditorOpenResult({ status: "unavailable", reason: "busy" }))
    .toEqual({ status: "unavailable", reason: "busy" });
  for (const reason of ["invalid", "reparse_in_path"]) {
    const result = { status: "path_unavailable", reason };
    expect(parseNativeEditorOpenResult(result)).toEqual(result);
  }
  for (const reason of ["busy", "missing", "host_path_unsupported", "disabled_by_mode", "paired"]) {
    expect(parseNativeEditorOpenResult({ status: "path_unavailable", reason })).toBeNull();
  }
  for (const value of [{ status: "paired" }, { status: "unavailable" }, { status: "unavailable", reason: "paired" },
    { status: "unavailable", reason: "invalid", pid: 10 }, { status: "path_unavailable" }]) {
    expect(parseNativeEditorOpenResult(value)).toBeNull();
  }
});

it("uses the two real commands without business arguments and rejects invalid responses", async () => {
  mocks.invoke.mockResolvedValueOnce({ status: "paired", window: "ready" }).mockResolvedValueOnce({ status: "focused" });
  await expect(nativeEditorControl.snapshot()).resolves.toEqual({ status: "paired", window: "ready" });
  await expect(nativeEditorControl.open()).resolves.toEqual({ status: "focused" });
  expect(mocks.invoke.mock.calls).toEqual([["get_native_editor_state"], ["open_native_editor"]]);
  mocks.invoke.mockResolvedValue({ status: "unknown" });
  await expect(nativeEditorControl.snapshot()).rejects.toThrow();
  await expect(nativeEditorControl.open()).rejects.toThrow();
});
