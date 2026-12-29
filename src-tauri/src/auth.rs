//! Sign-up, login (online or offline), reconnecting and logout. See dental-server/docs/security-design.md.
//!
//! Online login: the server checks the credentials and sends the local-database
//! keys; the database is rekeyed and the vault updated for offline use.
//! Offline login (only when the server cannot be reached): the local database must
//! look usable, the vault entry is unlocked with the user's password (Argon2id),
//! the signed grant must be valid and not expired, and the clock must not have
//! been turned back.
//! Expiry: an open session, online or offline, ends once the grant it was opened
//! with expires (`Session::access_left`, watched by lib.rs), and the user's vault
//! entry is removed with it (`close_expired`). An online session gets a new grant from
//! the server in its last hour (`renew_access`), so it ends only once the server is gone.
//! Reconnecting: an offline session logs in online by itself once the server is
//! back (see `reconnect_login` and `switch_online`), without closing the session.
//! An online session whose token the server ends (it lasts 12 hours from login) goes
//! offline and reconnects the same way (`Session::go_offline`), with the password kept
//! encrypted in memory (`secure::ProtectedSecret`) except while the lock screen shows.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use base64::Engine as _;
use prost::Message as _;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::api::{Api, ApiError};
use crate::connectivity::ConnectivityStatus;
use crate::localdb::MemberDetails;
use crate::message::Message;
use crate::peer_identity::PeerIdentity;
use crate::person;
use crate::proto;
use crate::secure::{self, KeyPair, ProtectedSecret, KEY_LEN};
use crate::vault::{DatabaseKey, Installation, Vault, VaultEntry, VAULT_FILE};
use crate::{clock, demo, localdb, login_lockout, members, roles, setup};

/// Public key of the server's grant-signing key (Ed25519, base64).
/// Set DENTAL_SIGNING_PUBLIC_KEY at build time for production.
const SIGNING_PUBLIC_KEY: &str = match option_env!("DENTAL_SIGNING_PUBLIC_KEY") {
    Some(key) => key,
    // Development server: the public half of SIGNING_KEY in dental-server/.env.
    // If that key is regenerated, update this value too, or every login fails with invalidGrant.
    None => "Uiy7cmF7oPw2nz1EKN5Hyk1lKZyxniSRF6UBkGiOuAA=",
};

pub struct Context {
    pub data_dir: PathBuf,
    pub api: Api,
    pub signing_public_key: [u8; 32],
}

impl Context {
    pub fn new(data_dir: PathBuf, api: Api) -> Self {
        let signing_public_key = base64::engine::general_purpose::STANDARD
            .decode(SIGNING_PUBLIC_KEY)
            .ok()
            .and_then(|key| key.try_into().ok())
            .expect("DENTAL_SIGNING_PUBLIC_KEY must be a 32-byte key in base64");
        Self { data_dir, api, signing_public_key }
    }

    /// Demo mode (demo.rs): this computer's own files and the server are out of reach.
    pub fn in_demo(&self) -> bool {
        self.api.in_demo()
    }

    fn database_path(&self) -> PathBuf {
        self.data_dir.join(localdb::DATABASE_FILE)
    }
}

/// The logged-in user, sent to the frontend.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub user_id: String,
    pub username: String,
    pub full_name: String,
    /// Local role (manager, staff, or one the clinic made), stored in the local database.
    pub role: String,
    /// What the role lets the user do, read at login (roles.rs): commands check it,
    /// the frontend hides the rest. Nobody can change their own role, so it stays true.
    pub permissions: Vec<String>,
    pub is_admin: bool,
    /// Owns the clinic, so can buy its subscription (billing.rs). Only known
    /// online: false for an offline session until it reconnects.
    pub is_owner: bool,
    /// Logged in through the server (true) or from the vault (false). An offline
    /// session becomes online once it reconnects.
    pub online: bool,
    /// Until when this user can log in without the server (unix seconds): the expiry
    /// of the grant the session was opened with, when the session ends too
    /// (`Session::access_left`).
    pub offline_until: i64,
    /// Set for a restricted login (`BillingSession`): why the clinic cannot be
    /// used now, e.g. no subscription in force. Only the subscription page works.
    pub billing: Option<Message>,
    /// Locked by the user (the lock screen): clinic data stays closed to the
    /// frontend until the password is given again (`with_session`). Sync goes on.
    pub locked: bool,
}

/// An open login: the database stays open until logout.
pub struct Session {
    pub info: SessionInfo,
    /// Holding the connection keeps the database unlocked; dropping it locks it again.
    pub db: Connection,
    /// Version of the key `db` is encrypted with (as in DatabaseKey).
    key_version: u32,
    token: Option<Zeroizing<String>>,
    /// The password, encrypted in memory only (never written anywhere, wiped on drop),
    /// so the session logs in online by itself: an offline one once the server is back,
    /// an online one once the server ends its token. Cleared when reconnecting is given up.
    password: Option<ProtectedSecret>,
    /// No reconnecting before this time (unix seconds): set while the server checks no
    /// password for the account (`ReconnectError::TooManyAttempts`).
    reconnect_not_before: i64,
    /// No renewing the grant before this time (unix seconds): see `renew_request`.
    renew_not_before: i64,
    /// Wrong account passwords in a row, given for sensitive actions (`verify_password`).
    wrong_passwords: u32,
    /// Changes whenever the data in `db` is replaced as a whole (restore, clearing),
    /// and differs between sessions: a sync whose request was sent before such a
    /// change drops its answer (sync.rs).
    data_epoch: u64,
    /// Measures the time to `info.offline_until`, from the time checked at login.
    clock: clock::TrustedClock,
    /// Who the user is on the local network (lan.rs); none until the server certified
    /// their key pair here (a vault entry from before LAN messaging). Boxed: rarely read.
    peer: Option<Box<PeerIdentity>>,
    /// Tokens of the close-visit pages opened in this session (closeout.rs); cleared on lock.
    pub closeouts: crate::closeout::Tokens,
}

/// A restricted login: the clinic's owner, while the clinic cannot be used (no
/// subscription in force, or more clinics or computers than it allows). The server
/// sends no database keys and no offline grant, so the database stays locked;
/// only the subscription calls work (billing.rs). A billing-only session never
/// becomes a full one on the server, so once a purchase is approved the app logs
/// in again by itself with the kept password (`resume_request`).
pub struct BillingSession {
    pub info: SessionInfo,
    token: Zeroizing<String>,
    /// Kept encrypted in memory only, like a full session's, so the clinic opens as
    /// soon as the subscription is active, without typing it again.
    password: ProtectedSecret,
}

impl BillingSession {
    pub fn token(&self) -> &str {
        &self.token
    }

    /// The credentials to log in again with (`login`).
    pub fn resume_request(&self) -> Result<(String, Zeroizing<String>), Message> {
        Ok((self.info.username.clone(), self.password.reveal().map_err(internal)?))
    }
}

/// What a login opened.
pub enum Login {
    Full(Session),
    Billing(BillingSession),
}

/// After this many wrong account passwords in a row for sensitive actions, the
/// session is logged out.
pub const MAX_WRONG_PASSWORDS: u32 = 3;

/// Why a session ended, or an offline login was refused: the grant has expired, so
/// logging in needs the server again.
pub const ACCESS_EXPIRED_ERROR: &str = "auth.errors.offlineExpired";

/// An online session asks the server for a new grant once less than this is left.
const RENEW_BEFORE: Duration = Duration::from_secs(60 * 60);
/// Seconds between attempts to renew: one that failed, or whose grant could not last
/// longer (the paid time ends first), is not repeated at every connectivity check.
const RENEW_RETRY_INTERVAL: i64 = 5 * 60;

fn next_data_epoch() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Session {
    /// An offline session on `db`, for other modules' tests.
    #[cfg(test)]
    pub fn for_tests(info: SessionInfo, db: Connection) -> Self {
        Self::local(info, db, 0, None)
    }

    /// A session on `db` that no login at the server opened, at the time `now` (demo.rs).
    pub fn local(info: SessionInfo, db: Connection, now: i64, peer: Option<PeerIdentity>) -> Self {
        Self {
            info,
            db,
            key_version: 1,
            token: None,
            password: None,
            reconnect_not_before: 0,
            renew_not_before: 0,
            wrong_passwords: 0,
            data_epoch: next_data_epoch(),
            clock: clock::TrustedClock::new(now),
            peer: peer.map(Box::new),
            closeouts: Default::default(),
        }
    }

    #[cfg(test)]
    pub fn set_token(&mut self, token: &str) {
        self.token = Some(Zeroizing::new(token.to_owned()));
    }

    pub fn data_epoch(&self) -> u64 {
        self.data_epoch
    }

    /// The data was replaced as a whole (restore, clearing).
    pub fn data_replaced(&mut self) {
        self.data_epoch = next_data_epoch();
    }

    pub fn token(&self) -> Option<&str> {
        self.token.as_deref().map(String::as_str)
    }

    /// How long until the grant the session was opened with expires; zero once it has.
    /// Its database keys are valid only until then, so the session must end, online
    /// or offline. Turning the system clock back does not add time.
    pub fn access_left(&self) -> Duration {
        let left = self.info.offline_until - self.clock.now_unix();
        Duration::from_secs(left.max(0) as u64)
    }

    /// The token to renew the grant with (`renew_access`), if this is an online session
    /// whose grant ends within `RENEW_BEFORE` and nothing was tried in the last
    /// `RENEW_RETRY_INTERVAL`. Counts as an attempt.
    pub fn renew_request(&mut self) -> Option<Zeroizing<String>> {
        let token = self.token.clone()?;
        let now = clock::now_unix();
        if self.access_left() >= RENEW_BEFORE || now < self.renew_not_before {
            return None;
        }
        self.renew_not_before = now + RENEW_RETRY_INTERVAL;
        Some(token)
    }

    /// From here on the session ends with the renewed grant, timed from the server's time.
    pub fn apply_renewal(&mut self, renewed: &RenewedAccess) {
        self.info.offline_until = renewed.expires_at;
        self.clock = renewed.clock;
        if let Some(peer) = &renewed.peer {
            self.peer = Some(Box::new(peer.clone()));
        }
    }

    pub fn peer(&self) -> Option<&PeerIdentity> {
        self.peer.as_deref()
    }

    /// The current time (unix seconds), as the session measures it (`clock::TrustedClock`).
    pub fn now_unix(&self) -> i64 {
        self.clock.now_unix()
    }

    /// What reconnecting needs, if this is an offline session that can still reconnect
    /// (and not one waiting out the server's password-guessing limit).
    pub fn reconnect_request(&self) -> Option<ReconnectRequest> {
        if self.token.is_some() || clock::now_unix() < self.reconnect_not_before {
            return None;
        }
        let password = self.password.as_ref()?.reveal().inspect_err(|e| eprintln!("Kept password unreadable: {e}")).ok()?;
        Some(ReconnectRequest { user_id: self.info.user_id.clone(), username: self.info.username.clone(), password })
    }

    /// Whether this is still the offline session `request` was made from.
    pub fn is_waiting_for(&self, request: &ReconnectRequest) -> bool {
        self.token.is_none() && self.info.user_id == request.user_id
    }

    pub fn stop_reconnecting(&mut self) {
        self.password = None;
    }

    /// The lock screen: the kept password is wiped from memory until `unlock`.
    pub fn lock(&mut self) {
        self.info.locked = true;
        self.password = None;
        self.closeouts.clear();
    }

    /// Opens the lock screen with `password`, already proven the user's own
    /// (`verify_password`), and keeps it again for logging in by itself.
    pub fn unlock(&mut self, password: &str) -> Result<(), Message> {
        self.password = Some(ProtectedSecret::new(password).map_err(internal)?);
        self.info.locked = false;
        Ok(())
    }

    /// The server no longer accepts the session's token (it lasts 12 hours from login,
    /// or it was revoked) while its grant is still valid: the session goes on offline
    /// and logs in again with the kept password (`reconnect_request`), which also finds
    /// out whether the user may still log in. A locked session waits offline for the
    /// password it gets when unlocked. Returns false, changing nothing, when there is
    /// no password to do that with.
    pub fn go_offline(&mut self) -> bool {
        if self.access_left().is_zero() || (self.password.is_none() && !self.info.locked) {
            return false;
        }
        self.token = None;
        self.info.online = false;
        true
    }

    /// The server checks no password for this account now: the next try waits until
    /// its limit has passed, instead of every connectivity check.
    pub fn wait_before_reconnecting(&mut self) {
        self.reconnect_not_before = clock::now_unix() + TOO_MANY_ATTEMPTS_WAIT;
    }

    /// Counts a wrong account password given for a sensitive action. Returns how
    /// many tries are left; at 0 the caller logs out.
    pub fn wrong_password(&mut self) -> u32 {
        self.wrong_passwords += 1;
        MAX_WRONG_PASSWORDS.saturating_sub(self.wrong_passwords)
    }

    /// A right account password: the count of wrong ones starts again.
    pub fn right_password(&mut self) {
        self.wrong_passwords = 0;
    }
}

