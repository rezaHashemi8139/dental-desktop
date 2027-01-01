/**
 * Each user's own settings on this computer (language, calendar, theme, font, sidebar), so every
 * user who logs in here gets back what they chose.
 *
 * A setting keeps its usual localStorage key ("theme", ...) for the value in use
 * now: the app starts with it and the login screen shows it (the last user's).
 * Each user's own value is kept beside it under "<key>:<user id>". At login,
 * the user's saved values are applied; a setting they never chose keeps the
 * current value, which becomes theirs.
 *
 * The stores register themselves (`userPreference`), so this module imports none
 * of them. The currency is not here: it is the manager's choice for this computer.
 */

interface Preference {
  /** Its localStorage key. */
  key: string;
  /** The value in use now, as saved. */
  current: () => string;
  /** Applies a saved value; false if it is not valid (any more). */
  apply: (saved: string) => boolean;
}

const preferences: Preference[] = [];
/** The logged-in user whose settings are in use; null while logged out. */
let userId: string | null = null;

function userKey(key: string, user: string): string {
  return `${key}:${user}`;
}

/** Called once by each store, when it loads; that may be after the login, in a part of the app loaded when needed. */
export function userPreference(preference: Preference) {
  preferences.push(preference);
  if (userId) applySaved(preference, userId);
}

/** Applies the user's own value of a setting; the current value becomes theirs if they have none. */
function applySaved({ key, current, apply }: Preference, user: string) {
  let saved: string | null = null;
  try {
    saved = localStorage.getItem(userKey(key, user));
  } catch {
    // Storage unavailable: keep the current value.
  }
  if (saved === null || !apply(saved)) rememberForUser(key, current());
}

/** Saves `value` as the logged-in user's own; nothing while logged out. */
export function rememberForUser(key: string, value: string) {
  if (!userId) return;
  try {
    localStorage.setItem(userKey(key, userId), value);
  } catch {
    // Storage unavailable: the choice just won't be remembered for this user.
  }
}

/**
 * Follows the logged-in user (null: logged out). On a change of user, applies
 * their saved settings. Logging out keeps the settings in use.
 */
export function switchUser(next: string | null) {
  if (next === userId) return;
  userId = next;
  if (!next) return;
  for (const preference of preferences) applySaved(preference, next);
}
