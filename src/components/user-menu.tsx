import { useRef, useState, type MouseEvent } from "react";
import { ChevronsUpDownIcon, LoaderCircleIcon, LockIcon, LogOutIcon, UserPenIcon, UserXIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { lockSession, type Session } from "@/auth/session";
import { setSession } from "@/auth/store";
import { useLogout } from "@/auth/use-logout";
import { useTodayBirthdays } from "@/lib/birthdays";
import { EndMyEmploymentDialog } from "@/components/end-my-employment-dialog";
import { ColorfulPartyHat } from "@/components/party-hat-icon";
import { ProfileDialog } from "@/components/profile-dialog";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogClose,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { cn } from "@/lib/utils";

/**
 * The logged-in user, at the bottom of the sidebar. Opens a menu to edit the
 * profile, lock the app (the lock screen, src/pages/lock-screen.tsx), end one's
 * own employment at the clinic (not the owner) or log out, after confirming. A restricted (billing-only) login cannot be locked: it has no
 * clinic data to protect.
 */
export function UserMenu({ session }: { session: Session }) {
  const { t } = useTranslation();
  const [profileOpen, setProfileOpen] = useState(false);
  const [logoutOpen, setLogoutOpen] = useState(false);
  const [leaveOpen, setLeaveOpen] = useState(false);
  const birthday = useTodayBirthdays().mine;
  const menuFocus = useMenuFocus();

  async function lock() {
    try {
      setSession(await lockSession());
    } catch (e) {
      console.warn("Could not lock the app:", e);
    }
  }

  return (
    <>
      {/* Not modal: a dialog opened from an item would otherwise find the page still blocked. */}
      <DropdownMenu modal={false}>
        <DropdownMenuTrigger asChild>
          <Button
            variant="ghost"
            className="h-auto w-full justify-start gap-2.5 px-2 py-2 text-start data-[state=open]:bg-muted rail:px-0"
            aria-label={t("account.menu.label")}
            data-guide={t("guide.header.account")}
          >
            <UserAvatar session={session} birthday={birthday} />
            {/* items-start lines both up on the UI's side, whatever each line's own direction. */}
            <span className="flex min-w-0 flex-1 flex-col items-start rail:opacity-0">
              {/* Its own direction, so a name in the other script is cut at its end, not its start. */}
              <span dir="auto" className="max-w-full truncate font-medium">
                {session.fullName || session.username}
              </span>
              {/* Left-to-right on the span itself, so a long name is cut at its end ("userna…"), not its start. */}
              <span dir="ltr" className="max-w-full truncate text-xs font-normal text-muted-foreground">
                {session.username}
              </span>
            </span>
            <ChevronsUpDownIcon className="text-muted-foreground rail:opacity-0" />
          </Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent side="top" className="w-(--radix-dropdown-menu-trigger-width)" {...menuFocus}>
          <DropdownMenuItem onSelect={() => setProfileOpen(true)}>
            <UserPenIcon />
            {t("account.menu.editProfile")}
          </DropdownMenuItem>
          {!session.billing && (
            <DropdownMenuItem onSelect={lock}>
              <LockIcon />
              {t("account.menu.lock")}
            </DropdownMenuItem>
          )}
          {/* Anyone but the clinic owner may leave the clinic. Online only: only then is the owner known. */}
          {session.online && !session.billing && !session.isOwner && (
            <DropdownMenuItem variant="destructive" onSelect={() => setLeaveOpen(true)}>
              <UserXIcon />
              {t("account.menu.endMyEmployment")}
            </DropdownMenuItem>
          )}
          <DropdownMenuSeparator />
          <DropdownMenuItem variant="destructive" onSelect={() => setLogoutOpen(true)}>
            <LogOutIcon />
            {t("account.menu.logout")}
          </DropdownMenuItem>
        </DropdownMenuContent>
      </DropdownMenu>

      <ProfileDialog open={profileOpen} onOpenChange={setProfileOpen} />
      <EndMyEmploymentDialog open={leaveOpen} onOpenChange={setLeaveOpen} />
      <LogoutDialog open={logoutOpen} onOpenChange={setLogoutOpen} />
    </>
  );
}

/**
 * For the menu's content: after a mouse click in it, the focus does not go back to the menu's button, where it
 * would hold a collapsed sidebar open. By keyboard it does.
 */
function useMenuFocus() {
  const clicked = useRef(false);
  return {
    onClick: (event: MouseEvent) => {
      // 0: a key chose the item.
      clicked.current = event.detail > 0;
    },
    onCloseAutoFocus: (event: Event) => {
      if (clicked.current) event.preventDefault();
      clicked.current = false;
    },
  };
}

/** The first letter of the user's name, on the logo's colours; with a party hat on their birthday. */
export function UserAvatar({
  session,
  birthday = false,
  className,
}: {
  session: Session;
  birthday?: boolean;
  className?: string;
}) {
  const initial = [...(session.fullName.trim() || session.username)][0]?.toUpperCase() ?? "";
  return (
    <span
      aria-hidden
      className={cn(
        "relative flex size-8 shrink-0 items-center justify-center rounded-full bg-linear-to-br from-brand-start to-brand-end text-sm font-semibold text-primary-foreground",
        className,
      )}
    >
      {initial}
      {birthday && (
        // Worn at an angle, on the top of the circle.
        <ColorfulPartyHat className="absolute -top-3.5 -inset-e-1.5 size-5 rotate-20 drop-shadow-sm rtl:-rotate-20" />
      )}
    </span>
  );
}

/** Asks before logging out. */
function LogoutDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const { t } = useTranslation();
  const { logOut, busy } = useLogout();
  return (
    <Dialog open={open} onOpenChange={(next) => !busy && onOpenChange(next)}>
      <DialogContent className="sm:max-w-sm">
        <DialogHeader>
          <DialogTitle>{t("account.logout.title")}</DialogTitle>
          <DialogDescription>{t("account.logout.description")}</DialogDescription>
        </DialogHeader>
        <DialogFooter>
          <DialogClose asChild>
            <Button variant="outline" disabled={busy}>
              {t("account.logout.cancel")}
            </Button>
          </DialogClose>
          <Button variant="destructive" onClick={logOut} disabled={busy} autoFocus>
            {busy ? <LoaderCircleIcon className="animate-spin" /> : <LogOutIcon data-icon="inline-start" />}
            {busy ? t("account.logout.working") : t("account.logout.confirm")}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
