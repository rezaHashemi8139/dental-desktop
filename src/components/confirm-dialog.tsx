import { useState, type ReactNode } from "react";
import { LoaderCircleIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { toRustMessage, translateMessage, type RustMessage } from "@/i18n/message";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";

/** What to ask, and what to do once confirmed. */
export interface ConfirmRequest {
  title: string;
  description: ReactNode;
  confirm: string;
  /** The action is an agreement, not a loss. */
  harmless?: boolean;
  /** Throws a RustMessage on failure. */
  action: () => Promise<unknown>;
}

/**
 * Asks before an action that cannot be undone, such as deleting or canceling
 * something, or that needs the user's agreement, and shows why it failed. Open while `request` is set.
 */
export function ConfirmDialog({
  request,
  onClose,
  onDone,
}: {
  request: ConfirmRequest | null;
  onClose: () => void;
  onDone: () => void;
}) {
  const { t } = useTranslation();
  const [working, setWorking] = useState(false);
  const [error, setError] = useState<RustMessage | null>(null);

  function close() {
    setError(null);
    onClose();
  }

  async function confirm() {
    if (!request) return;
    setWorking(true);
    setError(null);
    try {
      await request.action();
      onDone();
    } catch (e) {
      setError(toRustMessage(e));
    } finally {
      setWorking(false);
    }
  }

  return (
    <Dialog
      open={request !== null}
      onOpenChange={(next) => {
        if (!next && !working) close();
      }}
    >
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>{request?.title}</DialogTitle>
          <DialogDescription>{request?.description}</DialogDescription>
        </DialogHeader>
        {error && (
          <Alert variant="destructive">
            <AlertDescription>{translateMessage(error)}</AlertDescription>
          </Alert>
        )}
        <DialogFooter>
          <Button variant="outline" onClick={close} disabled={working}>
            {t("patients.dialog.cancel")}
          </Button>
          <Button variant={request?.harmless ? "default" : "destructive"} onClick={confirm} disabled={working}>
            {working && <LoaderCircleIcon className="animate-spin" />}
            {request?.confirm}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
