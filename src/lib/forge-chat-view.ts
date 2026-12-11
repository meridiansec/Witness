type LayoutMessage = {
  role: string;
  uiEvent?: string;
  uiToolName?: string;
};

export type ForgeTranscriptLayout = {
  lastAssistantIndex: number;
  approvalRunHead: Int32Array;
  approvalCount: Int32Array;
};

function approvalKey(message: LayoutMessage | undefined): string | null {
  if (!message || message.role !== "tool") return null;
  if (message.uiEvent !== "approved" && message.uiEvent !== "trusted" && message.uiEvent !== "session-trusted") return null;
  return `${message.uiEvent}\0${message.uiToolName ?? "tool"}`;
}

export function forgeTranscriptLayout(messages: readonly LayoutMessage[]): ForgeTranscriptLayout {
  const approvalRunHead = new Int32Array(messages.length).fill(-1);
  const approvalCount = new Int32Array(messages.length).fill(1);
  let lastAssistantIndex = -1;
  let runHead = -1;
  let runKey: string | null = null;
  for (let index = 0; index < messages.length; index += 1) {
    const message = messages[index];
    if (message.role === "assistant") lastAssistantIndex = index;
    const key = approvalKey(message);
    if (key !== null && key === runKey) {
      approvalRunHead[index] = runHead;
      approvalCount[runHead] += 1;
      continue;
    }
    runKey = key;
    runHead = key === null ? -1 : index;
  }
  return { lastAssistantIndex, approvalRunHead, approvalCount };
}

export function countUserMessages(messages: readonly { role: string }[]): number {
  let count = 0;
  for (const message of messages) if (message.role === "user") count += 1;
  return count;
}

export const FORGE_MESSAGE_WINDOW = 100;

export function forgeWindowStart(layout: ForgeTranscriptLayout, length: number, size: number): number {
  let start = Math.max(0, length - Math.max(1, size));
  const head = start > 0 ? layout.approvalRunHead[start] ?? -1 : -1;
  if (head >= 0) start = head;
  return start;
}
