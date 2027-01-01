import { useEffect, useRef } from "react";
import { driver, type Config, type Driver, type DriveStep, type PopoverDOM } from "driver.js";
import { useTranslation } from "react-i18next";
import { buttonVariants } from "@/components/ui/button";

/** driver.js inserts its texts as HTML. */
function escapeHtml(text: string): string {
  return new Option(text).innerHTML;
}

/** The elements on the screen, each explanation once: of the rows of a list, the first one is explained. */
function guidedElements(elements: HTMLElement[]): HTMLElement[] {
  const shown = new Map<string | undefined, HTMLElement>();
  for (const element of elements) {
    if (element.checkVisibility() && !shown.has(element.dataset.guide)) shown.set(element.dataset.guide, element);
  }
  return [...shown.values()];
}

/** Gives driver.js's own buttons the look of the app's. */
function styleButtons({ previousButton, nextButton, closeButton }: PopoverDOM) {
  previousButton.classList.add(...buttonVariants({ variant: "outline", size: "sm" }).split(" "), "text-foreground");
  nextButton.classList.add(...buttonVariants({ size: "sm" }).split(" "));
  closeButton.classList.add("text-muted-foreground", "hover:text-foreground", "rtl:right-auto", "rtl:left-0");
}

/**
 * Starts a guide that points at each of the given elements in turn. An element carries its explanation in
 * `data-guide`; the title is its `data-guide-title`, else its label. The guide ends with the component using it.
 */
export function useGuide() {
  const { t, i18n } = useTranslation();
  const guide = useRef<Driver>(null);

  useEffect(() => () => guide.current?.destroy(), []);

  return (candidates: HTMLElement[], hooks?: Pick<Config, "onHighlightStarted" | "onDestroyed">) => {
    // A dialog keeps the focus on the button that started the guide, so Enter presses it again.
    if (guide.current?.isActive()) return guide.current.moveNext();

    const elements = guidedElements(candidates);
    if (elements.length === 0) return;

    const besideSidebar = i18n.dir() === "rtl" ? "left" : "right";
    const steps = elements.map(
      (element, index): DriveStep => ({
        element,
        popover: {
          title: escapeHtml(element.dataset.guideTitle ?? element.ariaLabel ?? element.textContent ?? ""),
          description: escapeHtml(element.dataset.guide ?? ""),
          side: element.closest("[data-sidebar]") ? besideSidebar : "bottom",
          progressText: t("intro.progress", { step: index + 1, total: elements.length }),
        },
      }),
    );

    guide.current = driver({
      ...hooks,
      steps,
      animate: !window.matchMedia("(prefers-reduced-motion: reduce)").matches,
      duration: 200,
      overlayOpacity: 0.5,
      stagePadding: 4,
      stageRadius: 8,
      disableActiveInteraction: true,
      showProgress: true,
      prevBtnText: t("intro.previous"),
      nextBtnText: t("intro.next"),
      doneBtnText: t("guide.done"),
      closeBtnLabel: t("intro.skip"),
      popoverClass:
        "rounded-lg border border-border bg-popover font-sans text-popover-foreground shadow-lg [&_.driver-popover-arrow]:hidden",
      onPopoverRender: styleButtons,
    });
    guide.current.drive();
  };
}
