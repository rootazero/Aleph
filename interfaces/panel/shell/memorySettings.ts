type Localized = readonly [english: string, chinese: string];
type Kind = "boolean" | "u32" | "usize" | "f32" | "fraction" | "clock" | "list";
export type MemoryValue = boolean | number | string | string[];
export type MemoryValues = Record<string, MemoryValue>;
export type MemoryDraft = Record<string, boolean | string>;
export type MemoryField = { path: string; kind: Kind; label: Localized };

type Section = { title: Localized; description: Localized; fields: MemoryField[] };

function field(path: string, kind: Kind, english: string, chinese: string): MemoryField {
  return { path, kind, label: [english, chinese] };
}

export const memorySections: Section[] = [
  {
    title: ["Compression", "压缩"],
    description: ["Set when older conversation turns are compressed.", "设置何时压缩较早的对话轮次。"],
    fields: [
      field("compression.turn_threshold", "u32", "Compression turn threshold", "压缩轮数阈值"),
      field("compression.background_interval_seconds", "u32", "Compression interval in seconds", "后台压缩间隔（秒）"),
    ],
  },
  {
    title: ["Retrieval Pipeline", "检索管线"],
    description: ["Tune the ranking of semantic and keyword matches.", "调整语义和关键词匹配结果的排序。"],
    fields: [
      field("rrf_k", "u32", "RRF rank constant", "RRF 排名常数"),
      field("bm25_bonus_weight", "fraction", "BM25 bonus weight", "BM25 加权系数"),
    ],
  },
  {
    title: ["Salience", "显著性"],
    description: ["Balance recency, recall reinforcement and diversity in retrieval.", "平衡检索中的时效、召回强化和多样性。"],
    fields: [
      field("retrieval_scoring.recency_enabled", "boolean", "Boost recent memories", "增强近期记忆"),
      field("retrieval_scoring.recency_half_life_days", "f32", "Recency half-life (days)", "时效半衰期（天）"),
      field("retrieval_scoring.recency_weight", "fraction", "Recency weight", "时效权重"),
      field("retrieval_scoring.reinforcement_enabled", "boolean", "Enable recall reinforcement", "启用召回强化"),
      field("retrieval_scoring.reinforcement_weight", "fraction", "Recall reinforcement weight", "召回强化权重"),
      field("retrieval_scoring.mmr_enabled", "boolean", "Diversify results with MMR", "使用 MMR 增加结果多样性"),
      field("retrieval_scoring.mmr_lambda", "fraction", "MMR diversity weight", "MMR 多样性权重"),
    ],
  },
  {
    title: ["Fact Decay", "事实衰减"],
    description: ["Set how facts lose strength over time and which types are protected.", "设置事实随时间的衰减方式，以及免于衰减的类型。"],
    fields: [
      field("memory_decay.half_life_days", "f32", "Memory decay half-life (days)", "事实衰减半衰期（天）"),
      field("memory_decay.min_strength", "fraction", "Memory decay minimum strength", "事实衰减最低强度"),
      field("memory_decay.protected_types", "list", "Protected fact types (comma-separated)", "保护的事实类型（逗号分隔）"),
    ],
  },
  {
    title: ["Dreaming", "梦境"],
    description: ["Schedule background consolidation while Aleph is idle. Times are local.", "在 Aleph 空闲时安排后台记忆整合。时间以本地时区为准。"],
    fields: [
      field("dreaming.enabled", "boolean", "Enable dreaming", "启用梦境"),
      field("dreaming.window_start_local", "clock", "Dream window start (HH:MM)", "梦境开始时间（HH:MM）"),
      field("dreaming.window_end_local", "clock", "Dream window end (HH:MM)", "梦境结束时间（HH:MM）"),
      field("dreaming.max_duration_seconds", "u32", "Maximum dream duration (seconds)", "最长梦境时间（秒）"),
    ],
  },
  {
    title: ["Session Reflection", "会话反思"],
    description: ["Set when Aleph reflects on a session and how it carries unfinished work forward.", "设置 Aleph 何时反思会话，以及如何保留未完成事项。"],
    fields: [
      field("reflection.enabled", "boolean", "Enable session reflection", "启用会话反思"),
      field("reflection.min_turns", "u32", "Minimum session turns", "最少会话轮数"),
      field("reflection.min_user_chars", "u32", "Minimum user characters", "最少用户字符数"),
      field("reflection.cooldown_minutes", "u32", "Reflection cooldown (minutes)", "反思冷却时间（分钟）"),
      field("reflection.open_loop_tracking", "boolean", "Track unfinished work", "跟踪未完成事项"),
      field("reflection.open_loop_inject_prompt", "boolean", "Include unfinished work in prompts", "将未完成事项加入提示词"),
      field("curated.open_loops_max_age_days", "u32", "Maximum age of unfinished work (days)", "未完成事项最长保留时间（天）"),
      field("curated.open_loops_char_limit", "usize", "Unfinished work character limit", "未完成事项字符上限"),
    ],
  },
  {
    title: ["Curated Context Budget", "精选上下文预算"],
    description: ["Limit how much curated memory and user context is included in a prompt.", "限制提示词包含的精选记忆和用户上下文长度。"],
    fields: [
      field("curated.memory_char_limit", "usize", "Curated memory character limit", "精选记忆字符上限"),
      field("curated.user_char_limit", "usize", "Curated user context character limit", "精选用户上下文字符上限"),
      field("curated.legacy_warn_threshold", "fraction", "Legacy context warning threshold", "旧版上下文警告阈值"),
    ],
  },
];

