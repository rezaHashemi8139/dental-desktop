import { invoke } from "@tauri-apps/api/core";
import { appointmentsChanged } from "@/lib/appointments";

/**
 * Closing a patient's visit in one save (src-tauri/src/closeout.rs): new treatments with their fees,
 * the payment taken now, the next appointment, and the visit's appointment marked done, all or nothing.
 * Each call throws a RustMessage (src/i18n/message.ts) on failure; a refusal names its `section`
 * (and `row` for a treatment) and, when a permission is missing, the `permission`.
 */

export interface CloseoutTreatmentInput {
  performedBy: string | null;
  performedAt: number;
  treatmentTypeId: string;
  tooth: string;
  procedure: string;
  notes: string;
  /** Stored amounts; null with "no charge" or for a role that does not record fees. */
  fee: { amount: number; discount: number } | null;
  noCharge: boolean;
}

export interface CloseoutPaymentInput {
  amount: number;
  method: string;
  paidAt: number;
  reference: string;
  notes: string;
  /** The user confirmed that an amount above the debt is an advance payment. */
  advance: boolean;
}

export interface CloseoutAppointmentInput {
  doctorId: string | null;
  scheduledAt: number;
}

/** What the page saves; the patient and the visit's appointment come from the token. */
export interface CloseoutInput {
  token: string;
  treatments: CloseoutTreatmentInput[];
  payment: CloseoutPaymentInput | null;
  nextAppointment: CloseoutAppointmentInput | null;
  markAppointmentDone: boolean;
}

export interface CloseoutResult {
  treatmentIds: string[];
  paymentId: string | null;
  appointmentId: string | null;
  markedDone: boolean;
  /** The token had been used: nothing was written this time. */
  alreadySaved: boolean;
  /** Only for a role that may see finances. */
  debtAfter: number | null;
}

/** Opens the page for `patientId`, from their appointment `visitAppointmentId` if given: the token its save needs. */
export function beginCloseout(patientId: string, visitAppointmentId: string | null): Promise<string> {
  return invoke<string>("begin_closeout", { patientId, visitAppointmentId });
}

export async function saveCloseout(closeout: CloseoutInput): Promise<CloseoutResult> {
  const saved = await invoke<CloseoutResult>("save_closeout", { closeout });
  appointmentsChanged();
  return saved;
}
