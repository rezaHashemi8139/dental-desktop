import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { can, useSession } from "@/auth/store";
import { toRustMessage, type RustMessage } from "@/i18n/message";

/**
 * Messages and files between colleagues on the local network (src-tauri/src/lan_chat.rs). Rust sends, receives and
 * stores them, for the logged-in colleague on this computer only; this shows them.
 */
export interface Conversation {
  /** The other colleague. */
  userId: string;
  fullName: string;
  /** The beginning of the latest message, or its file's name. */
  preview: string;
  isFile: boolean;
  outgoing: boolean;
  /** Unix milliseconds. */
  at: number;
  unread: number;
}

export interface ChatMessage {
  id: string;
  outgoing: boolean;
  /** Empty for a file. */
  text: string;
  /** `here`: sent from this computer, or received and saved on it. */
  file: { name: string; size: number; here: boolean } | null;
  /** Unix milliseconds. */
  at: number;
}

interface ChatPage {
  /** Oldest first. */
  messages: ChatMessage[];
  older: boolean;
}

/** A received file on its way to where the colleague saves it (src-tauri/src/lan_files.rs). */
export interface ChatFile {
  /** The message it came as. */
  id: string;
  /** In bytes, as `done`. */
  size: number;
  done: number;
  state: "moving" | "saved" | "failed" | "stopped";
  /** Why it failed. */
  message: RustMessage | null;
}

/** How many more messages are read at a time. */
const PAGE = 50;

/** Calls `handle` with each event until the returned function is called. */
function subscribe<T>(event: string, handle: (payload: T) => void): () => void {
  let gone = false;
  const unlisten = listen<T>(event, ({ payload }) => !gone && handle(payload));
  return () => {
    gone = true;
    void unlisten.then((stop) => stop());
  };
}

/** Reads now and whenever messages change; returns the function that ends it. */
function readOnChange<T>(read: () => Promise<T>, show: (value: T) => void, fail: (error: RustMessage) => void): () => void {
  let latest = 0;
  const load = () => {
    const request = ++latest;
    read().then(
      (value) => request === latest && show(value),
      (e) => request === latest && fail(toRustMessage(e)),
    );
  };
  const unsubscribe = subscribe("lan-chat", load);
  load();
  return () => {
    latest++;
    unsubscribe();
  };
}

/** The user's conversations, the latest first, kept current; null until read, or if they may not use messages. */
export function useConversations(): { conversations: Conversation[] | null; error: RustMessage | null } {
  const session = useSession();
  const userId = can(session, "messages.use") && !session?.locked ? session?.userId : undefined;
  const [conversations, setConversations] = useState<Conversation[] | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);
  useEffect(() => {
    if (!userId) return;
    const stop = readOnChange(() => invoke<Conversation[]>("lan_conversations"), setConversations, setError);
    return () => {
      stop();
      setConversations(null);
      setError(null);
    };
  }, [userId]);
  return { conversations, error };
}

/** The latest messages with `colleague`, which count as read while they are shown. */
export function useMessages(colleague: string) {
  const [limit, setLimit] = useState(PAGE);
  const [page, setPage] = useState<ChatPage | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);
  useEffect(
    () =>
      readOnChange(
        async () => {
          const next = await invoke<ChatPage>("lan_messages", { colleague, limit });
          await invoke("read_lan_messages", { colleague });
          return next;
        },
        setPage,
        setError,
      ),
    [colleague, limit],
  );
  const showOlder = useCallback(() => setLimit((shown) => shown + PAGE), []);
  return { page, error, showOlder };
}

/** The files being received, by message, and how they ended. */
export function useChatFiles(): Record<string, ChatFile | undefined> {
  const [files, setFiles] = useState<Record<string, ChatFile>>({});
  useEffect(() => subscribe<ChatFile>("lan-chat-file", (file) => setFiles((shown) => ({ ...shown, [file.id]: file }))), []);
  return files;
}

/** Sends a text; fails unless the colleague's computer has stored it. */
export function sendText(colleague: string, text: string): Promise<void> {
  return invoke("send_lan_message", { colleague, text });
}

/** Offers the file at `path`; needs `messages.files`. It stays there until the colleague saves it. */
export function sendFile(colleague: string, path: string): Promise<void> {
  return invoke("send_lan_file", { colleague, path });
}

/** Fetches the file of message `id` and saves it as `path`. */
export function saveFile(id: string, path: string): Promise<void> {
  return invoke("save_lan_file", { id, path });
}

export function stopFile(id: string): Promise<void> {
  return invoke("stop_lan_file", { id });
}

/** Shows the file of message `id` in its folder. */
export function showFile(id: string): Promise<void> {
  return invoke("show_lan_file", { id });
}

/** Deletes the user's own copy; the colleague keeps theirs. */
export function deleteConversation(colleague: string): Promise<void> {
  return invoke("delete_lan_conversation", { colleague });
}