/// The error of `verify_password` for a wrong password.
pub const WRONG_PASSWORD: &str = "identity.errors.wrongPassword";

/// Checks that `password` is the logged-in user's own, against their vault entry
/// (written by every online login, so it works online and offline). Slow on
/// purpose (Argon2id): call it without holding the session lock.
pub fn verify_password(ctx: &Context, user: &SessionInfo, password: &str) -> Result<(), Message> {
    if ctx.in_demo() {
        return if password == demo::PASSWORD { Ok(()) } else { Err(err(WRONG_PASSWORD)) };
    }
    let installation =
        Installation::load(&ctx.data_dir).map_err(internal)?.ok_or_else(|| err("identity.errors.unavailable"))?;
    let vault = Vault::load(&ctx.data_dir, &installation.id).map_err(internal)?;
    let entry = vault
        .find(&user.username)
        .filter(|entry| entry.user_id == user.user_id)
        .ok_or_else(|| err("identity.errors.unavailable"))?;
    vault.unlock(entry, password).map(|_| ()).map_err(|_| err(WRONG_PASSWORD))
}

/// An offline session's credentials, to log in online once the server is back.
pub struct ReconnectRequest {
    user_id: String,
    username: String,
    password: Zeroizing<String>,
}

impl ReconnectRequest {
    /// For an online session whose token the server has just ended because the user
    /// changed their own password: `reconnect_login` with the new password, then
    /// `switch_online` and `finish_reconnect`, move the open session and the vault
    /// entry to it, so the user goes on without logging in again.
    pub fn after_password_change(user: &SessionInfo, new_password: &str) -> Self {
        Self {
            user_id: user.user_id.clone(),
            username: user.username.clone(),
            password: Zeroizing::new(new_password.to_owned()),
        }
    }
}

fn err(key: &str) -> Message {
    Message::new(key)
}

fn internal(details: impl std::fmt::Display) -> Message {
    Message::error("errors.unknown", details)
}

/// The server's reason for refusing a login with a temporary password.
const PASSWORD_CHANGE_REQUIRED: &str = "password_change_required";
/// Its translation key; the login screen recognizes it and asks for a new password
/// (src/pages/change-password-form.tsx).
const PASSWORD_CHANGE_REQUIRED_ERROR: &str = "auth.errors.passwordChangeRequired";
/// Why an offline session ended when reconnecting: its password no longer opens the
/// account (changed on another computer, reset by an admin, or the account was deleted).
const PASSWORD_OUTDATED_ERROR: &str = "auth.errors.passwordNoLongerValid";
/// The server's reason for refusing to check a password at all for a while: too many
/// wrong ones for the account, or from this address (password guessing limit).
const TOO_MANY_ATTEMPTS: &str = "too_many_attempts";
/// How long the server keeps refusing (its 15-minute window), in seconds.
pub const TOO_MANY_ATTEMPTS_WAIT: i64 = 15 * 60;
/// Why an online session ended: the server no longer accepts its token
/// (`api::UNAUTHENTICATED`). lib.rs recognizes it and ends the session.
pub const SESSION_REJECTED_ERROR: &str = "auth.errors.sessionRejected";

/// Maps a server error reason (dental-server/internal/service/common.go) to a translation key.
pub(crate) fn server_error(code: &str, reason: &str) -> Message {
    match reason {
        "invalid_argument" => err("auth.errors.invalidInput"),
        "invalid_installation" => err("auth.errors.invalidInstallation"),
        "installation_revoked" => err("auth.errors.installationRevoked"),
        "invalid_credentials" => err("auth.errors.invalidCredentials"),
        "user_disabled" => err("auth.errors.userDisabled"),
        "not_a_member" => err("auth.errors.notAMember"),
        "username_taken" => err("auth.errors.usernameTaken"),
        "weak_password" => err("auth.errors.weakPassword"),
        "license_number_taken" => err("setup.errors.licenseNumberTaken"),
        "identity_taken" => err("person.errors.identityTaken"),
        "identity_mismatch" => err("person.errors.identityMismatch"),
        "identity_required" => err("setup.errors.identityRequired"),
        "clinic_not_found" => err("setup.errors.clinicNotFound"),
        "city_not_found" => err("setup.errors.cityNotFound"),
        "not_clinic_owner" => err("setup.errors.notClinicOwner"),
        "no_clinic" => err("auth.errors.noClinic"),
        PASSWORD_CHANGE_REQUIRED => err(PASSWORD_CHANGE_REQUIRED_ERROR),
        "password_unchanged" => err("auth.errors.passwordUnchanged"),
        "subscription_inactive" => err("auth.errors.subscriptionInactive"),
        "clinic_limit_exceeded" => err("auth.errors.clinicLimitExceeded"),
        "device_limit_exceeded" => err("auth.errors.deviceLimitExceeded"),
        "patient_not_found" => err("patients.errors.historyNotFound"),
        "subscription_required" => err("billing.errors.subscriptionRequired"),
        "plan_not_found" => err("billing.errors.planNotFound"),
        "plan_inactive" => err("billing.errors.planInactive"),
        "renewal_queued" => err("billing.errors.renewalQueued"),
        "payment_account_not_found" => err("billing.errors.paymentAccountNotFound"),
        "payment_pending" => err("billing.errors.paymentPending"),
        "payment_not_found" => err("billing.errors.paymentNotFound"),
        "payment_not_pending" => err("billing.errors.paymentNotPending"),
        "purchase_limit_reached" => err("billing.errors.purchaseLimitReached"),
        "payment_required" => err("billing.errors.paymentRequired"),
        "payment_not_required" => err("billing.errors.paymentNotRequired"),
        "not_admin" => err("members.errors.notAdmin"),
        "user_not_found" => err("members.errors.userNotFound"),
        "already_member" => err("members.errors.alreadyMember"),
        "user_registered" => err("members.errors.registered"),
        "medical_code_required" => err("members.medicalCode.errors.required"),
        "medical_code_taken" => err("members.medicalCode.errors.taken"),
        "medical_code_mismatch" => err("members.medicalCode.errors.mismatch"),
        EMPLOYMENT_ENDED => err("auth.errors.employmentEnded"),
        "employment_restart_required" => err("members.errors.restartRequired"),
        "employment_already_ended" => err("employees.errors.alreadyEnded"),
        "employment_active" => err("employees.errors.alreadyActive"),
        "cannot_remove_owner" => err("employees.errors.owner"),
        crate::api::UPDATE_REQUIRED => err(crate::update::REQUIRED_ERROR),
        crate::api::UNAUTHENTICATED => err(SESSION_REJECTED_ERROR),
        TOO_MANY_ATTEMPTS => err("auth.errors.tooManyAttempts").with("minutes", TOO_MANY_ATTEMPTS_WAIT / 60),
        _ => Message::error("auth.errors.server", format!("{code}: {reason}")),
    }
}

/// Server errors that mean "try offline" rather than "refuse".
pub(crate) fn server_unavailable(code: &str) -> bool {
    matches!(code, "unavailable" | "internal" | "unknown" | "deadline_exceeded" | "resource_exhausted")
}

/// The server's reason when the user's employment at this clinic has ended (members
/// whose employment ended stay listed on the server, but cannot log in).
const EMPLOYMENT_ENDED: &str = "employment_ended";

/// Server refusals that end the user's access to this installation, offline included:
/// no longer a member or employed here, account or computer blocked, or the clinic's
/// subscription no longer covers it.
fn access_revoked(reason: &str) -> bool {
    matches!(
        reason,
        "not_a_member"
            | EMPLOYMENT_ENDED
            | "user_disabled"
            | "installation_revoked"
            | "no_clinic"
            | "subscription_inactive"
            | "clinic_limit_exceeded"
            | "device_limit_exceeded"
    )
}

