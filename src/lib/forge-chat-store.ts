import type {
  ForgeChatInput,
  ForgeChatSnapshot,
  ForgeMessageSnapshot,
  ForgeWorkspaceState,
} from "./types";

const ROLES = new Set(["system", "user", "assistant", "tool"]);
const UI_EVENTS = new Set(["approved", "trusted", "session-trusted", "rejected"]);

function text(value: unknown, fallback = ""): string {
  return typeof value === "string" ? value : fallback;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

export function sanitizeForgeMessages(value: unknown, now = Date.now()): ForgeMessageSnapshot[] {
  if (!Array.isArray(value)) return [];
  const messages: ForgeMessageSnapshot[] = [];
  for (const raw of value) {
    if (!isRecord(raw)) continue;
    const role = text(raw.role);
    if (!ROLES.has(role)) continue;
    const message: ForgeMessageSnapshot = {
      role: role as ForgeMessageSnapshot["role"],
      uiTimestamp: typeof raw.uiTimestamp === "number" && Number.isFinite(raw.uiTimestamp) ? raw.uiTimestamp : now,
    };
    if (typeof raw.content === "string" || raw.content === null) message.content = raw.content;
    if (role === "user" && typeof raw.modelContent === "string") message.modelContent = raw.modelContent;
    if (typeof raw.toolCallId === "string") message.toolCallId = raw.toolCallId;
    if (role === "tool" && UI_EVENTS.has(text(raw.uiEvent))) {
      message.uiEvent = raw.uiEvent as ForgeMessageSnapshot["uiEvent"];
      const uiToolName = text(raw.uiToolName);
      if (uiToolName) message.uiToolName = uiToolName;
    }
    if (Array.isArray(raw.toolCalls)) {
      const toolCalls = raw.toolCalls.flatMap((rawCall) => {
        if (!isRecord(rawCall) || !isRecord(rawCall.function)) return [];
        const id = text(rawCall.id);
        const name = text(rawCall.function.name);
        const args = rawCall.function.arguments;
        if (!id || !name || typeof args !== "string") return [];
        return [{ id, type: text(rawCall.type, "function"), function: { name, arguments: args } }];
      });
      if (toolCalls.length) message.toolCalls = toolCalls;
    }
    messages.push(message);
  }
  return messages;
}

export type RestoredForgeWorkspace = {
  workspace: ForgeWorkspaceState;
  legacyChats: ForgeChatSnapshot[];
};

export function restoreForgeWorkspace(value: unknown): RestoredForgeWorkspace {
  if (!isRecord(value)) return { workspace: { activeChatId: "", draft: "" }, legacyChats: [] };
  const workspace = { activeChatId: text(value.activeChatId), draft: text(value.draft) };
  if (!Array.isArray(value.chats)) return { workspace, legacyChats: [] };
  const legacyChats: ForgeChatSnapshot[] = [];
  const seen = new Set<string>();
  for (const raw of value.chats) {
    if (!isRecord(raw)) continue;
    const id = text(raw.id);
    if (!id || seen.has(id)) continue;
    seen.add(id);
    legacyChats.push({ id, title: text(raw.title, "New chat"), messages: sanitizeForgeMessages(raw.messages) });
  }
  return { workspace, legacyChats };
}

export function forgeChatCreatedAt(chat: { id: string; messages: readonly { uiTimestamp?: number }[] }, fallback: number): number {
  const prefix = /^(\d{12,})-/.exec(chat.id)?.[1];
  if (prefix) {
    const value = Number(prefix);
    if (Number.isSafeInteger(value)) return value;
  }
  const first = chat.messages[0]?.uiTimestamp;
  return typeof first === "number" && Number.isFinite(first) ? Math.trunc(first) : fallback;
}

export function legacyForgeChatInputs(chats: readonly ForgeChatSnapshot[], now = Date.now()): ForgeChatInput[] {
  let previous = Number.POSITIVE_INFINITY;
  return chats.map((chat) => {
    const createdAt = Math.min(forgeChatCreatedAt(chat, now), previous - 1);
    previous = createdAt;
    return { id: chat.id, title: chat.title, createdAt, messages: chat.messages };
  });
}

export async function importLegacyForgeChats(
  chats: readonly ForgeChatSnapshot[],
  importChats: (inputs: ForgeChatInput[]) => Promise<number>,
  now = Date.now(),
): Promise<number> {
  if (!chats.length) return 0;
  return importChats(legacyForgeChatInputs(chats, now));
}

export const FORGE_HIDDEN_RELEASE_MS = 5 * 60_000;

export type ForgeReleaseState = {
  visible: boolean;
  busy: boolean;
  turnChatId: string | null;
  pendingChatId: string | null;
};

export function forgeChatReleasable(state: ForgeReleaseState): boolean {
  return !state.visible && !state.busy && !state.turnChatId && !state.pendingChatId;
}
