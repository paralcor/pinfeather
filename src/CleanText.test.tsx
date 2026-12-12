// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { CleanText } from "./CleanText";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

const props = { id: "37", revision: "1", disabled: false };
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const click = (name: string) => fireEvent.click(button(name));
const toggle = (name: string) => fireEvent.click(screen.getByLabelText(name));
const copy = () => button("复制结果");
const preview = () => click("预览结果");

beforeEach(() => {
  invoke.mockReset();
  Object.assign(HTMLDialogElement.prototype, {
    showModal(this: HTMLDialogElement) { this.open = true; },
    close(this: HTMLDialogElement) { this.open = false; },
  });
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
  Reflect.deleteProperty(HTMLDialogElement.prototype, "close");
});

it("requires an explicit preview and a second click to copy exactly the same rules", async () => {
  const literal = "<img src='x'>\n  😀 {{材料}}";
  invoke.mockResolvedValue(literal);
  render(<CleanText {...props} />);
  click("清洗文本");
  expect(copy().disabled).toBe(true);
  expect(invoke).not.toHaveBeenCalled();
  preview();
  expect((await screen.findByLabelText("清洗结果")).textContent).toBe(literal);
  expect(document.querySelector("img")).toBeNull();
  expect(invoke).toHaveBeenCalledWith("clean_text_v1", {
    request: { op: "preview", clip_id: "37", rules: ["plain_text"] },
  });
  toggle("移除链接跟踪参数");
  expect(screen.getByText(/签名/)).toBeTruthy();
  toggle("去除首尾空白");
  expect(screen.queryByLabelText("清洗结果")).toBeNull();
  expect(copy().disabled).toBe(true);
  preview();
  await screen.findByLabelText("清洗结果");
  click("复制结果");
  await screen.findByText("已复制清洗结果。");
  expect(invoke).toHaveBeenCalledTimes(3);
  for (const [i, op] of [[2, "preview"], [3, "copy"]] as const) {
    expect(invoke).toHaveBeenNthCalledWith(i, "clean_text_v1", {
      request: { op, clip_id: "37", rules: ["trim", "strip_tracking"] },
    });
  }
  expect(copy().disabled).toBe(true);
});

it("cancels a pending preview, forgets its rules and ignores late responses", async () => {
  let resolve!: (s: string) => void;
  invoke.mockReturnValueOnce(new Promise<string>(done => { resolve = done; }));
  render(<CleanText {...props} />);
  click("清洗文本");
  toggle("合并连续空行");
  preview();
  click("取消");
  click("清洗文本");
  expect(screen.getByLabelText<HTMLInputElement>("合并连续空行").checked).toBe(false);
  await act(async () => resolve("过期的正文"));
  expect(screen.queryByText("过期的正文")).toBeNull();
  expect(copy().disabled).toBe(true);
});

it.each([{ id: "38" }, { revision: "2" }, { disabled: true }])("invalidates the draft on context change %o", async change => {
  invoke.mockResolvedValueOnce("旧预览");
  const view = render(<CleanText {...props} />);
  click("清洗文本");
  preview();
  await screen.findByText("旧预览");
  view.rerender(<CleanText {...props} {...change} />);
  expect(screen.queryByRole("dialog")).toBeNull();
  expect(button("清洗文本").disabled).toBe("disabled" in change);
  view.rerender(<CleanText {...props} />);
  click("清洗文本");
  expect(copy().disabled).toBe(true);
  expect(screen.queryByText("旧预览")).toBeNull();
});

it.each(["", "\u0000", "\ud800", null, " ".repeat(4), "x".repeat(1048576)])("rejects an invalid preview without exposing the response", async raw => {
  invoke.mockResolvedValueOnce(raw);
  render(<CleanText {...props} />);
  click("清洗文本");
  preview();
  await screen.findByRole("alert");
  expect(copy().disabled).toBe(true);
  expect(screen.queryByLabelText("清洗结果")).toBeNull();
});

it.each([false, true])("blocks a second copy while pending and never retries an uncertain write (%s)", async reject => {
  let settle!: () => void;
  invoke.mockResolvedValueOnce("已检查").mockReturnValueOnce(new Promise<string>((done, fail) => {
    settle = () => reject ? fail(new Error("敏感信息")) : done("结果不同");
  }));
  render(<CleanText {...props} />);
  click("清洗文本");
  preview();
  await screen.findByText("已检查");
  const action = copy();
  fireEvent.click(action);
  fireEvent.click(action);
  expect(button("取消").disabled).toBe(true);
  await act(async () => settle());
  expect(screen.getByRole("alert").textContent).toContain("请先检查剪贴板");
  expect(screen.queryByText(/敏感信息/)).toBeNull();
  fireEvent.click(copy());
  expect(invoke).toHaveBeenCalledTimes(2);
});

