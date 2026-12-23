import { invoke, isTauri } from "@tauri-apps/api/core";

export const MAX_CLEANING_RULES = 16;
export const MAX_CLEANING_MATCH = 256;
export const MAX_CLEANING_SAMPLE = 16_384;

export const cleaningKinds = {
  any: "任意类型",
  text: "普通正文",
  link: "单个 HTTP 或 HTTPS 链接",
  html: "含 HTML 格式",
};
export const cleaningActions = {
  trim: "去除首尾空白",
  collapse_blank_lines: "合并连续空行",
  tabs_to_spaces: "制表符转四个空格",
  strip_tracking: "移除链接跟踪参数",
  html_to_text: "从 HTML 提取文字",
};

export interface AutomaticCleaningRule {
  enabled: boolean;
  source: string;
  kind: keyof typeof cleaningKinds;
  contains: string;
  action: keyof typeof cleaningActions;
}

export interface AutomaticCleaningSettings {
  schema_version: 1;
  enabled: boolean;
  rules: AutomaticCleaningRule[];
}

export interface AutomaticCleaningSnapshot {
  revision: number;
  settings: AutomaticCleaningSettings;
  error: string | null;
}

export interface AutomaticCleaningSample {
  text: string;
  source: string;
  html: string | null;
}

export interface AutomaticCleaningPreview {
  text: string;
  matched: number[];
}

export interface AutomaticCleaningControl {
  available: boolean;
  snapshot(): Promise<AutomaticCleaningSnapshot>;
  save(revision: number, settings: AutomaticCleaningSettings): Promise<AutomaticCleaningSnapshot>;
  preview(settings: AutomaticCleaningSettings, sample: AutomaticCleaningSample): Promise<AutomaticCleaningPreview>;
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  value !== null && typeof value === "object" && !Array.isArray(value);
const inOptions = (options: object, value: unknown) => typeof value === "string" && Object.hasOwn(options, value);

function isRule(value: unknown): value is AutomaticCleaningRule {
  return isRecord(value) && Object.keys(value).sort().join(",") === "action,contains,enabled,kind,source" &&
    typeof value.enabled === "boolean" && typeof value.source === "string" &&
    value.source.length <= MAX_CLEANING_MATCH && typeof value.contains === "string" &&
    value.contains.length <= MAX_CLEANING_MATCH && inOptions(cleaningKinds, value.kind) &&
    inOptions(cleaningActions, value.action);
}

function isSettings(value: unknown): value is AutomaticCleaningSettings {
  return isRecord(value) && Object.keys(value).sort().join(",") === "enabled,rules,schema_version" &&
    value.schema_version === 1 && typeof value.enabled === "boolean" && Array.isArray(value.rules) &&
    value.rules.length <= MAX_CLEANING_RULES && value.rules.every(isRule);
}

function parseSnapshot(value: unknown): AutomaticCleaningSnapshot {
  if (!isRecord(value) || Object.keys(value).sort().join(",") !== "error,revision,settings" ||
      typeof value.revision !== "number" || !Number.isSafeInteger(value.revision) ||
      value.revision < 0 || value.revision > 0xffffffff || !isSettings(value.settings) ||
      (value.error !== null && typeof value.error !== "string")) {
    throw new Error("invalid automatic cleaning settings");
  }
  return { revision: value.revision, settings: value.settings, error: value.error };
}

export const nativeAutomaticCleaningControl: AutomaticCleaningControl = {
  available: isTauri(),
  async snapshot() {
    return parseSnapshot(await invoke("get_automatic_cleaning_v1"));
  },
  async save(revision, settings) {
    return parseSnapshot(await invoke("save_automatic_cleaning_v1", { request: { revision, settings } }));
  },
  async preview(settings, sample) {
    const value: unknown = await invoke("preview_automatic_cleaning_v1", { request: { settings, sample } });
    if (!isRecord(value) || Object.keys(value).sort().join(",") !== "matched,text" ||
        typeof value.text !== "string" || !Array.isArray(value.matched) ||
        value.matched.some((i: unknown, n, all) => typeof i !== "number" || !Number.isInteger(i) ||
          i < 0 || i >= settings.rules.length || n > 0 && i <= all[n - 1])) {
      throw new Error("invalid automatic cleaning preview");
    }
    return { text: value.text, matched: value.matched };
  },
};
