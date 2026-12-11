export const FORGE_TURN_BUDGET_MS = 30 * 60 * 1000;

export const FORGE_STORED_MESSAGE_LIMIT = 1_500;

export const FORGE_RECENT_MESSAGE_COUNT = 40;

export const FORGE_TOOL_RESULT_UI_BYTES = 64 * 1024;

export const FORGE_TOOL_RESULT_MODEL_BYTES = 16 * 1024;

const TOOL_RESULT_UI_NOTE = "\n[tool result truncated]";
const TOOL_RESULT_MODEL_NOTE = "\n[tool result truncated for the model]";
const TOOL_STUB_EXCERPT_CHARS = 180;

export type TranscriptMessage = {
  role: "system" | "user" | "assistant" | "tool";
  content?: string | null;
  toolCalls?: ReadonlyArray<{
    id: string;
    function: { name: string };
  }>;
  toolCallId?: string;
  uiToolName?: string;
  modelContent?: string | null;
};

export function turnBudgetReason(input: {
  startedAt: number;
  steps: number;
  stepLimit: number;
  now: number;
}): "time" | "steps" | null {
  const stepLimit = Math.max(1, Math.trunc(input.stepLimit) || 1);
  if (input.now - input.startedAt >= FORGE_TURN_BUDGET_MS) return "time";
  if (input.steps >= stepLimit) return "steps";
  return null;
}

export function forgeTurnBudgetMessage(
  reason: "time" | "steps",
  stepLimit: number,
): string {
  if (reason === "time") {
    return "Forge paused after 30 minutes. Send another message to continue from here.";
  }
  const steps = Math.max(1, Math.trunc(stepLimit) || 1);
  return `Forge paused after ${steps} model steps. Send another message to continue from here.`;
}

export function clipToolResultForTranscript(content: string): string {
  return clipWithNote(content, FORGE_TOOL_RESULT_UI_BYTES, TOOL_RESULT_UI_NOTE);
}

export function trimStoredMessages<T extends { role: string }>(
  messages: readonly T[],
  limit = FORGE_STORED_MESSAGE_LIMIT,
): T[] {
  if (messages.length <= limit) return messages.slice();
  const kept = messages.slice(messages.length - limit);
  let start = 0;
  while (start < kept.length && kept[start].role === "tool") start += 1;
  return kept.slice(start);
}

export function messagesForProvider<T extends TranscriptMessage>(
  messages: readonly T[],
  recentCount = FORGE_RECENT_MESSAGE_COUNT,
): Array<Pick<T, "role" | "content" | "toolCalls" | "toolCallId">> {
  const names = toolNames(messages);
  const recentStart = recentBoundary(messages, recentCount);
  return messages.map((message, index) => {
    if (message.role === "user" && message.modelContent) {
      return toProviderMessage(message, message.modelContent);
    }
    if (message.role !== "tool") return toProviderMessage(message, message.content);
    const content = message.content ?? "";
    if (index < recentStart) {
      return toProviderMessage(message, toolStub(toolName(message, names), content));
    }
    return toProviderMessage(
      message,
      clipWithNote(content, FORGE_TOOL_RESULT_MODEL_BYTES, TOOL_RESULT_MODEL_NOTE),
    );
  });
}

function toProviderMessage<T extends TranscriptMessage>(
  message: T,
  content: string | null | undefined,
): Pick<T, "role" | "content" | "toolCalls" | "toolCallId"> {
  return {
    role: message.role,
    content,
    toolCalls: message.toolCalls,
    toolCallId: message.toolCallId,
  };
}

function recentBoundary(
  messages: readonly TranscriptMessage[],
  recentCount: number,
): number {
  const window = Math.max(1, Math.trunc(recentCount) || 1);
  if (messages.length <= window) return 0;
  let start = messages.length - window;
  while (start > 0 && messages[start]?.role === "tool") start -= 1;
  return start;
}

function toolNames(messages: readonly TranscriptMessage[]): Map<string, string> {
  const names = new Map<string, string>();
  for (const message of messages) {
    for (const call of message.toolCalls ?? []) {
      const name = call.function?.name?.trim();
      if (call.id && name) names.set(call.id, name);
    }
  }
  return names;
}

function toolName(message: TranscriptMessage, names: Map<string, string>): string {
  const labeled = message.uiToolName?.trim();
  if (labeled) return labeled;
  if (message.toolCallId) {
    const named = names.get(message.toolCallId);
    if (named) return named;
  }
  return "tool";
}

function toolStub(name: string, content: string): string {
  const status = toolFailed(content) ? "failed" : "succeeded";
  const excerpt = oneLine(content, TOOL_STUB_EXCERPT_CHARS);
  return excerpt ? `[${name} ${status}] ${excerpt}` : `[${name} ${status}]`;
}

function toolFailed(content: string): boolean {
  const text = content.trim();
  return (
    text.startsWith("Tool failed:") ||
    text.startsWith("Action failed:") ||
    text.startsWith("Invalid tool arguments") ||
    text.startsWith("Unsupported Forge tool") ||
    text.startsWith("User rejected") ||
    text.startsWith("User cancelled")
  );
}

function oneLine(value: string, maxChars: number): string {
  const compact = value.replace(/\s+/g, " ").trim();
  if (compact.length <= maxChars) return compact;
  return `${compact.slice(0, maxChars)}…`;
}

function clipWithNote(content: string, maxBytes: number, note: string): string {
  const encoder = new TextEncoder();
  if (encoder.encode(content).byteLength <= maxBytes) return content;
  const noteBytes = encoder.encode(note).byteLength;
  const bodyBudget = noteBytes >= maxBytes ? 0 : maxBytes - noteBytes;
  return `${clipUtf8(content, bodyBudget)}${note}`;
}

function clipUtf8(value: string, maxBytes: number): string {
  if (maxBytes <= 0) return "";
  const encoded = new TextEncoder().encode(value);
  if (encoded.byteLength <= maxBytes) return value;
  let end = maxBytes;
  if (end < encoded.byteLength && (encoded[end] & 0xc0) === 0x80) {
    while (end > 0 && (encoded[end] & 0xc0) === 0x80) end -= 1;
  }
  return new TextDecoder().decode(encoded.subarray(0, end));
}