it("expires locally at 120 seconds, then allows one copy per fresh preview", async () => {
  vi.useFakeTimers();
  invoke.mockResolvedValue("预览正文");
  render(<CleanText {...props} />);
  click("清洗文本");
  await act(async () => preview());
  act(() => vi.advanceTimersByTime(119_999));
  expect(copy().disabled).toBe(false);
  act(() => vi.advanceTimersByTime(1));
  expect(copy().disabled).toBe(true);
  expect(screen.queryByText("预览正文")).toBeNull();
  expect(screen.getByRole("alert").textContent).toContain("重新预览");
  expect(invoke).toHaveBeenCalledTimes(1);

  await act(async () => preview());
  await act(async () => click("复制结果"));
  expect(copy().disabled).toBe(true);
  fireEvent.click(copy());
  expect(invoke).toHaveBeenCalledTimes(3);
  await act(async () => preview());
  expect(copy().disabled).toBe(false);
  await act(async () => click("复制结果"));
  expect(invoke.mock.calls.map(([, args]) => args.request.op))
    .toEqual(["preview", "preview", "copy", "preview", "copy"]);
});

it("rechecks elapsed time at click even when the expiry timer was throttled", async () => {
  vi.useFakeTimers();
  invoke.mockResolvedValue("过期正文");
  render(<CleanText {...props} />);
  click("清洗文本");
  await act(async () => preview());
  vi.setSystemTime(Date.now() + 120_001);
  await act(async () => click("复制结果"));
  expect(invoke).toHaveBeenCalledTimes(1);
  expect(screen.getByRole("alert").textContent).toContain("重新预览");
});

it("ignores a stale reply after the original preview request expired", async () => {
  vi.useFakeTimers();
  let resolve!: (text: string) => void;
  invoke.mockReturnValueOnce(new Promise<string>(done => { resolve = done; })).mockResolvedValue("新正文");
  render(<CleanText {...props} />);
  click("清洗文本");
  preview();
  act(() => vi.advanceTimersByTime(120_000));
  expect(button("预览结果").disabled).toBe(false);
  await act(async () => preview());
  await act(async () => resolve("过期正文"));
  expect(screen.getByLabelText("清洗结果").textContent).toBe("新正文");
});

it("treats target_changed as a pre-write rejection and requires a new preview", async () => {
  invoke.mockResolvedValueOnce("正文").mockRejectedValueOnce({ code: "target_changed" }).mockResolvedValue("新正文");
  render(<CleanText {...props} />);
  click("清洗文本");
  preview();
  await screen.findByText("正文");
  click("复制结果");
  expect((await screen.findByRole("alert")).textContent).toContain("重新预览");
  expect(screen.queryByText(/检查剪贴板/)).toBeNull();
  expect(screen.queryByLabelText("清洗结果")).toBeNull();
  expect(copy().disabled).toBe(true);
  preview();
  await screen.findByText("新正文");
  expect(copy().disabled).toBe(false);
});

it("allows retry of a timed-out preview but never retries an uncertain copy timeout", async () => {
  invoke.mockRejectedValueOnce({ code: "timeout" }).mockResolvedValueOnce("正文")
    .mockRejectedValueOnce({ code: "timeout" });
  render(<CleanText {...props} />);
  click("清洗文本");
  preview();
  expect((await screen.findByRole("alert")).textContent).toContain("预览超时");
  expect(button("预览结果").disabled).toBe(false);
  preview();
  await screen.findByText("正文");
  click("复制结果");
  expect((await screen.findByRole("alert")).textContent).toContain("请先检查剪贴板");
  expect(copy().disabled).toBe(true);
  expect(button("预览结果").disabled).toBe(true);
  expect(invoke).toHaveBeenCalledTimes(3);
});

it("does not turn an in-flight copy into an expired preview", async () => {
  vi.useFakeTimers();
  let reject!: (error: unknown) => void;
  invoke.mockResolvedValueOnce("正文").mockReturnValueOnce(new Promise<string>((_, fail) => { reject = fail; }));
  render(<CleanText {...props} />);
  click("清洗文本");
  await act(async () => preview());
  act(() => vi.advanceTimersByTime(119_999));
  click("复制结果");
  act(() => vi.advanceTimersByTime(1));
  expect(button("取消").disabled).toBe(true);
  expect(screen.queryByRole("alert")).toBeNull();
  await act(async () => reject({ code: "timeout" }));
  expect(screen.getByRole("alert").textContent).toContain("请先检查剪贴板");
});
