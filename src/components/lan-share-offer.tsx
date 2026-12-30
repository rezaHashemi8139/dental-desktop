import { useState } from "react";
import { useTranslation } from "react-i18next";
import { can, useSession } from "@/auth/store";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { decideShare, useSharedComputers } from "@/lib/lan-share";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";

/**
 * Asks once about each computer of the clinic found on the network whether to keep
 * the databases the same. Closed without an answer, it asks again at the next login;
 * the answer can be changed on the Database page.
 */
export function LanShareOffer() {
  const { t } = useTranslation();
  const session = useSession();
  const { data: computers } = useSharedComputers(can(session, "database.share"));
  const [postponed, setPostponed] = useState<string[]>([]);
  const [working, setWorking] = useState(false);
  const [error, setError] = useState<RustMessage | null>(null);
  const visit = (id: string) => `${session?.userId}/${id}`;
  const computer = computers?.find(
    ({ installationId, state }) => state === "undecided" && !postponed.includes(visit(installationId)),
  );
  if (!computer) return null;

  async function decide(accept: boolean) {
    if (!computer) return;
    setWorking(true);
    setError(null);
    try {
      await decideShare(computer.installationId, accept);
    } catch (e) {
      setError(toRustMessage(e));
    } finally {
      setWorking(false);
    }
  }

  return (
    <Dialog open onOpenChange={(open) => !open && !working && setPostponed([...postponed, visit(computer.installationId)])}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{t("lanShare.offer.title")}</DialogTitle>
          <DialogDescription>
            {t("lanShare.offer.description", { computer: computer.computerName, name: computer.fullName })}
          </DialogDescription>
        </DialogHeader>
        <p className="text-sm text-muted-foreground">{t("lanShare.explanation")}</p>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}
        <DialogFooter>
          <Button variant="outline" disabled={working} onClick={() => decide(false)}>
            {t("lanShare.offer.decline")}
          </Button>
          <Button disabled={working} onClick={() => decide(true)}>
            {t("lanShare.offer.accept")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
