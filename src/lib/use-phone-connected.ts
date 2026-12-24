import { useEffect, useState } from "react";
import { onPhoneConnection, phoneConnected } from "@/lib/mobile";

/** Whether a phone is in the user's account, also while it is locked or away (mobile FR-31). */
export function usePhoneConnected(): boolean {
  const [connected, setConnected] = useState(false);
  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let gone = false;
    void onPhoneConnection(setConnected).then((stop) => {
      if (gone) return stop();
      unlisten = stop;
      phoneConnected().then((now) => !gone && setConnected(now), () => {});
    });
    return () => {
      gone = true;
      unlisten?.();
    };
  }, []);
  return connected;
}
