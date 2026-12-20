import type { ApiCallLogEntry, UsageGroup, UsageGroupBy } from "../../generated/protocol";

export function buildMockApiCalls(now: number): ApiCallLogEntry[] {
  return [
    {
      call_id: "call-mock-err-429",
      provider_id: "gemini",
      model_id: "gemini-2.5-flash",
      protocol: "gemini_generate_content",
      source: "internal",
      session_id: "ses-mock-1",
      turn_id: "turn-mock-2",
      started_ms: now - 3 * 60_000,
      ended_ms: now - 3 * 60_000 + 640,
      duration_ms: 640,
      ok: false,
      error_code: "provider_rate_limited",
      error: "Giới hạn tần suất (HTTP 429): Free Tier · vượt 15 RPM · thử lại sau 30s",
    },
    {
      call_id: "call-mock-ok-1",
      provider_id: "nvidia",
      model_id: "minimaxai/minimax-m3.1-flash",
      protocol: "openai_chat",
      source: "internal",
      session_id: "ses-mock-1",
      turn_id: "turn-mock-1",
      started_ms: now - 8 * 60_000,
      ended_ms: now - 8 * 60_000 + 1_420,
      duration_ms: 1_420,
      first_byte_ms: 310,
      input_tokens: 2_450,
      output_tokens: 680,
      reasoning_tokens: 120,
      cache_tokens: 400,
      cost_usd: "0",
      ok: true,
    },
    {
      call_id: "call-mock-err-401",
      provider_id: "openai",
      model_id: "",
      protocol: "openai_responses",
      source: "probe",
      started_ms: now - 15 * 60_000,
      ended_ms: now - 15 * 60_000 + 185,
      duration_ms: 185,
      ok: false,
      error_code: "auth",
      error: "Lỗi xác thực (401/403): Khóa API thiếu, không hợp lệ hoặc bị từ chối.",
    },
    {
      call_id: "call-mock-ok-2",
      provider_id: "anthropic",
      model_id: "claude-sonnet-4.5",
      protocol: "anthropic_messages",
      source: "internal",
      session_id: "ses-mock-2",
      turn_id: "turn-mock-1",
      started_ms: now - 42 * 60_000,
      ended_ms: now - 42 * 60_000 + 2_180,
      duration_ms: 2_180,
      first_byte_ms: 520,
      input_tokens: 5_120,
      output_tokens: 1_040,
      cost_usd: "0.03096",
      ok: true,
    },
  ];
}

export interface UsageRecord {
  day: string;
  providerId: string;
  modelId: string;
  input: number;
  output: number;
  reasoning: number;
  cache: number;
  costUsd: number;
}

const PROVIDERS: { providerId: string; modelId: string }[] = [
  { providerId: "nvidia", modelId: "minimaxai/minimax-m3.1-flash" },
  { providerId: "openrouter", modelId: "recursive/flint-v1.1:free" },
  { providerId: "anthropic", modelId: "claude-sonnet-4.5" },
];

export function buildUsageRecords(now: number): UsageRecord[] {
  const records: UsageRecord[] = [];
  for (let day = 0; day < 90; day += 1) {
    const date = new Date(now - day * 24 * 60 * 60 * 1000).toISOString().slice(0, 10);
    PROVIDERS.forEach((provider, index) => {
      const seed = (day + 1) * (index + 3);
      records.push({
        day: date,
        providerId: provider.providerId,
        modelId: provider.modelId,
        input: 900 + seed * 137,
        output: 240 + seed * 53,
        reasoning: seed * 11,
        cache: seed * 7,
        costUsd: (900 + seed * 137) * 0.00015 + (240 + seed * 53) * 0.0006,
      });
    });
  }
  return records;
}

function dayMs(day: string): number {
  return Date.parse(`${day}T00:00:00Z`);
}

export function aggregateUsage(
  records: UsageRecord[],
  from: number,
  to: number,
  groupBy: UsageGroupBy,
): UsageGroup[] {
  const groups = new Map<string, UsageGroup>();
  for (const record of records) {
    const stamp = dayMs(record.day);
    if (stamp < from || stamp > to) continue;
    const key =
      groupBy === "day"
        ? record.day
        : groupBy === "provider"
          ? record.providerId
          : `${record.providerId}/${record.modelId}`;
    const group = groups.get(key) ?? {
      key,
      input_tokens: 0,
      output_tokens: 0,
      reasoning_tokens: 0,
      cache_tokens: 0,
      calls: 0,
      cost_usd: "0",
    };
    group.input_tokens += record.input;
    group.output_tokens += record.output;
    group.reasoning_tokens += record.reasoning;
    group.cache_tokens += record.cache;
    group.calls += 1;
    group.cost_usd = (Number(group.cost_usd) + record.costUsd).toFixed(6);
    groups.set(key, group);
  }
  const result = [...groups.values()];
  if (groupBy === "day") result.sort((left, right) => right.key.localeCompare(left.key));
  else result.sort((left, right) => left.key.localeCompare(right.key));
  return result;
}
