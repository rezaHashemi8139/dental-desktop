import { useCallback, useEffect, useReducer, useRef } from "react";
import { toRustMessage, type RustMessage } from "@/i18n/message";
import { assistantAccess, onAssistantEvents, setAssistantEnabled, setVoiceEnabled } from "@/lib/assistant";
import {
  INITIAL_ACCESS,
  isRefusal,
  needsReading,
  nextAccess,
  refusedBySwitch,
  type AccessState,
  type AssistantAccess,
  type Disclosure,
} from "@/lib/assistant-access";

/** How long after an unanswered read the server is asked again, while the page is open. */
const READ_AGAIN_MS = 15_000;

/** The server answered an acceptance without turning it on or saying why. */
const NOT_CONFIRMED: RustMessage = { key: "auth.errors.serverUnreachable" };

export interface AssistantAccessControl {
  state: AccessState;
  /** Reads the state and, for the owner, the text; throws a RustMessage without changing the state. */
  load: () => Promise<AssistantAccess>;
  /** Turns it on with the text the owner read; throws a RustMessage. */
  accept: (disclosure: Disclosure) => Promise<void>;
  turnOff: () => Promise<void>;
  /** The switch for voice, with the text the owner has before him; throws a RustMessage. */
  setVoice: (enabled: boolean, disclosure: Disclosure) => Promise<void>;
}

/**
 * Follows whether the assistant is on for the clinic while the page is open: read when it opens,
 * after a reconnect, after each switch, when a request is refused because of the switch, and every
 * 15 seconds while the state is unknown (AC-131, AC-138).
 */
export function useAssistantAccess(language: string, offline: boolean): AssistantAccessControl {
  const [state, dispatch] = useReducer(nextAccess, INITIAL_ACCESS);
  // Only the latest call's answer counts, so a slow read never replaces a newer switch.
  const latest = useRef(0);
  const reading = useRef(false);
  const switching = useRef(false);

  const load = useCallback(async () => {
    const call = ++latest.current;
    const access = await assistantAccess(language);
    if (call === latest.current) dispatch({ type: "read", access });
    return access;
  }, [language]);

  const read = useCallback(async () => {
    if (switching.current) return;
    reading.current = true;
    const call = latest.current + 1;
    try {
      await load();
    } catch {
      if (call === latest.current) dispatch({ type: "readFailed" });
    } finally {
      reading.current = false;
    }
  }, [load]);
  // The effects below read again on their own occasions, not when the language changes.
  const readRef = useRef(read);
  useEffect(() => {
    readRef.current = read;
  }, [read]);

  useEffect(() => {
    if (offline) {
      // An answer still on its way is from before the loss.
      latest.current++;
      dispatch({ type: "connectionLost" });
    } else void readRef.current();
  }, [offline]);

  const again = !offline && needsReading(state);
  useEffect(() => {
    if (!again) return;
    const timer = setInterval(() => {
      if (!reading.current) void readRef.current();
    }, READ_AGAIN_MS);
    return () => clearInterval(timer);
  }, [again]);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let gone = false;
    onAssistantEvents((_, event) => {
      if (event.kind === "sent") dispatch({ type: "messageSent" });
      if (event.kind === "notice" && refusedBySwitch(event.key)) void readRef.current();
    }).then((stop) => {
      if (gone) stop();
      else unlisten = stop;
    });
    return () => {
      gone = true;
      unlisten?.();
    };
  }, []);

  /** Runs a switch, then reads the state it led to; no read before it counts any more. */
  const change = useCallback(async (work: () => Promise<void>) => {
    switching.current = true;
    latest.current++;
    try {
      await work();
    } finally {
      switching.current = false;
      void readRef.current();
    }
  }, []);

  const accept = useCallback(
    (disclosure: Disclosure) =>
      change(async () => {
        try {
          const on = await setAssistantEnabled(true, { version: disclosure.version, language: disclosure.language });
          if (!on) throw NOT_CONFIRMED;
        } catch (e) {
          if (!isRefusal(toRustMessage(e).key)) dispatch({ type: "acceptanceUnanswered" });
          throw e;
        }
        dispatch({ type: "turnedOn", disclosure });
      }),
    [change],
  );

  const turnOff = useCallback(
    () =>
      change(async () => {
        dispatch({ type: "turningOff" });
        // Whatever went wrong, it may still be on, and the page says so.
        const on = await setAssistantEnabled(false, null).catch(() => true);
        dispatch({ type: on ? "turningOffFailed" : "turnedOff" });
      }),
    [change],
  );

  const setVoice = useCallback(
    (enabled: boolean, { version, language }: Disclosure) =>
      change(async () => {
        if ((await setVoiceEnabled(enabled, { version, language })) !== enabled) throw NOT_CONFIRMED;
      }),
    [change],
  );

  return { state, load, accept, turnOff, setVoice };
}
