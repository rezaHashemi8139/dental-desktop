import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useSession } from "@/auth/store";
import { toRustMessage, type RustMessage } from "@/i18n/message";
import type { Permission } from "@/lib/roles";

/**
 * Keeping the database the same as those of the clinic's other computers on the
 * local network (src-tauri/src/lan_share.rs). Rust finds the computers, merges the
 * data and keeps what was changed differently on both; this only shows and decides.
 */
export type ShareState = "undecided" | "declined" | "waiting" | "offline" | "otherVersion" | "sharing";

export interface SharedComputer {
  installationId: string;
  computerName: string;
  /** Who is logged in there; empty while it is not on the network. */
  fullName: string;
  state: ShareState;
  /** Unix seconds; 0 = never. */
  lastSyncedAt: number;
}

export interface ConflictItem {
  name: string;
  quantity: number;
  unit: string;
  unitPrice: number;
}

/** A value of a conflict (lan_share::Shown). */
export type ConflictValue =
  | { kind: "empty" | "deleted" | "kept" }
  | { kind: "text" | "day"; value: string }
  | { kind: "number" | "money" | "time"; value: number }
  | { kind: "role"; value: { id: string; name: string } }
  | { kind: "permissions"; value: Permission[] }
  | { kind: "items"; value: ConflictItem[] };

/** One field changed differently on this computer and another. */
export interface Conflict {
  installationId: string;
  computerName: string;
  table: string;
  key: string;
  /** Empty for the whole record: deleted on one computer, changed on the other. */
  field: string;
  about: string;
  mine: ConflictValue;
  theirs: ConflictValue;
}

/** What `command` returns, read again whenever sharing changes; null until read, or while not `active`. */
function useLanShareData<T>(command: string, active: boolean) {
  const session = useSession();
  const usable = active && !!session && !session.locked && !session.billing;
  const userId = usable ? session.userId : null;
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);

  const reload = useCallback(() => {
    if (!userId) {
      setData(null);
      return;
    }
    invoke<T>(command).then(
      (value) => {
        setData(value);
        setError(null);
      },
      (e) => setError(toRustMessage(e)),
    );
  }, [command, userId]);

  useEffect(() => {
    reload();
    const unlisten = listen("lan-share", reload);
    return () => void unlisten.then((stop) => stop());
  }, [reload]);

  return { data, error };
}

export function useSharedComputers(active: boolean) {
  return useLanShareData<SharedComputer[]>("lan_share_computers", active);
}

export function useConflicts(active: boolean) {
  return useLanShareData<Conflict[]>("lan_conflicts", active);
}

/** How many conflicts wait for a choice; 0 until read. */
export function useConflictCount(): number {
  return useLanShareData<number>("lan_conflict_count", true).data ?? 0;
}

export function decideShare(installationId: string, accept: boolean): Promise<void> {
  return invoke("decide_lan_share", { installationId, accept });
}

export function chooseConflict({ installationId, table, key, field }: Conflict, keepMine: boolean): Promise<void> {
  return invoke("choose_lan_conflict", { installationId, table, key, field, keepMine });
}
