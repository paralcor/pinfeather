import { beforeEach, expect, it, vi } from "vitest";
import { normalizeLanAddress, parseCollectionReceipt, parseLanSnapshot, sendLanCollection } from "./lan";

const { invoke } = vi.hoisted(() => ({
  invoke: vi.fn<(command: string, args?: unknown) => Promise<unknown>>(),
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
beforeEach(() => { invoke.mockReset(); });

it("distinguishes a committed collection, uncertain access and malformed transfer notices", () => {
  const receipt = { collection_id: crypto.randomUUID(), revision: "5" };
  expect(parseCollectionReceipt(receipt)).toEqual(receipt);
  expect(parseCollectionReceipt(null)).toBeNull();
  for (const invalid of [{}, { ...receipt, collection_id: "x" }, { ...receipt, revision: "0" },
    { ...receipt, revision: 5 }, { ...receipt, revision: "18446744073709551616" }, { ...receipt, text: "x" }]) {
    expect(parseCollectionReceipt(invalid)).toBeUndefined();
  }
});

it("accepts and normalizes the RFC1918 IPv4 forms the host accepts", () => {
  expect(normalizeLanAddress(" 10.0.0.1 ")).toBe("10.0.0.1:45873");
  expect(normalizeLanAddress("172.16.0.1:65535")).toBe("172.16.0.1:65535");
  expect(normalizeLanAddress("172.31.0.1:1")).toBe("172.31.0.1:1");
  expect(normalizeLanAddress("192.168.255.255")).toBe("192.168.255.255:45873");
  for (const invalid of [
    "", "127.0.0.1", "0.0.0.0", "1.1.1.1", "100.64.0.1", "169.254.1.1", "172.15.255.255",
    "172.32.0.1", "localhost", "10.0.0.256", "10.000.0.1", "10.0.0.1:0", "10.0.0.1:65536",
    "[::1]:45873", "http://10.0.0.1:45873", "10.0.0.1:45873/path",
  ]) expect(normalizeLanAddress(invalid), invalid).toBeNull();
});

it("validates the status envelope, exact action names, code stage, addresses and numeric statistics", () => {
  const connection = {
    ticket: "b".repeat(32), phase: "verifying", role: "connect", address: "10.0.0.1:45873", code: "0123-4567-89AB-CDEF-0123-4567-89AB-CDEF",
    paired: false, localConfirmed: false, peerConfirmed: false, remainingSeconds: 120,
    actions: ["confirm", "cancel"], error: null,
  };
  const queue = { clips: 0, collections: 0, skipped: 2, sent: 0, received: 0 };
  const status = { connection, queue, localAddresses: ["10.0.0.2"] };
  expect(parseLanSnapshot(status)).toEqual(status);
  expect(parseLanSnapshot({ ...status, queue: null })).toEqual({ ...status, queue: null });
  for (const malformed of [
    { ...status, unexpected: true },
    { ...status, connection: { ...connection, ticket: "old" } },
    { ...status, localAddresses: ["1.1.1.1"] },
    { ...status, queue: { ...queue, sent: Number.MAX_SAFE_INTEGER + 1 } },
    { ...status, queue: { ...queue, skipped: -1 } },
    { ...status, connection: { ...connection, phase: "connected" } },
    { ...status, connection: { ...connection, actions: ["confirm", "start"] } },
    { ...status, connection: { ...connection, actions: ["confirm", "confirm"] } },
    { ...status, connection: { ...connection, address: "127.0.0.1:45873" } },
    { ...status, connection: { ...connection, remainingSeconds: 121 } },
  ]) expect(parseLanSnapshot(malformed)).toBeNull();
});

it("makes one collection request with identifiers only and requires the null queue acknowledgement", async () => {
  const collectionId = "bf4d808a-d40f-487c-b3bb-eb6a196ecd59";
  await expect(sendLanCollection("anything", collectionId, "b".repeat(32))).rejects.toMatchObject({ code: "invalid_input" });
  await expect(sendLanCollection("19", "bad-id", "b".repeat(32))).rejects.toMatchObject({ code: "invalid_input" });
  expect(invoke).not.toHaveBeenCalled();
  invoke.mockResolvedValueOnce({ accepted: true });
  await expect(sendLanCollection("19", collectionId, "b".repeat(32))).rejects.toThrow("invalid LAN queue acknowledgement");
  expect(invoke).toHaveBeenCalledExactlyOnceWith("lan_send_collection_v1", {
    ticket: "b".repeat(32), request: { revision: "19", collection_id: collectionId },
  });
});
