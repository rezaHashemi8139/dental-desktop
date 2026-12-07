import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

/**
 * The kinds of treatment every treatment names (src-tauri/src/treatment_types.rs):
 * a list the server's administrators keep, pulled to this computer by sync, so it
 * works offline. Only active types are offered; an inactive one stays on the
 * treatments that have it.
 *
 * Each call throws a RustMessage (src/i18n/message.ts) on failure.
 */

export interface TreatmentType {
  id: string;
  name: string;
  active: boolean;
}

/** Active types first, then by name. */
export function listTreatmentTypes(): Promise<TreatmentType[]> {
  return invoke<TreatmentType[]>("list_treatment_types");
}

/** The types, read once; null while loading, none if they could not be read. */
export function useTreatmentTypes(): TreatmentType[] | null {
  const [types, setTypes] = useState<TreatmentType[] | null>(null);
  useEffect(() => {
    let current = true;
    listTreatmentTypes().then(
      (types) => current && setTypes(types),
      (e) => {
        console.warn("Could not list the treatment types:", e);
        if (current) setTypes([]);
      },
    );
    return () => {
      current = false;
    };
  }, []);
  return types;
}

const TYPE_REFUSALS: Partial<Record<string, "treatments.rejected.typeRequired" | "treatments.rejected.unknownType">> = {
  treatment_type_required: "treatments.rejected.typeRequired",
  unknown_treatment_type: "treatments.rejected.unknownType",
};

/** The message for why the server refused a treatment (Treatment.rejectedReason), when it was about its type. */
export function typeRefusal(reason: string) {
  return TYPE_REFUSALS[reason];
}
