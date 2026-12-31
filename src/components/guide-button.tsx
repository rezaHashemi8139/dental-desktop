import { useEffect, type ComponentProps, type MouseEvent } from "react";
import { useRouter } from "@tanstack/react-router";
import { CircleQuestionMarkIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { takeDemoGuide } from "@/auth/demo";
import { useGuide } from "@/lib/use-guide";
import { Button } from "@/components/ui/button";
import type { DialogContent } from "@/components/ui/dialog";

const START_PAGE = "/home";
/** Marks the way to the start page that begins the guide. */
const START_HASH = "guide";

/** The sections first, then the header. */
const GUIDED_ELEMENTS = ["aside [data-guide]", "header [data-guide]"];

/**
 * Header button that walks the user through the app, opening the page of each section. It covers what is on the
 * screen (src/lib/use-guide.ts), so only what the user's role shows them. A demo starts with it.
 */
export function GuideButton() {
  const router = useRouter();
  const startGuide = useGuide();

  async function start() {
    await router.navigate({ to: START_PAGE, hash: START_HASH });
    // The user stayed on a page with unsaved work: this then ends with their next, unrelated navigation.
    if (router.state.location.hash !== START_HASH) return;

    const elements = GUIDED_ELEMENTS.flatMap((selector) => [...document.querySelectorAll<HTMLElement>(selector)]);
    startGuide(elements, {
      onHighlightStarted: (element) => {
        const page = element?.getAttribute("href");
        if (page) router.history.push(page);
      },
      onDestroyed: (_element, _step, { reason }) => {
        if (reason === "done") void router.navigate({ to: START_PAGE });
      },
    });
  }

  useEffect(() => {
    if (takeDemoGuide()) void start();
  }, []);

  return <GuideIconButton variant="outline" onClick={() => void start()} />;
}

/** Starts a guide through the parts of what the button is in: the closest element that matches `selector`. */
function useGuideWithin(selector: string) {
  const startGuide = useGuide();
  return ({ currentTarget }: MouseEvent<HTMLButtonElement>) =>
    startGuide([...(currentTarget.closest(selector)?.querySelectorAll<HTMLElement>("[data-guide]") ?? [])]);
}

/** Beside a dialog's close button: explains the parts of that dialog. The dialog needs `GUIDED_DIALOG_PROPS`. */
export function DialogGuideButton() {
  return <GuideIconButton variant="ghost" className="absolute end-10 top-2" onClick={useGuideWithin("[role=dialog]")} />;
}

/** Explains the parts of the tab it is in. */
export function TabGuideButton() {
  return <GuideIconButton variant="ghost" onClick={useGuideWithin("[role=tabpanel]")} />;
}

/** Using the guide, which is outside the dialog, does not close the dialog; Escape ends the guide first. */
export const GUIDED_DIALOG_PROPS: Pick<ComponentProps<typeof DialogContent>, "onInteractOutside" | "onEscapeKeyDown"> = {
  onInteractOutside: (event) => {
    if ((event.target as Element).closest(".driver-popover, .driver-overlay")) event.preventDefault();
  },
  onEscapeKeyDown: (event) => {
    const closeGuide = document.querySelector<HTMLElement>(".driver-popover-close-btn");
    if (!closeGuide) return;
    event.preventDefault();
    closeGuide.click();
  },
};

function GuideIconButton(props: Pick<ComponentProps<typeof Button>, "variant" | "className" | "onClick">) {
  const { t } = useTranslation();
  return (
    <Button size="icon-sm" aria-label={t("guide.label")} title={t("guide.label")} {...props}>
      <CircleQuestionMarkIcon />
    </Button>
  );
}
