// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { LanSettings, SendCollection } from "./LanSettings";
import { LAN_POLL_INTERVAL_MS } from "./lib/lan";

const { invoke } = vi.hoisted(() => ({
  invoke: vi.fn<(command: string, args?: unknown) => Promise<unknown>>(),
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

const code = "0123-4567-89AB-CDEF-FEDC-BA98-7654-3210";
const collectionId = "bf4d808a-d40f-487c-b3bb-eb6a196ecd59";
const stats = { clips: 2, collections: 1, skipped: 3, sent: 4, received: 5 };
const ticket = "a".repeat(32);
const unpaired = {
  ticket,
  phase: "unpaired", role: null, address: null, code: null, paired: false, localConfirmed: false,
  peerConfirmed: false, remainingSeconds: null, actions: ["listen", "connect"], error: null,
};
const snapshot = (connection: object, queue: typeof stats | null = null) =>
  ({ connection, localAddresses: ["192.168.8.12"], queue });

beforeEach(() => { invoke.mockReset(); });
afterEach(() => { cleanup(); vi.useRealTimers(); });

function setOpen(value: boolean) {
  const details = screen.getByText("局域网同步", { exact: true }).closest("details")!;
  details.open = value;
  fireEvent(details, new Event("toggle"));
  return details;
}

const paired = {
  ...unpaired, paired: true, phase: "connected", role: "connect", address: "192.168.8.12:45873",
  actions: ["pause", "relocate", "revoke"],
};

it("reveals private LAN steps only when expanded and admits a single explicit listener", async () => {
  const listening = {
    ...unpaired, phase: "listening", role: "listen", address: "192.168.8.12:45873", actions: ["cancel"],
  };
  invoke.mockResolvedValueOnce(snapshot(unpaired)).mockResolvedValueOnce(snapshot(listening));
  render(<LanSettings closing={false} />);
  expect(invoke).not.toHaveBeenCalled();
  setOpen(true);
  await screen.findByText("未配对");
  fireEvent.change(screen.getByLabelText("选择本机私网地址"), { target: { value: "192.168.8.12" } });
  fireEvent.click(screen.getByRole("button", { name: "开始监听" }));
  await screen.findByText("等待另一台设备连接");
  expect(invoke.mock.calls).toEqual([
    ["lan_status_v1"], ["lan_control_v1", { ticket, request: { type: "listen", address: "192.168.8.12:45873" } }],
  ]);
});

it("reveals the host code and confirms only on an explicit matching-code action", async () => {
  const verifying = {
    ...unpaired, phase: "verifying", role: "connect", address: "192.168.8.12:45873",
    code, remainingSeconds: 105, actions: ["confirm", "cancel"],
  };
  invoke.mockResolvedValueOnce(snapshot(verifying))
    .mockResolvedValueOnce(snapshot({ ...verifying, localConfirmed: true, actions: ["cancel"] }));
  render(<LanSettings closing={false} />);
  setOpen(true);
  expect(await screen.findByText(code)).toBeTruthy();
  expect(invoke).toHaveBeenCalledTimes(1);
  fireEvent.click(screen.getByRole("button", { name: "安全码一致，确认此设备" }));
  await screen.findByText("本机已确认，等待对方确认。");
  expect(invoke).toHaveBeenLastCalledWith("lan_control_v1", { ticket, request: { type: "confirm", code } });
});

it("names the collection and sends only its ID and revision after confirmation", async () => {
  invoke.mockResolvedValueOnce(snapshot(paired, stats)).mockResolvedValueOnce(null);
  const collectionName = "合成材料";
  render(<SendCollection revision="17" collectionId={collectionId} collectionName={collectionName} disabled={false} />);
  fireEvent.click(screen.getByRole("button", { name: "局域网发送集合" }));
  expect(await screen.findByText(/合成材料/)).toBeTruthy();
  expect(invoke.mock.calls).toEqual([["lan_status_v1"]]);
  fireEvent.click(await screen.findByRole("button", { name: "确认加入发送队列" }));
  await screen.findByText("集合已加入发送队列。");
  expect(invoke).toHaveBeenLastCalledWith("lan_send_collection_v1", {
    ticket, request: { revision: "17", collection_id: collectionId },
  });
});

it("validates the typed peer address before invoking the connectivity control", async () => {
  invoke.mockResolvedValue(snapshot(unpaired));
  render(<LanSettings closing={false} />);
  setOpen(true);
  const peer = await screen.findByLabelText("对端监听地址");
  fireEvent.change(peer, { target: { value: "8.8.8.8:45873" } });
  fireEvent.click(screen.getByRole("button", { name: "连接对方" }));
  expect(screen.getByRole("alert").textContent).toContain("请输入私网 IPv4");
  expect(invoke).toHaveBeenCalledTimes(1);
  fireEvent.change(peer, { target: { value: "172.16.0.20:45874" } });
  fireEvent.click(screen.getByRole("button", { name: "连接对方" }));
  await waitFor(() => expect(invoke).toHaveBeenLastCalledWith("lan_control_v1", {
    ticket, request: { type: "connect", address: "172.16.0.20:45874" },
  }));
});

it("uses host actions for pause, restore and relocate, and requires a separate revocation confirmation", async () => {
  const paused = { ...paired, phase: "paused", actions: ["resume", "relocate", "revoke"] };
  const relocated = { ...paired, address: "10.0.0.20:45873" };
  invoke.mockResolvedValueOnce(snapshot(paired, stats))
    .mockResolvedValueOnce(snapshot(paused, stats))
    .mockResolvedValueOnce(snapshot(paired, stats))
    .mockResolvedValueOnce(snapshot(relocated, stats))
    .mockResolvedValueOnce(snapshot(unpaired));
  render(<LanSettings closing={false} />);
  setOpen(true);
  await screen.findByText("已连接，正在同步");
  expect(screen.getByText("待发集合", { exact: true }).nextElementSibling?.textContent).toBe("1");
  fireEvent.click(screen.getByRole("button", { name: "暂停同步" }));
  await screen.findByText("同步已暂停");
  expect(screen.queryByRole("button", { name: "暂停同步" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "恢复同步" }));
  await screen.findByText("已连接，正在同步");
  fireEvent.click(screen.getByText("更改连接地址"));
  fireEvent.change(screen.getByLabelText("新的对端地址"), { target: { value: "10.0.0.20" } });
  fireEvent.click(screen.getByRole("button", { name: "应用新地址" }));
  await screen.findByText("10.0.0.20:45873");
  const revoke = screen.getByRole("button", { name: /^撤销配对$/ });
  fireEvent.click(revoke);
  expect(screen.getByText(/清除本机配对记录和待发数据/)).toBeTruthy();
  expect(invoke).toHaveBeenCalledTimes(4);
  fireEvent.click(screen.getByRole("button", { name: "保留配对" }));
  expect(document.activeElement).toBe(revoke);
  fireEvent.click(revoke);
  fireEvent.click(screen.getByRole("button", { name: "确认撤销配对" }));
  await screen.findByText("未配对");
  expect(invoke.mock.calls.slice(1)).toEqual([
    ["lan_control_v1", { ticket, request: { type: "pause" } }],
    ["lan_control_v1", { ticket, request: { type: "resume" } }],
    ["lan_control_v1", { ticket, request: { type: "relocate", address: "10.0.0.20:45873" } }],
    ["lan_control_v1", { ticket, request: { type: "revoke" } }],
  ]);
});

it("ignores a status read overtaken by a control and stops polling when collapsed", async () => {
  vi.useFakeTimers();
  let completeRead!: (value: unknown) => void;
  const stale = new Promise(resolve => { completeRead = resolve; });
  const paused = { ...paired, phase: "paused", actions: ["resume", "relocate", "revoke"] };
  invoke.mockResolvedValueOnce(snapshot(paired, stats)).mockReturnValueOnce(stale)
    .mockResolvedValueOnce(snapshot(paused, stats));
  render(<LanSettings closing={false} />);
  await act(async () => setOpen(true));
  expect(screen.getByText("已连接，正在同步")).toBeTruthy();
  await act(async () => vi.advanceTimersByTimeAsync(LAN_POLL_INTERVAL_MS));
  expect(invoke).toHaveBeenCalledTimes(2);
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "暂停同步" })));
  expect(screen.getByText("同步已暂停")).toBeTruthy();
  await act(async () => completeRead(snapshot(paired, stats)));
  expect(screen.queryByText("已连接，正在同步")).toBeNull();
  await act(async () => setOpen(false));
  await act(async () => vi.advanceTimersByTimeAsync(LAN_POLL_INTERVAL_MS * 3));
  expect(invoke).toHaveBeenCalledTimes(3);
});

