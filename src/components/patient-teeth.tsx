import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { TriangleAlertIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { prepareTeeth } from "@/lib/mouth/tooth-model";
import { toothPictures } from "@/lib/mouth/tooth-pictures";
import { listPatientTeeth, savePatientTooth } from "@/lib/patient-teeth";
import { healthyTooth, toothNumber, WISDOM_TEETH, type ToothState } from "@/lib/tooth-state";
import { cn } from "@/lib/utils";
import { TabGuideButton } from "@/components/guide-button";
import { MouthStage, type ToothSelection } from "@/components/mouth-stage";
import { LoadingLine, usePatientData } from "@/components/patient-parts";
import { useToothSummary } from "@/components/tooth-details";
import { ToothInspector } from "@/components/tooth-inspector";
import { QUADRANT_KEYS } from "@/components/tooth-mark";
import { ToothRowChart } from "@/components/tooth-row-chart";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Card, CardAction, CardContent, CardHeader, CardTitle } from "@/components/ui/card";

/** Changes of a tooth this soon after each other, as from a slider or typing, are stored together. */
const SAVE_DELAY_MS = 300;

/**
 * The patient's teeth as stored on this computer, with the user's latest changes on top until they are stored too.
 * A change is stored shortly after the last one, when another tooth is changed, and on leaving the tab.
 */
function useTeeth(patientId: string) {
  const { data: records, error: readError, reload } = usePatientData(
    useCallback(() => listPatientTeeth(patientId), [patientId]),
  );
  const [drafts, setDrafts] = useState<ReadonlyMap<number, ToothState>>(new Map());
  const [saveError, setSaveError] = useState<RustMessage | null>(null);
  const waiting = useRef<{ tooth: ToothState; timer: number } | null>(null);

  const store = useCallback(async () => {
    if (!waiting.current) return;
    const { tooth, timer } = waiting.current;
    clearTimeout(timer);
    waiting.current = null;
    try {
      await savePatientTooth(patientId, tooth);
      setSaveError(null);
      await reload();
    } catch (e) {
      setSaveError(toRustMessage(e));
    }
    // Unless it was changed again meanwhile.
    setDrafts((current) => new Map([...current].filter(([, draft]) => draft !== tooth)));
  }, [patientId, reload]);

  useEffect(() => () => void store(), [store]);

  function change(tooth: ToothState) {
    if (waiting.current && waiting.current.tooth.number !== tooth.number) void store();
    clearTimeout(waiting.current?.timer);
    waiting.current = { tooth, timer: window.setTimeout(store, SAVE_DELAY_MS) };
    setDrafts((current) => new Map(current).set(tooth.number, tooth));
  }

  const mouth = useMemo(
    () => new Map<number, ToothState>([...(records ?? []).map((record) => [record.number, record] as const), ...drafts]),
    [records, drafts],
  );
  return { records, mouth, error: saveError ?? readError, change };
}

/** Gets the 3D model ready. Without 3D on this computer the teeth can still be read and changed in the chart. */
function useMouthModel() {
  const [model, setModel] = useState<{ pictures?: ReadonlyMap<number, string>; failed: boolean }>({ failed: false });
  useEffect(() => {
    let current = true;
    prepareTeeth()
      .then(() => current && setModel({ pictures: toothPictures(), failed: false }))
      .catch((e) => {
        console.warn("Could not show the teeth in 3D:", e);
        if (current) setModel({ failed: true });
      });
    return () => {
      current = false;
    };
  }, []);
  return model;
}

/**
 * The profile of a patient's mouth: the state of each tooth, seen on a 3D model and in a chart and changed beside
 * them (`readOnly` for a role that may only look). `wide`: there is room for the model and the details side by side.
 */
export function PatientTeeth({ patientId, wide, readOnly }: { patientId: string; wide: boolean; readOnly: boolean }) {
  const { t } = useTranslation();
  const { records, mouth, error, change } = useTeeth(patientId);
  const model = useMouthModel();
  const [selection, setSelection] = useState<ToothSelection | null>(null);
  const select = (number: number | null) => setSelection(number === null ? null : { number });

  return (
    <div className="flex flex-col gap-3">
      {error && (
        <Alert variant="destructive">
          <TriangleAlertIcon />
          <AlertDescription>{translateMessage(error)}</AlertDescription>
        </Alert>
      )}
      <div className={cn("grid items-start gap-3", wide && "grid-cols-[minmax(0,1fr)_21rem]")}>
        <Card size="sm">
          <CardHeader>
            <CardTitle>{t("patients.teeth.title")}</CardTitle>
            <CardAction>
              <TabGuideButton />
            </CardAction>
          </CardHeader>
          <CardContent>
            {model.failed ? (
              <Alert>
                <TriangleAlertIcon />
                <AlertTitle>{t("patients.teeth.unavailable.title")}</AlertTitle>
                <AlertDescription>{t("patients.teeth.unavailable.description")}</AlertDescription>
              </Alert>
            ) : records && model.pictures ? (
              <MouthStage mouth={mouth} selection={selection} onSelect={select} />
            ) : (
              <LoadingLine />
            )}
          </CardContent>
        </Card>
        <Card size="sm" data-guide={t("guide.teeth.details")} data-guide-title={t("patients.teeth.details")}>
          <CardContent>
            {selection ? (
              <ToothInspector
                key={selection.number}
                tooth={mouth.get(selection.number) ?? healthyTooth(selection.number)}
                syncState={records?.find((record) => record.number === selection.number)?.syncState}
                readOnly={readOnly}
                onChange={change}
                onClose={() => select(null)}
              />
            ) : (
              <NoSelection mouth={mouth} readOnly={readOnly} onSelect={select} />
            )}
          </CardContent>
        </Card>
      </div>
      <Card size="sm" data-guide={t("guide.teeth.chart")} data-guide-title={t("patients.teeth.chart")}>
        <CardContent>
          <ToothRowChart
            label={t("patients.teeth.chart")}
            mouth={mouth}
            pictures={model.pictures}
            selected={selection?.number ?? null}
            onSelect={select}
          />
        </CardContent>
      </Card>
    </div>
  );
}

/** Beside the model while no tooth is selected: how to choose one, and the wisdom teeth with their state. */
function NoSelection({
  mouth,
  readOnly,
  onSelect,
}: {
  mouth: ReadonlyMap<number, ToothState>;
  readOnly: boolean;
  onSelect: (number: number) => void;
}) {
  const { t } = useTranslation();
  const summary = useToothSummary();
  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-col gap-0.5">
        <h3 className="font-semibold">{t("patients.teeth.select.title")}</h3>
        <p className="text-muted-foreground">{t(readOnly ? "patients.teeth.select.readOnlyHint" : "patients.teeth.select.hint")}</p>
      </div>
      <div className="flex flex-col gap-1.5">
        <h4 className="font-medium">{t("patients.teeth.wisdomTeeth")}</h4>
        <div className="grid grid-cols-2 gap-1.5">
          {WISDOM_TEETH.map((tooth) => {
            const number = toothNumber(tooth);
            return (
              <Button
                key={number}
                variant="outline"
                className="h-auto flex-col items-start gap-0.5 py-1.5 text-start whitespace-normal"
                onClick={() => onSelect(number)}
              >
                {t(QUADRANT_KEYS[tooth.quadrant])}
                <span className="text-xs font-normal text-muted-foreground">{summary(mouth.get(number) ?? healthyTooth(number))}</span>
              </Button>
            );
          })}
        </div>
      </div>
    </div>
  );
}
