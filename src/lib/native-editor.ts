const unavailableReasons = ["missing", "invalid", "reparse_in_path", "busy", "host_path_unsupported", "disabled_by_mode"] as const;
const pathUnavailableReasons = ["invalid", "reparse_in_path"] as const;
const windowStates = ["not_found", "ready", "conflict", "unknown"] as const;
const openStatuses = [
  "focused", "already_open_unfocused", "starting_not_ready", "conflict",
  "changed_since_discovery", "stopped", "start_failed", "busy",
] as const;

export type NativeEditorUnavailable = typeof unavailableReasons[number];
export type NativeEditorState =
  | { status: "paired"; window: typeof windowStates[number] }
  | { status: NativeEditorUnavailable };
export type NativeEditorOpenResult =
  | { status: typeof openStatuses[number] }
  | { status: "unavailable"; reason: NativeEditorUnavailable }
  | { status: "path_unavailable"; reason: typeof pathUnavailableReasons[number] };

export interface NativeEditorControl {
  available: boolean;
  snapshot(): Promise<NativeEditorState>;
  open(): Promise<NativeEditorOpenResult>;
}

function record(value: unknown): value is Record<string, unknown> {
  return !!value && typeof value === "object" && Object.getPrototypeOf(value) === Object.prototype;
}

function member<T extends string>(values: readonly T[], candidate: unknown): candidate is T {
  return values.some(value => value === candidate);
}

export function parseNativeEditorState(value: unknown): NativeEditorState | null {
  if (!record(value) || !Object.hasOwn(value, "status")) return null;
  const keys = Object.keys(value).length;
  if (value.status === "paired" && keys === 2 && Object.hasOwn(value, "window") && member(windowStates, value.window)) {
    return { status: value.status, window: value.window };
  }
  return keys === 1 && member(unavailableReasons, value.status) ? { status: value.status } : null;
}

export function parseNativeEditorOpenResult(value: unknown): NativeEditorOpenResult | null {
  if (!record(value) || !Object.hasOwn(value, "status")) return null;
  const keys = Object.keys(value).length;
  if (keys === 2 && Object.hasOwn(value, "reason")) {
    if (value.status === "unavailable" && member(unavailableReasons, value.reason)) {
      return { status: value.status, reason: value.reason };
    }
    if (value.status === "path_unavailable" && member(pathUnavailableReasons, value.reason)) {
      return { status: value.status, reason: value.reason };
    }
  }
  return keys === 1 && member(openStatuses, value.status) ? { status: value.status } : null;
}
