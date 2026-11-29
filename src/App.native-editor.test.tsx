// @vitest-environment jsdom
import { StrictMode } from "react";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import App from "./App";
import type { DesktopBridge } from "./lib/desktop";
import type { NativeEditorControl, NativeEditorOpenResult, NativeEditorState } from "./lib/native-editor";

afterEach(cleanup);

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(complete => { resolve = complete; });
  return { promise, resolve };
}

const bridge: DesktopBridge = {
  available: false, status: vi.fn(), list: vi.fn(), getText: vi.fn(), setEnabled: vi.fn(), subscribe: vi.fn(),
};
function control(): NativeEditorControl {
  return {
    available: true,
    snapshot: vi.fn(async () => ({ status: "paired", window: "not_found" } as const)),
    open: vi.fn(async () => ({ status: "focused" } as const)),
  };
}
const button = () => screen.getByRole<HTMLButtonElement>("button", { name: "打开配套编辑器" });

it("queries a normal main mount once under StrictMode and invokes open once per pending click", async () => {
  const editor = control();
  const pending = deferred<NativeEditorOpenResult>();
  editor.open = vi.fn(() => pending.promise);
  render(<StrictMode><App bridge={bridge} editorControl={editor} /></StrictMode>);
  await waitFor(() => expect(editor.snapshot).toHaveBeenCalledTimes(1));
  fireEvent.click(button());
  fireEvent.click(button());
  expect(editor.open).toHaveBeenCalledTimes(1);
  expect(button().disabled).toBe(true);
  await act(async () => pending.resolve({ status: "focused" }));
  await screen.findByText("配套编辑器已打开。");
  expect(button().disabled).toBe(false);
});

it("keeps a late availability query from overwriting a newer open result", async () => {
  const editor = control();
  const snapshot = deferred<NativeEditorState>();
  editor.snapshot = vi.fn(() => snapshot.promise);
  editor.open = vi.fn(async () => ({ status: "already_open_unfocused" } as const));
  render(<App bridge={bridge} editorControl={editor} />);
  fireEvent.click(button());
  await screen.findByText("编辑器已打开，请从任务栏切换。");
  await act(async () => snapshot.resolve({ status: "missing" }));
  expect(screen.queryByText(/找不到配套编辑器/)).toBeNull();
  expect(button().disabled).toBe(false);
});

it("displays a pairing reason and prevents an unavailable open", async () => {
  const editor = control();
  editor.snapshot = vi.fn(async () => ({ status: "reparse_in_path" } as const));
  render(<App bridge={bridge} editorControl={editor} />);
  await screen.findByText(/非同步、非联接/);
  expect(button().disabled).toBe(true);
  fireEvent.click(button());
  expect(editor.open).not.toHaveBeenCalled();
});

it("asks for a host restart when discovery found a busy editor", async () => {
  const editor = control();
  editor.snapshot = vi.fn(async () => ({ status: "busy" } as const));
  render(<App bridge={bridge} editorControl={editor} />);
  await screen.findByText("配套程序文件被占用。请解除占用后重启片羽。");
  expect(button().disabled).toBe(true);
  fireEvent.click(button());
  expect(editor.open).not.toHaveBeenCalled();
});

it("allows another opening request after transient busy on a paired editor", async () => {
  const editor = control();
  editor.open = vi.fn().mockResolvedValueOnce({ status: "busy" })
    .mockResolvedValueOnce({ status: "focused" });
  render(<App bridge={bridge} editorControl={editor} />);
  fireEvent.click(button());
  await screen.findByText("配套程序文件暂时被占用，请稍后重试打开。");
  expect(button().disabled).toBe(false);
  fireEvent.click(button());
  await screen.findByText("配套编辑器已打开。");
  expect(editor.open).toHaveBeenCalledTimes(2);
});

it("treats discovery busy as requiring restart even when opened before the initial query resolves", async () => {
  const editor = control();
  const snapshot = deferred<NativeEditorState>();
  editor.snapshot = vi.fn(() => snapshot.promise);
  editor.open = vi.fn(async () => ({ status: "unavailable", reason: "busy" } as const));
  render(<App bridge={bridge} editorControl={editor} />);
  fireEvent.click(button());
  await screen.findByText("配套程序文件被占用。请解除占用后重启片羽。");
  await act(async () => snapshot.resolve({ status: "busy" }));
  expect(button().disabled).toBe(true);
  expect(editor.open).toHaveBeenCalledTimes(1);
});

it("disables the entry when opening finds a missing editor before discovery returns", async () => {
  const editor = control();
  const initial = deferred<NativeEditorState>();
  editor.snapshot = vi.fn(() => initial.promise);
  editor.open = vi.fn(async () => ({ status: "unavailable", reason: "missing" } as const));
  render(<App bridge={bridge} editorControl={editor} />);
  fireEvent.click(button());
  await screen.findByText("找不到配套编辑器。请将两个程序放到同一目录，再重启片羽。");
  expect(button().disabled).toBe(true);
  await act(async () => initial.resolve({ status: "missing" }));
  fireEvent.click(button());
  expect(button().disabled).toBe(true);
  expect(editor.open).toHaveBeenCalledTimes(1);
});

it("keeps the entry available after an opening-time path error", async () => {
  const editor = control();
  editor.open = vi.fn().mockResolvedValueOnce({ status: "path_unavailable", reason: "reparse_in_path" })
    .mockResolvedValueOnce({ status: "focused" });
  render(<App bridge={bridge} editorControl={editor} />);
  fireEvent.click(button());
  await screen.findByText(/非同步、非联接/);
  expect(button().disabled).toBe(false);
  fireEvent.click(button());
  await screen.findByText("配套编辑器已打开。");
});

it.each(["quick-panel", "read-only", "browser"] as const)("omits the entry and state query in %s", view => {
  const editor = control();
  if (view === "browser") editor.available = false;
  render(<App bridge={bridge} editorControl={editor} readOnlyView={view === "read-only"}
    panel={view === "quick-panel" ? { hide: vi.fn() } : undefined} />);
  expect(screen.queryByRole("button", { name: "打开配套编辑器" })).toBeNull();
  expect(editor.snapshot).not.toHaveBeenCalled();
});
