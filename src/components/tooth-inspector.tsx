import { useState, type ReactNode } from "react";
import { RotateCcwIcon, XIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { SyncState } from "@/lib/patients";
import {
  depthInMillimetres,
  ERUPTIONS,
  eruptionOf,
  findingsOf,
  healthyTooth,
  isGone,
  isRecorded,
  isWisdomTooth,
  MAX_BUCCAL_TILT,
  MAX_MESIAL_TILT,
  MAX_TOOTH_DEPTH,
  MAX_TOOTH_NOTES,
  TOOTH_FINDINGS,
  toothOfNumber,
  WISDOM_ANGLES,
  withEruption,
  withoutFindings,
  withStatus,
  type ToothState,
} from "@/lib/tooth-state";
import { cn } from "@/lib/utils";
import { RangeField } from "@/components/range-field";
import { SyncBadge } from "@/components/sync-badge";
import { TextareaField } from "@/components/textarea-field";
import { TOOTH_MARK_CLASSES, useMeasureFormats } from "@/components/tooth-details";
import { useToothName } from "@/components/tooth-mark";
import { Button } from "@/components/ui/button";

const WISDOM_ANGLE_NAMES = Object.keys(WISDOM_ANGLES) as (keyof typeof WISDOM_ANGLES)[];
/** Half a millimetre, in the unit the depth is kept in. */
const DEPTH_STEP = 5;

/** What is recorded about the selected tooth, and the ways to change it. Give it the tooth's number as `key`. */
export function ToothInspector({
  tooth,
  syncState,
  readOnly,
  onChange,
  onClose,
}: {
  tooth: ToothState;
  /** Undefined for a tooth with nothing stored. */
  syncState?: SyncState;
  readOnly: boolean;
  onChange: (tooth: ToothState) => void;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const toothName = useToothName();
  const { degrees, millimetres } = useMeasureFormats();
  // As typed: what is stored has no spaces at its ends.
  const [notes, setNotes] = useState(tooth.notes);
  const place = toothOfNumber(tooth.number);
  const isWisdom = isWisdomTooth(tooth.number);
  const change = (values: Partial<ToothState>) => onChange({ ...tooth, ...values });

  function reset() {
    setNotes("");
    onChange(healthyTooth(tooth.number));
  }

  return (
    <div className="flex flex-col gap-4">
      <div className="flex items-start gap-2">
        <div className="flex min-w-0 flex-1 flex-col gap-0.5">
          <h3 className="flex flex-wrap items-center gap-2 font-semibold">
            {toothName(place)}
            {syncState && <SyncBadge state={syncState} />}
          </h3>
          <p className="text-muted-foreground">{t(`patients.teeth.kinds.${place.position as 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8}`)}</p>
        </div>
        <Button variant="ghost" size="icon-sm" aria-label={t("patients.teeth.close")} title={t("patients.teeth.close")} onClick={onClose}>
          <XIcon />
        </Button>
      </div>
      {/* A role that may only look still has to read it well. */}
      <fieldset disabled={readOnly} className="flex min-w-0 flex-col gap-4 disabled:[&_:disabled]:opacity-80!">
        <Choices label={t(isWisdom ? "patients.teeth.eruption.label" : "patients.teeth.status.label")}>
          {isWisdom ? (
            ERUPTIONS.map((eruption) => (
              <Choice
                key={eruption}
                pressed={tooth.status === "present" && eruptionOf(tooth) === eruption}
                onClick={() => onChange(withEruption(tooth, eruption))}
              >
                {t(`patients.teeth.eruption.${eruption}`)}
              </Choice>
            ))
          ) : (
            <Choice
              pressed={tooth.status === "present" && findingsOf(tooth).length === 0}
              onClick={() => onChange(withoutFindings(tooth))}
            >
              {t("patients.teeth.status.healthy")}
            </Choice>
          )}
          {(isWisdom ? (["missing", "absent"] as const) : (["implant", "missing", "absent"] as const)).map((status) => (
            <Choice
              key={status}
              mark={TOOTH_MARK_CLASSES[status]}
              pressed={tooth.status === status}
              onClick={() => onChange(withStatus(tooth, status))}
            >
              {t(`patients.teeth.status.${status}`)}
            </Choice>
          ))}
        </Choices>
        {tooth.status === "present" && (
          <Choices label={t("patients.teeth.findings.label")}>
            {TOOTH_FINDINGS.map((finding) => (
              <Choice
                key={finding}
                mark={TOOTH_MARK_CLASSES[finding]}
                pressed={tooth[finding]}
                onClick={() => change({ [finding]: !tooth[finding] })}
              >
                {t(`patients.teeth.findings.${finding}`)}
              </Choice>
            ))}
          </Choices>
        )}
        {!isGone(tooth) && (
          <div className="flex flex-col gap-3">
            {isWisdom && (
              <Choices label={t("patients.teeth.angles.label")}>
                {WISDOM_ANGLE_NAMES.map((angle) => (
                  <Choice
                    key={angle}
                    pressed={tooth.mesialTilt === WISDOM_ANGLES[angle]}
                    onClick={() => change({ mesialTilt: WISDOM_ANGLES[angle] })}
                  >
                    {t(`patients.teeth.angles.${angle}`)}
                  </Choice>
                ))}
              </Choices>
            )}
            <RangeField
              label={t("patients.teeth.position.mesialTilt")}
              value={tooth.mesialTilt}
              valueText={degrees(tooth.mesialTilt)}
              min={-MAX_MESIAL_TILT}
              max={MAX_MESIAL_TILT}
              onChange={(mesialTilt) => change({ mesialTilt })}
            />
            <RangeField
              label={t("patients.teeth.position.buccalTilt")}
              value={tooth.buccalTilt}
              valueText={degrees(tooth.buccalTilt)}
              min={-MAX_BUCCAL_TILT}
              max={MAX_BUCCAL_TILT}
              onChange={(buccalTilt) => change({ buccalTilt })}
            />
            <RangeField
              label={t("patients.teeth.position.depth")}
              value={tooth.depth}
              valueText={millimetres(depthInMillimetres(tooth))}
              min={0}
              max={MAX_TOOTH_DEPTH}
              step={DEPTH_STEP}
              onChange={(depth) => change({ depth })}
            />
          </div>
        )}
        <TextareaField
          id="tooth-notes"
          label={t("patients.teeth.notes")}
          placeholder={readOnly ? undefined : t("patients.teeth.notesHint")}
          maxLength={MAX_TOOTH_NOTES}
          rows={3}
          value={notes}
          onChange={(event) => {
            setNotes(event.target.value);
            change({ notes: event.target.value });
          }}
        />
        {!readOnly && (
          <Button variant="destructive" className="self-start" disabled={!isRecorded(tooth)} onClick={reset}>
            <RotateCcwIcon data-icon="inline-start" />
            {t("patients.teeth.reset")}
          </Button>
        )}
      </fieldset>
    </div>
  );
}

function Choices({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div role="group" aria-label={label} className="flex flex-col gap-1.5">
      <span aria-hidden className="text-sm font-medium">
        {label}
      </span>
      <div className="flex flex-wrap gap-1.5">{children}</div>
    </div>
  );
}

/** A button that is on or off. `mark`: the class of the dot in the colour of what it records. */
function Choice({
  pressed,
  mark,
  onClick,
  children,
}: {
  pressed: boolean;
  mark?: string;
  onClick: () => void;
  children: ReactNode;
}) {
  return (
    <Button type="button" size="sm" variant={pressed ? "default" : "outline"} aria-pressed={pressed} onClick={onClick}>
      {mark && <span aria-hidden className={cn("size-2 rounded-full ring-1 ring-background", mark)} />}
      {children}
    </Button>
  );
}
