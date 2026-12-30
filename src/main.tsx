import React from "react";
import ReactDOM from "react-dom/client";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { initI18n } from "./i18n";
import { RouterProvider } from "@tanstack/react-router";
import { getSession, loadSession } from "./auth/store";
import { switchUser } from "./lib/user-preferences";
import { initConnectivity } from "./auth/connectivity";
import { initDemo } from "./auth/demo";
import { router } from "./router";
import { DirectionProvider } from "./i18n/direction-provider";
import { initTheme } from "./theme/theme";
import { initFont } from "./theme/font";
import { lockDown } from "./lib/lockdown";
import { initSync } from "./lib/sync";
import { initUpdates } from "./lib/update";
import { initSpeechModel } from "./lib/speech-model";
import { initNetworkClock } from "./lib/network-clock";
import { initLoginLockout } from "./lib/login-lockout";
import "./index.css";

// Before anything is drawn, so the page never flashes in the wrong colors or font.
initTheme();
initFont();
lockDown();

// The window starts hidden (tauri.conf.json) so the empty white web view is never
// seen. Show it once the splash in index.html has been painted.
requestAnimationFrame(() =>
  requestAnimationFrame(() => {
    getCurrentWindow()
      .show()
      .catch((e) => console.warn("Could not show the window:", e));
  }),
);

// Languages (including downloaded ones) and the current login must be known
// before the first render: the router's guards decide the first page from them.
// Connectivity, updates and syncing are followed from the start, so no change is
// missed, and a forced update or a login lockout still running shows at once.
// The clocks start on the system time and switch to the network time when it answers.
Promise.all([initI18n(), loadSession(), initConnectivity(), initUpdates(), initSpeechModel(), initSync(), initLoginLockout()]).then(initDemo).then(() => {
  // The settings of a login still open from before, once the languages are known.
  switchUser(getSession()?.userId ?? null);
  initNetworkClock();
  ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
    <React.StrictMode>
      <DirectionProvider>
        <RouterProvider router={router} />
      </DirectionProvider>
    </React.StrictMode>,
  );
});
