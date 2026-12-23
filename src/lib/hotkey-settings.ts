export const hotkeyModifiers = {
  ctrl_alt: "Ctrl+Alt",
  ctrl_shift: "Ctrl+Shift",
  ctrl_alt_shift: "Ctrl+Alt+Shift",
} as const;

export const hotkeyLetters = [
  "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M",
  "N", "O", "P", "Q", "R", "S", "T", "U", "V", "W", "X", "Y", "Z",
] as const;

export interface HotkeyBinding {
  modifiers: keyof typeof hotkeyModifiers;
  key: typeof hotkeyLetters[number];
}

export function usesQuickCollectionShortcut(binding: HotkeyBinding | null | undefined): boolean {
  return binding?.modifiers === "ctrl_shift" && binding.key === "S";
}

export interface HotkeySettingsSnapshot {
  revision: string;
  configured: HotkeyBinding | null;
  active: HotkeyBinding | null;
  saving: boolean;
  blocked: boolean;
  error: string | null;
}

export interface HotkeySettingsControl {
  available: boolean;
  snapshot(): Promise<HotkeySettingsSnapshot>;
  subscribe(callback: (revision: string) => void): Promise<() => void>;
  apply(binding: HotkeyBinding): Promise<HotkeySettingsSnapshot>;
}

export function parseHotkeyBinding(value: unknown): HotkeyBinding | null {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
  const binding = value as Record<string, unknown>;
  if (Object.keys(binding).sort().join(",") !== "key,modifiers"
    || typeof binding.modifiers !== "string" || !Object.hasOwn(hotkeyModifiers, binding.modifiers)
    || typeof binding.key !== "string" || !/^[A-Z]$/.test(binding.key) || binding.key.length !== 1) return null;
  return { modifiers: binding.modifiers, key: binding.key } as HotkeyBinding;
}

export function parseHotkeySettingsSnapshot(value: unknown): HotkeySettingsSnapshot | null {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return null;
  const state = value as Record<string, unknown>;
  if (Object.keys(state).sort().join(",") !== "active,blocked,configured,error,revision,saving"
    || typeof state.revision !== "string" || !/^(0|[1-9]\d{0,19})$/.test(state.revision)
    || BigInt(state.revision) > 18446744073709551615n
    || typeof state.saving !== "boolean" || typeof state.blocked !== "boolean"
    || (state.error !== null && typeof state.error !== "string")) return null;
  const configured = parseHotkeyBinding(state.configured);
  const active = parseHotkeyBinding(state.active);
  if (state.configured !== null && !configured || state.active !== null && !active
    || !configured && !state.blocked || state.blocked && state.error === null
    || active && !sameHotkey(active, configured)) return null;
  return { revision: state.revision, configured, active, saving: state.saving, blocked: state.blocked, error: state.error };
}

export function sameHotkey(a: HotkeyBinding | null, b: HotkeyBinding | null): boolean {
  return a?.key === b?.key && a?.modifiers === b?.modifiers;
}

export function formatHotkey(binding: HotkeyBinding): string {
  return `${hotkeyModifiers[binding.modifiers]}+${binding.key}`;
}