it("stops during document invisibility, the closing state and unmount", async () => {
  vi.useFakeTimers();
  const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
  try {
    invoke.mockResolvedValue(snapshot(unpaired));
    const { rerender, unmount } = render(<LanSettings closing={false} />);
    await act(async () => setOpen(true));
    expect(invoke).toHaveBeenCalledTimes(1);
    visibility.mockReturnValue("hidden");
    fireEvent(document, new Event("visibilitychange"));
    await act(async () => vi.advanceTimersByTimeAsync(LAN_POLL_INTERVAL_MS * 3));
    expect(invoke).toHaveBeenCalledTimes(1);
    visibility.mockReturnValue("visible");
    await act(async () => fireEvent(document, new Event("visibilitychange")));
    expect(invoke).toHaveBeenCalledTimes(2);
    rerender(<LanSettings closing={true} />);
    await act(async () => vi.advanceTimersByTimeAsync(LAN_POLL_INTERVAL_MS * 3));
    expect(invoke).toHaveBeenCalledTimes(2);
    rerender(<LanSettings closing={false} />);
    await act(async () => {});
    expect(invoke).toHaveBeenCalledTimes(3);
    unmount();
    await act(async () => vi.advanceTimersByTimeAsync(LAN_POLL_INTERVAL_MS * 3));
    expect(invoke).toHaveBeenCalledTimes(3);
  } finally {
    visibility.mockRestore();
  }
});

