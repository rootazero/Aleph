import type { Translator } from "../i18n";

type Localized = (t: Translator) => string;
type Kind = "boolean" | "u32" | "usize" | "f32" | "fraction" | "clock" | "list";
export type MemoryValue = boolean | number | string | string[];
export type MemoryValues = Record<string, MemoryValue>;
export type MemoryDraft = Record<string, boolean | string>;
export type MemoryField = { path: string; kind: Kind; label: Localized };

type Section = { title: Localized; description: Localized; fields: MemoryField[] };

function field(path: string, kind: Kind, label: Localized): MemoryField {
  return { path, kind, label };
}

export const memorySections: Section[] = [
  {
    title: t => t("memory.panel.section_title_compression"),
    description: t => t("memory.panel.section_description_set_when_older_conversation_turns"),
    fields: [
      field("compression.turn_threshold", "u32", t => t("memory.panel.field_compression_turn_threshold")),
      field("compression.background_interval_seconds", "u32", t => t("memory.panel.field_compression_background_interval_seconds")),
    ],
  },
  {
    title: t => t("memory.panel.section_title_retrieval_pipeline"),
    description: t => t("memory.panel.section_description_tune_the_ranking_of_semantic"),
    fields: [
      field("rrf_k", "u32", t => t("memory.panel.field_rrf_k")),
      field("bm25_bonus_weight", "fraction", t => t("memory.panel.field_bm25_bonus_weight")),
    ],
  },
  {
    title: t => t("memory.panel.section_title_salience"),
    description: t => t("memory.panel.section_description_balance_recency_recall_reinforcement_and"),
    fields: [
      field("retrieval_scoring.recency_enabled", "boolean", t => t("memory.panel.field_retrieval_scoring_recency_enabled")),
      field("retrieval_scoring.recency_half_life_days", "f32", t => t("memory.panel.field_retrieval_scoring_recency_half_life_days")),
      field("retrieval_scoring.recency_weight", "fraction", t => t("memory.panel.field_retrieval_scoring_recency_weight")),
      field("retrieval_scoring.reinforcement_enabled", "boolean", t => t("memory.panel.field_retrieval_scoring_reinforcement_enabled")),
      field("retrieval_scoring.reinforcement_weight", "fraction", t => t("memory.panel.field_retrieval_scoring_reinforcement_weight")),
      field("retrieval_scoring.mmr_enabled", "boolean", t => t("memory.panel.field_retrieval_scoring_mmr_enabled")),
      field("retrieval_scoring.mmr_lambda", "fraction", t => t("memory.panel.field_retrieval_scoring_mmr_lambda")),
    ],
  },
  {
    title: t => t("memory.panel.section_title_fact_decay"),
    description: t => t("memory.panel.section_description_set_how_facts_lose_strength"),
    fields: [
      field("memory_decay.half_life_days", "f32", t => t("memory.panel.field_memory_decay_half_life_days")),
      field("memory_decay.min_strength", "fraction", t => t("memory.panel.field_memory_decay_min_strength")),
      field("memory_decay.protected_types", "list", t => t("memory.panel.field_memory_decay_protected_types")),
    ],
  },
  {
    title: t => t("memory.panel.section_title_dreaming"),
    description: t => t("memory.panel.section_description_schedule_background_consolidation_while_aleph"),
    fields: [
      field("dreaming.enabled", "boolean", t => t("memory.panel.field_dreaming_enabled")),
      field("dreaming.window_start_local", "clock", t => t("memory.panel.field_dreaming_window_start_local")),
      field("dreaming.window_end_local", "clock", t => t("memory.panel.field_dreaming_window_end_local")),
      field("dreaming.max_duration_seconds", "u32", t => t("memory.panel.field_dreaming_max_duration_seconds")),
    ],
  },
  {
    title: t => t("memory.panel.section_title_session_reflection"),
    description: t => t("memory.panel.section_description_set_when_aleph_reflects_on"),
    fields: [
      field("reflection.enabled", "boolean", t => t("memory.panel.field_reflection_enabled")),
      field("reflection.min_turns", "u32", t => t("memory.panel.field_reflection_min_turns")),
      field("reflection.min_user_chars", "u32", t => t("memory.panel.field_reflection_min_user_chars")),
      field("reflection.cooldown_minutes", "u32", t => t("memory.panel.field_reflection_cooldown_minutes")),
      field("reflection.open_loop_tracking", "boolean", t => t("memory.panel.field_reflection_open_loop_tracking")),
      field("reflection.open_loop_inject_prompt", "boolean", t => t("memory.panel.field_reflection_open_loop_inject_prompt")),
      field("curated.open_loops_max_age_days", "u32", t => t("memory.panel.field_curated_open_loops_max_age_days")),
      field("curated.open_loops_char_limit", "usize", t => t("memory.panel.field_curated_open_loops_char_limit")),
    ],
  },
  {
    title: t => t("memory.panel.section_title_curated_context_budget"),
    description: t => t("memory.panel.section_description_limit_how_much_curated_memory"),
    fields: [
      field("curated.memory_char_limit", "usize", t => t("memory.panel.field_curated_memory_char_limit")),
      field("curated.user_char_limit", "usize", t => t("memory.panel.field_curated_user_char_limit")),
      field("curated.legacy_warn_threshold", "fraction", t => t("memory.panel.field_curated_legacy_warn_threshold")),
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

function parse(field: MemoryField, draft: boolean | string): MemoryValue {
  if (typeof draft === "boolean") return draft;
  const text = draft.trim();
  const number = Number(text);
  let hint: Localized = t => t("memory.panel.validation_finite");
  switch (field.kind) {
    case "list": return [...new Set(text.split(/[,，]/).map((item) => item.trim()).filter(Boolean))];
    case "clock":
      if (/^(?:[01]\d|2[0-3]):[0-5]\d$/.test(text)) return text;
      hint = t => t("memory.panel.validation_clock");
      break;
    case "u32":
    case "usize": {
      const max = field.kind === "u32" ? 0xffffffff : Number.MAX_SAFE_INTEGER;
      if (/^\d+$/.test(text) && Number.isSafeInteger(number) && number <= max) return number;
      hint = t => t("memory.panel.validation_range", { max: String(max) });
      break;
    }
    case "f32":
    case "fraction": {
      const rounded = Math.fround(number);
      const decimal = /^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?$/i.test(text);
      if (field.kind === "fraction") {
        if (decimal && number >= 0 && number <= 1) return rounded;
        hint = t => t("memory.panel.validation_fraction");
      } else if (decimal && Number.isFinite(rounded)) {
        return rounded;
      }
      break;
    }
  }
  throw new MemoryValidationError(field, hint);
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

export function memoryPatch(values: MemoryValues, draft: MemoryDraft) {
  const changed: MemoryValues = {};
  const params: Record<string, MemoryValue | MemoryValues> = {};
  for (const field of fields) {
    const { path } = field;
    if (!Object.hasOwn(draft, path)) continue;
    const value = parse(field, draft[path]);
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

export class MemoryValidationError extends Error {
  readonly field: MemoryField;
  readonly hint: Localized;
  constructor(field: MemoryField, hint: Localized) {
    super(field.path);
    this.field = field;
    this.hint = hint;
  }
  describe(t: Translator) {
    return t("memory.panel.field_error", { name: this.field.label(t), hint: this.hint(t) });
  }
}
