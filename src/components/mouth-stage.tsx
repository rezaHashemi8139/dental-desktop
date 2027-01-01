import { useEffect, useEffectEvent, useLayoutEffect, useRef, useState } from "react";
import { save } from "@tauri-apps/plugin-dialog";
import { ImageDownIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { SOLID_GUM, useMouthDisplay } from "@/lib/mouth/mouth-display";
import { MAX_OPENING, MOUTH_VIEWS, MouthScene, type MouthView } from "@/lib/mouth/mouth-scene";
import type { Mouth } from "@/lib/mouth/tooth-sizes";
import { saveTeethPicture, TEETH_PICTURE_EXTENSION, teethPictureFileName } from "@/lib/patient-teeth";
import { isUpper } from "@/lib/teeth";
import { eruptionOf, isWisdomTooth, toothNumber, toothOfNumber, WISDOM_TEETH } from "@/lib/tooth-state";
import { useMeasureFormats } from "@/components/tooth-details";
import { QUADRANT_KEYS, useToothName } from "@/components/tooth-mark";
import { RangeField } from "@/components/range-field";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Label } from "@/components/ui/label";
import { Switch } from "@/components/ui/switch";

/** The gum over a wisdom tooth that has not come out, or over nerves, becomes this clear, so that they can be seen. */
const CLEAR_GUM = 30;
const CLEAR_ENOUGH_GUM = 40;

/** The tooth chosen, as a new object for each choice: choosing the same one again brings it back into view. */
export interface ToothSelection {
  number: number;
}

/**
 * The 3D model of the patient's mouth with everything that changes how it is seen. Nothing of that is stored for the
 * patient; the gum, the opening and the soft tissue are the user's own settings.
 * Render it once `prepareTeeth` has finished and the teeth are read.
 */