const fields = memorySections.flatMap((section) => section.fields);

function object(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown> : undefined;
}

export function readMemoryValues(response: unknown): MemoryValues | null {
  const root = object(response);
  const values: MemoryValues = {};
  for (const { path, kind } of fields) {
    const [first, second] = path.split(".");
    const value = second ? object(root?.[first])?.[second] : root?.[first];
    if (kind === "list" && Array.isArray(value) && value.every((item) => typeof item === "string")) {
      values[path] = value;
    } else if (kind === "boolean" && typeof value === "boolean" || kind === "clock" && typeof value === "string" ||
      kind !== "list" && kind !== "boolean" && kind !== "clock" && typeof value === "number" && Number.isFinite(value)) {
      values[path] = value;
    } else {
      return null;
    }
  }
  return values;
}

export function formatMemoryValue(field: MemoryField, value: MemoryValue): boolean | string {
  if (typeof value === "boolean") return value;
  if (Array.isArray(value)) return value.join(", ");
  if (typeof value === "number" && (field.kind === "f32" || field.kind === "fraction") && Math.fround(value) === value) {
    // A JSON f32 projected through f64 may have more digits than its shortest display value.
    for (let digits = 1; digits <= 9; digits += 1) {
      const rounded = Number(value.toPrecision(digits));
      if (Math.fround(rounded) === value) return String(rounded);
    }
  }
  return String(value);
}

function parse(field: MemoryField, draft: boolean | string, chinese: boolean): MemoryValue {
  if (typeof draft === "boolean") return draft;
  const text = draft.trim();
  const number = Number(text);
  let hint: Localized = ["enter a finite number.", "请输入有限数值。"];
  switch (field.kind) {
    case "list": return [...new Set(text.split(/[,，]/).map((item) => item.trim()).filter(Boolean))];
    case "clock":
      if (/^(?:[01]\d|2[0-3]):[0-5]\d$/.test(text)) return text;
      hint = ["enter a local time in HH:MM format.", "请输入 HH:MM 格式的本地时间。"];
      break;
    case "u32":
    case "usize": {
      const max = field.kind === "u32" ? 0xffffffff : Number.MAX_SAFE_INTEGER;
      if (/^\d+$/.test(text) && Number.isSafeInteger(number) && number <= max) return number;
      hint = [`enter a whole number from 0 to ${max}.`, `请输入 0 至 ${max} 之间的整数。`];
      break;
    }
    case "f32":
    case "fraction": {
      const rounded = Math.fround(number);
      const decimal = /^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?$/i.test(text);
      if (field.kind === "fraction") {
        if (decimal && number >= 0 && number <= 1) return rounded;
        hint = ["enter a number from 0 to 1.", "请输入 0 至 1 之间的数值。"];
      } else if (decimal && Number.isFinite(rounded)) {
        return rounded;
      }
      break;
    }
  }
  const language = chinese ? 1 : 0;
  throw new Error(`${field.label[language]}${chinese ? "：" : ": "}${hint[language]}`);
}

function sameValue(field: MemoryField, left: MemoryValue, right: MemoryValue): boolean {
  if (typeof left === "number" && typeof right === "number" && (field.kind === "f32" || field.kind === "fraction")) {
    return Math.fround(left) === Math.fround(right);
  }
  if (Array.isArray(left) && Array.isArray(right)) {
    return left.length === right.length && left.every((item, index) => item === right[index]);
  }
  return left === right;
}

export function memoryPatch(values: MemoryValues, draft: MemoryDraft, chinese: boolean) {
  const changed: MemoryValues = {};
  const params: Record<string, MemoryValue | MemoryValues> = {};
  for (const field of fields) {
    const { path } = field;
    if (!Object.hasOwn(draft, path)) continue;
    const value = parse(field, draft[path], chinese);
    if (sameValue(field, values[path], value)) continue;
    changed[path] = value;
    const [first, second] = path.split(".");
    if (second) {
      const section = (params[first] ??= {}) as MemoryValues;
      section[second] = value;
    } else {
      params[first] = value;
    }
  }
  return { changed, params };
}

export function matchesMemoryValues(values: MemoryValues, changed: MemoryValues): boolean {
  return fields.every((field) => !Object.hasOwn(changed, field.path) || sameValue(field, values[field.path], changed[field.path]));
}
