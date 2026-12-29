import { useState } from "react";
import { useRouter } from "@tanstack/react-router";
import { CloudOffIcon, FlaskConicalIcon, LoaderCircleIcon, ShieldCheckIcon, SmartphoneIcon, Trash2Icon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { enterDemo } from "@/auth/demo";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { DemoAccount } from "@/components/demo-account";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog";

const FACTS = [
  { id: "noServer", icon: CloudOffIcon },
  { id: "ownData", icon: ShieldCheckIcon },
  { id: "gone", icon: Trash2Icon },
  { id: "phone", icon: SmartphoneIcon },
] as const;

/** Header button on the login screens: says what demo mode is, gives its account and starts it. */
export function DemoDialog() {
  const { t } = useTranslation();
  const router = useRouter();
  const [open, setOpen] = useState(false);
  const [starting, setStarting] = useState(false);
  const [error, setError] = useState<RustMessage | null>(null);

  async function start() {
    setStarting(true);
    setError(null);
    try {
      await enterDemo();
      // The login screen of the demo, whatever the real one offered.
      await router.navigate({ to: "/login" });
      await router.invalidate();
    } catch (e) {
      setError(toRustMessage(e));
    } finally {
      setStarting(false);
    }
  }

  return (
    <Dialog open={open} onOpenChange={(next) => !starting && setOpen(next)}>
      <DialogTrigger asChild>
        <Button variant="outline" size="sm">
          <FlaskConicalIcon data-icon="inline-start" />
          {t("demo.button")}
        </Button>
      </DialogTrigger>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{t("demo.title")}</DialogTitle>
          <DialogDescription className="leading-relaxed">{t("demo.description")}</DialogDescription>
        </DialogHeader>
        <DemoAccount />
        <ul className="flex flex-col gap-2 text-sm text-muted-foreground">
          {FACTS.map(({ id, icon: Icon }) => (
            <li key={id} className="flex gap-2">
              <Icon className="mt-0.5 size-4 shrink-0" />
              {t(`demo.facts.${id}`)}
            </li>
          ))}
        </ul>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}
        <DialogFooter>
          <Button onClick={start} disabled={starting}>
            {starting && <LoaderCircleIcon className="animate-spin" />}
            {t(starting ? "demo.starting" : "demo.start")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