/// Server refusals of a password that just unlocked the user's vault entry: it is no
/// longer the account's password (changed elsewhere, reset to a temporary one by an
/// admin, or the account was deleted), so it must stop working offline too.
fn password_outdated(reason: &str) -> bool {
    matches!(reason, "invalid_credentials" | PASSWORD_CHANGE_REQUIRED)
}

/// A new account, as typed in the sign-up form (src/auth/session.ts).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignUpInput {
    pub username: String,
    pub password: String,
    pub full_name: String,
    /// The identification code (person.rs).
    pub identity: String,
    pub phone: String,
    /// Optional: empty for none.
    pub email: String,
}

/// What the login screen can offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ConnectionMode {
    /// The server is reachable: login and sign-up go through it.
    Online,
    /// The server is reachable but this installation is not connected to a clinic yet:
    /// login and sign-up work, and logging in leads to picking or adding the clinic (setup.rs).
    Setup,
    /// No server, but the local database is usable and users can log in offline: login only.
    Offline,
    /// No server, and users have logged in here before, but the local database
    /// (or the vault holding its keys) is missing, damaged or unreadable.
    LocalDatabaseUnavailable,
    /// No server and nothing to log in to locally (never set up, or nobody logged in online yet).
    Unavailable,
}

/// The login screen for a connectivity status (see connectivity.rs).
pub fn connection_mode(ctx: &Context, status: &ConnectivityStatus) -> ConnectionMode {
    if ctx.in_demo() {
        return ConnectionMode::Offline;
    }
    if status.is_online() {
        return if setup::needed(ctx) { ConnectionMode::Setup } else { ConnectionMode::Online };
    }
    match local_login_status(ctx) {
        LocalLogin::Ready => ConnectionMode::Offline,
        LocalLogin::NobodyYet => ConnectionMode::Unavailable,
        LocalLogin::Broken(reason) => {
            eprintln!("Offline login unavailable: {reason}");
            ConnectionMode::LocalDatabaseUnavailable
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum LocalLogin {
    /// The database looks usable and someone in the vault holds its key.
    Ready,
    /// Not set up, or nobody has logged in online here yet.
    NobodyYet,
    /// Someone could log in, but the database or the vault is unusable.
    Broken(String),
}

/// Whether offline login can work. The database itself can only be opened with
/// a user's password, so this checks everything that can be checked without it;
/// opening it for real happens when they log in.
fn local_login_status(ctx: &Context) -> LocalLogin {
    let installation = match Installation::load(&ctx.data_dir) {
        Ok(Some(installation)) => installation,
        Ok(None) => return LocalLogin::NobodyYet,
        Err(e) => return LocalLogin::Broken(format!("installation file: {e}")),
    };
    let vault = match Vault::load(&ctx.data_dir, &installation.id) {
        Ok(vault) => vault,
        Err(e) => return LocalLogin::Broken(format!("vault: {e}")),
    };
    if !vault.has_users() {
        return LocalLogin::NobodyYet;
    }
    match localdb::check_file(&ctx.database_path()) {
        Ok(()) => LocalLogin::Ready,
        Err(e) => LocalLogin::Broken(format!("database: {e}")),
    }
}

/// Replaces a password, proven with the current one. For accounts with a temporary
/// password (created by a clinic admin, or reset by a clinic or panel admin): their
/// login is refused with "password_change_required" until they choose their own.
/// Needs the server.
///
/// The vault is not touched: the next online login writes the user's entry with
/// the new password (an account with a temporary password has none: `login` removed
/// it when the server refused the temporary password).
pub async fn change_password(ctx: &Context, username: &str, current_password: &str, new_password: &str) -> Result<(), Message> {
    let request = proto::ChangePasswordRequest {
        username: username.trim().to_owned(),
        current_password: current_password.to_owned(),
        new_password: new_password.to_owned(),
    };
    match ctx.api.change_password(&request).await {
        Ok(_) => Ok(()),
        Err(ApiError::Network(_)) => Err(err("auth.errors.serverUnreachable")),
        Err(ApiError::Server { code, reason }) => Err(server_error(&code, &reason)),
    }
}

pub async fn sign_up(ctx: &Context, account: &SignUpInput) -> Result<(), Message> {
    let request = proto::SignUpRequest {
        username: account.username.trim().to_owned(),
        password: account.password.clone(),
        full_name: account.full_name.trim().to_owned(),
        identity: Some(person::to_proto(&account.identity)?),
        phone: account.phone.trim().to_owned(),
        email: account.email.trim().to_owned(),
    };
    match ctx.api.sign_up(&request).await {
        Ok(_) => Ok(()),
        Err(ApiError::Network(_)) => Err(err("auth.errors.serverUnreachable")),
        Err(ApiError::Server { code, reason }) => Err(server_error(&code, &reason)),
    }
}

/// Logs in through the server when `online` (falling back to offline if it turns
/// out to be unreachable after all), otherwise straight from the vault. The clinic's
/// owner gets a restricted `BillingSession` while the clinic cannot be used.
pub async fn login(ctx: &Context, username: &str, password: &str, online: bool) -> Result<Login, Message> {
    let username = username.trim();
    if username.is_empty() || password.is_empty() {
        return Err(err("auth.errors.invalidCredentials"));
    }

    // Connected to a clinic (setup.rs) before anyone can log in. The login screen
    // recognizes this error and lists the account's clinics instead.
    let installation = Installation::load(&ctx.data_dir)
        .map_err(internal)?
        .ok_or_else(|| err("setup.errors.required"))?;

    if !online {
        return login_offline(ctx, &installation, username, password).map(Login::Full);
    }
    match request_login(ctx, &installation, username, password).await {
        Ok((_, response)) if response.billing_only => {
            // Nobody may use the clinic now, offline included.
            revoke_offline_access(ctx, &installation, username, &response.billing_reason)?;
            billing_session(response, password).map(Login::Billing)
        }
        Ok((keys, response)) => login_online(ctx, &installation, keys, password, response).await.map(Login::Full),
        Err(ApiError::Network(_)) => login_offline(ctx, &installation, username, password).map(Login::Full),
        // The server is up but checks no password now: the user is told to wait, rather
        // than logged in offline (its code, resource_exhausted, would otherwise count as
        // "server unavailable" below).
        Err(ApiError::Server { code, reason }) if reason == TOO_MANY_ATTEMPTS => Err(server_error(&code, &reason)),
        // Too many wrong passwords on this computer: locked here too, as long as there.
        Err(ApiError::Server { reason, .. }) if reason == login_lockout::SERVER_LOCKED => {
            Err(login_lockout::locked_by_server(ctx, &installation).await)
        }
        Err(ApiError::Server { code, .. }) if server_unavailable(&code) => {
            login_offline(ctx, &installation, username, password).map(Login::Full)
        }
        Err(ApiError::Server { code, reason }) => {
            revoke_offline_access(ctx, &installation, username, &reason)?;
            if reason == "invalid_credentials" {
                if let Err(e) = forget_outdated_password(ctx, &installation, username, password) {
                    eprintln!("Could not check the offline password: {}", e.key);
                }
            }
            Err(server_error(&code, &reason))
        }
    }
}

/// A billing-only LoginResponse (no keys, no grant) as a restricted session.
fn billing_session(response: proto::LoginResponse, password: &str) -> Result<BillingSession, Message> {
    let user = response.user.ok_or_else(|| internal("login response without user"))?;
    Ok(BillingSession {
        info: SessionInfo {
            user_id: hex::encode(&user.id),
            username: user.username,
            full_name: user.full_name,
            // No local database to read a role from; only the owner gets here.
            role: localdb::ROLE_MANAGER.to_owned(),
            // The clinic is closed: only the subscription calls work.
            permissions: Vec::new(),
            is_admin: response.is_admin,
            is_owner: response.is_owner,
            online: true,
            offline_until: 0,
            billing: Some(billing_reason(&response.billing_reason)),
            locked: false,
        },
        token: Zeroizing::new(response.session_token),
        password: ProtectedSecret::new(password).map_err(internal)?,
    })
}

/// Why the owner got a restricted session, worded for the owner, who can fix it.
fn billing_reason(reason: &str) -> Message {
    match reason {
        "subscription_inactive" => err("billing.reasons.subscriptionInactive"),
        "clinic_limit_exceeded" => err("billing.reasons.clinicLimitExceeded"),
        "device_limit_exceeded" => err("billing.reasons.deviceLimitExceeded"),
        _ => server_error("permission_denied", reason),
    }
}

/// The server no longer lets this user (or anyone) in: drops their offline access too.
/// Also when the account now has a temporary password ("password_change_required",
/// only sent once the temporary password was proven): an admin reset it, so the one in
/// the vault must stop working offline. The next online login writes a new entry.
fn revoke_offline_access(ctx: &Context, installation: &Installation, username: &str, reason: &str) -> Result<(), Message> {
    if reason == "installation_revoked" {
        let mut vault = Vault::load(&ctx.data_dir, &installation.id).map_err(internal)?;
        vault.clear();
        return vault.save().map_err(internal);
    }
    if access_revoked(reason) || reason == PASSWORD_CHANGE_REQUIRED {
        return forget_offline_user(ctx, installation, username);
    }
    Ok(())
}

/// The server refused `password` as wrong, but it still unlocks the user's vault entry:
/// it was their password until it was changed elsewhere or reset by an admin (or the
/// account was deleted), so it stops working offline too. Slow (Argon2id); only run on
/// that refusal. A wrong password that does not unlock the entry changes nothing.
fn forget_outdated_password(ctx: &Context, installation: &Installation, username: &str, password: &str) -> Result<(), Message> {
    let vault = Vault::load(&ctx.data_dir, &installation.id).map_err(internal)?;
    let outdated = vault.find(username).is_some_and(|entry| vault.unlock(entry, password).is_ok());
    if !outdated {
        return Ok(());
    }
    forget_offline_user(ctx, installation, username)
}

/// Removes the vault entry of the user `user_id` (32 hex digits), e.g. once their
/// employment here ended: they can no longer log in offline on this computer.
pub fn forget_offline_member(ctx: &Context, user_id: &str) -> Result<(), Message> {
    let Some(installation) = Installation::load(&ctx.data_dir).map_err(internal)? else {
        return Ok(());
    };
    let mut vault = Vault::load(&ctx.data_dir, &installation.id).map_err(internal)?;
    vault.remove_user(user_id);
    vault.save().map_err(internal)
}

/// Removes a user's vault entry: they can no longer log in offline on this computer.
fn forget_offline_user(ctx: &Context, installation: &Installation, username: &str) -> Result<(), Message> {
    let mut vault = Vault::load(&ctx.data_dir, &installation.id).map_err(internal)?;
    vault.remove_username(username);
    vault.save().map_err(internal)
}

/// The key pairs a login request is made with.
struct LoginKeys {
    /// One-time: the database keys are sealed to it.
    client: KeyPair,
    /// The user's on this installation from this login on: the vault keeps it, and
    /// the server certifies it as their identity on the local network (peer_identity.rs).
    user: KeyPair,
}

/// Sends a login request with fresh key pairs.
async fn request_login(
    ctx: &Context,
    installation: &Installation,
    username: &str,
    password: &str,
) -> Result<(LoginKeys, proto::LoginResponse), ApiError> {
    let keys = LoginKeys { client: KeyPair::generate(), user: KeyPair::generate() };
    let request = proto::LoginRequest {
        installation_id: installation.id.to_vec(),
        installation_secret: installation.secret.to_vec(),
        username: username.to_owned(),
        password: password.to_owned(),
        client_public_key: keys.client.public.to_vec(),
        peer_public_key: keys.user.public.to_vec(),
    };
    let response = ctx.api.login(&request).await?;
    Ok((keys, response))
}

fn verify_grant(
    ctx: &Context,
    signed: &proto::SignedOfflineGrant,
    installation_id: &[u8; 16],
) -> Result<proto::OfflineGrant, Message> {
    secure::verify_signature(&ctx.signing_public_key, &signed.grant, &signed.signature)
        .map_err(|_| err("auth.errors.invalidGrant"))?;
    let grant = proto::OfflineGrant::decode(signed.grant.as_slice()).map_err(|_| err("auth.errors.invalidGrant"))?;
    if grant.installation_id != installation_id {
        return Err(err("auth.errors.invalidGrant"));
    }
    Ok(grant)
}

fn seconds(timestamp: &Option<prost_types::Timestamp>) -> i64 {
    timestamp.as_ref().map(|t| t.seconds).unwrap_or(0)
}

fn to_key(bytes: &[u8]) -> Result<Zeroizing<[u8; KEY_LEN]>, Message> {
    let mut key = Zeroizing::new([0u8; KEY_LEN]);
    if bytes.len() != KEY_LEN {
        return Err(internal("server sent a key of the wrong length"));
    }
    key.copy_from_slice(bytes);
    Ok(key)
}

/// A successful LoginResponse, with the keys opened and the grant verified.
pub struct OnlineLogin {
    token: Zeroizing<String>,
    user: proto::User,
    is_owner: bool,
    is_admin: bool,
    current_version: u32,
    current: Option<Zeroizing<[u8; KEY_LEN]>>,
    next: Zeroizing<[u8; KEY_LEN]>,
    signed_grant: proto::SignedOfflineGrant,
    grant: proto::OfflineGrant,
    /// The later of the local clock and the server's (unix seconds).
    now: i64,
    /// Starts at `now`, when the response arrived.
    clock: clock::TrustedClock,
    /// `LoginKeys::user`, for the vault.
    user_key: KeyPair,
    /// That key pair with the server's certificate of it, if one came.
    peer: Option<PeerIdentity>,
}

impl OnlineLogin {
    /// The version of `next`, which the database moves to.
    fn new_version(&self) -> u32 {
        self.current_version + 1
    }

    fn session_info(&self, (role, permissions): (String, Vec<String>)) -> SessionInfo {
        SessionInfo {
            user_id: hex::encode(&self.user.id),
            username: self.user.username.clone(),
            full_name: self.user.full_name.clone(),
            role,
            permissions,
            is_admin: self.is_admin,
            is_owner: self.is_owner,
            online: true,
            offline_until: seconds(&self.grant.expires_at),
            billing: None,
            locked: false,
        }
    }

    /// Records the login in the local database and returns the user's role there,
    /// with its permissions. The owner is always a manager, even if someone changed
    /// their role.
    fn record(&self, db: &Connection) -> Result<(String, Vec<String>), Message> {
        let default_role = if self.is_owner { localdb::ROLE_MANAGER } else { localdb::ROLE_STAFF };
        let mut role =
            localdb::record_login(db, &self.user.id, &self.user.username, &self.user.full_name, default_role, self.now)
                .map_err(internal)?;
        if self.is_owner && role != localdb::ROLE_MANAGER {
            localdb::set_role(db, &self.user.id, localdb::ROLE_MANAGER).map_err(internal)?;
            role = localdb::ROLE_MANAGER.to_owned();
        }
        let permissions = roles::permissions_of(db, &role)?;
        Ok((role, permissions))
    }
}

/// The server's certificate of the user's key pair as their identity on the local
/// network. Without a valid one the login still works, only without LAN messaging.
fn peer_identity(
    ctx: &Context,
    pair: &KeyPair,
    signed: Option<proto::SignedPeerCertificate>,
    installation_id: &[u8; 16],
    user_id: &[u8],
) -> Option<PeerIdentity> {
    PeerIdentity::new(&ctx.signing_public_key, pair, signed?, installation_id, user_id)
        .inspect_err(|e| eprintln!("Peer certificate refused: {e}"))
        .ok()
}

fn open_login_response(
    ctx: &Context,
    installation: &Installation,
    keys: LoginKeys,
    response: proto::LoginResponse,
) -> Result<OnlineLogin, Message> {
    let user = response.user.ok_or_else(|| internal("login response without user"))?;
    let sealed = response.database_keys.ok_or_else(|| internal("login response without keys"))?;
    let signed_grant = response.offline_grant.ok_or_else(|| internal("login response without grant"))?;

    // Only a box the server signed for this request's one-time key is opened: anyone who
    // could swap that key in transit (broken TLS) could otherwise read the database keys.
    // Refused before anything is opened or changed (login and reconnect alike).
    secure::verify_sealed_box(&ctx.signing_public_key, &sealed, &keys.client.public, &installation.id).map_err(|e| {
        eprintln!("Login refused, database keys not signed by the server: {e}");
        err("auth.errors.untrustedKeys")
    })?;
    let plain = secure::open_sealed(&keys.client, &sealed, &installation.id).map_err(internal)?;
    let database_keys = proto::DatabaseKeys::decode(plain.as_slice()).map_err(internal)?;
    let current = if database_keys.current_version > 0 { Some(to_key(&database_keys.current_key)?) } else { None };
    let next = to_key(&database_keys.next_key)?;
    let grant = verify_grant(ctx, &signed_grant, &installation.id)?;
    if grant.user_id != user.id {
        return Err(err("auth.errors.invalidGrant"));
    }

    let peer = peer_identity(ctx, &keys.user, response.peer_certificate, &installation.id, &user.id);
    let now = clock::now_unix().max(seconds(&response.server_time));
    Ok(OnlineLogin {
        token: Zeroizing::new(response.session_token),
        user,
        is_owner: response.is_owner,
        is_admin: response.is_admin,
        current_version: database_keys.current_version,
        current,
        next,
        signed_grant,
        grant,
        now,
        clock: clock::TrustedClock::new(now),
        user_key: keys.user,
        peer,
    })
}

async fn login_online(
    ctx: &Context,
    installation: &Installation,
    keys: LoginKeys,
    password: &str,
    response: proto::LoginResponse,
) -> Result<Session, Message> {
    let login = open_login_response(ctx, installation, keys, response)?;
    // Kept to log in again once the server ends the token (`Session::go_offline`).
    let kept_password = ProtectedSecret::new(password).map_err(internal)?;

    // Open (or create) the database and move it to the next key.
    let db = open_and_rotate(&ctx.database_path(), login.current.as_deref(), &login.next)?;
    let access = login.record(&db)?;
    let members = finish_online_login(ctx, installation, &login, password).await?;
    save_member_details(&db, &members);

    // The server's spelling of the username is used from here on.
    Ok(Session {
        info: login.session_info(access),
        db,
        key_version: login.new_version(),
        token: Some(login.token),
        password: Some(kept_password),
        reconnect_not_before: 0,
        renew_not_before: 0,
        wrong_passwords: 0,
        data_epoch: next_data_epoch(),
        clock: login.clock,
        peer: login.peer.clone().map(Box::new),
        closeouts: Default::default(),
    })
}

/// Copies the members' details (birth dates for the home calendar, who is a
/// doctor) to the local users, adding those not here yet. Nothing changes for an
/// empty list (not read).
pub fn save_member_details(db: &Connection, members: &[MemberDetails]) {
    if let Err(e) = localdb::set_member_details(db, members) {
        // Copied again at the next login.
        eprintln!("Member details not saved locally: {e}");
    }
}

/// After the database moved to the next key: keeps offline login working for this
/// user and every other user of the vault, tells the server, and syncs who may log
/// in. Returns the members' details, for the caller to save in the database.
async fn finish_online_login(
    ctx: &Context,
    installation: &Installation,
    login: &OnlineLogin,
    password: &str,
) -> Result<Vec<MemberDetails>, Message> {
    let database_key = DatabaseKey { version: login.new_version(), key: login.next.clone() };
    let mut vault = Vault::load(&ctx.data_dir, &installation.id).map_err(internal)?;
    vault.set_database_key(&database_key).map_err(internal)?;
    vault
        .upsert_user(&login.user.id, &login.user.username, password, &login.user_key, &login.signed_grant, &database_key)
        .map_err(internal)?;
    if let Some(peer) = &login.peer {
        vault.set_peer_certificate(&hex::encode(&login.user.id), &peer.signed);
    }
    vault.latest_seen = vault.latest_seen.max(login.now);
    vault.save().map_err(internal)?;
    clock::save_registry_last_seen(login.now);

    if let Err(e) = ctx.api.confirm_key_rotation(&login.token, login.new_version()).await {
        // Not fatal: the server keeps sending the same pair, and the next login
        // finds the database already on `next` and confirms then.
        eprintln!("Key rotation not confirmed yet: {e}");
    }
    Ok(sync_members(ctx, installation, &login.token).await)
}

/// The members' details from the server, read again, so a birth date or doctor
/// flag set elsewhere shows without logging in again. Any member may ask.
pub async fn member_details(ctx: &Context, token: &str) -> Result<Vec<MemberDetails>, String> {
    let members = ctx.api.list_members(token, false).await.map_err(|e| e.to_string())?.members;
    Ok(members.iter().filter_map(members::details).collect())
}

/// Drops the offline access of users who are no longer members of this
/// installation, so a user removed on the server cannot keep logging in offline.
/// Returns the members' details.
async fn sync_members(ctx: &Context, installation: &Installation, token: &str) -> Vec<MemberDetails> {
    let members = match ctx.api.list_members(token, false).await {
        Ok(response) => response.members,
        Err(e) => {
            eprintln!("Member list not synced: {e}");
            return Vec::new();
        }
    };
    let details: Vec<MemberDetails> = members.iter().filter_map(members::details).collect();
    let ids: Vec<String> = details.iter().map(|member| hex::encode(&member.user_id)).collect();
    // The caller is a member, so an empty list is a broken answer: never empty the vault for it.
    if ids.is_empty() {
        return details;
    }
    let result = Vault::load(&ctx.data_dir, &installation.id).and_then(|mut vault| {
        let removed = vault.retain_members(&ids);
        if removed > 0 {
            eprintln!("Removed offline access of {removed} former member(s)");
            vault.save()?;
        }
        Ok(())
    });
    if let Err(e) = result {
        eprintln!("Member list not synced: {e}");
    }
    details
}

/// Opens the database with the current key and rekeys it to `next`, or creates it.
/// If an earlier rotation finished locally but was never confirmed, the database
/// already opens with `next`. A database whose key fits but that cannot be opened (its
/// migration failed, for example on a full disk) stays where it is, for the next login.
fn open_and_rotate(path: &Path, current: Option<&[u8; KEY_LEN]>, next: &[u8; KEY_LEN]) -> Result<Connection, Message> {
    if !path.exists() {
        return localdb::create(path, next).map_err(internal);
    }

    if let Some(current) = current {
        if localdb::key_fits(path, current).map_err(database_failed)? {
            let db = localdb::open(path, current).map_err(database_failed)?;
            localdb::rekey(&db, next).map_err(internal)?;
            drop(db);
            // Re-open to prove the new key works before the server is told.
            return localdb::open(path, next).map_err(internal);
        }
    }
    if localdb::key_fits(path, next).map_err(database_failed)? {
        return localdb::open(path, next).map_err(database_failed);
    }

    // Neither key opens it: a database from an earlier installation of the app.
    // Keep it aside (never delete patient data) and start a new one.
    let extension = format!("db.unreadable-{}", clock::now_unix());
    let aside = path.with_extension(&extension);
    // The vault may still hold its key, sealed to the users' passwords: this login puts the new
    // database's key in its place, so a copy stays beside the file.
    let vault = path.with_file_name(VAULT_FILE);
    if vault.exists() {
        std::fs::copy(&vault, path.with_extension(format!("{extension}.vault"))).map_err(internal)?;
    }
    std::fs::rename(path, &aside).map_err(internal)?;
    eprintln!("Unreadable database moved to {}", aside.display());
    localdb::create(path, next).map_err(internal)
}

/// The clinic's database is here, but it could not be read or opened; the file stays as it is.
fn database_failed(e: rusqlite::Error) -> Message {
    eprintln!("Clinic database not opened: {e}");
    err("auth.errors.databaseNotOpened")
}

fn login_offline(ctx: &Context, installation: &Installation, username: &str, password: &str) -> Result<Session, Message> {
    // Checked first, so a missing or damaged database is reported as such.
    localdb::check_file(&ctx.database_path()).map_err(|e| {
        eprintln!("Offline login refused, database unusable: {e}");
        err("auth.errors.databaseUnavailable")
    })?;

    let mut vault = Vault::load(&ctx.data_dir, &installation.id).map_err(|e| {
        eprintln!("Offline login refused, vault unreadable: {e}");
        err("auth.errors.databaseUnavailable")
    })?;
    let entry: VaultEntry = vault.find(username).cloned().ok_or_else(|| err("auth.errors.offlineNotAvailable"))?;
    let pair = vault.unlock(&entry, password).map_err(|_| err("auth.errors.invalidCredentials"))?;

    let grant = verify_grant(ctx, &vault.grant(&entry).map_err(internal)?, &installation.id)?;
    if hex::encode(&grant.user_id) != entry.user_id {
        return Err(err("auth.errors.invalidGrant"));
    }
    let peer = peer_identity(ctx, &pair, vault.peer_certificate(&entry), &installation.id, &grant.user_id);

    let now = clock::now_unix();
    let known_times = [seconds(&grant.issued_at), vault.latest_seen, clock::registry_last_seen(), clock::system_activity_time()];
    if !clock::is_plausible(now, &known_times) {
        return Err(err("auth.errors.clockTampered"));
    }
    // The session's time starts from the latest time known, not only the system clock.
    let session_clock = clock::TrustedClock::new(known_times.into_iter().fold(now, i64::max));
    let expires_at = seconds(&grant.expires_at);
    if session_clock.now_unix() >= expires_at {
        return Err(err(ACCESS_EXPIRED_ERROR));
    }

    // Kept to log in online once the server is back (`Session::reconnect_request`).
    let kept_password = ProtectedSecret::new(password).map_err(internal)?;
    let database_key = vault.database_key(&entry, &pair).map_err(internal)?;
    let path = ctx.database_path();
    if !localdb::key_fits(&path, &database_key.key).map_err(database_failed)? {
        return Err(err("auth.errors.databaseUnavailable"));
    }
    let db = localdb::open(&path, &database_key.key).map_err(database_failed)?;
    let role = localdb::record_login(&db, &grant.user_id, &grant.username, &grant.full_name, localdb::ROLE_STAFF, now)
        .map_err(internal)?;
    let permissions = roles::permissions_of(&db, &role)?;

    // Entries from before the stronger password settings are upgraded on first use.
    if let Err(e) = vault.upgrade_password_settings(&entry.user_id, password, &pair) {
        eprintln!("Could not upgrade the password settings of {}: {e}", entry.username);
    }
    vault.latest_seen = vault.latest_seen.max(now);
    vault.save().map_err(internal)?;
    clock::save_registry_last_seen(now);

    Ok(Session {
        info: SessionInfo {
            user_id: entry.user_id,
            username: grant.username,
            full_name: grant.full_name,
            role,
            permissions,
            is_admin: grant.is_admin,
            is_owner: false,
            online: false,
            offline_until: expires_at,
            billing: None,
            locked: false,
        },
        db,
        key_version: database_key.version,
        token: None,
        password: Some(kept_password),
        reconnect_not_before: 0,
        renew_not_before: 0,
        wrong_passwords: 0,
        data_epoch: next_data_epoch(),
        clock: session_clock,
        peer: peer.map(Box::new),
        closeouts: Default::default(),
    })
}

/// Why reconnecting an offline session did not work.
pub enum ReconnectError {
    /// The server is unreachable again, or had a temporary problem: try again later.
    Later(String),
    /// The server checks no password for this account now (too many wrong ones, maybe
    /// typed elsewhere): stay offline and try again after `TOO_MANY_ATTEMPTS_WAIT`, not
    /// at every connectivity check. Such refusals never count as wrong passwords.
    TooManyAttempts,
    /// The server refused for another reason: stop trying.
    /// The session stays offline until the user logs in again.
    GiveUp(Message),
    /// The server no longer lets this user in: the session must end.
    Revoked(Message),
}

/// The network half of reconnecting: logs in online with the offline session's
/// credentials. Changes nothing locally except revoking offline access when the
/// server says so; `switch_online` then applies the result to the open session.
pub async fn reconnect_login(ctx: &Context, request: &ReconnectRequest) -> Result<(Installation, OnlineLogin), ReconnectError> {
    let installation = match Installation::load(&ctx.data_dir) {
        Ok(Some(installation)) => installation,
        Ok(None) => return Err(ReconnectError::GiveUp(err("setup.errors.required"))),
        Err(e) => return Err(ReconnectError::GiveUp(internal(e))),
    };

    let (keys, response) = match request_login(ctx, &installation, &request.username, &request.password).await {
        Ok(result) => result,
        Err(ApiError::Network(e)) => return Err(ReconnectError::Later(e)),
        Err(ApiError::Server { reason, .. }) if reason == TOO_MANY_ATTEMPTS => return Err(ReconnectError::TooManyAttempts),
        Err(ApiError::Server { code, reason }) if server_unavailable(&code) => {
            return Err(ReconnectError::Later(format!("{code}: {reason}")));
        }
        Err(ApiError::Server { code, reason }) => {
            if let Err(e) = revoke_offline_access(ctx, &installation, &request.username, &reason) {
                eprintln!("Could not revoke offline access: {}", e.key);
            }
            if password_outdated(&reason) {
                // The password that opened this offline session no longer opens the account:
                // it stops working here too, the open session included.
                if let Err(e) = forget_offline_user(ctx, &installation, &request.username) {
                    eprintln!("Could not revoke offline access: {}", e.key);
                }
                return Err(ReconnectError::Revoked(err(PASSWORD_OUTDATED_ERROR)));
            }
            let message = server_error(&code, &reason);
            return Err(if access_revoked(&reason) { ReconnectError::Revoked(message) } else { ReconnectError::GiveUp(message) });
        }
    };

    if response.billing_only {
        // The subscription ended while the session was offline: it ends too, and the
        // owner logs in again to the restricted session.
        let _ = ctx.api.logout(&response.session_token).await;
        if let Err(e) = revoke_offline_access(ctx, &installation, &request.username, &response.billing_reason) {
            eprintln!("Could not revoke offline access: {}", e.key);
        }
        return Err(ReconnectError::Revoked(server_error("permission_denied", &response.billing_reason)));
    }
    let login = open_login_response(ctx, &installation, keys, response).map_err(ReconnectError::GiveUp)?;
    if hex::encode(&login.user.id) != request.user_id {
        return Err(ReconnectError::GiveUp(err("auth.errors.invalidGrant")));
    }
    Ok((installation, login))
}

/// Turns the open offline session into an online one, keeping its database
/// connection open: the database is rekeyed in place to the server's next key.
/// Call while holding the session; it does no network work. The session keeps the
/// password `request` logged in with, for the next time its token ends.
pub fn switch_online(ctx: &Context, session: &mut Session, login: &OnlineLogin, request: &ReconnectRequest) -> Result<(), Message> {
    let password = ProtectedSecret::new(&request.password).map_err(internal)?;
    if session.key_version == login.current_version {
        localdb::rekey(&session.db, &login.next).map_err(internal)?;
        // Prove the new key works before the server is told.
        drop(localdb::open(&ctx.database_path(), &login.next).map_err(internal)?);
    } else if session.key_version != login.new_version() {
        // Already on `next` is fine (an earlier rotation was never confirmed); anything else is not.
        return Err(internal(format!(
            "database key version {} does not match the server's {}",
            session.key_version, login.current_version
        )));
    }

    let access = login.record(&session.db)?;
    // Reconnecting never unlocks: the lock screen stays until the password is given.
    let locked = session.info.locked;
    session.info = SessionInfo { locked, ..login.session_info(access) };
    session.key_version = login.new_version();
    session.token = Some(login.token.clone());
    session.password = Some(password);
    // From here on it ends with the new grant, timed from the server's time.
    session.clock = login.clock;
    session.peer = login.peer.clone().map(Box::new);
    Ok(())
}

/// The local half of reconnecting, after `switch_online`: vault, key confirmation,
/// members. Returns the members' details, for `save_member_details`.
pub async fn finish_reconnect(
    ctx: &Context,
    installation: &Installation,
    login: &OnlineLogin,
    request: &ReconnectRequest,
) -> Result<Vec<MemberDetails>, Message> {
    finish_online_login(ctx, installation, login, &request.password).await
}

/// Ends a server session nobody uses (a reconnect whose session was closed meanwhile).
pub async fn discard_login(ctx: &Context, login: OnlineLogin) {
    let _ = ctx.api.logout(&login.token).await;
}

/// A renewed grant (`renew_access`), for `Session::apply_renewal`.
pub struct RenewedAccess {
    expires_at: i64,
    clock: clock::TrustedClock,
    /// The session's peer identity with the renewed certificate, if one came.
    peer: Option<PeerIdentity>,
}

/// Why renewing the grant did not work.
pub enum RenewError {
    /// Tried again later (server unreachable, ...); the message is the server's refusal, if any.
    Later(Message),
    /// The server no longer lets this user in: the session must end.
    Revoked(Message),
}

/// Asks the server for a new grant for an online session (`Session::renew_request`) and
/// keeps it in the user's vault entry, so offline login lasts as long. The token and the
/// database key stay the same. The session's peer identity `peer` is certified again.
pub async fn renew_access(
    ctx: &Context,
    user: &SessionInfo,
    token: &str,
    peer: Option<PeerIdentity>,
) -> Result<RenewedAccess, RenewError> {
    let installation = Installation::load(&ctx.data_dir)
        .map_err(|e| RenewError::Later(internal(e)))?
        .ok_or_else(|| RenewError::Later(err("setup.errors.required")))?;
    let response = match ctx.api.renew_access(token, peer.as_ref().map(PeerIdentity::public_key)).await {
        Ok(response) => response,
        Err(ApiError::Network(_)) => return Err(RenewError::Later(err("auth.errors.serverUnreachable"))),
        Err(ApiError::Server { code, reason }) if access_revoked(&reason) => {
            if let Err(e) = revoke_offline_access(ctx, &installation, &user.username, &reason) {
                eprintln!("Could not revoke offline access: {}", e.key);
            }
            return Err(RenewError::Revoked(server_error(&code, &reason)));
        }
        Err(ApiError::Server { code, reason }) => return Err(RenewError::Later(server_error(&code, &reason))),
    };

    let signed = response.offline_grant.ok_or_else(|| RenewError::Later(internal("renewal without grant")))?;
    let grant = verify_grant(ctx, &signed, &installation.id).map_err(RenewError::Later)?;
    if hex::encode(&grant.user_id) != user.user_id {
        return Err(RenewError::Later(err("auth.errors.invalidGrant")));
    }
    let now = clock::now_unix().max(seconds(&response.server_time));
    let mut vault = Vault::load(&ctx.data_dir, &installation.id).map_err(|e| RenewError::Later(internal(e)))?;
    vault.set_grant(&user.user_id, &signed);
    let peer = peer.zip(response.peer_certificate).and_then(|(mut peer, signed)| {
        peer.renew(&ctx.signing_public_key, signed).inspect_err(|e| eprintln!("Renewed peer certificate refused: {e}")).ok()?;
        vault.set_peer_certificate(&user.user_id, &peer.signed);
        Some(peer)
    });
    vault.latest_seen = vault.latest_seen.max(now);
    vault.save().map_err(|e| RenewError::Later(internal(e)))?;
    clock::save_registry_last_seen(now);
    Ok(RenewedAccess { expires_at: seconds(&grant.expires_at), clock: clock::TrustedClock::new(now), peer })
}

/// Ends a restricted session on the server.
pub async fn logout_billing(ctx: &Context, session: BillingSession) {
    let _ = ctx.api.logout(session.token()).await;
}

/// Ends the session on the server (if online) and closes the database.
pub async fn logout(ctx: &Context, session: Session) {
    if let Some(token) = session.token() {
        let _ = ctx.api.logout(token).await;
    }
    drop(session); // closes the database; the token and password are wiped on drop
}

/// Ends a session whose grant has expired (`Session::access_left`): closes the database
/// and removes the user's vault entry, so the database key sealed there is gone from
/// this computer too and the next login needs the server. An entry that a later online
/// login wrote (with a new grant) is kept. No logout call: the server ends the token
/// with the grant.
pub fn close_expired(ctx: &Context, session: Session) {
    let now = session.clock.now_unix();
    let username = session.info.username.clone();
    drop(session); // closes the database; its key and any kept password are wiped on drop
    if let Err(e) = forget_expired_user(ctx, &username, now) {
        eprintln!("Could not remove the expired offline access: {}", e.key);
    }
}

fn forget_expired_user(ctx: &Context, username: &str, now: i64) -> Result<(), Message> {
    let Some(installation) = Installation::load(&ctx.data_dir).map_err(internal)? else {
        return Ok(());
    };
    let mut vault = Vault::load(&ctx.data_dir, &installation.id).map_err(internal)?;
    if !vault.find(username).is_some_and(|entry| grant_expires_at(&vault, entry) <= now) {
        return Ok(());
    }
    vault.remove_username(username);
    vault.save().map_err(internal)
}

/// When the grant a vault entry holds expires (unix seconds); 0 for an unreadable one.
fn grant_expires_at(vault: &Vault, entry: &VaultEntry) -> i64 {
    vault
        .grant(entry)
        .ok()
        .and_then(|signed| proto::OfflineGrant::decode(signed.grant.as_slice()).ok())
        .map_or(0, |grant| seconds(&grant.expires_at))
}

/// Full flow against a running development server:
///   cargo test e2e -- --ignored
/// Needs the server from dental-server running on localhost:8080.
#[cfg(all(test, windows))]
mod e2e {
    use super::*;

    fn context(name: &str) -> Context {
        let dir = std::env::temp_dir().join(format!("dental-e2e-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Context::new(dir, Api::new(crate::settings::SERVER_URL))
    }

    fn unique(name: &str) -> String {
        format!("{name}{}", clock::now_unix() % 1_000_000)
    }

    /// An identification code, different for each `n` below 10^8.
    fn identity_code(n: u64) -> String {
        format!("T{:08}", n % 100_000_000)
    }

    /// The login screen as the app would decide it: after a real connectivity check.
    async fn mode(ctx: &Context) -> ConnectionMode {
        let status = crate::connectivity::Watcher::new(ctx.api.clone()).refresh().await;
        connection_mode(ctx, &status)
    }

    #[test]
    #[ignore = "needs the development server"]
    fn e2e_online_and_offline_login() {
        tauri::async_runtime::block_on(flow());
    }

    async fn flow() {
        let online = context("online");
        assert_eq!(mode(&online).await, ConnectionMode::Setup);
        let doctor = unique("doctor");
        let error = login(&online, &doctor, "Doctor-passw0rd", true).await.err().unwrap();
        assert_eq!(error.key, "setup.errors.required");

        // The doctor signs up; with no clinic yet, they add theirs and this computer joins it.
        let account = SignUpInput {
            username: doctor.clone(),
            password: "Doctor-passw0rd".into(),
            full_name: "Dr. Test".into(),
            identity: identity_code(clock::now_unix() as u64),
            phone: "09121234567".into(),
            email: "doctor@example.com".into(),
        };
        sign_up(&online, &account).await.unwrap();
        let error = setup::my_clinics(&online, &doctor, "wrong-password").await.err().unwrap();
        assert_eq!(error.key, "auth.errors.invalidCredentials");
        let mine = setup::my_clinics(&online, &doctor, "Doctor-passw0rd").await.unwrap();
        assert!(mine.clinics.is_empty() && mine.identity_on_file);
        assert_eq!(mine.full_name, "Dr. Test");

        let target = setup::SetupTarget::New(setup::NewClinicInput {
            clinic: setup::ClinicInput {
                name: "Test clinic".into(),
                license_number: unique("E2E-"),
                phone: "02112345678".into(),
                // Tehran (migration 00011_iran_cities.sql in dental-server).
                city_id: 341,
                address: "1 Test Street".into(),
                postal_code: String::new(),
                latitude: 35.6892,
                longitude: 51.389,
            },
            identity: String::new(),
        });
        // A first clinic starts a free plan by itself when the server has one on sale.
        let trial = setup::setup(&online, &doctor, "Doctor-passw0rd", &target).await.unwrap();
        assert_eq!(mode(&online).await, ConnectionMode::Online);
        let error = setup::setup(&online, &doctor, "Doctor-passw0rd", &target).await.err().unwrap();
        assert_eq!(error.key, "setup.errors.alreadyDone");

        // A second computer: the clinic is listed and can be picked.
        let second = context("second");
        let mine = setup::my_clinics(&second, &doctor, "Doctor-passw0rd").await.unwrap();
        assert_eq!(mine.clinics.len(), 1);
        assert!(mine.clinics[0].is_owner);
        let license_number = mine.clinics[0].license_number.clone();
        let existing = setup::SetupTarget::Existing(setup::ExistingClinicInput { license_number });
        setup::setup(&second, &doctor, "Doctor-passw0rd", &existing).await.unwrap();
        assert_eq!(mode(&second).await, ConnectionMode::Online);

        if let Some(trial) = trial {
            assert!(trial.ends_at > clock::now_unix());
            // So the first login is a full one, and the full-login checks run with this owner.
            return full_flow(&online, &doctor, "Doctor-passw0rd").await;
        }

        // No free plan on sale: a new owner has no subscription, so a restricted login, only for buying one.
        let Login::Billing(billing) = login(&online, &doctor, "Doctor-passw0rd", true).await.unwrap() else {
            panic!("a new owner has no subscription, so the login is billing-only");
        };
        assert!(billing.info.is_owner && billing.info.billing.is_some());
        let status = crate::billing::status(&online, billing.token()).await.unwrap();
        assert!(status.current.is_none() && status.pending_payment.is_none());
        assert_eq!(status.clinics.len(), 1);
        crate::billing::plans(&online, billing.token()).await.unwrap();
        // No database keys and no offline access came with it.
        assert_eq!(local_login_status(&online), LocalLogin::NobodyYet);

        // A free plan (one the admin panel made) is active at once, and logging in
        // again with the kept password opens the full session (lib.rs resume_login).
        let plans = crate::billing::plans(&online, billing.token()).await.unwrap();
        if let Some(free) = plans.iter().find(|plan| plan.price_rials == 0 && plan.purchased == 0) {
            let input = crate::billing::PaymentInput {
                plan_id: free.id.clone(),
                mode: crate::billing::PurchaseMode::Extend,
                transfer: crate::billing::TransferInput {
                    method: crate::billing::PaymentMethod::Free,
                    payment_account_id: String::new(),
                    reference: String::new(),
                    paid_at: 0,
                    payer_card_last4: String::new(),
                },
            };
            let payment = crate::billing::create_payment(&online, billing.token(), &input).await.unwrap();
            assert_eq!(payment.status, crate::billing::PaymentStatus::Approved);
            let (username, password) = billing.resume_request().unwrap();
            let Login::Full(session) = login(&online, &username, &password, true).await.unwrap() else {
                panic!("still billing-only after a free plan was activated");
            };
            assert!(session.info.billing.is_none() && session.info.is_owner);
            logout(&online, session).await;
        } else {
            eprintln!("Free activation not tested: no free plan left to take on the server");
        }
        logout_billing(&online, billing).await;

        // Full logins need a subscription in force, sold in the admin panel.
        let (Ok(owner), Ok(password)) = (std::env::var("DENTAL_E2E_OWNER"), std::env::var("DENTAL_E2E_PASSWORD")) else {
            eprintln!("Full logins not tested: set DENTAL_E2E_OWNER and DENTAL_E2E_PASSWORD to an owner with a subscription");
            return;
        };
        let online = context("full");
        let mine = setup::my_clinics(&online, &owner, &password).await.unwrap();
        let clinic = mine.clinics.iter().find(|clinic| clinic.cannot_add.is_none()).expect("a clinic with room");
        let license_number = clinic.license_number.clone();
        let target = setup::SetupTarget::Existing(setup::ExistingClinicInput { license_number });
        setup::setup(&online, &owner, &password, &target).await.unwrap();
        full_flow(&online, &owner, &password).await;
    }

    /// Online and offline logins of an owner whose subscription is in force, on the
    /// installation `online`, already registered to one of their clinics.
    async fn full_flow(online: &Context, doctor: &str, password: &str) {
        let full = |login: Login| match login {
            Login::Full(session) => session,
            Login::Billing(_) => panic!("billing-only login despite the subscription"),
        };

        // First login: already owner, database is created.
        let session = full(login(&online, doctor, password, true).await.unwrap());
        assert!(session.info.online && session.info.is_admin);
        assert_eq!(session.info.role, localdb::ROLE_MANAGER);
        // At least the shortest offline access the server allows (an hour).
        assert!(session.access_left() > Duration::from_secs(3000));
        assert!(session.reconnect_request().is_none(), "online sessions do not reconnect");
        // "Is it really you?" works right after an online login, against the vault.
        assert_eq!(verify_password(&online, &session.info, "wrong-password").unwrap_err().key, WRONG_PASSWORD);
        verify_password(&online, &session.info, password).unwrap();
        logout(&online, session).await;

        // Second login rotates the key; the database still opens.
        let session = full(login(&online, doctor, password, true).await.unwrap());
        logout(&online, session).await;

        assert!(login(&online, doctor, "wrong-password", true).await.is_err());

        // Same installation, server unreachable: offline login from the vault.
        let offline = Context::new(online.data_dir.clone(), Api::new("http://127.0.0.1:9"));
        assert_eq!(mode(&offline).await, ConnectionMode::Offline);
        let nothing_here = Context::new(context("empty").data_dir, Api::new("http://127.0.0.1:9"));
        assert_eq!(mode(&nothing_here).await, ConnectionMode::Unavailable);

        let error = login(&offline, doctor, "wrong-password", false).await.err().unwrap();
        assert_eq!(error.key, "auth.errors.invalidCredentials");
        let error = login(&offline, "someone-else", "whatever-password", false).await.err().unwrap();
        assert_eq!(error.key, "auth.errors.offlineNotAvailable");

        let mut session = full(login(&offline, doctor, password, false).await.unwrap());
        assert!(!session.info.online);
        assert_eq!(session.info.role, localdb::ROLE_MANAGER, "role read from the local database");

        // The server is back: the open offline session reconnects in place.
        let request = session.reconnect_request().expect("offline session can reconnect");
        let (installation, reconnected) = match reconnect_login(&online, &request).await {
            Ok(result) => result,
            Err(_) => panic!("reconnect login failed"),
        };
        assert!(session.is_waiting_for(&request));
        switch_online(&online, &mut session, &reconnected, &request).unwrap();
        finish_reconnect(&online, &installation, &reconnected, &request).await.unwrap();
        assert!(session.info.online && session.token().is_some());
        assert!(session.reconnect_request().is_none(), "online: nothing to reconnect");
        // The same connection keeps working after the rekey.
        localdb::record_login(&session.db, &[9; 16], "someone", "Some One", localdb::ROLE_STAFF, clock::now_unix()).unwrap();
        logout(&online, session).await;

        // Keys stay consistent afterwards, online and offline.
        let session = full(login(&online, doctor, password, true).await.unwrap());
        logout(&online, session).await;
        let session = full(login(&offline, doctor, password, false).await.unwrap());
        drop(session);

        // A damaged database: offline login is refused, with its own screen.
        let path = offline.database_path();
        let mut bytes = std::fs::read(&path).unwrap();
        bytes.truncate(1000);
        std::fs::write(&path, bytes).unwrap();
        assert_eq!(mode(&offline).await, ConnectionMode::LocalDatabaseUnavailable);
        let error = login(&offline, doctor, password, false).await.err().unwrap();
        assert_eq!(error.key, "auth.errors.databaseUnavailable");
    }

    #[test]
    fn logs_out_after_wrong_passwords_in_a_row() {
        let mut session = Session {
            info: SessionInfo {
                user_id: hex::encode([1u8; 16]),
                username: "doctor".into(),
                full_name: "Dr. A".into(),
                role: localdb::ROLE_MANAGER.into(),
                permissions: crate::roles::all(),
                is_admin: true,
                is_owner: true,
                online: true,
                offline_until: 0,
                billing: None,
                locked: false,
            },
            db: Connection::open_in_memory().unwrap(),
            key_version: 1,
            token: None,
            password: None,
            reconnect_not_before: 0,
            renew_not_before: 0,
            wrong_passwords: 0,
            data_epoch: next_data_epoch(),
            clock: clock::TrustedClock::new(0),
            peer: None,
            closeouts: Default::default(),
        };
        assert_eq!(MAX_WRONG_PASSWORDS, 3);
        assert_eq!(session.wrong_password(), 2);
        assert_eq!(session.wrong_password(), 1);
        // A right password starts the count again.
        session.right_password();
        assert_eq!(session.wrong_password(), 2);
        assert_eq!(session.wrong_password(), 1);
        assert_eq!(session.wrong_password(), 0, "third wrong one in a row: log out");
    }

    #[test]
    fn waits_out_the_password_guessing_limit_before_reconnecting() {
        let mut session = Session {
            info: SessionInfo {
                user_id: hex::encode([1u8; 16]),
                username: "doctor".into(),
                full_name: "Dr. A".into(),
                role: localdb::ROLE_MANAGER.into(),
                permissions: crate::roles::all(),
                is_admin: true,
                is_owner: false,
                online: false,
                offline_until: 0,
                billing: None,
                locked: false,
            },
            db: Connection::open_in_memory().unwrap(),
            key_version: 1,
            token: None,
            password: Some(ProtectedSecret::new("Doctor-passw0rd").unwrap()),
            reconnect_not_before: 0,
            renew_not_before: 0,
            wrong_passwords: 0,
            data_epoch: next_data_epoch(),
            clock: clock::TrustedClock::new(0),
            peer: None,
            closeouts: Default::default(),
        };
        assert!(session.reconnect_request().is_some());
        session.wait_before_reconnecting();
        assert!(session.reconnect_request().is_none(), "no retry at every connectivity check");
        assert!(session.password.is_some(), "the password is kept for later");
        session.reconnect_not_before = clock::now_unix() - 1;
        assert!(session.reconnect_request().is_some(), "tries again once the limit has passed");
    }

    #[test]
    fn session_ends_when_its_grant_expires() {
        let mut session = Session {
            info: SessionInfo {
                user_id: hex::encode([1u8; 16]),
                username: "doctor".into(),
                full_name: "Dr. A".into(),
                role: localdb::ROLE_MANAGER.into(),
                permissions: crate::roles::all(),
                is_admin: true,
                is_owner: false,
                online: false,
                offline_until: clock::now_unix() + 3600,
                billing: None,
                locked: false,
            },
            db: Connection::open_in_memory().unwrap(),
            key_version: 1,
            token: None,
            password: None,
            reconnect_not_before: 0,
            renew_not_before: 0,
            wrong_passwords: 0,
            data_epoch: next_data_epoch(),
            clock: clock::TrustedClock::new(clock::now_unix()),
            peer: None,
            closeouts: Default::default(),
        };
        assert!(session.access_left() > Duration::from_secs(3500));
        // The server's time at login was later than the system clock (turned back).
        session.clock = clock::TrustedClock::new(clock::now_unix() + 3600);
        assert_eq!(session.access_left(), Duration::ZERO);

        // Closing it removes the user's vault entry: the expired grant and the database key.
        let ctx = context("expired");
        let installation = Installation { id: [7; 16], secret: Zeroizing::new(vec![8; 32]) };
        installation.save(&ctx.data_dir).unwrap();
        let save_entry = |expires_at: i64| {
            let grant = proto::OfflineGrant {
                expires_at: Some(prost_types::Timestamp { seconds: expires_at, nanos: 0 }),
                ..Default::default()
            };
            let signed = proto::SignedOfflineGrant { grant: grant.encode_to_vec(), signature: Vec::new() };
            let key = DatabaseKey { version: 1, key: Zeroizing::new([9; KEY_LEN]) };
            let mut vault = Vault::load(&ctx.data_dir, &installation.id).unwrap();
            vault.upsert_user(&[1; 16], "doctor", "doctor-password", &KeyPair::generate(), &signed, &key).unwrap();
            vault.save().unwrap();
        };
        let has_entry = || Vault::load(&ctx.data_dir, &installation.id).unwrap().find("doctor").is_some();

        save_entry(session.info.offline_until);
        close_expired(&ctx, session);
        assert!(!has_entry(), "the expired entry is removed");

        // An entry a later online login renewed is kept.
        let now = clock::now_unix();
        save_entry(now + 3600);
        forget_expired_user(&ctx, "doctor", now).unwrap();
        assert!(has_entry(), "a renewed entry is kept");
    }

    /// A colleague added from the server's list can be picked here, but not log in
    /// here offline before their own first online login.
    #[test]
    fn member_added_from_the_server_cannot_log_in_offline() {
        let ctx = context("added-member");
        let installation = Installation { id: [7; 16], secret: Zeroizing::new(vec![8; 32]) };
        installation.save(&ctx.data_dir).unwrap();
        let db = localdb::create(&ctx.database_path(), &[9; KEY_LEN]).unwrap();
        localdb::record_login(&db, &[1; 16], "doctor", "Dr. A", localdb::ROLE_MANAGER, 100).unwrap();
        let mut vault = Vault::load(&ctx.data_dir, &installation.id).unwrap();
        let key = DatabaseKey { version: 1, key: Zeroizing::new([9; KEY_LEN]) };
        let signed = proto::SignedOfflineGrant::default();
        vault.upsert_user(&[1; 16], "doctor", "Doctor-passw0rd", &KeyPair::generate(), &signed, &key).unwrap();
        vault.save().unwrap();

        let colleague = MemberDetails {
            user_id: vec![2; 16],
            username: "colleague".into(),
            full_name: "Dr. B".into(),
            birth_date: String::new(),
            is_doctor: true,
        };
        save_member_details(&db, &[colleague]);
        assert!(localdb::list_users(&db).unwrap().iter().any(|u| u.username == "colleague" && u.is_doctor));
        drop(db);

        // Someone who logged in here gets as far as the password; the colleague does not.
        let offline = |username: &'static str, password: &'static str| {
            tauri::async_runtime::block_on(login(&ctx, username, password, false)).err().unwrap().key
        };
        assert_eq!(offline("doctor", "wrong-password"), "auth.errors.invalidCredentials");
        for password in ["Doctor-passw0rd", "wrong-password", " "] {
            assert_eq!(offline("colleague", password), "auth.errors.offlineNotAvailable");
        }
        assert!(Vault::load(&ctx.data_dir, &installation.id).unwrap().find("colleague").is_none());
    }

    #[test]
    fn online_session_renews_in_its_last_hour() {
        let now = clock::now_unix();
        let mut session = Session {
            info: SessionInfo {
                user_id: hex::encode([1u8; 16]),
                username: "doctor".into(),
                full_name: "Dr. A".into(),
                role: localdb::ROLE_MANAGER.into(),
                permissions: crate::roles::all(),
                is_admin: true,
                is_owner: false,
                online: true,
                offline_until: now + 2 * 3600,
                billing: None,
                locked: false,
            },
            db: Connection::open_in_memory().unwrap(),
            key_version: 1,
            token: Some(Zeroizing::new("token".into())),
            password: None,
            reconnect_not_before: 0,
            renew_not_before: 0,
            wrong_passwords: 0,
            data_epoch: next_data_epoch(),
            clock: clock::TrustedClock::new(now),
            peer: None,
            closeouts: Default::default(),
        };
        assert!(session.renew_request().is_none(), "more than an hour left");

        session.info.offline_until = now + 30 * 60;
        assert_eq!(session.renew_request().as_deref().map(String::as_str), Some("token"));
        assert!(session.renew_request().is_none(), "not again at every connectivity check");
        session.renew_not_before = now - 1;
        assert!(session.renew_request().is_some(), "tried again after the wait");

        session.apply_renewal(&RenewedAccess { expires_at: now + 48 * 3600, clock: clock::TrustedClock::new(now), peer: None });
        assert!(session.access_left() > Duration::from_secs(47 * 3600));
        session.renew_not_before = 0;
        assert!(session.renew_request().is_none(), "renewed");

        session.token = None;
        session.info.offline_until = now + 60;
        assert!(session.renew_request().is_none(), "an offline session reconnects instead");
    }

    #[test]
    fn rejected_token_goes_offline_to_log_in_again() {
        let now = clock::now_unix();
        let mut session = Session {
            info: SessionInfo {
                user_id: hex::encode([1u8; 16]),
                username: "doctor".into(),
                full_name: "Dr. A".into(),
                role: localdb::ROLE_MANAGER.into(),
                permissions: crate::roles::all(),
                is_admin: true,
                is_owner: false,
                online: true,
                offline_until: now + 36 * 3600,
                billing: None,
                locked: false,
            },
            db: Connection::open_in_memory().unwrap(),
            key_version: 1,
            token: Some(Zeroizing::new("token".into())),
            password: None,
            reconnect_not_before: 0,
            renew_not_before: 0,
            wrong_passwords: 0,
            data_epoch: next_data_epoch(),
            clock: clock::TrustedClock::new(now),
            peer: None,
            closeouts: Default::default(),
        };
        assert!(!session.go_offline(), "no password to log in again with");
        assert!(session.token().is_some());

        session.password = Some(ProtectedSecret::new("Doctor-passw0rd").unwrap());
        assert!(session.reconnect_request().is_none(), "an online session does not reconnect");
        assert!(session.go_offline());
        assert!(session.token().is_none() && !session.info.online);
        let request = session.reconnect_request().expect("logs in again with the kept password");
        assert_eq!(request.password.as_str(), "Doctor-passw0rd");
        assert!(session.is_waiting_for(&request));

        // Locked: the password is wiped, and the session waits offline for the unlock.
        session.token = Some(Zeroizing::new("token".into()));
        session.info.online = true;
        session.lock();
        assert!(session.password.is_none(), "wiped by the lock screen");
        assert!(session.go_offline());
        assert!(session.reconnect_request().is_none(), "no password until unlocked");
        session.unlock("Doctor-passw0rd").unwrap();
        assert!(!session.info.locked);
        assert_eq!(session.reconnect_request().unwrap().password.as_str(), "Doctor-passw0rd");

        session.token = Some(Zeroizing::new("token".into()));
        session.info.offline_until = now - 1;
        assert!(!session.go_offline(), "the grant has expired: the session ends instead");
    }

    #[test]
    fn too_many_attempts_is_translated_with_the_wait() {
        let message = server_error("resource_exhausted", TOO_MANY_ATTEMPTS);
        assert_eq!(message.key, "auth.errors.tooManyAttempts");
        assert_eq!(message.params.get("minutes"), Some(&serde_json::json!(15)));
    }
}

#[cfg(test)]
mod database_tests {
    use super::*;

    const CURRENT: [u8; KEY_LEN] = [1; KEY_LEN];
    const NEXT: [u8; KEY_LEN] = [2; KEY_LEN];

    /// A folder with a clinic database encrypted with `CURRENT` that holds one user.
    fn clinic(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dental-auth-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(localdb::DATABASE_FILE);
        let db = localdb::create(&path, &CURRENT).unwrap();
        localdb::record_login(&db, &[7; 16], "user7", "", localdb::ROLE_MANAGER, 1).unwrap();
        path
    }

    fn users(db: &Connection) -> i64 {
        db.query_row("SELECT count(*) FROM users", [], |row| row.get(0)).unwrap()
    }

    /// The files of the database's folder, sorted.
    fn files(path: &Path) -> Vec<String> {
        let mut names: Vec<_> =
            std::fs::read_dir(path.parent().unwrap()).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    /// DBA-027: the key fits but a migration fails. The database is not taken for another
    /// installation's: it stays as it is, and opens with its rows once the fault is gone.
    #[test]
    fn a_failed_migration_leaves_the_database_in_place() {
        for (name, key) in [("current", CURRENT), ("next", NEXT)] {
            let path = clinic(&format!("migration-{name}"));
            let db = localdb::open(&path, &CURRENT).unwrap();
            localdb::rekey(&db, &key).unwrap();
            // Migration 38 finds no table to change.
            db.execute_batch("ALTER TABLE appointments RENAME TO hidden; PRAGMA user_version = 37;").unwrap();
            drop(db);
            let before = std::fs::read(&path).unwrap();

            let error = open_and_rotate(&path, Some(&CURRENT), &NEXT).err().unwrap();
            assert_eq!(error.key, "auth.errors.databaseNotOpened", "{name}");
            assert_eq!(files(&path), [localdb::DATABASE_FILE], "{name}");
            assert!(std::fs::read(&path).unwrap() == before, "{name}: changed");

            let db = Connection::open(&path).unwrap();
            localdb::apply_key(&db, &key).unwrap();
            db.execute_batch("ALTER TABLE hidden RENAME TO appointments;").unwrap();
            drop(db);
            let db = open_and_rotate(&path, Some(&CURRENT), &NEXT).unwrap();
            assert_eq!(users(&db), 1, "{name}");
            assert_eq!(localdb::schema_version(&db, "main").unwrap(), localdb::latest_schema_version(), "{name}");
            assert!(!localdb::key_fits(&path, &CURRENT).unwrap(), "{name}: moved to the next key");
        }
    }

    /// Only a database neither key fits is put aside, whole, with the vault that may hold its key.
    #[test]
    fn a_database_of_another_key_is_put_aside_with_the_vault() {
        let path = clinic("aside");
        std::fs::write(path.with_file_name(VAULT_FILE), "the old keys").unwrap();
        let db = open_and_rotate(&path, Some(&[3; KEY_LEN]), &NEXT).unwrap();
        assert_eq!(users(&db), 0);
        std::fs::write(path.with_file_name(VAULT_FILE), "the new keys").unwrap();

        let names = files(&path);
        assert_eq!(names.len(), 4, "{names:?}");
        assert!(names[1].starts_with("clinic.db.unreadable-") && names[2] == format!("{}.vault", names[1]), "{names:?}");
        assert_eq!(users(&localdb::open(&path.with_file_name(&names[1]), &CURRENT).unwrap()), 1);
        assert_eq!(std::fs::read_to_string(path.with_file_name(&names[2])).unwrap(), "the old keys");
    }
}