it("blocks an expired code and recovers only by cancelling or reading a new host state", async () => {
  invoke.mockResolvedValue(snapshot({
    ...unpaired, phase: "verifying", role: "connect", address: "192.168.8.12:45873",
    code, remainingSeconds: 0, actions: ["confirm", "cancel"],
  }));
  render(<LanSettings closing={false} />);
  setOpen(true);
  await screen.findByText("安全码已到期，请取消后重新配对。");
  const confirm = screen.getByRole<HTMLButtonElement>("button", { name: "安全码一致，确认此设备" });
  expect(confirm.disabled).toBe(true);
  fireEvent.click(confirm);
  expect(invoke).toHaveBeenCalledTimes(1);
});

it.each([
  ["target_changed", "集合已更改"],
  ["capacity_exceeded", "集合超出发送大小限制"],
  ["permission_unknown", "来源无法确认"],
  ["timeout", "无法确认集合是否加入队列"],
])("reports %s without replay or claiming that a collection was delivered", async (errorCode, text) => {
  invoke.mockResolvedValueOnce(snapshot(paired, stats)).mockRejectedValue({ code: errorCode, message: "private-sentinel" });
  render(<SendCollection revision="17" collectionId={collectionId} collectionName="合成材料" disabled={false} />);
  fireEvent.click(screen.getByRole("button", { name: "局域网发送集合" }));
  fireEvent.click(await screen.findByRole("button", { name: "确认加入发送队列" }));
  const alert = await screen.findByRole("alert");
  expect(alert.textContent).toContain(text);
  expect(alert.textContent).not.toContain("private-sentinel");
  expect(invoke).toHaveBeenCalledTimes(2);
});

it("invalidates a collection confirmation when the selected revision changes", async () => {
  invoke.mockResolvedValueOnce(snapshot(paired, stats));
  const props = { revision: "17", collectionId, collectionName: "合成材料", disabled: false };
  const { rerender } = render(<SendCollection {...props} />);
  fireEvent.click(screen.getByRole("button", { name: "局域网发送集合" }));
  expect(await screen.findByRole("button", { name: "确认加入发送队列" })).toBeTruthy();
  rerender(<SendCollection {...props} collectionName="新名称" revision="18" />);
  expect(screen.queryByRole("button", { name: "确认加入发送队列" })).toBeNull();
  expect(invoke.mock.calls).toEqual([["lan_status_v1"]]);
});

it("discards a pending revoke prompt on a different pairing ticket", async () => {
  vi.useFakeTimers();
  invoke.mockResolvedValueOnce(snapshot(paired, stats))
    .mockResolvedValue(snapshot({ ...paired, ticket: "b".repeat(32) }, stats));
  render(<LanSettings closing={false} />);
  await act(async () => { setOpen(true); });
  fireEvent.click(screen.getByRole("button", { name: "撤销配对" }));
  expect(screen.getByRole("button", { name: "确认撤销配对" })).toBeTruthy();
  await act(async () => { await vi.advanceTimersByTimeAsync(LAN_POLL_INTERVAL_MS); });
  expect(screen.queryByRole("button", { name: "确认撤销配对" })).toBeNull();
  expect(invoke.mock.calls.every(([name]) => name === "lan_status_v1")).toBe(true);
});

it("never asks to enqueue while the device is paused", async () => {
  invoke.mockResolvedValueOnce(snapshot({ ...paired, phase: "paused", actions: ["resume", "revoke"] }, stats));
  render(<SendCollection revision="17" collectionId={collectionId} collectionName="合成材料" disabled={false} />);
  fireEvent.click(screen.getByRole("button", { name: "局域网发送集合" }));
  expect((await screen.findByRole("alert")).textContent).toContain("启用同步");
  expect(screen.queryByRole("button", { name: "确认加入发送队列" })).toBeNull();
  expect(invoke.mock.calls).toEqual([["lan_status_v1"]]);
});

