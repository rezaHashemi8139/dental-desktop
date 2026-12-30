import { useEffect, useEffectEvent, useRef } from "react";

/** How often to look whether the user is free, in milliseconds. */
const CHECK_INTERVAL = 1_000;
/** An open dialog, popover, guide or menu, or a page that says it holds unsaved entries. */
const BUSY_SELECTOR = '[role="dialog"], [role="alertdialog"], [role="menu"], [data-unsaved]';

type Field = HTMLInputElement | HTMLTextAreaElement;

/**
 * While `waiting`, calls `onQuiet` as soon as something may open by itself: nothing
 * else is open and no field on the page still holds what the user typed.
 */
export function useQuietMoment(waiting: boolean, onQuiet: () => void) {
  const typedFields = useRef<Field[]>([]);
  const quiet = useEffectEvent(onQuiet);

  // Followed all the time: a form may be half filled in before there is anything to wait for.
  useEffect(() => {
    const remember = ({ target }: Event) => {
      const others = typedFields.current.filter((field) => field.isConnected && field !== target);
      typedFields.current = [...others, target as Field];
    };
    document.addEventListener("input", remember, true);
    return () => document.removeEventListener("input", remember, true);
  }, []);

  useEffect(() => {
    if (!waiting) return;
    const timer = setInterval(() => {
      const typing = typedFields.current.some((field) => field.isConnected && field.value !== "");
      if (!typing && !document.querySelector(BUSY_SELECTOR)) quiet();
    }, CHECK_INTERVAL);
    return () => clearInterval(timer);
  }, [waiting]);
}