export function MouthStage({
  mouth,
  selection,
  onSelect,
}: {
  mouth: Mouth;
  selection: ToothSelection | null;
  onSelect: (number: number | null) => void;
}) {
  const { t } = useTranslation();
  const toothName = useToothName();
  const { degrees, percent } = useMeasureFormats();
  const container = useRef<HTMLDivElement>(null);
  const label = useRef<HTMLSpanElement>(null);
  const [scene, setScene] = useState<MouthScene | null>(null);
  /** The ready-made view on screen; null once a tooth was brought close. */
  const [view, setView] = useState<MouthView | null>("front");
  const [{ gum: chosenGum, opening, softTissue }, changeDisplay] = useMouthDisplay();
  /** Whether the gum is clear for the selected tooth; over once the user moves the slider. */
  const [clearsGum, setClearsGum] = useState(false);
  const gum = clearsGum && chosenGum > CLEAR_ENOUGH_GUM ? CLEAR_GUM : chosenGum;
  const [hovered, setHovered] = useState<number | null>(null);
  const selected = selection?.number ?? null;
  const labelled = hovered ?? selected;

  function placeLabel() {
    const element = label.current;
    if (!element || !scene) return;
    const position = labelled === null ? null : scene.labelPosition(labelled);
    element.hidden = position === null;
    if (position) element.style.translate = `calc(${position.x}px - 50%) calc(${position.y}px - 100%)`;
  }

  const onSceneSelect = useEffectEvent(onSelect);
  const onSceneFrame = useEffectEvent(placeLabel);
  const firstTeeth = useEffectEvent((next: MouthScene) => next.setTeeth(mouth, selected, true));

  useEffect(() => {
    const next = new MouthScene(container.current!, {
      onSelect: (number) => onSceneSelect(number),
      onHover: setHovered,
      onFrame: () => onSceneFrame(),
    });
    firstTeeth(next);
    setScene(next);
    return () => next.dispose();
  }, []);

  useEffect(() => scene?.setTeeth(mouth, selected), [scene, mouth, selected]);
  useEffect(() => scene?.setGumOpacity(gum / SOLID_GUM), [scene, gum]);
  useEffect(() => scene?.setOpening(opening), [scene, opening]);
  useEffect(() => scene?.setSoftTissue(softTissue), [scene, softTissue]);
  useLayoutEffect(placeLabel);

  useEffect(() => {
    if (!scene || !selection) return;
    scene.focus(selection.number);
    setView(null);
  }, [scene, selection]);

  const selectedTooth = selected === null ? undefined : mouth.get(selected);
  const isBuried = selectedTooth !== undefined && isWisdomTooth(selectedTooth.number) && eruptionOf(selectedTooth) !== "full";
  const isUnderGum = isBuried || (selectedTooth?.status === "present" && selectedTooth.rootCanal);
  useEffect(() => setClearsGum(isUnderGum), [isUnderGum, selected]);

  function chooseGum(next: number) {
    setClearsGum(false);
    changeDisplay({ gum: next });
  }

  function show(next: MouthView) {
    scene?.show(next);
    setView(next);
    // A view of one jaw hides the other one, and the tooth selected in it.
    if (selected !== null && !scene?.isJawVisible(isUpper(toothOfNumber(selected).quadrant) ? "upper" : "lower")) onSelect(null);
  }

  return (
    <div className="flex flex-col gap-3">
      <div className="flex flex-wrap items-center gap-1.5" data-guide={t("guide.teeth.views")} data-guide-title={t("patients.teeth.views.label")}>
        <div role="group" aria-label={t("patients.teeth.views.label")} className="flex flex-wrap gap-1.5">
          {MOUTH_VIEWS.map((name) => (
            <Button
              key={name}
              size="sm"
              variant={view === name ? "default" : "outline"}
              aria-pressed={view === name}
              onClick={() => show(name)}
            >
              {t(`patients.teeth.views.${name}`)}
            </Button>
          ))}
        </div>
        <div role="group" aria-label={t("patients.teeth.wisdomTeeth")} className="flex flex-wrap items-center gap-1.5">
          <span aria-hidden className="text-xs text-muted-foreground">
            {t("patients.teeth.wisdomTeeth")}
          </span>
          {WISDOM_TEETH.map((tooth) => {
            const number = toothNumber(tooth);
            return (
              <Button
                key={number}
                size="sm"
                variant={number === selected ? "default" : "outline"}
                aria-pressed={number === selected}
                onClick={() => onSelect(number)}
              >
                {t(QUADRANT_KEYS[tooth.quadrant])}
              </Button>
            );
          })}
        </div>
        {scene && <SavePictureButton takePicture={() => scene.picture()} />}
      </div>
      {/* Left and right are the viewer's here, whatever the language's direction. */}
      <div
        ref={container}
        dir="ltr"
        role="img"
        aria-label={t("patients.teeth.model")}
        data-guide={t("guide.teeth.model")}
        className="relative h-[30rem] max-h-[70svh] overflow-hidden rounded-lg bg-[#e3f3f3] ring-1 ring-foreground/10 dark:bg-[#16262b]"
      >
        <span
          ref={label}
          hidden
          dir="auto"
          className="pointer-events-none absolute top-0 left-0 rounded-md bg-popover px-2 py-0.5 text-xs font-medium whitespace-nowrap text-popover-foreground shadow-sm ring-1 ring-foreground/10"
        >
          {labelled !== null && toothName(toothOfNumber(labelled))}
        </span>
      </div>
      <div
        className="grid items-center gap-x-8 gap-y-3 rounded-lg bg-muted/50 px-4 py-3 ring-1 ring-foreground/10 sm:grid-cols-3"
        data-guide={t("guide.teeth.display")}
        data-guide-title={t("patients.teeth.display.label")}
      >
        <RangeField
          label={t("patients.teeth.display.gum")}
          value={gum}
          valueText={percent(gum / SOLID_GUM)}
          min={0}
          max={SOLID_GUM}
          onChange={chooseGum}
        />
        <RangeField
          label={t("patients.teeth.display.opening")}
          value={opening}
          valueText={degrees(opening)}
          min={0}
          max={MAX_OPENING}
          onChange={(next) => changeDisplay({ opening: next })}
        />
        <div className="flex items-center justify-between gap-2">
          <Label htmlFor="teeth-soft-tissue">{t("patients.teeth.display.softTissue")}</Label>
          <Switch id="teeth-soft-tissue" checked={softTissue} onCheckedChange={(checked) => changeDisplay({ softTissue: checked })} />
        </div>
      </div>
    </div>
  );
}

/** Saves what is on the screen as a picture file, where the user chooses. */
function SavePictureButton({ takePicture }: { takePicture: () => string }) {
  const { t } = useTranslation();
  const [error, setError] = useState<RustMessage | null>(null);
  const [saved, setSaved] = useState(false);

  async function savePicture() {
    setError(null);
    setSaved(false);
    // Taken now: the model may move while the dialog is open.
    const picture = takePicture();
    try {
      const path = await save({
        title: t("patients.teeth.picture.save"),
        defaultPath: teethPictureFileName(),
        filters: [{ name: t("patients.teeth.picture.fileType"), extensions: [TEETH_PICTURE_EXTENSION] }],
      });
      if (!path) return; // Cancelled.
      await saveTeethPicture(path, picture);
      setSaved(true);
    } catch (e) {
      setError(toRustMessage(e));
    }
  }

  return (
    <>
      <Button size="sm" variant="outline" className="ms-auto" onClick={savePicture}>
        <ImageDownIcon data-icon="inline-start" />
        {t("patients.teeth.picture.save")}
      </Button>
      {saved && (
        <span role="status" className="text-xs text-muted-foreground">
          {t("patients.teeth.picture.saved")}
        </span>
      )}
      {error && (
        <Alert variant="destructive" className="basis-full">
          <AlertDescription>{translateMessage(error)}</AlertDescription>
        </Alert>
      )}
    </>
  );
}
