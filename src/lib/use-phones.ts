import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { can, useSession } from "@/auth/store";
import { toRustMessage, type RustMessage } from "@/i18n/message";
import { listPhones, onPhoneConnection, type Phone } from "@/lib/mobile";

interface Phones {
  /** null: not read yet, or the user may not use a phone. */
  phones: Phone[] | null;
  error: RustMessage | null;
}

const NONE: Phones = { phones: null, error: null };

/** The user's own phones, kept up to date while they connect and leave. */
export function usePhones(): Phones {
  const session = useSession();
  const userId = can(session, "mobile.use") && !session?.locked ? session?.userId : undefined;
  const [state, setState] = useState(NONE);
  useEffect(() => {
    if (!userId) return;
    let latest = 0;
    let unlisten: (() => void) | undefined;
    let gone = false;
    async function load() {
      const request = ++latest;
      const next = await listPhones().then(
        (phones) => ({ phones, error: null }),
        (e) => ({ phones: null, error: toRustMessage(e) }),
      );
      if (!gone && request === latest) setState(next);
    }
    void onPhoneConnection(() => void load()).then((stop) => {
      if (gone) return stop();
      unlisten = stop;
      void load();
    });
    return () => {
      gone = true;
      unlisten?.();
      setState(NONE);
    };
  }, [userId]);
  return state;
}

/** What to call a phone: its owner's name for it, or its model. */
export function usePhoneName(): (phone: Phone) => string {
  const { t } = useTranslation();
  return (phone) => phone.name || phone.model || t("mobile.phones.unnamed");
}
