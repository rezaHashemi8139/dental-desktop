import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { toRustMessage, type RustMessage } from "@/i18n/message";

/**
 * Whether the owner has agreed to show the clinic on the public website
 * (src-tauri/src/website_listing.rs), read from the server while `active`; null until read.
 */
export function useWebsiteListing(active: boolean) {
  const [listed, setListed] = useState<boolean | null>(null);
  const [error, setError] = useState<RustMessage | null>(null);
  const [reads, setReads] = useState(0);

  useEffect(() => {
    if (!active) return;
    let current = true;
    invoke<boolean>("website_listed").then(
      (value) => {
        if (!current) return;
        setListed(value);
        setError(null);
      },
      (e) => current && setError(toRustMessage(e)),
    );
    return () => {
      current = false;
    };
  }, [active, reads]);

  /** Throws a RustMessage on failure. */
  async function change(next: boolean) {
    try {
      await invoke("set_website_listed", { listed: next });
      setListed(next);
    } catch (e) {
      // Only the answer may have been lost: the server says what is in force.
      setListed(null);
      setReads((count) => count + 1);
      throw e;
    }
  }

  return { listed, error, change };
}