it("checks only on request and confirms a single blocked copy without revoking the pair", async () => {
  const issue = { seq: "29", fingerprint: "b".repeat(64), reason: "too_large" };
  const paused = { ...paired, phase: "paused", actions: ["resume", "relocate", "revoke"] };
  invoke.mockResolvedValueOnce(snapshot(paused, stats)).mockResolvedValueOnce(issue)
    .mockResolvedValueOnce(issue).mockResolvedValueOnce(null)
    .mockResolvedValue(snapshot(paused, { ...stats, collections: 0, skipped: 4 }));
  render(<LanSettings closing={false} />);
  setOpen(true);
  const inspect = await screen.findByRole("button", { name: "检查待发队首" });
  expect(invoke).toHaveBeenCalledTimes(1);
  fireEvent.click(inspect);
  await screen.findByText(/即使对方材料库为空/);
  const keep = screen.getByRole("button", { name: "保留副本" });
  expect(document.activeElement).toBe(keep);
  fireEvent.click(keep);
  expect(document.activeElement).toBe(inspect);
  expect(invoke.mock.calls).toEqual([["lan_status_v1"], ["lan_inspect_queue_v1", { ticket }]]);
  fireEvent.click(inspect);
  const remove = await screen.findByRole("button", { name: "移除此待发副本" });
  fireEvent.click(remove);
  fireEvent.click(remove);
  await screen.findByText(/已移除这份待发副本/);
  expect(invoke.mock.calls.filter(([name]) => name === "lan_discard_blocked_v1")).toEqual([
    ["lan_discard_blocked_v1", { ticket, request: { seq: issue.seq, fingerprint: issue.fingerprint } }],
  ]);
  expect(invoke.mock.calls.some(([name]) => name === "lan_control_v1")).toBe(false);
});

it("keeps temporarily blocked or invalidly reported copies out of the discard path", async () => {
  const initial = snapshot({ ...paired, error: "storage" }, stats);
  invoke.mockResolvedValueOnce(initial).mockResolvedValueOnce(null)
    .mockResolvedValueOnce({ seq: "1", reason: "invalid", fingerprint: "bogus" });
  render(<LanSettings closing={false} />);
  setOpen(true);
  const inspect = await screen.findByRole("button", { name: "检查待发队首" });
  fireEvent.click(inspect);
  await screen.findByText(/未发现永久无法发送的集合/);
  fireEvent.click(inspect);
  await screen.findByText(/无法确认操作结果/);
  expect(screen.queryByRole("button", { name: "移除此待发副本" })).toBeNull();
  expect(invoke.mock.calls.map(call => call[0])).toEqual([
    "lan_status_v1", "lan_inspect_queue_v1", "lan_inspect_queue_v1",
  ]);
});

it("offers a retained identity a way to reconnect without suggesting removal", async () => {
  invoke.mockResolvedValue(snapshot({
    ...paired, phase: "binding", error: "binding", actions: ["pause", "relocate", "revoke"],
  }, stats));
  render(<LanSettings closing={false} />);
  setOpen(true);
  await screen.findByText(/等待已配对的设备重新核验身份/);
  expect(screen.queryByText(/请撤销配对/)).toBeNull();
  expect(screen.getByText("更改连接地址")).toBeTruthy();
  expect(screen.getByRole("button", { name: "暂停同步" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "检查待发队首" })).toBeNull();
  expect(screen.queryByRole("button", { name: "恢复同步" })).toBeNull();
});

it("can pause a binding without offering to send new collections", async () => {
  invoke.mockResolvedValue(snapshot({ ...paired, phase: "binding", error: "binding" }, stats));
  render(<SendCollection revision="17" collectionId={collectionId} collectionName="合成材料" disabled={false} />);
  fireEvent.click(screen.getByRole("button", { name: "局域网发送集合" }));
  expect((await screen.findByRole("alert")).textContent).toContain("启用同步");
  expect(screen.queryByRole("button", { name: "确认加入发送队列" })).toBeNull();
});

it("distinguishes a peer's empty-library limit from a corrupted local copy", async () => {
  invoke.mockResolvedValueOnce(snapshot(paired, stats))
    .mockResolvedValueOnce({ seq: "73", reason: "peer_limit", fingerprint: "9".repeat(64) });
  render(<LanSettings closing={false} />);
  setOpen(true);
  fireEvent.click(await screen.findByRole("button", { name: "检查待发队首" }));
  await screen.findByText(/对方已确认.*空库/);
  expect(screen.queryByText(/已损坏/)).toBeNull();
  expect(screen.getByRole("button", { name: "保留副本" })).toBe(document.activeElement);
  expect(invoke).toHaveBeenCalledTimes(2);
});
