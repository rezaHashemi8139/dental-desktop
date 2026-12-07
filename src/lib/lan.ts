import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { toRustMessage, type RustMessage } from "@/i18n/message";

/**
 * Colleagues on the local network (src-tauri/src/lan.rs). Rust finds the clinic's
 * other computers, proves who is logged in there and keeps the list; this only shows it.
 */
export interface Colleague {
  userId: string;
  fullName: string;
  /** Their screen is locked: they get messages but cannot be called. */
  locked: boolean;
}

/** The colleagues online now, kept current by Rust; null until first read. */
export function useOnlineColleagues(): { colleagues: Colleague[] | null; error: RustMessage | null } {
  const [colleagues, setColleagues] = useState<Colleague[] | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);

  useEffect(() => {
    let current = true;
    const unlisten = listen<Colleague[]>("lan-colleagues", (event) => current && setColleagues(event.payload));
    invoke<Colleague[]>("lan_colleagues").then(
      (list) => current && setColleagues(list),
      (e) => current && setError(toRustMessage(e)),
    );
    return () => {
      current = false;
      void unlisten.then((stop) => stop());
    };
  }, []);

  return { colleagues, error };
}
