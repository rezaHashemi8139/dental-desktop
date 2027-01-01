mod api;
mod appointments;
mod assistant;
mod assistant_access;
mod assistant_booking;
mod assistant_dates;
mod assistant_history;
mod assistant_member_form;
mod assistant_payment;
mod assistant_photo;
mod assistant_run;
mod assistant_server;
mod assistant_suggestions;
mod assistant_tools;
mod assistant_voice;
mod auth;
mod backup;
mod billing;
mod calendar_events;
mod caps_lock;
mod clock;
mod closeout;
mod colleague_payments;
mod connectivity;
mod demo;
mod demo_sample;
mod device;
mod employment;
mod expense_summary;
mod expenses;
mod invoices;
mod lan;
mod lan_channel;
mod lan_chat;
mod lan_files;
mod lan_setting;
mod lan_share;
mod lan_sync;
mod languages;
mod localdb;
mod lockdown;
mod login_lockout;
mod medical_alerts;
mod member_queue;
mod members;
mod message;
mod name_match;
mod network_time;
mod paging;
mod patients;
mod payments;
mod peer_identity;
mod person;
mod phone_bridge;
mod phone_cards;
mod phone_channel;
mod phone_conversations;
mod phone_files;
#[cfg(test)]
mod phone_frames;
mod phone_guard;
mod phone_history;
mod phone_keys;
mod phone_link;
mod phone_media;
#[cfg(test)]
mod phone_test_host;
mod profile;
mod proto;
#[cfg(test)]
mod protocol_vectors;
mod reminders;
mod reports;
mod roles;
mod secure;
mod settings;
mod setup;
mod speech;
mod speech_model;
mod suppliers;
mod sync;
mod system_clock;
mod teeth;
mod treatment_fees;
mod treatment_types;
mod treatments_report;
mod update;
mod vault;
mod website_listing;
mod work_hours;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use auth::{BillingSession, ConnectionMode, Context, ReconnectError, RenewError, Session, SessionInfo};
use connectivity::{ConnectivityState, ConnectivityStatus, Watcher};
use message::Message;
use tauri::{AppHandle, Emitter, Manager, State};
use zeroize::Zeroizing;

/// Sent to the frontend when the session changes by itself (an offline session
/// reconnected); the payload is the new SessionInfo.
const SESSION_EVENT: &str = "session";
/// Sent when the session ended by itself: the server revoked access (or no longer
/// accepts the session's token: `end_rejected_session`), its grant expired
/// (`end_expired_session`), or too many wrong passwords were given for a database
/// action. The payload is the Message to show on the login screen.
const SESSION_ENDED_EVENT: &str = "session-ended";
/// The open session's expiry is checked at least this often, besides at its deadline:
/// timers may not fire on time across sleep, hibernation or clock changes.
const ACCESS_CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);
/// How often the LAN service is matched to the session (`watch_lan`), besides at once
/// at logout, lock and unlock.
const LAN_REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(1);
/// How often the clinic's computers that share their database compare it (`watch_lan_share`).
const LAN_SHARE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

/// The current login, if any. Only one user is logged in at a time.
struct AuthState {
    ctx: Context,
    watcher: Arc<Watcher>,
    session: Mutex<Option<Session>>,
    /// The clinic owner's restricted login (no subscription in force): only the
    /// subscription calls work. Never set together with `session`.
    billing: Mutex<Option<BillingSession>>,
    /// Held by login, setup, reconnecting, backups and clearing: they never overlap, since each may
    /// rotate the database key, write the vault or copy the database. A second request while one
    /// runs is refused instead of queued (no duplicate logins).
    busy: tauri::async_runtime::Mutex<()>,
    /// Sends the clinic's changes to the server and fetches the others' (sync.rs).
    syncer: sync::Syncer,
    /// The session user's live assistant conversations (assistant.rs), dropped on lock and logout.
    assistant: Mutex<assistant::Live>,
    /// When the assistant history was last purged, for the daily purge (`purge_assistant_daily`).
    assistant_purged: Mutex<Option<std::time::Instant>>,
    /// What the assistant's server takes from the session's user, as it last said (`note_media`).
    assistant_media: Mutex<Option<MediaAccess>>,
    assistant_server: assistant_server::Link,
    /// What turns Persian recordings into text on this computer (speech.rs), once it is downloaded.
    speech_model: speech_model::SpeechModel,
    /// New versions and forced updates (update.rs).
    updates: update::Updates,
    /// Colleagues on the local network (lan.rs): runs as the session's user (`refresh_lan`).
    lan: lan::Lan,
    /// For answering other computers about the shared database (`answer_lan`).
    lan_answers: Mutex<lan_sync::Cache>,
    /// The phone app's link to the session (phone_bridge.rs), started at setup (`start_phone_bridge`);
    /// None if it could not listen.
    phone: std::sync::OnceLock<phone_bridge::PhoneBridge>,
    demo: demo::Demo,
}

/// Photos and recordings the assistant takes from `user_id` now.
#[derive(Clone, PartialEq, Eq)]
struct MediaAccess {
    user_id: String,
    photos: usize,
    voice: bool,
}

/// The error for a call refused while the session is locked (`lock_session`).
const LOCKED_ERROR: &str = "auth.errors.locked";
/// A wrong password at the lock screen, with the tries left before the app locks as `{{left}}`.
const UNLOCK_WRONG_PASSWORD: &str = "account.lock.wrongPassword";

/// Runs `work` on the open session. For commands that read or change clinic data:
/// refused while the session is locked.
fn with_session<T>(state: &AuthState, work: impl FnOnce(&Session) -> Result<T, Message>) -> Result<T, Message> {
    let guard = state.session.lock().unwrap();
    work(unlocked(guard.as_ref())?)
}

/// The open full session, if it is not locked. A billing-only login is not one (it lives
/// in `AuthState.billing`), so it is refused as logged out.
fn unlocked(session: Option<&Session>) -> Result<&Session, Message> {
    let session = session.ok_or_else(|| Message::new("errors.notLoggedIn"))?;
    if session.info.locked {
        return Err(Message::new(LOCKED_ERROR));
    }
    Ok(session)
}

/// Runs `work` on the open session (`with_session`) if its user's role has
/// `permission` (roles.rs).
fn with_permission<T>(
    state: &AuthState,
    permission: &str,
    work: impl FnOnce(&Session) -> Result<T, Message>,
) -> Result<T, Message> {
    with_session(state, |session| {
        roles::require(&session.info, permission)?;
        work(session)
    })
}

/// The permission to save a record: `create` for a new one (no id), else `edit`.
fn save_permission(id: Option<&str>, create: &'static str, edit: &'static str) -> &'static str {
    if id.is_some() {
        edit
    } else {
        create
    }
}

/// Syncs in the background: after a local change, a login, and every connectivity
/// check while online. Never while this version must be updated first.
fn request_sync(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AuthState>();
        let online = state.session.lock().unwrap().as_ref().is_some_and(|s| s.token().is_some());
        if !online || state.updates.is_required() {
            // Nothing to send to yet; the change still counts as waiting.
            let _ = app.emit(sync::EVENT, state.syncer.status(&state.session));
            return;
        }
        run_sync(&app, &state).await;
    });
}

/// Syncs the open session now, and acts on a refusal that concerns the whole app.
async fn run_sync(app: &AppHandle, state: &AuthState) {
    let result = state
        .syncer
        .sync(&state.ctx.api, &state.session, |status| {
            let _ = app.emit(sync::EVENT, status);
        })
        .await;
    if let Err(e) = result {
        sync_failed(app, state, &e);
    }
}

/// Acts on a sync refusal that concerns the whole app.
fn sync_failed(app: &AppHandle, state: &AuthState, e: &sync::SyncError) {
    if e.is_update_required() {
        update_required_by_server(app, state);
    }
    if let Some(token) = e.rejected_token() {
        end_rejected_session(app, state, token);
    }
}

/// The server refused a call because this version is too old.
fn update_required_by_server(app: &AppHandle, state: &AuthState) {
    if state.updates.server_requires_update() {
        let _ = app.emit(update::EVENT, state.updates.status());
    }
}

/// Which speech model is here and which one the server offers.
#[tauri::command]
fn speech_model_status(state: State<'_, AuthState>) -> speech_model::SpeechStatus {
    state.speech_model.status(state.ctx.in_demo())
}

/// Downloads the speech model the server offers; for whoever may use the assistant, which it is for.
#[tauri::command]
async fn install_speech_model(app: AppHandle, state: State<'_, AuthState>) -> Result<(), Message> {
    with_permission(&state, roles::AI_USE, |_| Ok(()))?;
    download_speech_model(&app, &state).await
}

/// Downloads the speech model, whoever asked for it; this window and the phone show how far it is.
async fn download_speech_model(app: &AppHandle, state: &AuthState) -> Result<(), Message> {
    /// Often enough for the phone's progress bar.
    const PHONE_STEP_PERCENT: u64 = 5;
    let tell = || {
        let status = state.speech_model.status(state.ctx.in_demo());
        match status.downloading {
            None | Some(0) => tell_phone_status(app, state),
            Some(percent) if percent % PHONE_STEP_PERCENT == 0 => {
                if let Some(phone) = connected_phone(state) {
                    phone.send_passing(&phone_status(app));
                }
            }
            Some(_) => {}
        }
        let _ = app.emit(speech_model::EVENT, status);
    };
    // The files of an offer are gone once the server has a newer one.
    check_speech_model(app, state).await;
    state.speech_model.install(&state.ctx.api, tell).await?;
    // Before the phone hears that its request is done: from then on it may record.
    read_media(app, state).await;
    Ok(())
}

/// Asks the server which speech model it offers, and tells this window and the phone if that is news.
async fn check_speech_model(app: &AppHandle, state: &AuthState) {
    let before = state.speech_model.status(state.ctx.in_demo());
    state.speech_model.check(&state.ctx.api, &state.ctx.signing_public_key).await;
    let status = state.speech_model.status(state.ctx.in_demo());
    if status != before {
        let _ = app.emit(speech_model::EVENT, status);
        tell_phone_status(app, state);
    }
}

#[tauri::command]
fn update_status(state: State<'_, AuthState>) -> update::UpdateStatus {
    state.updates.status()
}

/// Looks for a new version now.
#[tauri::command]
async fn check_for_update(app: AppHandle, state: State<'_, AuthState>) -> Result<update::UpdateStatus, Message> {
    check_updates(&app, &state).await;
    Ok(state.updates.status())
}

/// Not in demo mode: the updater asks the server by itself, not through `Api`.
async fn check_updates(app: &AppHandle, state: &AuthState) {
    if !state.ctx.in_demo() {
        state.updates.check(app, state.ctx.api.base_url()).await;
    }
}

/// Installs the version found by the last check. Logs out first, so the database
/// is closed and locked before the installer replaces the app; changes not synced
/// yet stay marked in it and are sent after the restart.
#[tauri::command]
async fn install_update(app: AppHandle, state: State<'_, AuthState>) -> Result<(), Message> {
    refuse_in_demo(&state)?;
    let Ok(_busy) = state.busy.try_lock() else {
        return Err(Message::new("auth.errors.busy"));
    };
    let open = state.session.lock().unwrap().is_some() || state.billing.lock().unwrap().is_some();
    if open {
        end_sessions(&state).await;
        let _ = app.emit(SESSION_ENDED_EVENT, Message::new("update.loggedOut"));
    }
    state.updates.install(&app).await
}

#[tauri::command]
fn sync_status(state: State<'_, AuthState>) -> sync::SyncStatus {
    state.syncer.status(&state.session)
}

/// Syncs now (the "sync" button), in the background; progress comes as "sync" events.
#[tauri::command]
fn sync_now(app: AppHandle) {
    request_sync(&app);
}

/// A page of the patients (see patients::list_patients), those with an appointment in
/// [day_start, day_end) (unix milliseconds) first if the role may see appointments, and
/// those who owe something marked if it may see finances.
#[tauri::command]
fn list_patients(
    state: State<'_, AuthState>,
    query: String,
    page: u32,
    page_size: u32,
    day_start: i64,
    day_end: i64,
) -> Result<patients::PatientPage, Message> {
    with_permission(&state, roles::PATIENTS_VIEW, |session| {
        let day = roles::can(&session.info, roles::APPOINTMENTS_VIEW).then_some(day_start..day_end);
        let mut listed = patients::list_patients(&session.db, &query, page, page_size, day)?;
        payments::mark_debtors(&session.db, &session.info, &mut listed.patients)?;
        Ok(listed)
    })
}

#[tauri::command]
fn get_patient(state: State<'_, AuthState>, id: String) -> Result<Option<patients::PatientRecord>, Message> {
    let Ok(id) = hex::decode(&id) else { return Ok(None) };
    with_permission(&state, roles::PATIENTS_VIEW, |session| patients::get_patient(&session.db, &id))
}

/// Adds or updates a patient (see patients::save_patient) and syncs it.
#[tauri::command]
fn save_patient(
    app: AppHandle,
    state: State<'_, AuthState>,
    id: Option<String>,
    patient: patients::PatientInput,
) -> Result<patients::PatientRecord, Message> {
    let saved = with_session(&state, |session| {
        let new = patients::is_new_patient(&session.db, id.as_deref(), &patient)?;
        roles::require(&session.info, if new { roles::PATIENTS_CREATE } else { roles::PATIENTS_EDIT })?;
        patients::save_patient(&session.db, id.as_deref(), &patient, clock::now_millis())
    })?;
    request_sync(&app);
    Ok(saved)
}

#[tauri::command]
fn list_treatments(state: State<'_, AuthState>, patient_id: String) -> Result<Vec<patients::TreatmentRecord>, Message> {
    with_permission(&state, roles::TREATMENTS_VIEW, |session| patients::list_treatments(&session.db, &patient_id))
}

/// The treatment types pulled from the server, inactive ones included, to pick a treatment's type from.
#[tauri::command]
fn list_treatment_types(state: State<'_, AuthState>) -> Result<Vec<treatment_types::TreatmentType>, Message> {
    with_permission(&state, roles::TREATMENTS_VIEW, |session| treatment_types::list(&session.db))
}

/// Adds (no `id`, recorded by the user logged in on this computer) or updates a
/// treatment and syncs it. Its `fee` (None: no fee), with its discount, stays on this computer
/// (treatment_fees.rs); it is checked first, so a fee that cannot be set leaves
/// the treatment unsaved. Without the permission to record fees, `fee` is ignored
/// and the treatment keeps the one it has.
#[tauri::command]
fn save_treatment(
    app: AppHandle,
    state: State<'_, AuthState>,
    id: Option<String>,
    treatment: patients::TreatmentInput,
    fee: Option<treatment_fees::FeeInput>,
) -> Result<patients::TreatmentRecord, Message> {
    let computer_name = device::computer_name();
    let permission = save_permission(id.as_deref(), roles::TREATMENTS_CREATE, roles::TREATMENTS_EDIT);
    let saved = with_permission(&state, permission, |session| {
        let with_fee = roles::can(&session.info, roles::FINANCE_RECORD);
        if with_fee {
            treatment_fees::check(&session.db, &session.info, id.as_deref(), fee)?;
        }
        let now = clock::now_millis();
        let recorder = patients::Recorder { user_id: &session.info.user_id, computer_name: &computer_name };
        let saved = patients::save_treatment(&session.db, id.as_deref(), &treatment, &recorder, now)?;
        if with_fee {
            treatment_fees::set(&session.db, &session.info, &saved.id, fee, now)?;
        }
        Ok(saved)
    })?;
    request_sync(&app);
    Ok(saved)
}

/// The clinic's members known on this computer: who may have performed a treatment.
#[tauri::command]
fn list_local_users(state: State<'_, AuthState>) -> Result<Vec<localdb::LocalUser>, Message> {
    with_session(&state, |session| {
        localdb::list_users(&session.db).map_err(|e| Message::error("errors.unknown", e))
    })
}

/// Copies the members' details from the server to this computer's users (the home
/// calendar's birthdays, who is a doctor), so one set elsewhere shows without
/// logging in again. Online sessions only; offline, or if the server does not
/// answer, nothing changes.
#[tauri::command]
async fn refresh_member_details(state: State<'_, AuthState>) -> Result<(), Message> {
    let Some(token) = with_session(&state, |session| Ok(session.token().map(str::to_owned)))? else {
        return Ok(());
    };
    let token = Zeroizing::new(token);
    match auth::member_details(&state.ctx, &token).await {
        Ok(members) => with_session(&state, |session| {
            auth::save_member_details(&session.db, &members);
            Ok(())
        }),
        Err(e) => {
            eprintln!("Member details not refreshed: {e}");
            Ok(())
        }
    }
}

// --- Working hours (work_hours.rs): local only, never synced -----------------

/// `user_id`'s working hours that started in [from, to) (unix milliseconds), and
/// their notes of the days in [from_day, to_day) ("YYYY-MM-DD").
#[tauri::command]
fn list_work_hours(
    state: State<'_, AuthState>,
    user_id: String,
    from: i64,
    to: i64,
    from_day: String,
    to_day: String,
) -> Result<work_hours::WorkHoursList, Message> {
    with_session(&state, |session| {
        work_hours::check_view(&session.info, &user_id)?;
        work_hours::list(&session.db, &user_id, (from, to), (&from_day, &to_day))
    })
}

/// Sets `user_id`'s notes for `day` ("YYYY-MM-DD"); empty notes remove them.
#[tauri::command]
fn save_work_day_note(
    state: State<'_, AuthState>,
    user_id: String,
    day: String,
    notes: String,
) -> Result<work_hours::DayNote, Message> {
    with_session(&state, |session| {
        work_hours::save_day_note(&session.db, &session.info, &user_id, &day, &notes, clock::now_millis())
    })
}

/// The working hours in [from, to) (unix milliseconds) of every user the logged-in
/// user may see (`work_hours::check_view`).
#[tauri::command]
fn work_hours_summary(state: State<'_, AuthState>, from: i64, to: i64) -> Result<Vec<work_hours::UserTotal>, Message> {
    with_session(&state, |session| {
        let mut totals = work_hours::summary(&session.db, (from, to))?;
        totals.retain(|total| work_hours::check_view(&session.info, &total.user_id).is_ok());
        Ok(totals)
    })
}

/// Adds (no `id`) or changes an entry of working hours.
#[tauri::command]
fn save_work_hours(
    state: State<'_, AuthState>,
    id: Option<String>,
    entry: work_hours::WorkHoursInput,
) -> Result<work_hours::WorkHoursRecord, Message> {
    with_session(&state, |session| {
        work_hours::save(&session.db, &session.info, id.as_deref(), &entry, clock::now_millis())
    })
}

/// Replaces `user_id`'s entries of the day [from, to) (its local midnights) with
/// `entries`: all or none.
#[tauri::command]
fn replace_work_day(
    state: State<'_, AuthState>,
    user_id: String,
    from: i64,
    to: i64,
    entries: Vec<work_hours::EntryTimes>,
) -> Result<Vec<work_hours::WorkHoursRecord>, Message> {
    with_session(&state, |session| {
        work_hours::replace_day(&session.db, &session.info, &user_id, (from, to), &entries, clock::now_millis())
    })
}

/// Records `user_id`'s exit at `at`, cut at the local `midnights` since their entry.
#[tauri::command]
fn clock_out(
    state: State<'_, AuthState>,
    user_id: String,
    at: i64,
    midnights: Vec<i64>,
) -> Result<Vec<work_hours::WorkHoursRecord>, Message> {
    with_session(&state, |session| {
        work_hours::clock_out(&session.db, &session.info, &user_id, at, &midnights, clock::now_millis())
    })
}

#[tauri::command]
fn delete_work_hours(state: State<'_, AuthState>, id: String) -> Result<(), Message> {
    with_session(&state, |session| {
        work_hours::delete(&session.db, &session.info, &id)
    })
}

// --- Reminders on the home calendar (reminders.rs): local only, never synced -

/// The reminders the logged-in user can see of the days in [from_day, to_day) ("YYYY-MM-DD").
#[tauri::command]
fn list_reminders(
    state: State<'_, AuthState>,
    from_day: String,
    to_day: String,
) -> Result<Vec<reminders::Reminder>, Message> {
    with_session(&state, |session| reminders::list(&session.db, &session.info, &from_day, &to_day))
}

/// Adds a reminder by the logged-in user on `day` ("YYYY-MM-DD"); a `private` one only they see.
#[tauri::command]
fn add_reminder(
    state: State<'_, AuthState>,
    day: String,
    text: String,
    private: bool,
) -> Result<reminders::Reminder, Message> {
    with_session(&state, |session| reminders::add(&session.db, &session.info, &day, &text, private, clock::now_millis()))
}

#[tauri::command]
fn delete_reminder(state: State<'_, AuthState>, id: String) -> Result<(), Message> {
    with_session(&state, |session| reminders::delete(&session.db, &session.info, &id))
}

// --- Patient payments and refunds (payments.rs): financial, local only -----

/// A patient's payments and refunds, newest first, with their totals.
#[tauri::command]
fn list_payments(state: State<'_, AuthState>, patient_id: String) -> Result<payments::PaymentList, Message> {
    with_permission(&state, roles::FINANCE_VIEW, |session| payments::list(&session.db, &patient_id))
}

/// Records (no `id`) or changes a payment or refund.
#[tauri::command]
fn save_payment(
    state: State<'_, AuthState>,
    id: Option<String>,
    payment: payments::PaymentInput,
) -> Result<payments::PaymentRecord, Message> {
    with_permission(&state, roles::FINANCE_RECORD, |session| {
        payments::save(&session.db, &session.info, id.as_deref(), &payment, clock::now_millis())
    })
}

#[tauri::command]
fn delete_payment(state: State<'_, AuthState>, id: String) -> Result<(), Message> {
    with_permission(&state, roles::FINANCE_RECORD, |session| payments::delete(&session.db, &session.info, &id))
}

/// A patient's debts: the fees of their treatments, with their total.
#[tauri::command]
fn list_treatment_fees(state: State<'_, AuthState>, patient_id: String) -> Result<treatment_fees::FeeList, Message> {
    with_permission(&state, roles::FINANCE_VIEW, |session| treatment_fees::list(&session.db, &patient_id))
}

// --- Clinic expenses (expenses.rs, invoices.rs, expense_summary.rs): financial, local only -

#[tauri::command]
fn list_expense_categories(state: State<'_, AuthState>) -> Result<Vec<expenses::Category>, Message> {
    with_permission(&state, roles::EXPENSES_VIEW, |session| expenses::list_categories(&session.db))
}

/// Makes an expense category (no `id`), or renames one.
#[tauri::command]
fn save_expense_category(state: State<'_, AuthState>, id: Option<String>, name: String) -> Result<expenses::Category, Message> {
    with_permission(&state, roles::EXPENSES_RECORD, |session| {
        expenses::save_category(&session.db, id.as_deref(), &name, clock::now_millis())
    })
}

#[tauri::command]
fn delete_expense_category(state: State<'_, AuthState>, id: String) -> Result<(), Message> {
    with_permission(&state, roles::EXPENSES_RECORD, |session| expenses::delete_category(&session.db, &id))
}

#[tauri::command]
fn list_expenses(state: State<'_, AuthState>, filter: expenses::ExpenseFilter) -> Result<expenses::ExpensePage, Message> {
    with_permission(&state, roles::EXPENSES_VIEW, |session| expenses::list(&session.db, &filter))
}

/// Records (no `id`) or changes an expense.
#[tauri::command]
fn save_expense(
    state: State<'_, AuthState>,
    id: Option<String>,
    expense: expenses::ExpenseInput,
) -> Result<expenses::ExpenseRecord, Message> {
    with_permission(&state, roles::EXPENSES_RECORD, |session| {
        expenses::save(&session.db, &session.info, id.as_deref(), &expense, clock::now_millis())
    })
}

#[tauri::command]
fn delete_expense(state: State<'_, AuthState>, id: String) -> Result<(), Message> {
    with_permission(&state, roles::EXPENSES_RECORD, |session| expenses::delete(&session.db, &session.info, &id))
}

/// What was paid in [from, to) (unix milliseconds), and what is owed to suppliers now.
/// Payments to colleagues count only for a role that may see them all.
#[tauri::command]
fn expense_summary(state: State<'_, AuthState>, from: i64, to: i64) -> Result<expense_summary::Summary, Message> {
    with_permission(&state, roles::EXPENSES_VIEW, |session| {
        let with_colleagues = roles::can(&session.info, roles::COLLEAGUE_PAYMENTS_VIEW_ALL);
        expense_summary::summary(&session.db, from, to, with_colleagues)
    })
}

/// Payments to colleagues in a period: everyone's, or only the user's own, as their role allows.
#[tauri::command]
fn list_colleague_payments(
    state: State<'_, AuthState>,
    filter: colleague_payments::ColleaguePaymentFilter,
) -> Result<colleague_payments::ColleaguePaymentList, Message> {
    with_session(&state, |session| colleague_payments::list(&session.db, &session.info, &filter))
}

/// Records (no `id`) or changes a payment to a colleague.
#[tauri::command]
fn save_colleague_payment(
    state: State<'_, AuthState>,
    id: Option<String>,
    payment: colleague_payments::ColleaguePaymentInput,
) -> Result<colleague_payments::ColleaguePayment, Message> {
    with_permission(&state, roles::COLLEAGUE_PAYMENTS_RECORD, |session| {
        colleague_payments::save(&session.db, &session.info, id.as_deref(), &payment, clock::now_millis())
    })
}

#[tauri::command]
fn delete_colleague_payment(state: State<'_, AuthState>, id: String) -> Result<(), Message> {
    with_permission(&state, roles::COLLEAGUE_PAYMENTS_RECORD, |session| colleague_payments::delete(&session.db, &id))
}

#[tauri::command]
fn list_invoices(state: State<'_, AuthState>, filter: invoices::InvoiceFilter) -> Result<invoices::InvoicePage, Message> {
    with_permission(&state, roles::EXPENSES_VIEW, |session| invoices::list(&session.db, &filter))
}

#[tauri::command]
fn invoice_details(state: State<'_, AuthState>, id: String) -> Result<invoices::InvoiceDetails, Message> {
    with_permission(&state, roles::EXPENSES_VIEW, |session| invoices::details(&session.db, &id))
}

/// Records (no `id`) or changes a supplier's invoice; picking its supplier needs seeing them.
#[tauri::command]
fn save_invoice(
    state: State<'_, AuthState>,
    id: Option<String>,
    invoice: invoices::InvoiceInput,
) -> Result<invoices::InvoiceSummary, Message> {
    with_permission(&state, roles::EXPENSES_RECORD, |session| {
        roles::require(&session.info, roles::SUPPLIERS_VIEW)?;
        invoices::save(&session.db, &session.info, id.as_deref(), &invoice, clock::now_millis())
    })
}

#[tauri::command]
fn cancel_invoice(state: State<'_, AuthState>, id: String) -> Result<invoices::InvoiceSummary, Message> {
    with_permission(&state, roles::EXPENSES_RECORD, |session| {
        invoices::cancel(&session.db, &session.info, &id, clock::now_millis())
    })
}

#[tauri::command]
fn delete_invoice(state: State<'_, AuthState>, id: String) -> Result<(), Message> {
    with_permission(&state, roles::EXPENSES_RECORD, |session| {
        invoices::delete(&session.db, &session.info, &id, clock::now_millis())
    })
}

/// Records (no `id`) or changes a payment of a supplier's invoice.
#[tauri::command]
fn save_invoice_payment(
    state: State<'_, AuthState>,
    id: Option<String>,
    payment: invoices::PaymentInput,
) -> Result<invoices::Payment, Message> {
    with_permission(&state, roles::EXPENSES_RECORD, |session| {
        invoices::save_payment(&session.db, &session.info, id.as_deref(), &payment, clock::now_millis())
    })
}

#[tauri::command]
fn delete_invoice_payment(state: State<'_, AuthState>, id: String) -> Result<(), Message> {
    with_permission(&state, roles::EXPENSES_RECORD, |session| {
        invoices::delete_payment(&session.db, &session.info, &id, clock::now_millis())
    })
}

/// What the clinic owes each supplier with invoices.
#[tauri::command]
fn supplier_balances(state: State<'_, AuthState>) -> Result<Vec<invoices::SupplierBalance>, Message> {
    with_permission(&state, roles::EXPENSES_VIEW, |session| invoices::supplier_balances(&session.db))
}

/// The units already written on invoice items, to pick from.
#[tauri::command]
fn invoice_units(state: State<'_, AuthState>) -> Result<Vec<String>, Message> {
    with_permission(&state, roles::EXPENSES_VIEW, |session| invoices::units(&session.db))
}

// --- Reports (reports.rs, treatments_report.rs): financial, local only ------

/// The period split at `edges` (unix milliseconds, a day or month apart), compared with [previous_from, edges[0]).
#[tauri::command]
fn financial_report(state: State<'_, AuthState>, edges: Vec<i64>, previous_from: i64) -> Result<reports::Report, Message> {
    with_permission(&state, roles::REPORTS_VIEW, |session| reports::report(&session.db, &edges, previous_from))
}

#[tauri::command]
fn treatments_report(
    state: State<'_, AuthState>,
    filter: treatments_report::Filter,
) -> Result<treatments_report::TreatmentsReport, Message> {
    with_permission(&state, roles::REPORTS_TREATMENTS, |session| treatments_report::report(&session.db, &filter))
}

// --- Suppliers (suppliers.rs): their details synced and shared with other clinics -

/// Every supplier of the clinic matching `query`, e.g. to pick one.
#[tauri::command]
fn list_suppliers(state: State<'_, AuthState>, query: String) -> Result<Vec<suppliers::Supplier>, Message> {
    with_permission(&state, roles::SUPPLIERS_VIEW, |session| suppliers::list(&session.db, &query))
}

/// Page `page` (from 1) of the clinic's suppliers matching `query`.
#[tauri::command]
fn supplier_page(
    state: State<'_, AuthState>,
    query: String,
    page: u32,
    page_size: u32,
) -> Result<suppliers::SupplierPage, Message> {
    with_permission(&state, roles::SUPPLIERS_VIEW, |session| suppliers::page(&session.db, &query, page, page_size))
}

/// Adds a supplier typed here (no `id`), or changes one; the next sync sends it.
#[tauri::command]
fn save_supplier(
    app: AppHandle,
    state: State<'_, AuthState>,
    id: Option<String>,
    supplier: suppliers::SupplierInput,
) -> Result<suppliers::Supplier, Message> {
    let saved = with_permission(&state, roles::SUPPLIERS_MANAGE, |session| {
        suppliers::save(&session.db, id.as_deref(), &supplier, clock::now_millis())
    })?;
    request_sync(&app);
    Ok(saved)
}

/// Deletes a supplier without invoices from the clinic's list. Local only.
#[tauri::command]
fn delete_supplier(state: State<'_, AuthState>, id: String) -> Result<(), Message> {
    with_permission(&state, roles::SUPPLIERS_MANAGE, |session| suppliers::delete(&session.db, &id, clock::now_millis()))
}

/// Iran's provinces and cities for a supplier's city: fetched while online and kept,
/// so they are there offline too (empty until fetched once).
#[tauri::command]
async fn supplier_cities(state: State<'_, AuthState>) -> Result<Vec<setup::Province>, Message> {
    let online = with_permission(&state, roles::SUPPLIERS_VIEW, |session| Ok(session.token().is_some()))?;
    if online {
        if let Ok(provinces) = setup::cities(&state.ctx).await {
            with_session(&state, |session| suppliers::store_cities(&session.db, &provinces))?;
            return Ok(provinces);
        }
    }
    with_session(&state, |session| suppliers::cached_cities(&session.db))
}

/// The online session's token for searching suppliers on the server.
fn supplier_search_token(state: &AuthState) -> Result<Zeroizing<String>, Message> {
    with_permission(state, roles::SUPPLIERS_MANAGE, |session| {
        session.token().map(|token| Zeroizing::new(token.to_owned())).ok_or_else(|| Message::new("suppliers.errors.needsServer"))
    })
}

/// Page `page` of the server's suppliers matching `query` that are not in the clinic's list.
async fn find_suppliers(
    app: &AppHandle,
    state: &AuthState,
    token: &str,
    query: &str,
    page: u32,
) -> Result<suppliers::FoundPage, Message> {
    let request = suppliers::search_request(query, page)?;
    match state.ctx.api.search_suppliers(token, &request).await {
        Ok(response) => with_session(state, |session| suppliers::found_from_proto(&session.db, response)),
        Err(api::ApiError::Network(e)) => Err(Message::error("errors.network", e)),
        Err(api::ApiError::Server { code, reason }) => {
            let error = auth::server_error(&code, &reason);
            check_server_error(app, state, token, &error);
            Err(error)
        }
    }
}

/// Searches the suppliers other clinics added (online only), to add one instead of typing it.
#[tauri::command]
async fn search_suppliers(
    app: AppHandle,
    state: State<'_, AuthState>,
    query: String,
    page: u32,
) -> Result<suppliers::FoundPage, Message> {
    let token = supplier_search_token(&state)?;
    find_suppliers(&app, &state, &token, &query, page).await
}

/// Adds a supplier found with `search_suppliers` to the clinic's list.
#[tauri::command]
fn add_found_supplier(
    app: AppHandle,
    state: State<'_, AuthState>,
    supplier: suppliers::FoundInput,
) -> Result<suppliers::Supplier, Message> {
    let added = with_permission(&state, roles::SUPPLIERS_MANAGE, |session| {
        suppliers::add_found(&session.db, &supplier, clock::now_millis())
    })?;
    request_sync(&app);
    Ok(added)
}

/// The supplier that the server says the supplier `id` duplicates: here already, or on the server.
#[tauri::command]
async fn find_existing_supplier(
    app: AppHandle,
    state: State<'_, AuthState>,
    id: String,
) -> Result<suppliers::FoundSupplier, Message> {
    let (query, existing, local) = with_permission(&state, roles::SUPPLIERS_MANAGE, |session| {
        let (query, existing) = suppliers::existing_query(&session.db, &id)?;
        let local = suppliers::local_found(&session.db, &existing)?;
        Ok((query, existing, local))
    })?;
    if let Some(found) = local {
        return Ok(found);
    }
    let token = supplier_search_token(&state)?;
    find_suppliers(&app, &state, &token, &query, 1)
        .await?
        .suppliers
        .into_iter()
        .find(|found| found.id == existing)
        .ok_or_else(|| Message::new("suppliers.errors.existingNotFound"))
}

/// Uses `existing` (from `find_existing_supplier`) instead of the refused supplier `id`.
#[tauri::command]
fn use_existing_supplier(
    app: AppHandle,
    state: State<'_, AuthState>,
    id: String,
    existing: suppliers::FoundInput,
) -> Result<suppliers::Supplier, Message> {
    let used = with_permission(&state, roles::SUPPLIERS_MANAGE, |session| {
        suppliers::use_existing(&session.db, &id, &existing, clock::now_millis())
    })?;
    request_sync(&app);
    Ok(used)
}

/// Adds a user to the clinic on the server (members.rs), then to this computer's
/// users at once, so their hours can be recorded before they ever log in here.
/// Offline, or when the server cannot be reached, they wait on this computer
/// (member_queue.rs) and the next sync sends them. Any clinic member whose role allows it may add one.
#[tauri::command]
async fn create_member(
    app: AppHandle,
    state: State<'_, AuthState>,
    member: members::MemberInput,
) -> Result<members::AddedMember, Message> {
    let token = with_permission(&state, roles::EMPLOYEES_ADD, |session| {
        Ok(session.token().map(|token| Zeroizing::new(token.to_owned())))
    })?;
    let Some(token) = token else {
        return queue_member(&app, &state, &member);
    };
    let request = members::create_request(&member)?;
    let created = match members::create(&state.ctx.api, &token, &request).await {
        Ok(created) => created,
        Err(api::ApiError::Network(_)) => return queue_member(&app, &state, &member),
        Err(e) => {
            let message = members::api_error(e);
            check_server_error(&app, &state, &token, &message);
            return Err(message);
        }
    };
    save_added_member(&state, &created);
    Ok(members::AddedMember::Created(created))
}

/// Keeps a user added without the server until the next sync (member_queue.rs).
fn queue_member(app: &AppHandle, state: &AuthState, member: &members::MemberInput) -> Result<members::AddedMember, Message> {
    let queued = with_session(state, |session| member_queue::queue(&session.db, member, clock::now_millis()))?;
    request_sync(app);
    Ok(members::AddedMember::Queued(queued))
}

/// The account the server has for an identification code, so the person is added
/// as they are; None if they have none yet. Online sessions only.
#[tauri::command]
async fn find_member(
    app: AppHandle,
    state: State<'_, AuthState>,
    identity: String,
) -> Result<Option<members::FoundMember>, Message> {
    let token = member_token(&state)?;
    members::find(&state.ctx.api, &token, &identity).await.inspect_err(|e| check_server_error(&app, &state, &token, e))
}

/// Gives an account `find_member` returned access to the clinic, then adds it to
/// this computer's users. Online sessions only.
#[tauri::command]
async fn add_found_member(
    app: AppHandle,
    state: State<'_, AuthState>,
    user_id: String,
) -> Result<members::CreatedMember, Message> {
    let token = member_token(&state)?;
    let added = members::add_found(&state.ctx.api, &token, &user_id)
        .await
        .inspect_err(|e| check_server_error(&app, &state, &token, e))?;
    save_added_member(&state, &added);
    Ok(added)
}

/// Users added without the server, waiting for a sync or refused by it. Clinic admins only.
#[tauri::command]
fn list_pending_members(state: State<'_, AuthState>) -> Result<Vec<member_queue::PendingMember>, Message> {
    with_permission(&state, roles::EMPLOYEES_ADD, |session| {
        if !session.info.is_admin {
            return Err(Message::new("members.errors.notAdmin"));
        }
        member_queue::list(&session.db)
    })
}

/// Drops a user who was not sent to the server yet. Clinic admins only.
#[tauri::command]
fn delete_pending_member(app: AppHandle, state: State<'_, AuthState>, id: String) -> Result<(), Message> {
    with_permission(&state, roles::EMPLOYEES_ADD, |session| {
        if !session.info.is_admin {
            return Err(Message::new("members.errors.notAdmin"));
        }
        member_queue::delete(&session.db, &id)
    })?;
    // The waiting and refused counts change.
    let _ = app.emit(sync::EVENT, state.syncer.status(&state.session));
    Ok(())
}

/// Copies a user just added on the server to this computer's users. If the session
/// closed meanwhile, the next login lists them anyway.
fn save_added_member(state: &AuthState, created: &members::CreatedMember) {
    let stored = with_session(state, |session| {
        members::save(&session.db, created, clock::now_unix()).map_err(|e| Message::error("errors.unknown", e))
    });
    if let Err(e) = stored {
        eprintln!("User added, but not to this computer's users: {} {:?}", e.key, e.params);
    }
}

/// The token of an online session whose role may add users; otherwise
/// `members.errors.needsServer`.
fn member_token(state: &AuthState) -> Result<Zeroizing<String>, Message> {
    with_permission(state, roles::EMPLOYEES_ADD, |session| {
        session.token().map(|token| Zeroizing::new(token.to_owned())).ok_or_else(|| Message::new("members.errors.needsServer"))
    })
}

/// The token of an online session that passes `check`, for changing a member's
/// account; otherwise `members.errors.needsServer`.
fn edit_token(state: &AuthState, check: fn(&SessionInfo) -> Result<(), Message>) -> Result<Zeroizing<String>, Message> {
    with_session(state, |session| {
        check(&session.info)?;
        session.token().map(|token| Zeroizing::new(token.to_owned())).ok_or_else(|| Message::new("members.errors.needsServer"))
    })
}

/// Copies a member's account, as the server just stored it, to this computer's
/// users. If the session closed meanwhile, the next login copies it anyway.
fn save_changed_member(state: &AuthState, member: &localdb::MemberDetails) {
    let saved = with_session(state, |session| {
        localdb::set_member_details(&session.db, std::slice::from_ref(member)).map_err(|e| Message::error("errors.unknown", e))
    });
    if let Err(e) = saved {
        eprintln!("Member changed, but not saved on this computer: {} {:?}", e.key, e.params);
    }
}

/// The details of a colleague who has not registered yet (members.rs), to change
/// them. Roles that may edit colleagues, online.
#[tauri::command]
async fn member_profile(
    app: AppHandle,
    state: State<'_, AuthState>,
    user_id: String,
) -> Result<members::MemberInput, Message> {
    let token = edit_token(&state, members::check_edit)?;
    members::profile(&state.ctx, &token, &user_id).await.inspect_err(|e| check_server_error(&app, &state, &token, e))
}

/// Changes every detail of a colleague who has not registered yet (members.rs),
/// then this computer's copy at once. Roles that may edit colleagues, online.
#[tauri::command]
async fn update_member(
    app: AppHandle,
    state: State<'_, AuthState>,
    user_id: String,
    member: members::MemberInput,
) -> Result<(), Message> {
    let token = edit_token(&state, members::check_edit)?;
    let stored = members::update(&state.ctx, &token, &user_id, &member)
        .await
        .inspect_err(|e| check_server_error(&app, &state, &token, e))?;
    save_changed_member(&state, &stored);
    Ok(())
}

/// Marks a registered colleague's account as a doctor or not (members.rs), then this
/// computer's copy at once: only doctors can be picked as having performed a
/// treatment. A doctor needs a medical council code: sent here when none is on file.
/// The clinic owner, online. Returns the flag as stored.
#[tauri::command]
async fn set_member_doctor(
    app: AppHandle,
    state: State<'_, AuthState>,
    user_id: String,
    is_doctor: bool,
    medical_code: String,
) -> Result<bool, Message> {
    let token = edit_token(&state, members::check_set_doctor)?;
    let stored = members::set_doctor(&state.ctx, &token, &user_id, is_doctor, &medical_code)
        .await
        .inspect_err(|e| check_server_error(&app, &state, &token, e))?;
    save_changed_member(&state, &stored);
    Ok(stored.is_doctor)
}

// --- Employment (employment.rs): kept on the server, which enforces it ---------

/// The token of an online session that passes `check`; otherwise `employees.errors.needsServer`.
fn employment_token(state: &AuthState, check: fn(&SessionInfo) -> Result<(), Message>) -> Result<Zeroizing<String>, Message> {
    with_session(state, |session| {
        check(&session.info)?;
        session
            .token()
            .map(|token| Zeroizing::new(token.to_owned()))
            .ok_or_else(|| Message::new("employees.errors.needsServer"))
    })
}

/// Everyone who works or worked at the clinic, with their employment status. Online only.
#[tauri::command]
async fn list_employees(app: AppHandle, state: State<'_, AuthState>) -> Result<Vec<employment::Employee>, Message> {
    let token = employment_token(&state, employment::check_view)?;
    employment::list(&state.ctx.api, &token).await.inspect_err(|e| check_server_error(&app, &state, &token, e))
}

/// An employee's employment periods at the clinic, oldest first. Online only.
#[tauri::command]
async fn employment_history(
    app: AppHandle,
    state: State<'_, AuthState>,
    user_id: String,
) -> Result<Vec<employment::Period>, Message> {
    let token = employment_token(&state, employment::check_view)?;
    employment::history(&state.ctx.api, &token, &user_id)
        .await
        .inspect_err(|e| check_server_error(&app, &state, &token, e))
}

/// The owner's clinics where an employee works or worked, this one first: where
/// their employment can be ended or restarted at once (the clinic owner, online).
#[tauri::command]
async fn employee_clinics(
    app: AppHandle,
    state: State<'_, AuthState>,
    user_id: String,
) -> Result<Vec<employment::EmployeeClinic>, Message> {
    let token = employment_token(&state, employment::check_manage)?;
    employment::clinics(&state.ctx.api, &token, &user_id)
        .await
        .inspect_err(|e| check_server_error(&app, &state, &token, e))
}

/// Ends an employee's employment at the owner's clinics `clinic_ids` (32 hex digits
/// each; none: this clinic only), all or none (the clinic owner, online). The server
/// refuses them at once on every computer of those clinics. When this clinic is one
/// of them, their offline access on this computer goes too; other computers drop it
/// at their next online login.
#[tauri::command]
async fn end_employment(
    app: AppHandle,
    state: State<'_, AuthState>,
    user_id: String,
    clinic_ids: Vec<String>,
    reason: String,
) -> Result<employment::Employee, Message> {
    let token = employment_token(&state, employment::check_manage)?;
    let employee = employment::end(&state.ctx.api, &token, &user_id, &clinic_ids, &reason)
        .await
        .inspect_err(|e| check_server_error(&app, &state, &token, e))?;
    if employee.status == employment::EmploymentStatus::Ended {
        if let Err(e) = auth::forget_offline_member(&state.ctx, &employee.user_id) {
            eprintln!("Employment ended, but offline access not removed here: {} {:?}", e.key, e.params);
        }
    }
    Ok(employee)
}

/// Starts a new employment period for an employee at the owner's clinics
/// `clinic_ids` where it ended (none: this clinic only), all or none (the clinic
/// owner, online): they can log in again on any computer of those clinics.
#[tauri::command]
async fn restart_employment(
    app: AppHandle,
    state: State<'_, AuthState>,
    user_id: String,
    clinic_ids: Vec<String>,
) -> Result<employment::Employee, Message> {
    let token = employment_token(&state, employment::check_manage)?;
    employment::restart(&state.ctx.api, &token, &user_id, &clinic_ids)
        .await
        .inspect_err(|e| check_server_error(&app, &state, &token, e))
}

/// An unlocked online session of an employee other than the clinic owner.
fn unlocked_online_employee(session: Option<&Session>) -> Result<&Session, Message> {
    let session = open_session(session)?;
    if session.info.locked {
        return Err(Message::new(LOCKED_ERROR));
    }
    employment::check_leave(&session.info)?;
    if session.token().is_none() {
        return Err(Message::new("employees.errors.needsServer"));
    }
    Ok(session)
}

/// Ends the logged-in employee's own employment (not the owner, online), once they
/// proved it is them with their account password. Their session ends with it, and
/// their offline access on this computer.
#[tauri::command]
async fn end_my_employment(
    app: AppHandle,
    state: State<'_, AuthState>,
    account_password: String,
    reason: String,
) -> Result<(), Message> {
    let account_password = Zeroizing::new(account_password);
    let Ok(_busy) = state.busy.try_lock() else {
        return Err(Message::new("auth.errors.busy"));
    };
    let (token, user_id) =
        with_account_password(&app, &state, &account_password, "ending own employment", unlocked_online_employee, |session| {
            let token = session.token().expect("checked by unlocked_online_employee");
            Ok((Zeroizing::new(token.to_owned()), session.info.user_id.clone()))
        })
        .await?;
    employment::end_mine(&state.ctx.api, &token, &reason)
        .await
        .inspect_err(|e| check_server_error(&app, &state, &token, e))?;
    // Closes the database. No logout call: the server already ended the session.
    drop(take_session(&state));
    if let Err(e) = auth::forget_offline_member(&state.ctx, &user_id) {
        eprintln!("Employment ended, but offline access not removed here: {} {:?}", e.key, e.params);
    }
    Ok(())
}

// --- Roles and permissions (roles.rs): local only, never synced ---------------

/// Every permission and the ready-made sets to start a role from: what the roles page lists.
#[tauri::command]
fn permission_catalog() -> roles::Catalog {
    roles::CATALOG
}

#[tauri::command]
fn list_roles(state: State<'_, AuthState>) -> Result<Vec<roles::Role>, Message> {
    with_session(&state, |session| roles::list(&session.db, &session.info))
}

/// Creates a role (no `id`) or changes one.
#[tauri::command]
fn save_role(state: State<'_, AuthState>, id: Option<String>, role: roles::RoleInput) -> Result<roles::Role, Message> {
    with_session(&state, |session| roles::save(&session.db, &session.info, id.as_deref(), &role, clock::now_millis()))
}

#[tauri::command]
fn delete_role(state: State<'_, AuthState>, id: String) -> Result<(), Message> {
    with_session(&state, |session| roles::delete(&session.db, &session.info, &id))
}

/// Gives the role `role_id` to the users `user_ids`, all or none.
#[tauri::command]
fn assign_role(state: State<'_, AuthState>, user_ids: Vec<String>, role_id: String) -> Result<(), Message> {
    with_session(&state, |session| roles::assign(&session.db, &session.info, &user_ids, &role_id))
}

#[tauri::command]
fn delete_treatment(app: AppHandle, state: State<'_, AuthState>, id: String) -> Result<(), Message> {
    with_permission(&state, roles::TREATMENTS_DELETE, |session| patients::delete_treatment(&session.db, &id, clock::now_millis()))?;
    request_sync(&app);
    Ok(())
}

/// The clinic's appointments in [from, to) (unix milliseconds), of one patient or of all.
#[tauri::command]
fn list_appointments(
    state: State<'_, AuthState>,
    from: i64,
    to: i64,
    patient_id: Option<String>,
) -> Result<Vec<appointments::Appointment>, Message> {
    with_permission(&state, roles::APPOINTMENTS_VIEW, |session| appointments::list(&session.db, from, to, patient_id.as_deref()))
}

/// Books an appointment in this clinic (no `id`, booked by the user logged in) or
/// changes one, and syncs it. `set_not_done` also sets a changed appointment marked done
/// back to not done (a wrong "done"); a new appointment cannot take it.
#[tauri::command]
fn save_appointment(
    app: AppHandle,
    state: State<'_, AuthState>,
    id: Option<String>,
    appointment: appointments::AppointmentInput,
    set_not_done: Option<bool>,
) -> Result<appointments::Appointment, Message> {
    let saved = with_session(&state, |session| {
        let set_not_done = set_not_done.unwrap_or(false);
        appointments::save_as(&session.info, &session.db, id.as_deref(), &appointment, set_not_done, clock::now_millis())
    })?;
    request_sync(&app);
    Ok(saved)
}

/// Opens the close-visit page of a patient, from their appointment `visit_appointment_id` if
/// given (closeout.rs): returns the one-time token its save needs.
#[tauri::command]
fn begin_closeout(
    state: State<'_, AuthState>,
    patient_id: String,
    visit_appointment_id: Option<String>,
) -> Result<String, Message> {
    with_session(&state, |session| {
        closeout::begin(
            &session.db,
            &session.info,
            &session.closeouts,
            session.data_epoch(),
            &patient_id,
            visit_appointment_id.as_deref(),
            clock::now_millis(),
        )
    })
}

/// Saves a close-visit page in one transaction (closeout.rs), then syncs once.
#[tauri::command]
fn save_closeout(
    app: AppHandle,
    state: State<'_, AuthState>,
    closeout: closeout::CloseoutInput,
) -> Result<closeout::CloseoutResult, Message> {
    let computer_name = device::computer_name();
    let saved = with_session(&state, |session| {
        closeout::save(
            &session.db,
            &session.info,
            &session.closeouts,
            session.data_epoch(),
            &closeout,
            &computer_name,
            clock::now_millis(),
        )
    })?;
    if !saved.already_saved {
        request_sync(&app);
    }
    Ok(saved)
}

/// Cancels an appointment and syncs the cancellation.
#[tauri::command]
fn delete_appointment(app: AppHandle, state: State<'_, AuthState>, id: String) -> Result<(), Message> {
    with_permission(&state, roles::APPOINTMENTS_CANCEL, |session| appointments::delete(&session.db, &id, clock::now_millis()))?;
    request_sync(&app);
    Ok(())
}

// --- «دندان هوشمند» (assistant.rs) ------------------------------------------

/// Sent for each thing the assistant page shows: `{ conversation, event }`.
const ASSISTANT_EVENT: &str = "assistant";
/// Sent with a conversation's id when nothing runs in it any more: also to a page that was opened meanwhile.
const ASSISTANT_IDLE_EVENT: &str = "assistant-idle";
/// Sent with a conversation id when the phone opened that conversation, ended a request in it or let
/// go of it: the desktop makes its view read-only, or continues it (mobile FR-29d).
const PHONE_CONVERSATION_EVENT: &str = "mobile-conversation";
/// Sent with a conversation's id when it was deleted from the phone (mobile FR-34).
const PHONE_DELETED_EVENT: &str = "mobile-conversation-deleted";
/// Sent when a phone session starts or ends, with whether there is one now (mobile FR-31).
const PHONE_CONNECTION_EVENT: &str = "mobile-connection";
/// The error for a desktop action on a conversation the phone shows.
const OPEN_ON_PHONE: &str = "mobile.errors.openOnPhone";
/// The longest wait for the other computers' appointments before a booking (FR-24).
const ASSISTANT_SYNC_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);
const ASSISTANT_SYNC_POLL: std::time::Duration = std::time::Duration::from_millis(100);
/// How often a computer left logged in purges the assistant history (db-design).
const ASSISTANT_PURGE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

#[derive(Clone, serde::Serialize)]
struct AssistantEvent {
    conversation: String,
    event: assistant::Event,
}

/// The session's user may use the assistant now, read from the stored role (FR-37).
fn require_fresh(session: &Session, permission: &str) -> Result<(), Message> {
    let permissions = assistant_tools::fresh_permissions(&session.db, &session.info.user_id)?;
    if permissions.iter().any(|p| p == permission) {
        Ok(())
    } else {
        Err(Message::new("roles.errors.denied").with("permission", permission))
    }
}

fn conversation_id(id: &str) -> Result<[u8; 16], Message> {
    hex::decode(id).ok().and_then(|b| b.try_into().ok()).ok_or_else(|| Message::new("assistant.errors.conversationNotFound"))
}

/// Who asks for something in a conversation.
#[derive(Clone, Copy)]
enum Caller<'a> {
    Desktop,
    Phone(&'a phone_bridge::Phone),
    /// A running turn going on by itself with the server's answer or a finished sync. It needs no
    /// caller: it may outlive its phone's connection (mobile FR-29b).
    Turn,
}

impl Caller<'_> {
    /// Where a turn or an undo it starts comes from (mobile FR-29c).
    fn origin(self) -> &'static str {
        match self {
            Caller::Phone(_) => assistant_history::ORIGIN_PHONE,
            Caller::Desktop | Caller::Turn => assistant_history::ORIGIN_DESKTOP,
        }
    }

    /// Whether it may work in `session` now. A phone: while its connection is open and belongs to this
    /// session, and its role has `mobile.use` (AC-54). Checked under the session's lock that then
    /// does the work, so nothing runs for a phone that ended in between.
    fn check(self, session: &Session) -> Result<(), Message> {
        let Caller::Phone(phone) = self else { return Ok(()) };
        if !phone.serves(&session.info.user_id, session.data_epoch()) {
            return Err(Message::new(phone_bridge::NOT_OPEN));
        }
        require_fresh(session, roles::MOBILE_USE).map_err(|_| phone_bridge::role_not_allowed())
    }

    /// Whether it may work in conversation `key`, which `attached` shows: one side at a time, the
    /// phone while it has it open (mobile FR-29d, AC-35, AC-71).
    fn check_conversation(self, key: &[u8; 16], attached: Option<&phone_bridge::Phone>) -> Result<(), Message> {
        match self {
            Caller::Desktop if attached.is_some() => Err(Message::new(OPEN_ON_PHONE)),
            Caller::Phone(phone) if phone.conversation() != Some(*key) => Err(Message::new("assistant.errors.conversationNotFound")),
            _ => Ok(()),
        }
    }
}

/// Runs `work` for `caller` on one of the session user's live conversations, with `ai.use` read fresh,
/// then shows what it produced, on the phone too if the phone shows that conversation (mobile FR-29d).
fn with_conversation<T>(
    app: &AppHandle,
    caller: Caller,
    id: &str,
    calendar: assistant_dates::Calendar,
    work: impl FnOnce(&mut assistant::Conversation, &assistant_run::Env) -> Result<T, Message>,
) -> Result<T, Message> {
    let state = app.state::<AuthState>();
    let key = conversation_id(id)?;
    with_session(&state, |session| {
        let attached = attached_phone(&state, &key);
        let mut live = state.assistant.lock().unwrap();
        let currency = live.currency;
        let (result, events) =
            in_conversation(session, &mut live, caller, attached.as_ref(), &key, calendar, state.watcher.server_now(), currency, work)?;
        // Under the lock, so two calls at once keep the order of their events. Nothing here waits.
        for event in events {
            if let Some(phone) = &attached {
                let event = phone_cards::for_phone(event.clone(), currency);
                phone.send(phone_channel::ToPhone::Assistant { conversation: id.to_owned(), event });
            }
            let _ = app.emit(ASSISTANT_EVENT, AssistantEvent { conversation: id.to_owned(), event });
        }
        result
    })
}

/// `with_conversation` on the open `session`: the result of `work` and the events it left.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn in_conversation<T>(
    session: &Session,
    live: &mut assistant::Live,
    caller: Caller,
    attached: Option<&phone_bridge::Phone>,
    key: &[u8; 16],
    calendar: assistant_dates::Calendar,
    server_now: Option<i64>,
    currency: Option<assistant_payment::Currency>,
    work: impl FnOnce(&mut assistant::Conversation, &assistant_run::Env) -> Result<T, Message>,
) -> Result<(Result<T, Message>, Vec<assistant::Event>), Message> {
    caller.check(session)?;
    caller.check_conversation(key, attached)?;
    require_fresh(session, roles::AI_USE)?;
    let zone = assistant_dates::SqliteZone(&session.db);
    let now = clock::now_millis();
    let mut env = assistant_run::Env {
        db: &session.db,
        user_id: &session.info.user_id,
        session: &session.info,
        zone: &zone,
        calendar,
        now,
        server_offset: server_now.map_or(0, |seconds| seconds * 1000 - now),
        origin: caller.origin(),
        currency,
    };
    let conversations = live.of(&session.info.user_id, session.data_epoch());
    if !conversations.contains_key(key) {
        // Continued after a lock, a restart or from history: a new server id (FR-16).
        conversations.insert(*key, assistant::Conversation::reopen(&env, *key)?);
    }
    let conversation = conversations.get_mut(key).expect("inserted above");
    env.origin = conversation.origin(env.origin);
    let result = work(conversation, &env);
    Ok((result, conversation.drain_events()))
}

/// The phone, if it shows conversation `key`.
fn attached_phone(state: &AuthState, key: &[u8; 16]) -> Option<phone_bridge::Phone> {
    state.phone.get()?.phone().filter(|phone| phone.conversation() == Some(*key))
}

/// Syncs before a booking, within `ASSISTANT_SYNC_BUDGET` (FR-24, AC-80).
async fn assistant_sync(app: &AppHandle) -> assistant_run::Freshness {
    let state = app.state::<AuthState>();
    let online = state.session.lock().unwrap().as_ref().is_some_and(|s| s.token().is_some());
    if online && !state.updates.is_required() {
        let done = Arc::new(std::sync::atomic::AtomicU8::new(0));
        let (task_app, task_done) = (app.clone(), Arc::clone(&done));
        tauri::async_runtime::spawn(async move {
            let state = task_app.state::<AuthState>();
            let result = state.syncer.sync_fresh(&state.ctx.api, &state.session, |status| {
                let _ = task_app.emit(sync::EVENT, status);
            });
            let ok = result.await.inspect_err(|e| sync_failed(&task_app, &state, e)).is_ok();
            task_done.store(if ok { 1 } else { 2 }, std::sync::atomic::Ordering::SeqCst);
        });
        let started = std::time::Instant::now();
        while done.load(std::sync::atomic::Ordering::SeqCst) == 0 && started.elapsed() < ASSISTANT_SYNC_BUDGET {
            let _ = tauri::async_runtime::spawn_blocking(|| std::thread::sleep(ASSISTANT_SYNC_POLL)).await;
        }
        if done.load(std::sync::atomic::Ordering::SeqCst) == 1 {
            return assistant_run::Freshness::Fresh;
        }
    }
    assistant_run::Freshness::NotChecked { last_synced_at: state.syncer.status(&state.session).last_synced_at }
}

/// The token of the open session, if it is online.
fn session_token(session: Option<&Session>) -> Option<Zeroizing<String>> {
    session.and_then(Session::token).map(|token| Zeroizing::new(token.to_owned()))
}

/// Ends `turns` on the assistant's server too, in the open session (`assistant_server::Link::cancel`).
fn cancel_open_turns(state: &AuthState, turns: impl IntoIterator<Item = [u8; 16]>) {
    let token = session_token(state.session.lock().unwrap().as_ref());
    state.assistant_server.cancel(token.as_ref(), turns);
}

/// Acts on a refusal of the assistant's server that concerns the whole app, as `sync_failed` does.
fn assistant_refused(app: &AppHandle, state: &AuthState, token: &str, error: &assistant_server::ServerError) {
    match error {
        assistant_server::ServerError::SessionRejected => end_rejected_session(app, state, token),
        assistant_server::ServerError::Refused(reason) if reason == api::UPDATE_REQUIRED => update_required_by_server(app, state),
        _ => {}
    }
}

/// Carries a turn on until it waits for the colleague or ends (assistant.rs), then tells the page.
async fn assistant_drive(
    app: &AppHandle,
    id: &str,
    calendar: assistant_dates::Calendar,
    step: assistant::Step,
) -> Result<(), Message> {
    let mut turn = None;
    let result = drive_steps(app, id, calendar, step, &mut turn).await;
    if let (Err(_), Some(turn)) = (&result, turn) {
        // Without this the broken turn would refuse every later message as busy.
        let ended = with_conversation(app, Caller::Turn, id, calendar, |c, _| Ok(c.end_failed(turn)));
        cancel_open_turns(&app.state::<AuthState>(), ended.ok().flatten());
    }
    let _ = app.emit(ASSISTANT_IDLE_EVENT, id);
    result
}

/// The steps of `assistant_drive`. `turn` becomes the one they belong to.
async fn drive_steps(
    app: &AppHandle,
    id: &str,
    calendar: assistant_dates::Calendar,
    mut step: assistant::Step,
    turn: &mut Option<[u8; 16]>,
) -> Result<(), Message> {
    use assistant::Step;
    let state = app.state::<AuthState>();
    loop {
        step = match step {
            Step::Send(request) => {
                *turn = request.turn_id().try_into().ok();
                let token = session_token(state.session.lock().unwrap().as_ref());
                let time_left = || with_conversation(app, Caller::Turn, id, calendar, |c, env| Ok(c.time_left(&request, env.now)));
                // Stopped or replaced meanwhile: nothing was sent.
                let Some(reply) = state.assistant_server.ask(token.as_ref(), &request, time_left).await? else { return Ok(()) };
                let error = reply.as_ref().err().cloned();
                let next = with_conversation(app, Caller::Turn, id, calendar, |c, env| c.on_reply(env, &request, reply));
                // Last: it may end the session the turn just used.
                if let (Some(error), Some(token)) = (error, token) {
                    assistant_refused(app, &state, &token, &error);
                }
                next?
            }
            Step::NeedsSync(turn) => {
                let freshness = assistant_sync(app).await;
                with_conversation(app, Caller::Turn, id, calendar, |c, env| c.resume(env, turn, freshness))?
            }
            Step::Abort(turn) => {
                cancel_open_turns(&state, [turn]);
                return Ok(());
            }
            Step::Hold | Step::Finished => return Ok(()),
        };
    }
}

/// Starts a conversation and returns its id.
#[tauri::command]
fn assistant_new_conversation(state: State<'_, AuthState>) -> Result<String, Message> {
    new_conversation(&state, Caller::Desktop).map(hex::encode)
}

/// Starts a conversation for `caller` and returns its id.
fn new_conversation(state: &AuthState, caller: Caller) -> Result<[u8; 16], Message> {
    with_session(state, |session| {
        caller.check(session)?;
        require_fresh(session, roles::AI_USE)?;
        let zone = assistant_dates::SqliteZone(&session.db);
        let env = assistant_run::Env {
            db: &session.db,
            user_id: &session.info.user_id,
            session: &session.info,
            zone: &zone,
            calendar: assistant_dates::Calendar::Persian,
            now: clock::now_millis(),
            server_offset: 0,
            origin: caller.origin(),
            currency: None,
        };
        let conversation = assistant::Conversation::new(&env)?;
        let id = conversation.stored_id;
        state.assistant.lock().unwrap().of(&session.info.user_id, session.data_epoch()).insert(id, conversation);
        Ok(id)
    })
}

/// What an empty conversation suggests to write: the assistant's own sentences, or none.
#[tauri::command]
async fn assistant_suggest(
    app: AppHandle,
    calendar: assistant_dates::Calendar,
    language: String,
    time_zone: String,
) -> Result<Vec<assistant_suggestions::Suggestion>, Message> {
    let latest = Mutex::new(Vec::new());
    suggest(&app, Caller::Desktop, calendar, &language, &time_zone, |items| *latest.lock().unwrap() = items).await?;
    let mut items = latest.into_inner().unwrap();
    items.retain(|item| matches!(item, assistant_suggestions::Suggestion::Text { .. }));
    Ok(items)
}

/// Shows `caller` what an empty conversation may suggest (assistant_suggestions.rs): at once what is known here, then what
/// the assistant makes of it, if it answers. No conversation is created and nothing of it is stored.
async fn suggest(
    app: &AppHandle,
    caller: Caller<'_>,
    calendar: assistant_dates::Calendar,
    language: &str,
    time_zone: &str,
    show: impl Fn(Vec<assistant_suggestions::Suggestion>),
) -> Result<(), Message> {
    let state = app.state::<AuthState>();
    let started = with_session(&state, |session| {
        caller.check(session)?;
        start_suggesting(session, &mut state.assistant.lock().unwrap(), caller, calendar, language, time_zone)
    })?;
    show(started.items);
    let Some(question) = started.question else { return Ok(()) };
    let token = session_token(state.session.lock().unwrap().as_ref());
    let time_left = || with_session(&state, |session| caller.check(session).map(|()| Some(SUGGESTIONS_TIMEOUT)));
    let reply = match state.assistant_server.ask(token.as_ref(), &question.request, time_left).await {
        Ok(Some(reply)) => reply,
        Ok(None) | Err(_) => return Ok(()),
    };
    let turn = <[u8; 16]>::try_from(question.request.turn_id());
    let ended = matches!(&reply, Ok(reply) if reply.status != assistant_server::TurnStatus::ToolCallsRequired);
    if !ended && !matches!(reply, Err(assistant_server::ServerError::Refused(_))) {
        // It may still run there, and nobody waits for it any more.
        cancel_open_turns(&state, turn);
    }
    let sentences = with_session(&state, |session| {
        caller.check(session)?;
        let live = &mut state.assistant.lock().unwrap();
        live.of(&session.info.user_id, session.data_epoch());
        Ok(question.finish(&mut live.suggested, reply.as_ref().ok()))
    })?;
    if !sentences.is_empty() {
        show(sentences);
    }
    // Last: it may end the session the question just used.
    if let (Err(error), Some(token)) = (reply, token) {
        assistant_refused(app, &state, &token, &error);
    }
    Ok(())
}

/// `assistant_suggestions::start` for the colleague of `session`, if their role has `ai.use` now.
fn start_suggesting(
    session: &Session,
    live: &mut assistant::Live,
    caller: Caller,
    calendar: assistant_dates::Calendar,
    language: &str,
    time_zone: &str,
) -> Result<assistant_suggestions::Start, Message> {
    require_fresh(session, roles::AI_USE)?;
    live.of(&session.info.user_id, session.data_epoch());
    let zone = assistant_dates::SqliteZone(&session.db);
    let env = assistant_run::Env {
        db: &session.db,
        user_id: &session.info.user_id,
        session: &session.info,
        zone: &zone,
        calendar,
        now: clock::now_millis(),
        server_offset: 0,
        origin: caller.origin(),
        currency: live.currency,
    };
    assistant_suggestions::start(&env, &mut live.suggested, &session.info.role, language, time_zone)
}

/// Sends the colleague's text and photos as a new turn.
#[tauri::command]
async fn assistant_send(
    app: AppHandle,
    conversation: String,
    text: String,
    photos: Vec<String>,
    calendar: assistant_dates::Calendar,
    language: String,
    time_zone: String,
) -> Result<(), Message> {
    let photos = photos.into_iter().map(photo_from_page).collect::<Result<_, _>>()?;
    send_turn(&app, Caller::Desktop, &conversation, &text, photos, calendar, &language, &time_zone).await
}

/// A photo as the page gives it, in base64.
fn photo_from_page(photo: String) -> Result<assistant_photo::Photo, Message> {
    use base64::Engine as _;
    let data = base64::engine::general_purpose::STANDARD.decode(Zeroizing::new(photo)).map_err(|e| Message::error("errors.unknown", e))?;
    assistant_photo::Photo::new(data)
}

/// Sends `text` with the photos that belong to it. A message with a photo never does anything
/// without a card, whoever the caller is.
#[allow(clippy::too_many_arguments)]
async fn send_turn(
    app: &AppHandle,
    caller: Caller<'_>,
    conversation: &str,
    text: &str,
    photos: Vec<assistant_photo::Photo>,
    calendar: assistant_dates::Calendar,
    language: &str,
    time_zone: &str,
) -> Result<(), Message> {
    let state = app.state::<AuthState>();
    let role = with_session(&state, |session| Ok(session.info.role.clone()))?;
    let heard = state.assistant.lock().unwrap().heard.get(caller.origin()).copied();
    let (step, unanswered) = with_conversation(app, caller, conversation, calendar, |c, env| {
        let unanswered = c.drop_waiting(env)?;
        c.heard = heard;
        c.photos = photos;
        Ok((c.send(env, text, true, &role, language, time_zone), unanswered))
    })?;
    cancel_open_turns(&state, unanswered);
    let step = step?;
    if matches!(step, assistant::Step::Send(_)) {
        // The message took the text; one that was refused leaves it in the box, still as heard.
        state.assistant.lock().unwrap().heard.remove(caller.origin());
    }
    assistant_drive(app, conversation, calendar, step).await
}

/// Turns the recording in the request's body into text, which the page sends or puts into the message box. The headers hold the
/// other arguments: conversation, source, calendar, language and time-zone.
#[tauri::command]
async fn assistant_transcribe(app: AppHandle, request: tauri::ipc::Request<'_>) -> Result<assistant_voice::Transcript, Message> {
    let header = |name: &str| request.headers().get(name).and_then(|value| value.to_str().ok()).unwrap_or_default().to_owned();
    let bad = |e: serde_json::Error| Message::error("errors.unknown", e);
    let source = serde_json::from_value(header("source").into()).map_err(bad)?;
    let calendar = serde_json::from_value(header("calendar").into()).map_err(bad)?;
    let data = match request.body() {
        tauri::ipc::InvokeBody::Raw(data) => data.clone(),
        // The web view's slower way, when its usual one fails: a list of numbers.
        tauri::ipc::InvokeBody::Json(list) => serde_json::from_value(list.clone()).map_err(bad)?,
    };
    let clip = assistant_voice::Clip::new(source, data)?;
    let conversation = header("conversation");
    let transcript = transcribe_audio(&app, Caller::Desktop, &conversation, clip, calendar, &header("language"), &header("time-zone")).await;
    let _ = app.emit(ASSISTANT_IDLE_EVENT, conversation);
    transcript
}

/// The model that turns speech in `language` into text on this computer, if it is here.
fn speech_here(state: &AuthState, language: &str) -> Option<speech::ModelFiles> {
    if language != speech::LANGUAGE {
        return None;
    }
    state.speech_model.files()
}

/// Has `clip` turned into text, on this computer if it can (speech.rs) and else by the server, and
/// returns it: nothing is shown, stored or done with it here.
async fn transcribe_audio(
    app: &AppHandle,
    caller: Caller<'_>,
    conversation: &str,
    clip: assistant_voice::Clip,
    calendar: assistant_dates::Calendar,
    language: &str,
    time_zone: &str,
) -> Result<assistant_voice::Transcript, Message> {
    let state = app.state::<AuthState>();
    let source = clip.source;
    let here = speech_here(&state, language).and_then(|files| Some((files, clip.samples()?)));
    let role = with_session(&state, |session| Ok(session.info.role.clone()))?;
    let (request, unanswered) = with_conversation(app, caller, conversation, calendar, |c, env| {
        let unanswered = c.drop_waiting(env)?;
        Ok((c.transcribe(env, clip, &role, language, time_zone), unanswered))
    })?;
    cancel_open_turns(&state, unanswered);
    let request = request?;
    if let Some((files, samples)) = here {
        let words = tauri::async_runtime::spawn_blocking(move || speech::words(&files, &samples))
            .await
            .unwrap_or_else(|e| Err(Message::error("errors.unknown", e)));
        let transcript = with_conversation(app, Caller::Turn, conversation, calendar, |c, env| Ok(c.on_words(env, &request, words)))??;
        state.assistant.lock().unwrap().add_heard(caller.origin(), source);
        return Ok(transcript);
    }
    let token = session_token(state.session.lock().unwrap().as_ref());
    let time_left =
        || with_conversation(app, Caller::Turn, conversation, calendar, |c, env| Ok(c.transcription_time_left(&request, env.now)));
    let Some(reply) = state.assistant_server.ask(token.as_ref(), &request, time_left).await? else {
        return Err(Message::new(assistant_voice::STOPPED));
    };
    let error = reply.as_ref().err().cloned();
    let transcript = with_conversation(app, Caller::Turn, conversation, calendar, |c, env| Ok(c.on_transcript(env, &request, reply)))?;
    if transcript.is_ok() {
        state.assistant.lock().unwrap().add_heard(caller.origin(), source);
    } else if !matches!(error, Some(assistant_server::ServerError::Refused(_))) {
        // It may still run there, and nobody waits for it any more.
        cancel_open_turns(&state, <[u8; 16]>::try_from(request.turn_id()));
    }
    // Last: it may end the session the recording just used.
    if let (Some(error), Some(token)) = (error, token) {
        assistant_refused(app, &state, &token, &error);
    }
    transcript
}

/// The colleague dropped the text he got from a recording: what he sends next is typed.
#[tauri::command]
fn assistant_discard_transcript(app: AppHandle, conversation: String) -> Result<(), Message> {
    discard_transcript(&app, Caller::Desktop, &conversation)
}

fn discard_transcript(app: &AppHandle, caller: Caller, conversation: &str) -> Result<(), Message> {
    with_conversation(app, caller, conversation, assistant_dates::Calendar::Persian, |_, _| Ok(()))?;
    app.state::<AuthState>().assistant.lock().unwrap().heard.remove(caller.origin());
    Ok(())
}

/// A click on a card's button (`confirm`) or on «انصراف».
#[tauri::command]
async fn assistant_decide(
    app: AppHandle,
    conversation: String,
    token: String,
    confirm: bool,
    calendar: assistant_dates::Calendar,
) -> Result<(), Message> {
    decide_card(&app, Caller::Desktop, &conversation, &token, confirm, calendar).await
}

async fn decide_card(
    app: &AppHandle,
    caller: Caller<'_>,
    conversation: &str,
    token: &str,
    confirm: bool,
    calendar: assistant_dates::Calendar,
) -> Result<(), Message> {
    let mut step = with_conversation(app, caller, conversation, calendar, |c, env| c.decide(env, token, confirm, None))?;
    if matches!(step, assistant::Step::NeedsSync(_)) {
        let freshness = assistant_sync(app).await;
        step = with_conversation(app, caller, conversation, calendar, |c, env| c.decide(env, token, confirm, Some(freshness)))?;
    }
    assistant_drive(app, conversation, calendar, step).await
}

/// «ثبت دریافتی» on a payment card, with the method and the advance tick picked on it.
#[tauri::command]
async fn assistant_pay(
    app: AppHandle,
    conversation: String,
    token: String,
    click: assistant_payment::PaymentClick,
    calendar: assistant_dates::Calendar,
) -> Result<(), Message> {
    pay_card(&app, Caller::Desktop, &conversation, &token, &click, calendar).await
}

async fn pay_card(
    app: &AppHandle,
    caller: Caller<'_>,
    conversation: &str,
    token: &str,
    click: &assistant_payment::PaymentClick,
    calendar: assistant_dates::Calendar,
) -> Result<(), Message> {
    let step = with_conversation(app, caller, conversation, calendar, |c, env| c.pay(env, token, click))?;
    assistant_drive(app, conversation, calendar, step).await
}

/// «تغییر در فرم» on a payment card: the page opens the form, and the card stays behind it.
#[tauri::command]
async fn assistant_payment_form(
    app: AppHandle,
    conversation: String,
    token: String,
    method: Option<String>,
    calendar: assistant_dates::Calendar,
) -> Result<(), Message> {
    let step =
        with_conversation(&app, Caller::Desktop, &conversation, calendar, |c, env| c.payment_form(env, &token, method.as_deref()))?;
    assistant_drive(&app, &conversation, calendar, step).await
}

/// The currency the page shows amounts in (src/i18n/currency.ts), told at its start and at every change:
/// an amount without a unit is read in it.
#[tauri::command]
fn assistant_set_currency(state: State<'_, AuthState>, currency: String) {
    state.assistant.lock().unwrap().currency = assistant_payment::Currency::from_id(&currency);
}

/// «بررسی دوباره»: syncs and shows the waiting card again with the checks read now.
#[tauri::command]
async fn assistant_recheck(
    app: AppHandle,
    conversation: String,
    token: String,
    calendar: assistant_dates::Calendar,
) -> Result<(), Message> {
    recheck_card(&app, Caller::Desktop, &conversation, &token, calendar).await
}

async fn recheck_card(
    app: &AppHandle,
    caller: Caller<'_>,
    conversation: &str,
    token: &str,
    calendar: assistant_dates::Calendar,
) -> Result<(), Message> {
    let mut step = with_conversation(app, caller, conversation, calendar, |c, env| c.recheck(env, token, None))?;
    if matches!(step, assistant::Step::NeedsSync(_)) {
        let freshness = assistant_sync(app).await;
        step = with_conversation(app, caller, conversation, calendar, |c, env| c.recheck(env, token, Some(freshness)))?;
    }
    assistant_drive(app, conversation, calendar, step).await
}

/// Sends the last request of the turn again, with the same turn id (FR-46).
#[tauri::command]
async fn assistant_retry(app: AppHandle, conversation: String, calendar: assistant_dates::Calendar) -> Result<(), Message> {
    retry_turn(&app, Caller::Desktop, &conversation, calendar).await
}

async fn retry_turn(app: &AppHandle, caller: Caller<'_>, conversation: &str, calendar: assistant_dates::Calendar) -> Result<(), Message> {
    let request = with_conversation(app, caller, conversation, calendar, |c, env| Ok(c.retry(env.now)))?;
    match request {
        Some(request) => assistant_drive(app, conversation, calendar, assistant::Step::Send(request)).await,
        None => Ok(()),
    }
}

/// «توقف»: ends the running turn (FR-44).
#[tauri::command]
fn assistant_stop(app: AppHandle, conversation: String) -> Result<(), Message> {
    stop_turn(&app, Caller::Desktop, &conversation)
}

fn stop_turn(app: &AppHandle, caller: Caller<'_>, conversation: &str) -> Result<(), Message> {
    let turn = with_conversation(app, caller, conversation, assistant_dates::Calendar::Persian, |c, _| Ok(c.stop()))?;
    cancel_open_turns(&app.state::<AuthState>(), turn);
    Ok(())
}

/// Undoes the assistant's booking, or a payment confirmed on its card, within 5 minutes (FR-28, FR-110).
#[tauri::command]
fn assistant_undo(app: AppHandle, conversation: String, token: String) -> Result<(), Message> {
    undo_booking(&app, Caller::Desktop, &conversation, &token)
}

fn undo_booking(app: &AppHandle, caller: Caller, conversation: &str, token: &str) -> Result<(), Message> {
    with_conversation(app, caller, conversation, assistant_dates::Calendar::Persian, |c, env| c.undo(env, token))?;
    request_sync(app);
    Ok(())
}

/// The token for a call about the clinic's use of the assistant: a full, unlocked, online session whose
/// role has `ai.use`, and with `owner_only` the clinic owner's. The server checks the owner again.
fn assistant_access_token(session: &Session, owner_only: bool) -> Result<Zeroizing<String>, Message> {
    require_fresh(session, roles::AI_USE)?;
    if owner_only && !session.info.is_owner {
        return Err(Message::new(assistant_access::OWNER_ONLY));
    }
    session_token(Some(session)).ok_or_else(|| Message::new("assistant.offline"))
}

/// Whether the clinic can use the assistant now and, if not, why; for the owner also the text to
/// show before turning it on.
#[tauri::command]
async fn assistant_access(
    app: AppHandle,
    state: State<'_, AuthState>,
    language: String,
) -> Result<assistant_access::AssistantAccess, Message> {
    read_access(&app, &state, &language).await
}

async fn read_access(app: &AppHandle, state: &AuthState, language: &str) -> Result<assistant_access::AssistantAccess, Message> {
    let (token, user_id) =
        with_session(state, |session| Ok((assistant_access_token(session, false)?, session.info.user_id.clone())))?;
    let mut access = assistant_access::get(&state.ctx, &token, language).await.inspect_err(|e| check_server_error(app, state, &token, e))?;
    let voice_in = |language| access.voice || (access.available && speech_here(state, language).is_some());
    let (voice, phone_voice) = (voice_in(language), voice_in(PHONE_LANGUAGE));
    access.voice = voice;
    note_media(app, state, MediaAccess { user_id, photos: access.max_photos as usize, voice: phone_voice });
    Ok(access)
}

/// Keeps what the assistant takes now, and tells the phone if that is news.
fn note_media(app: &AppHandle, state: &AuthState, now: MediaAccess) {
    if state.assistant_media.lock().unwrap().replace(now.clone()) != Some(now) {
        tell_phone_status(app, state);
    }
}

/// Reads what the assistant takes for the phone; the page may never have asked. What was known stays if the server
/// cannot be asked, and the server refuses what it does not take in any case.
async fn read_media(app: &AppHandle, state: &AuthState) {
    if let Err(e) = read_access(app, state, PHONE_LANGUAGE).await {
        eprintln!("What the assistant takes from the phone is not known: {}", e.key);
    }
}

/// `read_media` in the background.
fn refresh_media(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move { read_media(&app, &app.state::<AuthState>()).await });
}

fn connected_phone(state: &AuthState) -> Option<phone_bridge::Phone> {
    state.phone.get().and_then(|bridge| bridge.phone())
}

fn phone_status(app: &AppHandle) -> phone_channel::ToPhone {
    phone_channel::ToPhone::Connectivity(phone_bridge::Host::status(&BridgeHost(app.clone())))
}

fn tell_phone_status(app: &AppHandle, state: &AuthState) {
    if let Some(phone) = connected_phone(state) {
        phone.send(phone_status(app));
    }
}

/// Turns the assistant on for the clinic, with the disclosure the owner read, or off without one.
/// Returns whether it is on now.
#[tauri::command]
async fn assistant_set_enabled(
    app: AppHandle,
    state: State<'_, AuthState>,
    enabled: bool,
    disclosure: Option<assistant_access::AcceptedDisclosure>,
) -> Result<bool, Message> {
    let token = with_session(&state, |session| assistant_access_token(session, true))?;
    let result = assistant_access::set_enabled(&state.ctx, &token, enabled, disclosure)
        .await
        .inspect_err(|e| check_server_error(&app, &state, &token, e));
    refresh_media(&app);
    result
}

/// Tidies up empty conversations and the action log past its keeping time (db-design: at login,
/// after a restore, daily). Conversations are deleted only by their own colleague (D-136).
/// The action log is purged only by the server's time, never by this computer's clock alone.
fn purge_assistant(state: &AuthState, db: &rusqlite::Connection) {
    let log_now = state.watcher.server_now().map(|seconds| seconds * 1000);
    match assistant_history::purge(db, clock::now_millis(), log_now) {
        Ok(()) => *state.assistant_purged.lock().unwrap() = Some(std::time::Instant::now()),
        Err(e) => eprintln!("Assistant history not purged: {e:?}"),
    }
}

/// The daily purge of a computer left logged in (db-design), checked on the access-expiry tick.
fn purge_assistant_daily(state: &AuthState) {
    let due = state.assistant_purged.lock().unwrap().is_none_or(|at| at.elapsed() >= ASSISTANT_PURGE_INTERVAL);
    if !due {
        return;
    }
    if let Some(session) = state.session.lock().unwrap().as_ref() {
        purge_assistant(state, &session.db);
    }
}

/// The colleague's own conversations, newest first (FR-13). Opening the list purges too.
#[tauri::command]
fn assistant_conversations(state: State<'_, AuthState>, page: u32) -> Result<Vec<assistant_history::ConversationItem>, Message> {
    with_session(&state, |session| {
        require_fresh(session, roles::AI_USE)?;
        if page == 0 {
            purge_assistant(&state, &session.db);
        }
        assistant_history::list_conversations(&session.db, &session.info.user_id, page)
    })
}

/// A conversation as the page opens it.
#[derive(serde::Serialize)]
struct OpenedConversation {
    /// What is stored, up to the live turns.
    messages: Vec<assistant_history::StoredMessage>,
    /// What the latest turns showed, as it is now: a waiting card still has its buttons.
    live: Vec<assistant::Event>,
    /// A turn or a transcription runs in it.
    running: bool,
}

/// One of the colleague's conversations.
#[tauri::command]
fn assistant_messages(state: State<'_, AuthState>, conversation: String) -> Result<OpenedConversation, Message> {
    let key = conversation_id(&conversation)?;
    with_session(&state, |session| {
        require_fresh(session, roles::AI_USE)?;
        let mut assistant = state.assistant.lock().unwrap();
        assistant.of(&session.info.user_id, session.data_epoch());
        let (before, live) = assistant.live_part(&key, clock::now_millis()).unwrap_or((i64::MAX, Vec::new()));
        Ok(OpenedConversation {
            messages: assistant_history::open_before(&session.db, &conversation, &session.info.user_id, before)?,
            live,
            running: assistant.works(&key),
        })
    })
}

/// Deletes one of the colleague's conversations at once (AC-70).
#[tauri::command]
fn assistant_delete_conversation(state: State<'_, AuthState>, conversation: String) -> Result<(), Message> {
    let key = conversation_id(&conversation)?;
    let deleted = with_session(&state, |session| {
        Caller::Desktop.check_conversation(&key, attached_phone(&state, &key).as_ref())?;
        require_fresh(session, roles::AI_USE)?;
        assistant_history::delete(&session.db, &conversation, &session.info.user_id)?;
        Ok(state.assistant.lock().unwrap().of(&session.info.user_id, session.data_epoch()).remove(&key))
    })?;
    cancel_open_turns(&state, deleted.and_then(|conversation| conversation.open_turn()));
    Ok(())
}

/// The assistant's action log (FR-53): `ai.audit`; patient names only with `patients.view`, amounts only
/// with `finance.view`.
#[tauri::command]
fn assistant_actions(state: State<'_, AuthState>, page: u32) -> Result<Vec<assistant_history::LoggedAction>, Message> {
    with_session(&state, |session| {
        require_fresh(session, roles::AI_AUDIT)?;
        let with_names = require_fresh(session, roles::PATIENTS_VIEW).is_ok();
        let with_amounts = require_fresh(session, roles::FINANCE_VIEW).is_ok();
        assistant_history::list_actions(&session.db, page, with_names, with_amounts)
    })
}

/// A patient's medical alerts: the current version of each, not removed.
#[tauri::command]
fn list_medical_alerts(state: State<'_, AuthState>, patient_id: String) -> Result<Vec<medical_alerts::AlertRecord>, Message> {
    with_permission(&state, roles::PATIENTS_VIEW, |session| medical_alerts::list(&session.db, &patient_id))
}

/// Adds a medical alert (no `entry_id`), or a new version of one, and syncs it.
#[tauri::command]
fn save_medical_alert(
    app: AppHandle,
    state: State<'_, AuthState>,
    entry_id: Option<String>,
    alert: medical_alerts::AlertInput,
) -> Result<medical_alerts::AlertRecord, Message> {
    let saved = with_permission(&state, roles::PATIENTS_ALERTS, |session| {
        medical_alerts::save(&session.db, &session.info, entry_id.as_deref(), &alert, clock::now_millis())
    })?;
    request_sync(&app);
    Ok(saved)
}

/// Removes a medical alert (a version that says so: the server keeps the history) and syncs it.
#[tauri::command]
fn remove_medical_alert(app: AppHandle, state: State<'_, AuthState>, entry_id: String) -> Result<(), Message> {
    with_permission(&state, roles::PATIENTS_ALERTS, |session| {
        medical_alerts::remove(&session.db, &session.info, &entry_id, clock::now_millis())
    })?;
    request_sync(&app);
    Ok(())
}

/// The state of each tooth recorded for a patient.
#[tauri::command]
fn list_patient_teeth(state: State<'_, AuthState>, patient_id: String) -> Result<Vec<teeth::ToothRecord>, Message> {
    with_permission(&state, roles::PATIENTS_TEETH, |session| teeth::list(&session.db, &patient_id))
}

/// Stores the state of one of a patient's teeth and syncs it.
#[tauri::command]
fn save_patient_tooth(app: AppHandle, state: State<'_, AuthState>, patient_id: String, tooth: teeth::ToothState) -> Result<(), Message> {
    with_permission(&state, roles::PATIENTS_TEETH_EDIT, |session| {
        teeth::save(&session.db, &patient_id, &tooth, clock::now_millis())
    })?;
    request_sync(&app);
    Ok(())
}

/// Saves a picture of a patient's 3D teeth as `path`, which the user chose in a Save dialog. `picture` is a JPEG, in base64.
#[tauri::command]
async fn save_teeth_picture(state: State<'_, AuthState>, path: PathBuf, picture: String) -> Result<(), Message> {
    use base64::Engine as _;
    with_permission(&state, roles::PATIENTS_TEETH, |_| Ok(()))?;
    let picture = base64::engine::general_purpose::STANDARD.decode(picture).map_err(|e| Message::error("errors.unknown", e))?;
    std::fs::write(path, picture).map_err(|e| Message::error("errors.fileSystem", e))
}

/// A patient's history in every clinic, from the server (online only). The server
/// logs who looked.
#[tauri::command]
async fn patient_history(
    app: AppHandle,
    state: State<'_, AuthState>,
    identity: String,
) -> Result<patients::PatientHistory, Message> {
    let request = person::to_proto(&identity)?;
    let token = with_permission(&state, roles::PATIENTS_HISTORY, |session| {
        session.token().map(str::to_owned).ok_or_else(|| Message::new("patients.errors.historyNeedsServer"))
    })?;
    match state.ctx.api.patient_history(&token, request).await {
        Ok(response) => with_session(&state, |session| patients::history_from_proto(&session.db, response)),
        Err(api::ApiError::Network(e)) => Err(Message::error("errors.network", e)),
        Err(api::ApiError::Server { code, reason }) => {
            let error = auth::server_error(&code, &reason);
            check_server_error(&app, &state, &token, &error);
            Err(error)
        }
    }
}

#[tauri::command]
fn current_session(state: State<'_, AuthState>) -> Option<SessionInfo> {
    if let Some(billing) = state.billing.lock().unwrap().as_ref() {
        return Some(billing.info.clone());
    }
    state.session.lock().unwrap().as_ref().map(|s| s.info.clone())
}

/// The latest connectivity status, without checking (the header indicator).
#[tauri::command]
fn connectivity_status(state: State<'_, AuthState>) -> ConnectivityStatus {
    state.watcher.status()
}

/// Whether Caps Lock is on now; later changes arrive as `caps_lock::EVENT`.
#[tauri::command]
fn caps_lock_state() -> bool {
    caps_lock::is_on()
}

/// Checks connectivity now (or joins the check already running) and returns the result.
#[tauri::command]
async fn check_connectivity(state: State<'_, AuthState>) -> Result<ConnectivityStatus, Message> {
    Ok(state.watcher.refresh().await)
}

/// The exact time from the internet, else from our server (the header clock, and the
/// warning about a wrong system clock); None without both.
#[tauri::command]
async fn network_time(state: State<'_, AuthState>) -> Result<Option<network_time::NetworkTime>, Message> {
    Ok(correct_time(&state).await)
}

/// The country of the internet connection, for the warning about a wrong time zone; None without internet.
#[tauri::command]
async fn network_country() -> Option<String> {
    network_time::country().await
}

async fn correct_time(state: &AuthState) -> Option<network_time::NetworkTime> {
    let from_internet = network_time::fetch().await;
    from_internet.or_else(|| state.watcher.server_now().map(network_time::NetworkTime::from_server))
}

/// Sets the system clock to the exact time, if an administrator of this computer approves it. For everyone,
/// before a login too (see system_clock.rs).
#[tauri::command]
async fn fix_system_clock(state: State<'_, AuthState>) -> Result<(), Message> {
    let time = correct_time(&state).await.ok_or_else(|| Message::new("clock.fix.noTime"))?;
    system_clock::adjust(time.offset_ms).await
}

/// The occasions and public holidays of month `month` of Solar Hijri year `year`,
/// which has `days` days (the home page's calendar); None without internet.
#[tauri::command]
async fn calendar_events(year: u16, month: u8, days: u8) -> Option<Vec<calendar_events::CalendarDay>> {
    calendar_events::fetch(year, month, days).await
}

/// Which login screen to show. Checks the server first when `refresh` is set
/// (startup, "retry") or nothing was checked yet; otherwise uses the latest status.
#[tauri::command]
async fn connection_status(state: State<'_, AuthState>, refresh: bool) -> Result<ConnectionMode, Message> {
    let mut status = state.watcher.status();
    if refresh || status.state == ConnectivityState::Checking {
        status = state.watcher.refresh().await;
    }
    Ok(auth::connection_mode(&state.ctx, &status))
}

/// Whether this computer is not connected to a clinic yet (no local database):
/// the login screen then introduces the app once.
#[tauri::command]
fn setup_needed(state: State<'_, AuthState>) -> bool {
    setup::needed(&state.ctx)
}

/// First start, after a login refused with "setup.errors.required": the clinics
/// the account owns or administers, to pick the one this computer belongs to.
#[tauri::command]
async fn list_my_clinics(
    state: State<'_, AuthState>,
    username: String,
    password: String,
) -> Result<setup::MyClinics, Message> {
    let password = Zeroizing::new(password);
    if state.updates.is_required() {
        return Err(Message::new(update::REQUIRED_ERROR));
    }
    setup::my_clinics(&state.ctx, &username, &password).await
}

/// Iran's provinces and cities, for a new clinic's city.
#[tauri::command]
async fn list_cities(state: State<'_, AuthState>) -> Result<Vec<setup::Province>, Message> {
    setup::cities(&state.ctx).await
}

/// First start: connects this computer to one clinic of the account, new or
/// existing, for good. The frontend then logs in with the same credentials.
/// Returns the free trial a first clinic may have started.
#[tauri::command]
async fn setup_clinic(
    state: State<'_, AuthState>,
    username: String,
    password: String,
    target: setup::SetupTarget,
) -> Result<Option<setup::FreeTrial>, Message> {
    let password = Zeroizing::new(password);
    let Ok(_busy) = state.busy.try_lock() else {
        return Err(Message::new("auth.errors.busy"));
    };
    if state.updates.is_required() {
        return Err(Message::new(update::REQUIRED_ERROR));
    }
    setup::setup(&state.ctx, &username, &password, &target).await
}

/// Replaces a temporary password (or any password, proven with the current one).
/// The frontend then logs in with the new one.
#[tauri::command]
async fn change_password(
    state: State<'_, AuthState>,
    username: String,
    current_password: String,
    new_password: String,
) -> Result<(), Message> {
    let (current_password, new_password) = (Zeroizing::new(current_password), Zeroizing::new(new_password));
    if state.updates.is_required() {
        return Err(Message::new(update::REQUIRED_ERROR));
    }
    auth::change_password(&state.ctx, &username, &current_password, &new_password).await
}

#[tauri::command]
async fn sign_up(state: State<'_, AuthState>, account: auth::SignUpInput) -> Result<Message, Message> {
    auth::sign_up(&state.ctx, &account).await?;
    Ok(Message::new("auth.signUpSuccess"))
}

/// Seconds until logging in and unlocking work again after too many wrong passwords
/// in a row (login_lockout.rs); 0 when they do.
#[tauri::command]
fn login_lockout_status(state: State<'_, AuthState>) -> i64 {
    login_lockout::remaining(&state.ctx, state.watcher.server_now())
}

/// After a login or unlock failed: if it locked this computer (or found it locked),
/// the frontend shows only the time left.
fn emit_login_lockout(app: &AppHandle, state: &AuthState) {
    let secs = login_lockout::remaining(&state.ctx, state.watcher.server_now());
    if secs > 0 {
        let _ = app.emit(login_lockout::EVENT, secs);
    }
}

#[tauri::command]
async fn login(app: AppHandle, state: State<'_, AuthState>, username: String, password: String) -> Result<SessionInfo, Message> {
    let Ok(_busy) = state.busy.try_lock() else {
        return Err(Message::new("auth.errors.busy"));
    };
    // Offline too: a version the server has stopped must be updated first.
    if state.updates.is_required() {
        return Err(Message::new(update::REQUIRED_ERROR));
    }
    if state.ctx.in_demo() {
        end_sessions(&state).await;
        let session = state.demo.login(&username, &password)?;
        return Ok(keep_login(&app, &state, auth::Login::Full(session)));
    }
    // Too many wrong passwords in a row lock the login screen, timed by the server's clock when known.
    login_lockout::check(&state.ctx, state.watcher.server_now()).inspect_err(|_| emit_login_lockout(&app, &state))?;
    // A new login replaces the previous one.
    end_sessions(&state).await;

    // The watcher decides online or offline; a stale "not online" is checked again first.
    let online = state.watcher.status().is_online() || state.watcher.refresh().await.is_online();
    let login = auth::login(&state.ctx, &username, &password, online).await;
    let login = login_lockout::record(&state.ctx, state.watcher.server_now(), login).inspect_err(|e| {
        emit_login_lockout(&app, &state);
        if e.key == update::REQUIRED_ERROR {
            update_required_by_server(&app, &state);
        }
    })?;
    if let auth::Login::Full(session) = &login {
        if online && !session.info.online {
            // The server went away since the last check: let everyone know now.
            let watcher = Arc::clone(&state.watcher);
            tauri::async_runtime::spawn(async move { watcher.refresh().await });
        }
    }
    Ok(keep_login(&app, &state, login))
}

// --- Demo mode (demo.rs) ----------------------------------------------------

/// Whether the app is the demo, and the account it is tried with.
#[tauri::command]
fn demo_status(state: State<'_, AuthState>) -> demo::DemoStatus {
    demo::DemoStatus::new(state.ctx.in_demo())
}

/// Makes the demo's invented clinic around today; only in the demo, while nobody is logged in.
#[tauri::command]
async fn enter_demo(state: State<'_, AuthState>, sample: demo_sample::Sample) -> Result<(), Message> {
    let Ok(_busy) = state.busy.try_lock() else {
        return Err(Message::new("auth.errors.busy"));
    };
    if !state.ctx.in_demo() || state.session.lock().unwrap().is_some() {
        return Err(Message::new(demo::NOT_AVAILABLE));
    }
    state.demo.start(&sample, clock::now_millis())
}

/// For what would reach beyond the demo: the server, a backup file, the clinic's own data.
fn refuse_in_demo(state: &AuthState) -> Result<(), Message> {
    if state.ctx.in_demo() {
        return Err(Message::new(demo::NOT_AVAILABLE));
    }
    Ok(())
}

/// Makes `login` the open one. Call with `busy` held and no session open.
fn keep_login(app: &AppHandle, state: &AuthState, login: auth::Login) -> SessionInfo {
    match login {
        auth::Login::Full(session) => {
            let info = session.info.clone();
            purge_assistant(state, &session.db);
            *state.session.lock().unwrap() = Some(session);
            // Changes made offline go out now, and what other installations changed comes in.
            request_sync(app);
            info
        }
        auth::Login::Billing(billing) => {
            // Restricted: no database, nothing to sync.
            let info = billing.info.clone();
            *state.billing.lock().unwrap() = Some(billing);
            info
        }
    }
}

/// A restricted login after a purchase is approved (or activated at once): logs in
/// again with the kept credentials, so the clinic opens without typing the password.
/// Returns the new session: full, or still restricted if the subscription does not
/// cover this clinic and computer yet. On failure the restricted session stays open.
#[tauri::command]
async fn resume_login(app: AppHandle, state: State<'_, AuthState>) -> Result<SessionInfo, Message> {
    let Ok(_busy) = state.busy.try_lock() else {
        return Err(Message::new("auth.errors.busy"));
    };
    let (username, password) = state
        .billing
        .lock()
        .unwrap()
        .as_ref()
        .map(BillingSession::resume_request)
        .ok_or_else(|| Message::new("errors.notLoggedIn"))??;
    let login = auth::login(&state.ctx, &username, &password, true).await?;
    // Replaced: the old restricted session ends on the server too.
    let previous = state.billing.lock().unwrap().take();
    if let Some(previous) = previous {
        auth::logout_billing(&state.ctx, previous).await;
    }
    Ok(keep_login(&app, &state, login))
}

/// Never waits for a reconnect in progress: the session is closed at once, and a
/// reconnect that finishes later finds it gone and discards its result.
#[tauri::command]
async fn logout(state: State<'_, AuthState>) -> Result<(), Message> {
    end_sessions(&state).await;
    Ok(())
}

/// Ends the open login, full or restricted, on the server too.
async fn end_sessions(state: &AuthState) {
    let ended = take_session_and_turns(state, |_| true);
    refresh_lan(state);
    if let Some((session, cancels)) = ended {
        // Before the logout, or the server refuses them; at most a few seconds each, all at once.
        for cancel in cancels {
            let _ = cancel.await;
        }
        auth::logout(&state.ctx, session).await;
    }
    let billing = state.billing.lock().unwrap().take();
    if let Some(billing) = billing {
        auth::logout_billing(&state.ctx, billing).await;
    }
}

// --- Subscription (billing.rs) ---------------------------------------------

/// The owner's server token: the restricted session's, or a full online session's.
fn billing_token(state: &AuthState) -> Result<String, Message> {
    server_token(state, "billing.errors.needsServer")
}

/// The open login's server token: the restricted session's, or a full online
/// session's (not while locked). `offline_error` is the error for an offline session.
fn server_token(state: &AuthState, offline_error: &str) -> Result<String, Message> {
    if let Some(billing) = state.billing.lock().unwrap().as_ref() {
        return Ok(billing.token().to_owned());
    }
    with_session(state, |session| session.token().map(str::to_owned).ok_or_else(|| Message::new(offline_error)))
}

#[tauri::command]
async fn billing_status(app: AppHandle, state: State<'_, AuthState>) -> Result<billing::BillingStatus, Message> {
    let token = Zeroizing::new(billing_token(&state)?);
    billing::status(&state.ctx, &token).await.inspect_err(|e| check_server_error(&app, &state, &token, e))
}

#[tauri::command]
async fn list_plans(app: AppHandle, state: State<'_, AuthState>) -> Result<Vec<billing::Plan>, Message> {
    let token = Zeroizing::new(billing_token(&state)?);
    billing::plans(&state.ctx, &token).await.inspect_err(|e| check_server_error(&app, &state, &token, e))
}

#[tauri::command]
async fn quote_payment(
    app: AppHandle,
    state: State<'_, AuthState>,
    plan_id: String,
    mode: billing::PurchaseMode,
) -> Result<billing::Quote, Message> {
    let token = Zeroizing::new(billing_token(&state)?);
    billing::quote(&state.ctx, &token, &plan_id, mode).await.inspect_err(|e| check_server_error(&app, &state, &token, e))
}

#[tauri::command]
async fn create_payment(
    app: AppHandle,
    state: State<'_, AuthState>,
    payment: billing::PaymentInput,
) -> Result<billing::Payment, Message> {
    let token = Zeroizing::new(billing_token(&state)?);
    billing::create_payment(&state.ctx, &token, &payment).await.inspect_err(|e| check_server_error(&app, &state, &token, e))
}

#[tauri::command]
async fn list_my_payments(app: AppHandle, state: State<'_, AuthState>) -> Result<Vec<billing::Payment>, Message> {
    let token = Zeroizing::new(billing_token(&state)?);
    billing::payments(&state.ctx, &token).await.inspect_err(|e| check_server_error(&app, &state, &token, e))
}

#[tauri::command]
async fn cancel_payment(app: AppHandle, state: State<'_, AuthState>, id: String) -> Result<billing::Payment, Message> {
    let token = Zeroizing::new(billing_token(&state)?);
    billing::cancel_payment(&state.ctx, &token, &id).await.inspect_err(|e| check_server_error(&app, &state, &token, e))
}

#[tauri::command]
async fn ai_balances(app: AppHandle, state: State<'_, AuthState>) -> Result<Option<billing::AiBalances>, Message> {
    let token = Zeroizing::new(billing_token(&state)?);
    billing::ai_balances(&state.ctx, &token).await.inspect_err(|e| check_server_error(&app, &state, &token, e))
}

#[tauri::command]
async fn create_ai_top_up(
    app: AppHandle,
    state: State<'_, AuthState>,
    top_up: billing::AiTopUpInput,
) -> Result<billing::Payment, Message> {
    let token = Zeroizing::new(billing_token(&state)?);
    billing::create_ai_top_up(&state.ctx, &token, &top_up).await.inspect_err(|e| check_server_error(&app, &state, &token, e))
}

/// Runs a database action (export, restore, clear) under Rust's own checks,
/// whatever the UI shows: only for a logged-in user whose role has `permission`,
/// while not locked, and only with their own account password (`with_account_password`).
async fn run_database_action<T>(
    app: &AppHandle,
    state: &AuthState,
    account_password: &str,
    permission: &str,
    action: impl FnOnce(&mut Session) -> Result<T, Message>,
) -> Result<T, Message> {
    // Never during a login or a reconnect, which may rekey the database.
    let Ok(_busy) = state.busy.try_lock() else {
        return Err(Message::new("auth.errors.busy"));
    };
    with_account_password(app, state, account_password, "a database action", |session| unlocked_allowed(session, permission), action)
        .await
}

/// The open session, if its role has `permission` and it is not locked.
fn unlocked_allowed<'a>(session: Option<&'a Session>, permission: &str) -> Result<&'a Session, Message> {
    let session = backup::allowed_session(session, permission)?;
    if session.info.locked {
        return Err(Message::new(LOCKED_ERROR));
    }
    Ok(session)
}

/// The open session, if its user owns the clinic, it is online and not locked.
fn unlocked_online_owner(session: Option<&Session>) -> Result<&Session, Message> {
    let session = open_session(session)?;
    if session.info.locked {
        return Err(Message::new(LOCKED_ERROR));
    }
    if !session.info.is_owner {
        return Err(Message::new("database.deactivate.errors.notOwner"));
    }
    if session.token().is_none() {
        return Err(Message::new("database.deactivate.errors.needsServer"));
    }
    Ok(session)
}

/// The open session, whatever its state.
fn open_session(session: Option<&Session>) -> Result<&Session, Message> {
    session.ok_or_else(|| Message::new("errors.notLoggedIn"))
}

/// Runs `action` on the open session once the user has proven it is them with
/// their own account password. `allowed` decides whether the session may do it,
/// checked before the password and again after (no logout or other login in the
/// meantime). After `MAX_WRONG_PASSWORDS` wrong ones in a row the session is
/// logged out, and the frontend told as for a revoked session; `what` names the
/// action in the log.
async fn with_account_password<T>(
    app: &AppHandle,
    state: &AuthState,
    password: &str,
    what: &str,
    allowed: impl Fn(Option<&Session>) -> Result<&Session, Message>,
    action: impl FnOnce(&mut Session) -> Result<T, Message>,
) -> Result<T, Message> {
    let user = {
        let guard = state.session.lock().unwrap();
        allowed(guard.as_ref())?.info.clone()
    };
    // Slow (Argon2id): the session stays free meanwhile.
    let checked = auth::verify_password(&state.ctx, &user, password);

    {
        let mut guard = state.session.lock().unwrap();
        if allowed(guard.as_ref())?.info.user_id != user.user_id {
            return Err(Message::new("errors.notLoggedIn"));
        }
        let session = guard.as_mut().expect("checked above");
        match checked {
            Ok(()) => {
                session.right_password();
                return action(session);
            }
            Err(e) if e.key != auth::WRONG_PASSWORD => return Err(e),
            Err(e) => match session.wrong_password() {
                0 => {}
                left => return Err(e.with("left", left)),
            },
        }
    }

    let message = Message::new("identity.errors.tooManyAttempts").with("max", auth::MAX_WRONG_PASSWORDS);
    if let Some(session) = take_session_if(state, |session| session.info.user_id == user.user_id) {
        eprintln!("Logged out: {} wrong passwords in a row for {what}", auth::MAX_WRONG_PASSWORDS);
        auth::logout(&state.ctx, session).await;
        let _ = app.emit(SESSION_ENDED_EVENT, message.clone());
    }
    Err(message)
}

// --- Locking (the lock screen) ---------------------------------------------

/// Ends the open full login here: the database closes when the session is dropped, and
/// the assistant's handles, tokens and turns go with it (SEC-AS-24).
fn take_session(state: &AuthState) -> Option<Session> {
    take_session_if(state, |_| true)
}

/// `take_session`, if `ends` says so of the open session. Every way a login ends goes through here.
fn take_session_if(state: &AuthState, ends: impl Fn(&Session) -> bool) -> Option<Session> {
    take_session_and_turns(state, ends).map(|(session, _)| session)
}

/// `take_session_if`, with the calls that end its assistant turns on the server.
fn take_session_and_turns(
    state: &AuthState,
    ends: impl Fn(&Session) -> bool,
) -> Option<(Session, Vec<tauri::async_runtime::JoinHandle<()>>)> {
    let session = take_after_phone(&state.session, || end_phone(state), ends)?;
    let cancels = forget_assistant(state, session_token(Some(&session)));
    Some((session, cancels))
}

/// Takes the open session if `ends` says so, after `end_phone`: the phone's log row and its waiting
/// card are written while the session is still open (mobile RC-9, FR-29b). `end_phone` uses the
/// session, so it runs with the lock free, and `ends` is asked again after it.
fn take_after_phone(
    session: &Mutex<Option<Session>>,
    end_phone: impl FnOnce(),
    ends: impl Fn(&Session) -> bool,
) -> Option<Session> {
    if !session.lock().unwrap().as_ref().is_some_and(&ends) {
        return None;
    }
    end_phone();
    session.lock().unwrap().take_if(|session| ends(session))
}

/// Drops every live assistant conversation: handles, tokens, undo entries and turn state. The server
/// is told to drop their open turns too, in the session of `token`: the calls returned.
fn forget_assistant(state: &AuthState, token: Option<Zeroizing<String>>) -> Vec<tauri::async_runtime::JoinHandle<()>> {
    let turns = state.assistant.lock().unwrap().clear();
    state.assistant_server.cancel(token.as_ref(), turns)
}

/// Locks the open login: the lock screen shows, and clinic data stays closed
/// (`with_session`) until `unlock_session`. The database stays open and syncing
/// goes on; the kept password is wiped (`Session::lock`). Only a full session can be locked.
#[tauri::command]
fn lock_session(state: State<'_, AuthState>) -> Result<SessionInfo, Message> {
    let (info, token) = {
        let mut guard = state.session.lock().unwrap();
        let session = guard.as_mut().ok_or_else(|| Message::new("errors.notLoggedIn"))?;
        session.lock();
        (session.info.clone(), session_token(Some(session)))
    };
    // Before its waiting card is forgotten, so that is marked expired (mobile FR-17, FR-29b).
    end_phone(&state);
    // Open cards and turns are dropped (AC-68).
    forget_assistant(&state, token);
    refresh_lan(&state);
    Ok(info)
}

/// Opens a locked login again with the user's own password, which is kept again; an
/// offline session then logs in online at once if it can. Wrong ones count toward the
/// same lock as at the login screen (login_lockout.rs), which refuses unlocking while it lasts.
#[tauri::command]
async fn unlock_session(app: AppHandle, state: State<'_, AuthState>, password: String) -> Result<SessionInfo, Message> {
    let password = Zeroizing::new(password);
    login_lockout::check(&state.ctx, state.watcher.server_now()).inspect_err(|_| emit_login_lockout(&app, &state))?;
    let user = open_session(state.session.lock().unwrap().as_ref())?.info.clone();
    // Slow (Argon2id): the session stays free meanwhile.
    let checked = auth::verify_password(&state.ctx, &user, &password);
    login_lockout::record(&state.ctx, state.watcher.server_now(), checked).map_err(|e| {
        emit_login_lockout(&app, &state);
        if e.key == auth::WRONG_PASSWORD { Message { key: UNLOCK_WRONG_PASSWORD.into(), ..e } } else { e }
    })?;
    let info = {
        let mut guard = state.session.lock().unwrap();
        // Not after a logout or another login in the meantime.
        let session = guard
            .as_mut()
            .filter(|session| session.info.user_id == user.user_id)
            .ok_or_else(|| Message::new("errors.notLoggedIn"))?;
        session.unlock(&password)?;
        session.right_password();
        session.info.clone()
    };
    refresh_lan(&state);
    if !info.online {
        tauri::async_runtime::spawn(async move { reconnect(app).await });
    }
    Ok(info)
}

// --- The user's own account (profile.rs) -----------------------------------

#[tauri::command]
async fn get_profile(app: AppHandle, state: State<'_, AuthState>) -> Result<profile::Profile, Message> {
    let token = Zeroizing::new(server_token(&state, "account.errors.needsServer")?);
    profile::get(&state.ctx, &token).await.inspect_err(|e| check_server_error(&app, &state, &token, e))
}

/// Changes the user's full name, phone, email, birth date and doctor flag on the server,
/// then shows the new name in the open login (and all but the phone and email in the
/// local list of users) at once. Returns the session.
#[tauri::command]
async fn update_profile(
    app: AppHandle,
    state: State<'_, AuthState>,
    profile: profile::ProfileInput,
) -> Result<SessionInfo, Message> {
    let token = Zeroizing::new(server_token(&state, "account.errors.needsServer")?);
    let updated =
        profile::update(&state.ctx, &token, &profile).await.inspect_err(|e| check_server_error(&app, &state, &token, e))?;
    // Still the same user: no logout or other login in the meantime.
    let same_user = |info: &SessionInfo| info.username.eq_ignore_ascii_case(&updated.username);

    if let Some(billing) = state.billing.lock().unwrap().as_mut().filter(|b| same_user(&b.info)) {
        billing.info.full_name = updated.full_name;
        return Ok(billing.info.clone());
    }
    let mut guard = state.session.lock().unwrap();
    let session = guard.as_mut().filter(|s| same_user(&s.info)).ok_or_else(|| Message::new("errors.notLoggedIn"))?;
    if let Err(e) = profile::record_profile(&session.db, &session.info.user_id, &updated) {
        // Written again at the next login anyway.
        eprintln!("Could not save the new profile locally: {e}");
    }
    session.info.full_name = updated.full_name;
    Ok(session.info.clone())
}

/// The error of `change_own_password` when the current password given is wrong.
const WRONG_CURRENT_PASSWORD: &str = "account.password.errors.wrongCurrent";

/// Changes the logged-in user's own password on the server, proven with the current
/// one (the profile dialog). Online logins only. The server then ends every session
/// of the account, this one included, so the app logs in again at once with the new
/// password: the open session goes on (returned), and offline login and the lock
/// screen take the new password from now on (the vault entry is rewritten). If that
/// login fails, the session ends and the login screen asks for the new password.
#[tauri::command]
async fn change_own_password(
    app: AppHandle,
    state: State<'_, AuthState>,
    current_password: String,
    new_password: String,
) -> Result<SessionInfo, Message> {
    let (current_password, new_password) = (Zeroizing::new(current_password), Zeroizing::new(new_password));
    // Never during a login, a reconnect or a database action: logging in again rekeys
    // the database and writes the vault.
    let Ok(_busy) = state.busy.try_lock() else {
        return Err(Message::new("auth.errors.busy"));
    };
    if state.updates.is_required() {
        return Err(Message::new(update::REQUIRED_ERROR));
    }
    // A restricted login, or a full one that is online and not locked.
    server_token(&state, "account.errors.needsServer")?;
    let restricted = state.billing.lock().unwrap().as_ref().map(|billing| billing.info.clone());
    let user = match restricted.clone() {
        Some(user) => user,
        None => open_session(state.session.lock().unwrap().as_ref())?.info.clone(),
    };

    auth::change_password(&state.ctx, &user.username, &current_password, &new_password)
        .await
        .map_err(|e| if e.key == "auth.errors.invalidCredentials" { Message::new(WRONG_CURRENT_PASSWORD) } else { e })
        .inspect_err(|e| check_update_required(&app, &state, e))?;

    let logged_in = if restricted.is_some() {
        login_restricted_again(&app, &state, &user, &new_password).await
    } else {
        login_full_again(&app, &state, &user, &new_password).await
    };
    logged_in.map_err(|reason| {
        eprintln!("Password changed, but not logged in again: {reason}");
        Message::new("account.password.changedLogInAgain")
    })
}

/// After a password change: the open full session logs in online again with the new
/// password, as an offline session reconnects (`reconnect`). Err is the reason, for the log;
/// the session is then ended.
async fn login_full_again(app: &AppHandle, state: &AuthState, user: &SessionInfo, password: &str) -> Result<SessionInfo, String> {
    let request = auth::ReconnectRequest::after_password_change(user, password);
    let (installation, login) = match auth::reconnect_login(&state.ctx, &request).await {
        Ok(result) => result,
        Err(e) => {
            end_session_after_password_change(app, state).await;
            return Err(match e {
                ReconnectError::Later(reason) => reason,
                ReconnectError::TooManyAttempts => "too many attempts".to_owned(),
                ReconnectError::GiveUp(message) | ReconnectError::Revoked(message) => message.key,
            });
        }
    };
    let switched = {
        let mut guard = state.session.lock().unwrap();
        match guard.as_mut() {
            // Not after a logout in the meantime.
            Some(session) if session.info.user_id == user.user_id => {
                auth::switch_online(&state.ctx, session, &login, &request).map(|()| session.info.clone()).map_err(|m| m.key)
            }
            _ => Err("logged out meanwhile".to_owned()),
        }
    };
    match switched {
        Ok(info) => {
            if let Err(message) = auth::finish_reconnect(&state.ctx, &installation, &login, &request).await {
                eprintln!("Logged in again, but offline access not updated: {} {:?}", message.key, message.params);
            }
            request_sync(app);
            Ok(info)
        }
        Err(reason) => {
            auth::discard_login(&state.ctx, login).await;
            end_session_after_password_change(app, state).await;
            Err(reason)
        }
    }
}

/// After a password change: the restricted login logs in again with the new password,
/// as `resume_login` does (it may open the clinic, if the subscription now covers it).
async fn login_restricted_again(app: &AppHandle, state: &AuthState, user: &SessionInfo, password: &str) -> Result<SessionInfo, String> {
    let login = match auth::login(&state.ctx, &user.username, password, true).await {
        Ok(login) => login,
        Err(message) => {
            end_session_after_password_change(app, state).await;
            return Err(message.key);
        }
    };
    // Not after a logout in the meantime.
    let previous = state.billing.lock().unwrap().take_if(|billing| billing.info.user_id == user.user_id);
    let Some(previous) = previous else {
        match login {
            auth::Login::Full(session) => auth::logout(&state.ctx, session).await,
            auth::Login::Billing(billing) => auth::logout_billing(&state.ctx, billing).await,
        }
        return Err("logged out meanwhile".to_owned());
    };
    auth::logout_billing(&state.ctx, previous).await;
    Ok(keep_login(app, state, login))
}

/// The server ended the login's token when the password changed, and logging in again
/// did not work: the login ends here too, and the login screen asks for the new password.
async fn end_session_after_password_change(app: &AppHandle, state: &AuthState) {
    end_sessions(state).await;
    let _ = app.emit(SESSION_ENDED_EVENT, Message::new("account.password.changedLogInAgain"));
}

/// Tells the frontend when a server call failed because this version must be updated first.
fn check_update_required(app: &AppHandle, state: &AuthState, error: &Message) {
    if error.key == update::REQUIRED_ERROR {
        update_required_by_server(app, state);
    }
}

/// After a server call made with `token` failed: as `check_update_required`, and ends
/// the login when the server no longer accepts the token (`end_rejected_session`).
fn check_server_error(app: &AppHandle, state: &AuthState, token: &str, error: &Message) {
    check_update_required(app, state, error);
    if error.key == auth::SESSION_REJECTED_ERROR {
        end_rejected_session(app, state, token);
    }
}

/// The server no longer accepts `token` (revoked: the password was reset or changed
/// elsewhere, the account disabled or removed, ...; or expired). A full session whose
/// grant is still valid goes on offline and logs in again with its kept password
/// (`Session::go_offline`, `reconnect`), which ends it if the user may no longer log in.
/// Otherwise the login that used it ends here too, like a revoked offline session, and
/// the login screen says why. A login opened since then, with another token, is left alone.
fn end_rejected_session(app: &AppHandle, state: &AuthState, token: &str) {
    let offline = state
        .session
        .lock()
        .unwrap()
        .as_mut()
        .filter(|session| session.token() == Some(token))
        .and_then(|session| session.go_offline().then(|| session.info.clone()));
    if let Some(info) = offline {
        eprintln!("The server no longer accepts the session's token: logging in again");
        let _ = app.emit(SESSION_EVENT, info);
        let app = app.clone();
        tauri::async_runtime::spawn(async move { reconnect(app).await });
        return;
    }

    let session = take_session_if(state, |session| session.token() == Some(token));
    let billing = {
        let mut guard = state.billing.lock().unwrap();
        if guard.as_ref().map(BillingSession::token) == Some(token) { guard.take() } else { None }
    };
    if session.is_none() && billing.is_none() {
        return;
    }
    eprintln!("Session ended: the server no longer accepts its token");
    // Closes and locks the database. No logout call: the server already ended it.
    drop(billing);
    // The token ends with the grant at the latest: then it is the same logout as `end_expired_session`.
    let reason = match session {
        Some(session) if session.access_left().is_zero() => {
            auth::close_expired(&state.ctx, session);
            auth::ACCESS_EXPIRED_ERROR
        }
        session => {
            drop(session);
            auth::SESSION_REJECTED_ERROR
        }
    };
    let _ = app.emit(SESSION_ENDED_EVENT, Message::new(reason));
}

// --- Colleagues on the local network (lan.rs) -------------------------------

/// Matches the LAN service to the session: running as its user, locked or not, while
/// their role has `messages.use`, they have not turned it off (lan_setting.rs), it is not the demo and the
/// server certified their key; stopped otherwise, so after logout nobody can reach the user here.
fn refresh_lan(state: &AuthState) {
    let wanted = state.session.lock().unwrap().as_ref().and_then(|session| {
        if state.ctx.in_demo()
            || !roles::can(&session.info, roles::MESSAGES_USE)
            || !lan_setting::enabled(&session.db, &session.info).unwrap_or(false)
        {
            return None;
        }
        let share = lan_share::hello(&session.db).inspect_err(|e| eprintln!("LAN sharing not read: {e}")).ok()?;
        Some(lan::Wanted { identity: session.peer()?.clone(), locked: session.info.locked, share, now: session.now_unix() })
    });
    state.lan.apply(wanted);
    // The phone bridge follows the same moments (lock, unlock, logout, every second).
    refresh_phone(state);
}

/// Every `LAN_REFRESH_INTERVAL`: catches every other change of the session (login,
/// reconnect, renewal, expiry, a role change) without each of them calling `refresh_lan`.
fn watch_lan(app: AppHandle) {
    let spawned = std::thread::Builder::new().name("lan".into()).spawn(move || loop {
        refresh_lan(&app.state::<AuthState>());
        std::thread::sleep(LAN_REFRESH_INTERVAL);
    });
    if let Err(e) = spawned {
        eprintln!("LAN messaging not started: {e}");
    }
}

/// The colleagues online on the local network now; later changes come as `lan::EVENT`.
#[tauri::command]
fn lan_colleagues(state: State<'_, AuthState>) -> Result<Vec<lan::Colleague>, Message> {
    with_messaging(&state, roles::MESSAGES_USE, |_| Ok(state.lan.colleagues()))
}

/// `with_permission`, if the user takes part in messaging on the local network (lan_setting.rs).
fn with_messaging<T>(state: &AuthState, permission: &str, work: impl FnOnce(&Session) -> Result<T, Message>) -> Result<T, Message> {
    with_permission(state, permission, |session| {
        if !lan_setting::enabled(&session.db, &session.info)? {
            return Err(Message::new("messages.errors.turnedOff"));
        }
        work(session)
    })
}

/// Whether the logged-in user takes part in messaging on the local network (lan_setting.rs).
#[tauri::command]
fn lan_enabled(state: State<'_, AuthState>) -> Result<bool, Message> {
    with_permission(&state, roles::SETTINGS_CLINIC, |session| lan_setting::enabled(&session.db, &session.info))
}

/// Turns messaging on the local network on or off for the logged-in user; the service follows at once.
#[tauri::command]
fn set_lan_enabled(state: State<'_, AuthState>, enabled: bool) -> Result<(), Message> {
    with_session(&state, |session| lan_setting::set_enabled(&session.db, &session.info, enabled))?;
    refresh_lan(&state);
    Ok(())
}

// --- Messages between colleagues on the local network (lan_chat.rs) ----------

/// Runs `work` on the open session while it is `owner`'s, locked or not: messages also arrive behind the lock screen.
fn with_owner<T>(state: &AuthState, owner: &[u8], work: impl FnOnce(&Session) -> Result<T, Message>) -> Result<T, Message> {
    let guard = state.session.lock().unwrap();
    let session = guard.as_ref().filter(|session| session.info.user_id == hex::encode(owner));
    work(session.ok_or_else(|| Message::new("errors.notLoggedIn"))?)
}

/// What messages and files from the local network need from the app.
struct ChatHost(AppHandle);

impl lan_chat::Host for ChatHost {
    fn received(&self, owner: &[u8], from: &proto::PeerCertificate, message: lan_chat::Sent) -> bool {
        let stored = with_owner(&self.0.state::<AuthState>(), owner, |session| {
            lan_chat::store_received(&session.db, owner, from, message, clock::now_millis())?;
            Ok(session.info.locked)
        });
        match stored {
            Ok(locked) => {
                let _ = self.0.emit(lan_chat::EVENT, ());
                // The lock screen says nothing about messages.
                if !locked {
                    flash_unfocused_window(&self.0);
                }
                true
            }
            Err(e) => {
                eprintln!("LAN message not stored: {}", e.key);
                false
            }
        }
    }

    fn file_to_send(&self, owner: &[u8], to: &proto::PeerCertificate, message: &str) -> Option<(std::fs::File, u64)> {
        let sent = with_owner(&self.0.state::<AuthState>(), owner, |session| {
            roles::require(&session.info, roles::MESSAGES_FILES)?;
            lan_chat::sent_file(&session.db, owner, &to.user_id, message)
        });
        let (path, size) = sent.ok()??;
        let file = std::fs::File::open(path).ok()?;
        // Changed since: not what was sent.
        (file.metadata().ok()?.len() == size).then_some((file, size))
    }

    fn file_saved(&self, owner: &[u8], message: &str, path: &std::path::Path) {
        let noted = with_owner(&self.0.state::<AuthState>(), owner, |session| lan_chat::note_saved(&session.db, owner, message, path));
        if let Err(e) = noted {
            eprintln!("LAN file saved but not noted: {}", e.key);
        }
        let _ = self.0.emit(lan_chat::EVENT, ());
    }

    fn show_file(&self, file: lan_files::FileView) {
        let _ = self.0.emit(lan_chat::FILE_EVENT, file);
    }
}

/// The taskbar button flashes while the colleague works in another program.
fn flash_unfocused_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main").filter(|window| !window.is_focused().unwrap_or(false)) {
        let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
    }
}

/// The logged-in user's conversations with colleagues, on this computer; also while messaging is turned off.
#[tauri::command]
fn lan_conversations(state: State<'_, AuthState>) -> Result<Vec<lan_chat::Conversation>, Message> {
    with_permission(&state, roles::MESSAGES_USE, |session| lan_chat::conversations(&session.db, &lan_chat::id_bytes(&session.info.user_id)?))
}

/// The latest `limit` messages with a colleague.
#[tauri::command]
fn lan_messages(state: State<'_, AuthState>, colleague: String, limit: u32) -> Result<lan_chat::ChatPage, Message> {
    with_permission(&state, roles::MESSAGES_USE, |session| {
        lan_chat::messages(&session.db, &lan_chat::id_bytes(&session.info.user_id)?, &lan_chat::id_bytes(&colleague)?, limit)
    })
}

#[tauri::command]
fn read_lan_messages(app: AppHandle, state: State<'_, AuthState>, colleague: String) -> Result<(), Message> {
    let read = with_permission(&state, roles::MESSAGES_USE, |session| {
        lan_chat::mark_read(&session.db, &lan_chat::id_bytes(&session.info.user_id)?, &lan_chat::id_bytes(&colleague)?)
    })?;
    if read {
        let _ = app.emit(lan_chat::EVENT, ());
    }
    Ok(())
}

/// Deletes the user's own copy of a conversation.
#[tauri::command]
fn delete_lan_conversation(app: AppHandle, state: State<'_, AuthState>, colleague: String) -> Result<(), Message> {
    with_permission(&state, roles::MESSAGES_USE, |session| {
        lan_chat::delete_conversation(&session.db, &lan_chat::id_bytes(&session.info.user_id)?, &lan_chat::id_bytes(&colleague)?)
    })?;
    let _ = app.emit(lan_chat::EVENT, ());
    Ok(())
}

#[tauri::command]
async fn send_lan_message(app: AppHandle, colleague: String, text: String) -> Result<(), Message> {
    let message = lan_chat::Sent::text(&text)?;
    send_on_lan(app, roles::MESSAGES_USE, colleague, message, None).await
}

/// Offers a colleague the file at `path`, which the user chose in an Open dialog.
#[tauri::command]
async fn send_lan_file(app: AppHandle, colleague: String, path: PathBuf) -> Result<(), Message> {
    let message = lan_chat::Sent::file(&path)?;
    send_on_lan(app, roles::MESSAGES_FILES, colleague, message, Some(path)).await
}

/// Sends `message` and keeps it in the user's own history once the colleague's computer has it.
async fn send_on_lan(
    app: AppHandle,
    permission: &'static str,
    colleague: String,
    message: lan_chat::Sent,
    path: Option<PathBuf>,
) -> Result<(), Message> {
    // Waits for the other computer, without the session's lock.
    let sending = tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AuthState>();
        let owner = with_messaging(&state, permission, |session| lan_chat::id_bytes(&session.info.user_id))?;
        let peer = state.lan.send_message(&lan_chat::id_bytes(&colleague)?, &message)?;
        with_owner(&state, &owner, |session| {
            lan_chat::store_sent(&session.db, &owner, &peer, &message, path.as_deref(), clock::now_millis())
        })?;
        let _ = app.emit(lan_chat::EVENT, ());
        Ok(())
    });
    sending.await.map_err(|e| Message::error("errors.unknown", e))?
}

/// Fetches the file of a received message and saves it as `path`, which the user chose in a Save dialog.
#[tauri::command]
async fn save_lan_file(state: State<'_, AuthState>, id: String, path: PathBuf) -> Result<(), Message> {
    let file = with_messaging(&state, roles::MESSAGES_USE, |session| {
        lan_chat::offered_file(&session.db, &lan_chat::id_bytes(&session.info.user_id)?, &id)
    })?;
    state.lan.take_file(&file, path)
}

/// Stops fetching a file. Nothing left to stop is fine: it may just have finished.
#[tauri::command]
async fn stop_lan_file(state: State<'_, AuthState>, id: String) -> Result<(), Message> {
    with_session(&state, |_| Ok(()))?;
    state.lan.stop_file(&id);
    Ok(())
}

/// Shows the file of a message in its folder.
#[tauri::command]
async fn show_lan_file(state: State<'_, AuthState>, id: String) -> Result<(), Message> {
    let path = with_permission(&state, roles::MESSAGES_USE, |session| {
        lan_chat::file_path(&session.db, &lan_chat::id_bytes(&session.info.user_id)?, &id)
    })?;
    tauri_plugin_opener::reveal_item_in_dir(path).map_err(|_| Message::new("messages.errors.fileMoved"))
}

// --- Sharing the database on the local network (lan_share.rs, lan_sync.rs) ---

/// The open session's database for a round with `peer`, locked or not (sync goes on too), while the
/// session and its data stay the ones the round started with and `peer` stays accepted.
struct SharedDatabase<'a> {
    state: &'a AuthState,
    epoch: u64,
    peer: &'a [u8],
}

impl lan_sync::Database for SharedDatabase<'_> {
    fn with<T>(&self, work: impl FnOnce(&rusqlite::Connection, u64) -> rusqlite::Result<T>) -> Result<T, lan_sync::Stop> {
        let guard = self.state.session.lock().unwrap();
        let session = guard.as_ref().filter(|session| session.data_epoch() == self.epoch).ok_or(lan_sync::Stop::Session)?;
        if !lan_share::is_accepted(&session.db, self.peer)? {
            return Err(lan_sync::Stop::Session);
        }
        Ok(work(&session.db, self.epoch)?)
    }
}

/// Every `LAN_SHARE_INTERVAL`: makes the database the same as those of the computers this one leads.
fn watch_lan_share(app: AppHandle) {
    let spawned = std::thread::Builder::new().name("lan-share".into()).spawn(move || {
        let mut cache = lan_sync::Cache::default();
        loop {
            std::thread::sleep(LAN_SHARE_INTERVAL);
            share_on_lan(&app, &mut cache);
        }
    });
    if let Err(e) = spawned {
        eprintln!("LAN sharing not started: {e}");
    }
}

fn share_on_lan(app: &AppHandle, cache: &mut lan_sync::Cache) {
    let state = app.state::<AuthState>();
    let (me, online) = state.lan.computers();
    let ready = state
        .session
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|session| Some((session.data_epoch(), lan_share::led_from_here(&session.db, &me, online).ok()?)));
    let Some((epoch, led)) = ready else { return };
    for computer in led {
        let peer = &computer.installation_id;
        let before = lan_conflicts_waiting(&state);
        let ask = |request| state.lan.ask(peer, request);
        let changed = match lan_sync::lead(&SharedDatabase { state: &state, epoch, peer }, cache, peer, &ask) {
            Ok(changed) => changed > 0,
            Err(lan_sync::Stop::Session) => return,
            Err(e) => {
                eprintln!("LAN sharing with {} stopped: {e}", computer.hello.computer_name);
                false
            }
        };
        lan_shared(app, changed, before != lan_conflicts_waiting(&state));
    }
}

/// Answers what `peer`, which leads the round, asks about the shared database.
fn answer_lan(app: &AppHandle, peer: &[u8], request: lan_sync::Request) -> lan_sync::Reply {
    let state = app.state::<AuthState>();
    let before = lan_conflicts_waiting(&state);
    let reply = {
        let guard = state.session.lock().unwrap();
        let Some(session) = guard.as_ref().filter(|session| lan_share::is_accepted(&session.db, peer).unwrap_or(false)) else {
            return lan_sync::Reply::Refused;
        };
        lan_sync::answer(&session.db, session.data_epoch(), &mut state.lan_answers.lock().unwrap(), peer, request)
    };
    let reply = reply.unwrap_or_else(|e| {
        eprintln!("LAN sharing: a request was not answered: {e}");
        lan_sync::Reply::Refused
    });
    let changed = matches!(reply, lan_sync::Reply::Applied { changed } if changed > 0);
    lan_shared(app, changed, before != lan_conflicts_waiting(&state));
    reply
}

fn lan_conflicts_waiting(state: &AuthState) -> i64 {
    state.session.lock().unwrap().as_ref().and_then(|session| lan_share::waiting(&session.db).ok()).unwrap_or(0)
}

/// After a step of a round: the pages show what came (`changed`), and the server gets it.
fn lan_shared(app: &AppHandle, changed: bool, conflicts_changed: bool) {
    if changed || conflicts_changed {
        let _ = app.emit(lan_share::EVENT, changed);
    }
    if changed {
        request_sync(app);
    }
}

/// The clinic's other computers and whether this one shares its database with them.
#[tauri::command]
fn lan_share_computers(state: State<'_, AuthState>) -> Result<Vec<lan_share::SharedComputer>, Message> {
    let (me, online) = state.lan.computers();
    with_permission(&state, roles::DATABASE_SHARE, |session| lan_share::computers(&session.db, &session.info, &me, &online))
}

/// Accepts or declines sharing the database with another computer; the other one learns it at once.
#[tauri::command]
fn decide_lan_share(app: AppHandle, state: State<'_, AuthState>, installation_id: String, accept: bool) -> Result<(), Message> {
    refuse_in_demo(&state)?;
    let (_, online) = state.lan.computers();
    with_permission(&state, roles::DATABASE_SHARE, |session| {
        lan_share::decide(&session.db, &session.info, &installation_id, &online, accept)
    })?;
    refresh_lan(&state);
    let _ = app.emit(lan_share::EVENT, false);
    Ok(())
}

/// How many conflicts wait for a choice; everyone may know that.
#[tauri::command]
fn lan_conflict_count(state: State<'_, AuthState>) -> Result<i64, Message> {
    with_session(&state, |session| lan_share::waiting(&session.db))
}

#[tauri::command]
fn lan_conflicts(state: State<'_, AuthState>) -> Result<Vec<lan_share::ShownConflict>, Message> {
    with_permission(&state, roles::DATABASE_CONFLICTS, |session| lan_share::conflicts(&session.db, &session.info))
}

/// Keeps this computer's value of a conflict or takes the other's; the next round applies it on both.
#[tauri::command]
fn choose_lan_conflict(
    app: AppHandle,
    state: State<'_, AuthState>,
    installation_id: String,
    table: String,
    key: String,
    field: String,
    keep_mine: bool,
) -> Result<(), Message> {
    with_permission(&state, roles::DATABASE_CONFLICTS, |session| {
        lan_share::choose(&session.db, &session.info, &installation_id, &table, &key, &field, keep_mine)
    })?;
    let _ = app.emit(lan_share::EVENT, false);
    Ok(())
}

// --- The phone app (phone_bridge.rs) ----------------------------------------

/// Sent when the QR screen for a phone opens (payload `QrScreenEvent`) or closes (null) (mobile FR-11).
const MOBILE_QR_EVENT: &str = "mobile-qr";
/// How a file between the phone and this computer stands (`phone_files::FileView`).
const MOBILE_FILE_EVENT: &str = "mobile-file";
/// How long an empty conversation waits for the assistant's sentences.
const SUGGESTIONS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
/// The language of phone turns: the phone app is Persian only in v1.
const PHONE_LANGUAGE: &str = "fa";

/// The QR screen as the frontend draws it.
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct QrScreenEvent {
    /// The QR code as an SVG document (drawn as an image, never as markup).
    svg: String,
    full_name: String,
    seconds: u64,
}

/// The assistant cannot be reached: the desktop's own rule for its message box (assistant-page.tsx).
fn is_offline(status: ConnectivityStatus) -> bool {
    matches!(status.state, ConnectivityState::Offline | ConnectivityState::ServerUnavailable)
}

/// What the phone bridge needs from the app.
struct BridgeHost(AppHandle);

impl BridgeHost {
    /// The desktop's page shows `conversation` as the phone has it now.
    fn conversation_changed(&self, conversation: [u8; 16]) {
        let _ = self.0.emit(PHONE_CONVERSATION_EVENT, hex::encode(conversation));
    }

    /// Runs `work` on the live conversations of the open session, if its role has `ai.use` now.
    fn with_live<T>(&self, work: impl FnOnce(&Session, &mut assistant::Live) -> Result<T, Message>) -> Result<T, Message> {
        let state = self.0.state::<AuthState>();
        with_session(&state, |session| {
            require_fresh(session, roles::AI_USE)?;
            work(session, &mut state.assistant.lock().unwrap())
        })
    }

    /// What is left to do after a conversation went to the phone, without the session's lock.
    fn opened(&self, phone: &phone_bridge::Phone, let_go: Option<[u8; 16]>, dropped: Option<[u8; 16]>) {
        cancel_open_turns(&self.0.state::<AuthState>(), dropped);
        phone.let_go(let_go);
        if let Some(conversation) = phone.conversation() {
            self.conversation_changed(conversation);
        }
    }
}

impl phone_bridge::Host for BridgeHost {
    fn verify_password(&self, user: &phone_bridge::Wanted, password: &str) -> Result<(), Message> {
        let state = self.0.state::<AuthState>();
        let info = with_session(&state, |session| Ok(session.info.clone()))
            .ok()
            .filter(|info| info.user_id == user.user_id)
            .ok_or_else(|| Message::new(phone_bridge::NOT_OPEN))?;
        // Slow (Argon2id), outside the session lock; never the desktop's counter (login_lockout.rs).
        auth::verify_password(&state.ctx, &info, password)
    }

    fn remember_phone(&self, user_id: &str, device: &phone_keys::Device) -> Option<phone_keys::NewKey> {
        with_session(&self.0.state::<AuthState>(), |session| {
            require_user(session, user_id)?;
            phone_keys::remember(&session.db, user_id, device, clock::now_millis())
        })
        .inspect_err(|e| eprintln!("Phone not remembered: {}", e.key))
        .ok()
    }

    fn knows_phone(&self, user_id: &str, key: &phone_channel::PhoneKey, about: Option<&phone_channel::AboutPhone>) -> Result<bool, Message> {
        with_session(&self.0.state::<AuthState>(), |session| {
            require_user(session, user_id)?;
            phone_keys::is_known(&session.db, user_id, key, about)
        })
    }

    fn phone_came(&self, user_id: &str, stored: &phone_keys::StoredId, about: Option<&phone_channel::AboutPhone>) -> Result<bool, Message> {
        with_session(&self.0.state::<AuthState>(), |session| {
            require_user(session, user_id)?;
            phone_keys::came(&session.db, user_id, stored, about, clock::now_millis())
        })
    }

    fn link_changed(&self) {
        phones_changed(&self.0);
    }

    fn mobile_allowed(&self) -> bool {
        with_session(&self.0.state::<AuthState>(), |session| require_fresh(session, roles::MOBILE_USE)).is_ok()
    }

    fn files_allowed(&self) -> bool {
        with_session(&self.0.state::<AuthState>(), |session| require_fresh(session, roles::MOBILE_FILES)).is_ok()
    }

    fn connected(&self, phone: &phone_bridge::Phone) -> phone_bridge::Opened {
        let opening = self.with_live(|session, live| {
            let opening = phone_conversations::on_connect(session, live, phone, clock::now_millis())?;
            // With the conversation: every frame sent so far is in it, the later ones are not.
            Ok((opening, phone.last_seq()))
        });
        let (opening, seen) = opening.unwrap_or_else(|e| {
            eprintln!("Phone conversation not opened: {}", e.key);
            (None, phone.last_seq())
        });
        let conversation = opening.map(|opening| {
            self.opened(phone, opening.let_go, opening.dropped);
            opening.conversation
        });
        phone_bridge::Opened { conversation, seen }
    }

    fn status(&self) -> phone_channel::Status {
        let state = self.0.state::<AuthState>();
        let user_id = with_session(&state, |session| Ok(session.info.user_id.clone())).ok();
        let media = state.assistant_media.lock().unwrap().clone().filter(|media| user_id.as_ref() == Some(&media.user_id));
        phone_channel::Status {
            offline: is_offline(state.watcher.status()),
            can_create_patients: with_session(&state, |session| require_fresh(session, roles::PATIENTS_CREATE)).is_ok(),
            photos: media.as_ref().map_or(0, |media| media.photos),
            voice: media.is_some_and(|media| media.voice),
            speech_model: state.speech_model.status(state.ctx.in_demo()).into(),
        }
    }

    fn request(&self, phone: phone_bridge::Phone, request: phone_channel::Request, running: phone_bridge::Running) {
        let host = Self(self.0.clone());
        tauri::async_runtime::spawn(async move {
            let phone_channel::Request { id, frame } = request;
            let only_reads = matches!(
                frame,
                phone_channel::FromPhone::Conversations { .. } | phone_channel::FromPhone::Messages { .. } | phone_channel::FromPhone::Suggestions
            );
            match phone_request(&host, &phone, id, frame).await {
                Ok(()) => phone.send(phone_channel::ToPhone::Done { request: id }),
                Err(message) if message.key == phone_bridge::ROLE_NOT_ALLOWED => phone.end_for_role(),
                Err(message) => phone.send(phone_channel::ToPhone::Failed { request: id, message }),
            }
            drop(running);
            if let Some(conversation) = phone.conversation().filter(|_| !only_reads) {
                host.conversation_changed(conversation);
            }
        });
    }

    fn record(&self, user_id: &str, event: phone_bridge::Event) {
        let state = self.0.state::<AuthState>();
        let now = state.watcher.server_now().map_or_else(clock::now_millis, |seconds| seconds * 1000);
        record_phone_event(state.session.lock().unwrap().as_ref(), user_id, event, now);
        if matches!(event, phone_bridge::Event::Connected(_)) {
            // Another phone's message box: what it sends is typed until it says otherwise.
            state.assistant.lock().unwrap().heard.remove(assistant_history::ORIGIN_PHONE);
            refresh_media(&self.0);
        }
        phones_changed(&self.0);
    }

    fn show_qr(&self, screen: Option<phone_bridge::QrScreen>) {
        let Some(screen) = screen else {
            let _ = self.0.emit(MOBILE_QR_EVENT, None::<QrScreenEvent>);
            return;
        };
        let svg = match qrcode::QrCode::new(screen.text.as_bytes()) {
            Ok(code) => code.render::<qrcode::render::svg::Color>().min_dimensions(320, 320).build(),
            Err(e) => return eprintln!("QR code not drawn: {e}"),
        };
        let _ = self.0.emit(MOBILE_QR_EVENT, Some(QrScreenEvent { svg, full_name: screen.full_name, seconds: screen.seconds }));
    }

    fn call_attention(&self) {
        // FR-11, AC-72: to the front where Windows allows; otherwise the taskbar button flashes.
        if let Some(window) = self.0.get_webview_window("main") {
            let _ = window.unminimize();
            if window.set_focus().is_err() || !window.is_focused().unwrap_or(false) {
                let _ = window.request_user_attention(Some(tauri::UserAttentionType::Critical));
            }
        }
    }

    fn show_file(&self, file: &phone_files::FileView) {
        let _ = self.0.emit(MOBILE_FILE_EVENT, file);
    }

    fn detached(&self, conversation: [u8; 16]) {
        let state = self.0.state::<AuthState>();
        // Also while the session is locking: not `with_session`.
        let mut dropped = None;
        if let Some(session) = state.session.lock().unwrap().as_ref() {
            let mut live = state.assistant.lock().unwrap();
            dropped = live
                .void_buttons(&session.db, &conversation, &session.info.user_id, clock::now_millis())
                .inspect_err(|e| eprintln!("Waiting phone card not marked expired: {}", e.key))
                .ok()
                .flatten();
        }
        cancel_open_turns(&state, dropped);
        self.conversation_changed(conversation);
    }

    fn is_idle(&self, conversation: [u8; 16]) -> bool {
        !self.0.state::<AuthState>().assistant.lock().unwrap().is_busy(&conversation, clock::now_millis())
    }

    fn take_over(&self, phone: &phone_bridge::Phone) {
        let taken = self.with_live(|session, live| {
            let opening = phone_conversations::take_over(session, live, phone, clock::now_millis())?;
            Ok(opening.map(|opening| send_opening(phone, opening)))
        });
        match taken {
            Ok(Some((let_go, dropped))) => self.opened(phone, let_go, dropped),
            Ok(None) => {}
            Err(e) => eprintln!("Phone conversation not opened: {}", e.key),
        }
    }
}

/// Sends the phone the conversation it shows from now on, in order with its events: under the session's lock.
/// The rest is for `BridgeHost::opened`.
fn send_opening(phone: &phone_bridge::Phone, opening: phone_conversations::Opening) -> (Option<[u8; 16]>, Option<[u8; 16]>) {
    phone.send(phone_channel::ToPhone::Conversation(opening.conversation));
    (opening.let_go, opening.dropped)
}

/// Whether `session` is still that of `user_id`, whom a phone link was opened for.
fn require_user(session: &Session, user_id: &str) -> Result<(), Message> {
    if session.info.user_id == user_id { Ok(()) } else { Err(Message::new(phone_bridge::NOT_OPEN)) }
}

/// Writes a phone event of `user_id` to their open session's log (mobile RC-9): locked or not. `now` is
/// the server's time if known, which the log is purged by (SEC-F-027).
fn record_phone_event(session: Option<&Session>, user_id: &str, event: phone_bridge::Event, now: i64) {
    let Some(session) = session.filter(|session| session.info.user_id == user_id) else { return };
    let row = assistant_history::ActionRow {
        turn: None,
        user_id,
        tool: assistant_history::PHONE_EVENT,
        outcome: event.outcome(),
        confirmed: false,
        patient_id: None,
        appointment_id: None,
        scheduled_at: None,
        payment: None,
        clash_warning: false,
        check_not_run: false,
        missing_permission: "",
        origin: assistant_history::ORIGIN_PHONE,
    };
    if let Err(e) = assistant_history::record_action(&session.db, &row, now) {
        eprintln!("Phone event not logged: {}", e.key);
    }
}

fn may_download_speech_model(session: &Session, caller: Caller) -> Result<(), Message> {
    caller.check(session)?;
    require_fresh(session, roles::AI_USE)
}

/// One request of the connected phone, in the session of the colleague logged in here (FR-23): the
/// same assistant commands as the desktop's, only on the conversation the phone has, each checked
/// where it runs (`Caller::check`), and the colleague's own conversations (phone_conversations.rs).
async fn phone_request(host: &BridgeHost, phone: &phone_bridge::Phone, id: u64, request: phone_channel::FromPhone) -> Result<(), Message> {
    use phone_channel::FromPhone;
    let app = &host.0;
    if app.state::<AuthState>().updates.is_required() {
        return Err(Message::new(update::REQUIRED_ERROR));
    }
    let caller = Caller::Phone(phone);
    match &request {
        FromPhone::NewConversation => return phone_new_conversation(host, phone),
        FromPhone::Suggestions => {
            let show = |items| phone.send(phone_channel::ToPhone::Suggestions { request: id, items });
            return suggest(app, caller, assistant_dates::Calendar::Persian, PHONE_LANGUAGE, "", show).await;
        }
        FromPhone::InstallSpeechModel => {
            let state = app.state::<AuthState>();
            with_session(&state, |session| may_download_speech_model(session, caller))?;
            return download_speech_model(app, &state).await;
        }
        FromPhone::Conversations { after } => {
            let (items, more) = host.with_live(|session, _| {
                caller.check(session)?;
                phone_history::page(&session.db, &session.info.user_id, after.as_ref())
            })?;
            phone.send(phone_channel::ToPhone::Conversations { request: id, items, more });
            return Ok(());
        }
        FromPhone::Messages { conversation, before } => {
            let key = conversation_id(conversation)?;
            let part = host.with_live(|session, _| {
                caller.check(session)?;
                phone_history::part(&session.db, &key, &session.info.user_id, *before, phone_channel::MAX_PART_BYTES)
            })?;
            phone.send(phone_channel::ToPhone::Messages { request: id, part });
            return Ok(());
        }
        FromPhone::Open { conversation } => {
            let key = conversation_id(conversation)?;
            let (let_go, dropped) = host.with_live(|session, live| {
                caller.check(session)?;
                phone_conversations::may_leave(session, live, phone, Some(key))?;
                Ok(send_opening(phone, phone_conversations::show(session, live, phone, key, clock::now_millis())?))
            })?;
            host.opened(phone, let_go, dropped);
            return Ok(());
        }
        FromPhone::Delete { conversation } => {
            let key = conversation_id(conversation)?;
            let dropped = host.with_live(|session, live| {
                caller.check(session)?;
                phone_conversations::delete(session, live, key)
            })?;
            cancel_open_turns(&app.state::<AuthState>(), dropped);
            if phone.shown() == Some(key) {
                phone_new_conversation(host, phone)?;
            }
            let _ = app.emit(PHONE_DELETED_EVENT, hex::encode(key));
            return Ok(());
        }
        _ => {}
    }
    let Some(conversation) = phone.conversation().map(hex::encode) else {
        with_session(&app.state::<AuthState>(), |session| caller.check(session))?;
        return Err(Message::new("assistant.errors.conversationNotFound"));
    };
    let calendar = assistant_dates::Calendar::Persian;
    match request {
        FromPhone::Send { text, time_zone, photos } => {
            let photos = photos_of(phone.take_attachments(&photos)?)?;
            send_turn(app, caller, &conversation, &text, photos, calendar, PHONE_LANGUAGE, &time_zone).await
        }
        FromPhone::Transcribe { attachment, time_zone } => {
            let clip = clip_of(phone.take_attachments(&[attachment])?)?;
            let transcript = transcribe_audio(app, caller, &conversation, clip, calendar, PHONE_LANGUAGE, &time_zone).await?;
            phone.send(phone_channel::ToPhone::Transcript { request: id, text: transcript.text });
            Ok(())
        }
        FromPhone::DiscardTranscript => discard_transcript(app, caller, &conversation),
        FromPhone::Decide { token, payment: Some(tap), .. } => {
            pay_card(app, caller, &conversation, &token, &click_of(tap), calendar).await
        }
        FromPhone::Decide { token, confirm, payment: None } => decide_card(app, caller, &conversation, &token, confirm, calendar).await,
        FromPhone::Recheck { token } => recheck_card(app, caller, &conversation, &token, calendar).await,
        FromPhone::Retry => retry_turn(app, caller, &conversation, calendar).await,
        FromPhone::Stop => stop_turn(app, caller, &conversation),
        FromPhone::Undo { token } => undo_booking(app, caller, &conversation, &token),
        _ => Ok(()),
    }
}

/// The photos a phone attached, each checked by its content like one from the page.
fn photos_of(attached: Vec<phone_media::Attachment>) -> Result<Vec<assistant_photo::Photo>, Message> {
    attached
        .into_iter()
        .map(|mut it| match it.kind {
            phone_media::Kind::Photo => assistant_photo::Photo::new(std::mem::take(&mut *it.data)),
            _ => Err(Message::new(phone_media::UNEXPECTED)),
        })
        .collect()
}

/// The one recording a phone attached.
fn clip_of(attached: Vec<phone_media::Attachment>) -> Result<assistant_voice::Clip, Message> {
    let unexpected = || Message::new(phone_media::UNEXPECTED);
    let mut sound = attached.into_iter().next().ok_or_else(unexpected)?;
    let source = match sound.kind {
        phone_media::Kind::Recording => assistant_voice::AudioSource::Recorded,
        phone_media::Kind::AudioFile => assistant_voice::AudioSource::File,
        phone_media::Kind::Photo => return Err(unexpected()),
    };
    assistant_voice::Clip::new(source, std::mem::take(&mut *sound.data))
}

fn click_of(tap: phone_protocol::channel::PaymentTap) -> assistant_payment::PaymentClick {
    assistant_payment::PaymentClick { method: Some(tap.method), advance: tap.advance }
}

/// Starts an empty conversation on the phone, which lets go of the one it had.
fn phone_new_conversation(host: &BridgeHost, phone: &phone_bridge::Phone) -> Result<(), Message> {
    host.with_live(|session, live| {
        Caller::Phone(phone).check(session)?;
        phone_conversations::may_leave(session, live, phone, None)
    })?;
    let id = new_conversation(&host.0.state::<AuthState>(), Caller::Phone(phone))?;
    phone.attach(id);
    phone.send(phone_channel::ToPhone::Conversation(phone_channel::Conversation::empty(hex::encode(id))));
    Ok(())
}

/// Matches the phone bridge to the session: it serves the colleague logged in and unlocked here
/// whose key the server certified; anything else ends the phone's connection (FR-17), as does a role
/// without `mobile.use`.
fn refresh_phone(state: &AuthState) {
    let Some(bridge) = state.phone.get() else { return };
    let has_phone = bridge.phone().is_some();
    let wanted = state.session.lock().unwrap().as_ref().filter(|session| !session.info.locked).and_then(|session| {
        Some(phone_bridge::Wanted {
            identity: session.peer()?.clone(),
            user_id: session.info.user_id.clone(),
            full_name: session.info.full_name.clone(),
            epoch: session.data_epoch(),
            mobile_allowed: !has_phone || require_fresh(session, roles::MOBILE_USE).is_ok(),
        })
    });
    bridge.apply(wanted);
}

/// Ends the phone's connection at once, without waiting for its network. It uses the session to log
/// it: never call it while holding the session's lock.
fn end_phone(state: &AuthState) {
    if let Some(bridge) = state.phone.get() {
        bridge.apply(None);
    }
}

/// Starts listening for phones; without it the app works as before.
fn start_phone_bridge(app: &AppHandle) {
    let host = Arc::new(BridgeHost(app.clone()));
    match phone_bridge::PhoneBridge::start(host, device::computer_name()) {
        Ok(bridge) => {
            eprintln!("Phone bridge listening on port {}", bridge.port());
            let _ = app.state::<AuthState>().phone.set(bridge);
        }
        Err(e) => eprintln!("Phone bridge not started: {e}"),
    }
}

/// «انصراف» on the QR screen (FR-13).
#[tauri::command]
fn mobile_qr_cancel(state: State<'_, AuthState>) {
    if let Some(bridge) = state.phone.get() {
        bridge.cancel_qr();
    }
}

/// Whether a phone is connected to the open session, also while it is away.
fn has_phone(state: &AuthState) -> bool {
    state.phone.get().is_some_and(|bridge| bridge.phone().is_some())
}

/// Tells the frontend that the colleague's phones, or the connection of one, changed.
fn phones_changed(app: &AppHandle) {
    let _ = app.emit(PHONE_CONNECTION_EVENT, has_phone(&app.state::<AuthState>()));
}

/// How the phone of the open session is connected.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
enum PhoneConnection {
    Online,
    /// Locked or out of reach: it comes back by itself.
    Away,
}

/// One of the colleague's phones, sent to the frontend.
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct ListedPhone {
    #[serde(flatten)]
    phone: phone_keys::StoredPhone,
    connection: Option<PhoneConnection>,
}

/// The phones the session's own user connected; `connected`: the one of the open session.
fn own_phones(session: &Session, connected: Option<&phone_bridge::Phone>) -> Result<Vec<ListedPhone>, Message> {
    roles::require(&session.info, roles::MOBILE_USE)?;
    let connection = |phone: &phone_keys::StoredPhone| {
        let connected = connected.filter(|connected| connected.stored().map(hex::encode).as_ref() == Some(&phone.id))?;
        Some(if connected.link().is_some() { PhoneConnection::Online } else { PhoneConnection::Away })
    };
    let phones = phone_keys::list(&session.db, &session.info.user_id)?;
    Ok(phones.into_iter().map(|phone| ListedPhone { connection: connection(&phone), phone }).collect())
}

/// Forgets the phone `id` of the session's own user: from now on it needs the password.
fn forget_own_phone(session: &Session, id: &str) -> Result<phone_keys::StoredId, Message> {
    roles::require(&session.info, roles::MOBILE_USE)?;
    phone_keys::forget(&session.db, &session.info.user_id, id)
}

#[tauri::command]
fn mobile_phones(state: State<'_, AuthState>) -> Result<Vec<ListedPhone>, Message> {
    let connected = state.phone.get().and_then(|bridge| bridge.phone());
    with_session(&state, |session| own_phones(session, connected.as_ref()))
}

/// Removes one of the user's phones and ends its connection.
#[tauri::command]
fn mobile_phone_remove(app: AppHandle, state: State<'_, AuthState>, id: String) -> Result<(), Message> {
    let stored = with_session(&state, |session| forget_own_phone(session, &id))?;
    if let Some(bridge) = state.phone.get() {
        bridge.disconnect_stored(&stored);
    }
    phones_changed(&app);
    Ok(())
}

/// Whether the assistant page shows the phone's line (FR-31).
#[tauri::command]
fn mobile_connected(state: State<'_, AuthState>) -> Result<bool, Message> {
    with_session(&state, |_| Ok(has_phone(&state)))
}

/// «قطع اتصال گوشی» (FR-31), of the open session only.
#[tauri::command]
fn mobile_disconnect(state: State<'_, AuthState>) -> Result<(), Message> {
    with_session(&state, |_| Ok(()))?;
    if let Some(bridge) = state.phone.get() {
        bridge.disconnect();
    }
    Ok(())
}

/// The phone of the open session, if its user's role has `permission` now. Used after the session's lock is free: a
/// file waits for the disk.
fn phone_for_files(state: &AuthState, permission: &str) -> Result<phone_bridge::Phone, Message> {
    with_session(state, |session| require_fresh(session, permission))?;
    state.phone.get().and_then(|bridge| bridge.phone()).ok_or_else(|| Message::new("mobile.files.away"))
}

/// Offers the phone the file at `path`, which the user chose in an Open dialog.
#[tauri::command]
async fn mobile_file_send(state: State<'_, AuthState>, path: PathBuf) -> Result<(), Message> {
    phone_for_files(&state, roles::MOBILE_FILES)?.offer_file(&path)
}

/// Saves the file `id` the phone wants to send as `path`, which the user chose in a Save dialog.
#[tauri::command]
async fn mobile_file_save(state: State<'_, AuthState>, id: u64, path: PathBuf) -> Result<(), Message> {
    phone_for_files(&state, roles::MOBILE_USE)?.save_file(id, path)
}

/// Declines or stops the file `id`. Nothing left to end is fine: it may just have finished.
#[tauri::command]
async fn mobile_file_end(state: State<'_, AuthState>, direction: phone_files::Direction, id: u64) -> Result<(), Message> {
    with_session(&state, |_| Ok(()))?;
    if let Some(phone) = state.phone.get().and_then(|bridge| bridge.phone()) {
        phone.end_file(direction, id);
    }
    Ok(())
}

/// The conversation the phone shows now, if it is one of this colleague's: the desktop opens it read-only (FR-29d).
#[tauri::command]
fn mobile_attached_conversation(state: State<'_, AuthState>) -> Result<Option<String>, Message> {
    with_session(&state, |_| Ok(state.phone.get().and_then(|bridge| bridge.phone()).and_then(|phone| phone.conversation()).map(hex::encode)))
}

/// Ends the open session when the grant it was opened with expires, online or
/// offline, so leaving the app open never outlasts it. Checked at the deadline and
/// every `ACCESS_CHECK_INTERVAL`; the same tick runs the assistant's daily purge.
fn watch_access_expiry(app: AppHandle) {
    std::thread::Builder::new()
        .name("access-expiry".into())
        .spawn(move || loop {
            let left = end_expired_session(&app).map_or(ACCESS_CHECK_INTERVAL, |left| left.min(ACCESS_CHECK_INTERVAL));
            purge_assistant_daily(&app.state::<AuthState>());
            std::thread::sleep(left);
        })
        .expect("starting the access expiry thread");
}

/// Ends the open session if its grant has expired. Returns how long it has left,
/// if one is still open.
fn end_expired_session(app: &AppHandle) -> Option<std::time::Duration> {
    let state = app.state::<AuthState>();
    let left = state.session.lock().unwrap().as_ref()?.access_left();
    if !left.is_zero() {
        return Some(left);
    }
    let session = take_session_if(&state, |session| session.access_left().is_zero())?;
    eprintln!("Session ended: its offline grant expired");
    auth::close_expired(&state.ctx, session);
    let _ = app.emit(SESSION_ENDED_EVENT, Message::new(auth::ACCESS_EXPIRED_ERROR));
    None
}

/// Saves an encrypted copy of the clinic database to `path` (chosen by the user
/// in a Save dialog). Returns the recovery key: shown once, never stored.
#[tauri::command]
async fn export_database(
    app: AppHandle,
    state: State<'_, AuthState>,
    account_password: String,
    path: PathBuf,
    password: String,
) -> Result<String, Message> {
    refuse_in_demo(&state)?;
    let (account_password, password) = (Zeroizing::new(account_password), Zeroizing::new(password));
    run_database_action(&app, &state, &account_password, roles::DATABASE_BACKUP, |session| {
        backup::export(&session.db, &state.ctx.data_dir, &path, &password)
    })
    .await
}

/// Restores the backup at `path` into the clinic database, replacing its contents
/// or merging into them (`mode`).
#[tauri::command]
async fn restore_database(
    app: AppHandle,
    state: State<'_, AuthState>,
    account_password: String,
    path: PathBuf,
    password: String,
    recovery_key: String,
    mode: backup::RestoreMode,
) -> Result<(), Message> {
    refuse_in_demo(&state)?;
    let account_password = Zeroizing::new(account_password);
    let (password, recovery_key) = (Zeroizing::new(password), Zeroizing::new(recovery_key));
    run_database_action(&app, &state, &account_password, roles::DATABASE_RESTORE, |session| {
        backup::restore(&session.db, &session.info, &state.ctx.data_dir, &path, &password, &recovery_key, mode)?;
        // The restored data is not what the server last saw: all of it is synced again,
        // and a sync running meanwhile drops its answer.
        session.data_replaced();
        purge_assistant(&state, &session.db);
        if let Err(e) = sync::resync_all(&session.db) {
            eprintln!("Restored, but not marked for syncing: {e}");
        }
        Ok(())
    })
    .await?;
    request_sync(&app);
    Ok(())
}

/// Deletes all clinic data on this computer, then logs out: the manager logs in
/// again to the emptied database, where their role was kept.
#[tauri::command]
async fn clear_database(app: AppHandle, state: State<'_, AuthState>, account_password: String) -> Result<(), Message> {
    let account_password = Zeroizing::new(account_password);
    run_database_action(&app, &state, &account_password, roles::DATABASE_CLEAR, |session| {
        backup::clear(&session.db, &session.info)?;
        session.data_replaced();
        Ok(())
    })
    .await?;
    let session = take_session(&state);
    if let Some(session) = session {
        auth::logout(&state.ctx, session).await;
    }
    Ok(())
}

/// Deactivates this computer for the clinic (owner only, online), freeing its place in
/// the subscription's device limit. Everything waiting to be synced is sent first;
/// refused while any is left. Then the session ends, all clinic data on this computer
/// is deleted (`setup::forget`), and the login screen starts the clinic setup.
#[tauri::command]
async fn deactivate_installation(app: AppHandle, state: State<'_, AuthState>, account_password: String) -> Result<(), Message> {
    let account_password = Zeroizing::new(account_password);
    let Ok(_busy) = state.busy.try_lock() else {
        return Err(Message::new("auth.errors.busy"));
    };
    let token = with_account_password(&app, &state, &account_password, "deactivating", unlocked_online_owner, |session| {
        Ok(Zeroizing::new(session.token().expect("checked by unlocked_online_owner").to_owned()))
    })
    .await?;
    // An online session can outlive the connection: the server must answer right now.
    if !state.watcher.refresh().await.is_online() {
        return Err(Message::new("database.deactivate.errors.needsServer"));
    }

    run_sync(&app, &state).await;
    if state.syncer.status(&state.session).pending > 0 {
        return Err(Message::new("database.deactivate.errors.unsynced"));
    }

    setup::deactivate(&state.ctx, &token).await.inspect_err(|e| check_server_error(&app, &state, &token, e))?;
    // Closes the database so its file can be deleted. No logout call: the server already ended the session.
    drop(take_session(&state));
    setup::forget(&state.ctx.data_dir)
}

/// The token for a call about showing the clinic on the public website: the clinic owner's, whose
/// role may change the clinic's settings. The server checks the owner again.
fn website_owner_token(session: &Session) -> Result<Zeroizing<String>, Message> {
    roles::require(&session.info, roles::SETTINGS_CLINIC)?;
    if !session.info.is_owner {
        return Err(Message::new(website_listing::OWNER_ONLY));
    }
    session_token(Some(session)).ok_or_else(|| Message::new(website_listing::NEEDS_SERVER))
}

/// As `website_owner_token`, or the restricted session's, which is always an owner's: the consent
/// can be withdrawn without a subscription too.
fn website_listing_token(state: &AuthState) -> Result<Zeroizing<String>, Message> {
    if let Some(billing) = state.billing.lock().unwrap().as_ref() {
        return Ok(Zeroizing::new(billing.token().to_owned()));
    }
    with_session(state, website_owner_token)
}

/// Whether the owner has agreed to show the clinic on the public website.
#[tauri::command]
async fn website_listed(app: AppHandle, state: State<'_, AuthState>) -> Result<bool, Message> {
    let token = website_listing_token(&state)?;
    website_listing::get(&state.ctx, &token).await.inspect_err(|e| check_server_error(&app, &state, &token, e))
}

/// Records the owner's consent to show the clinic on the public website, or withdraws it.
#[tauri::command]
async fn set_website_listed(app: AppHandle, state: State<'_, AuthState>, listed: bool) -> Result<(), Message> {
    let token = website_listing_token(&state)?;
    website_listing::set(&state.ctx, &token, listed).await.inspect_err(|e| check_server_error(&app, &state, &token, e))
}

/// Runs after every connectivity check: tells the frontend about changes and,
/// while the server is reachable, lets an offline session reconnect.
fn on_connectivity(app: &AppHandle, status: ConnectivityStatus, changed: bool) {
    if changed {
        if let Err(e) = app.emit(connectivity::EVENT, status) {
            eprintln!("Could not send the connectivity status: {e}");
        }
    }
    let state = app.state::<AuthState>();
    if changed {
        tell_phone_status(app, &state);
        if status.is_online() && has_phone(&state) {
            refresh_media(app);
        }
    }
    if let Some(minimum) = state.watcher.minimum_app_version() {
        if state.updates.set_minimum(&minimum) {
            eprintln!("Minimum app version from the server: {minimum:?}; update required: {}", state.updates.is_required());
            let _ = app.emit(update::EVENT, state.updates.status());
        }
    }
    if status.is_online() {
        if state.updates.check_due() {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                let state = app.state::<AuthState>();
                check_updates(&app, &state).await;
                check_speech_model(&app, &state).await;
            });
        }
        if !state.updates.is_required() {
            let online_session = state.session.lock().unwrap().as_ref().is_some_and(|s| s.token().is_some());
            if online_session {
                // Brings in what the clinic's other installations changed.
                request_sync(app);
                let app = app.clone();
                tauri::async_runtime::spawn(async move { renew_access(app).await });
            } else {
                let app = app.clone();
                tauri::async_runtime::spawn(async move { reconnect(app).await });
            }
        }
    }
}

/// Gets the online session a new grant from the server before its own ends
/// (`Session::renew_request`), so staying online never ends it by expiry.
async fn renew_access(app: AppHandle) {
    let state = app.state::<AuthState>();
    // Never during a login, a reconnect or a database action: they write the vault too.
    let Ok(_busy) = state.busy.try_lock() else {
        return;
    };
    let request =
        state.session.lock().unwrap().as_mut().and_then(|s| Some((s.info.clone(), s.renew_request()?, s.peer().cloned())));
    let Some((user, token, peer)) = request else {
        return;
    };

    // Applied only to the session the request came from, and only if it is still open.
    let still_open = |session: &Session| session.token() == Some(token.as_str());
    match auth::renew_access(&state.ctx, &user, &token, peer).await {
        Ok(renewed) => {
            let info = state.session.lock().unwrap().as_mut().filter(|s| still_open(s)).map(|session| {
                session.apply_renewal(&renewed);
                session.info.clone()
            });
            if let Some(info) = info {
                let _ = app.emit(SESSION_EVENT, info);
            }
        }
        Err(RenewError::Later(message)) => {
            eprintln!("Access not renewed yet: {}", message.key);
            check_server_error(&app, &state, &token, &message);
        }
        Err(RenewError::Revoked(message)) => {
            eprintln!("Session ended by the server: {}", message.key);
            if let Some(session) = take_session_if(&state, still_open) {
                drop(session); // locks the database
                let _ = app.emit(SESSION_ENDED_EVENT, message);
            }
        }
    }
}

/// Logs an offline session in online once the server is back, without closing it:
/// the user keeps working, and the database is rekeyed in place.
async fn reconnect(app: AppHandle) {
    let state = app.state::<AuthState>();
    if state.ctx.in_demo() {
        return;
    }
    // Another login or reconnect is running: this one is not needed.
    let Ok(_busy) = state.busy.try_lock() else {
        return;
    };
    let Some(request) = state.session.lock().unwrap().as_ref().and_then(Session::reconnect_request) else {
        return;
    };

    let (installation, login) = match auth::reconnect_login(&state.ctx, &request).await {
        Ok(result) => result,
        Err(ReconnectError::Later(reason)) => {
            eprintln!("Reconnecting later: {reason}");
            return;
        }
        Err(ReconnectError::TooManyAttempts) => {
            // Stays offline, with its password and vault entry: the password was not checked.
            eprintln!("Reconnecting in {} minutes: the server checks no password for now", auth::TOO_MANY_ATTEMPTS_WAIT / 60);
            if let Some(session) = state.session.lock().unwrap().as_mut().filter(|s| s.is_waiting_for(&request)) {
                session.wait_before_reconnecting();
            }
            return;
        }
        Err(ReconnectError::GiveUp(message)) => {
            eprintln!("Not reconnecting: {}", message.key);
            if let Some(session) = state.session.lock().unwrap().as_mut() {
                session.stop_reconnecting();
            }
            return;
        }
        Err(ReconnectError::Revoked(message)) => {
            eprintln!("Session ended by the server: {}", message.key);
            if let Some(session) = take_session_if(&state, |session| session.is_waiting_for(&request)) {
                drop(session); // locks the database
                let _ = app.emit(SESSION_ENDED_EVENT, message);
            }
            return;
        }
    };

    // Applied only to the session the request came from, and only if it is still open.
    let switched = {
        let mut guard = state.session.lock().unwrap();
        match guard.as_mut() {
            Some(session) if session.is_waiting_for(&request) => Some(
                auth::switch_online(&state.ctx, session, &login, &request).map(|()| session.info.clone()),
            ),
            _ => None,
        }
    };
    match switched {
        None => auth::discard_login(&state.ctx, login).await,
        Some(Err(message)) => {
            // The session stays as it was (offline); the next login sorts the keys out.
            eprintln!("Could not switch to online: {} {:?}", message.key, message.params);
            if let Some(session) = state.session.lock().unwrap().as_mut() {
                session.stop_reconnecting();
            }
            auth::discard_login(&state.ctx, login).await;
        }
        Some(Ok(info)) => {
            match auth::finish_reconnect(&state.ctx, &installation, &login, &request).await {
                Ok(members) => {
                    if let Some(session) = state.session.lock().unwrap().as_ref() {
                        auth::save_member_details(&session.db, &members);
                    }
                }
                Err(message) => {
                    eprintln!("Reconnected, but offline access not updated: {} {:?}", message.key, message.params);
                }
            }
            eprintln!("Offline session of {} is online again", info.username);
            let _ = app.emit(SESSION_EVENT, info);
            // What was changed offline goes to the server now.
            request_sync(&app);
        }
    }
}

/// Debug builds only: F12 opens DevTools (the browser's own shortcut is off, see lockdown.rs).
#[tauri::command]
fn open_devtools(window: tauri::WebviewWindow) {
    #[cfg(debug_assertions)]
    window.open_devtools();
    #[cfg(not(debug_assertions))]
    let _ = window;
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        // Its endpoint (the server's address) is set when checking (update.rs).
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            let api = api::Api::new(settings::server_url(&data_dir));
            api.set_in_demo(demo::IS_DEMO_BUILD);
            let watcher = Watcher::new(api.clone());
            let assistant_server = assistant_server::Link::new(assistant_server::server(&api));
            let ctx = Context::new(data_dir.clone(), api);
            let (handle, answering, chat) = (app.handle().clone(), app.handle().clone(), ChatHost(app.handle().clone()));
            let notify = move |colleagues| {
                let _ = handle.emit(lan::EVENT, colleagues);
                let _ = handle.emit(lan_share::EVENT, false);
            };
            let answer = move |peer: &[u8], request| answer_lan(&answering, peer, request);
            let lan = lan::Lan::new(data_dir.clone(), ctx.signing_public_key, notify, answer, chat);
            app.manage(AuthState {
                updates: update::Updates::new(&data_dir),
                ctx,
                lan,
                lan_answers: Mutex::default(),
                watcher: Arc::clone(&watcher),
                session: Mutex::new(None),
                billing: Mutex::new(None),
                busy: tauri::async_runtime::Mutex::new(()),
                syncer: sync::Syncer::new(),
                assistant: Mutex::new(assistant::Live::default()),
                assistant_purged: Mutex::new(None),
                assistant_media: Mutex::new(None),
                assistant_server,
                speech_model: speech_model::SpeechModel::new(&data_dir),
                phone: std::sync::OnceLock::new(),
                demo: demo::Demo::default(),
            });
            let handle = app.handle().clone();
            watcher.start(move |status, changed| on_connectivity(&handle, status, changed));
            watch_access_expiry(app.handle().clone());
            watch_lan(app.handle().clone());
            watch_lan_share(app.handle().clone());
            start_phone_bridge(app.handle());
            caps_lock::watch(app.handle().clone());

            // The window starts hidden and the frontend shows it once its splash is drawn
            // (src/main.tsx). If the frontend fails to load, show it anyway rather than
            // leave a running app with no window.
            if let Some(window) = app.get_webview_window("main") {
                lockdown::apply(&window);
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    if !window.is_visible().unwrap_or(true) {
                        let _ = window.show();
                    }
                });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            current_session,
            connectivity_status,
            check_connectivity,
            caps_lock_state,
            network_time,
            network_country,
            fix_system_clock,
            calendar_events,
            connection_status,
            setup_needed,
            list_my_clinics,
            list_cities,
            setup_clinic,
            sign_up,
            demo_status,
            enter_demo,
            change_password,
            login,
            login_lockout_status,
            resume_login,
            logout,
            lock_session,
            unlock_session,
            get_profile,
            update_profile,
            change_own_password,
            billing_status,
            list_plans,
            quote_payment,
            create_payment,
            list_my_payments,
            cancel_payment,
            ai_balances,
            create_ai_top_up,
            export_database,
            restore_database,
            clear_database,
            deactivate_installation,
            website_listed,
            set_website_listed,
            open_devtools,
            update_status,
            check_for_update,
            install_update,
            speech_model_status,
            install_speech_model,
            sync_status,
            sync_now,
            list_patients,
            get_patient,
            save_patient,
            list_treatments,
            list_treatment_types,
            save_treatment,
            delete_treatment,
            list_appointments,
            save_appointment,
            delete_appointment,
            begin_closeout,
            save_closeout,
            assistant_access,
            assistant_set_enabled,
            assistant_transcribe,
            assistant_discard_transcript,
            assistant_new_conversation,
            assistant_suggest,
            assistant_send,
            assistant_decide,
            assistant_pay,
            assistant_payment_form,
            assistant_set_currency,
            assistant_recheck,
            assistant_retry,
            assistant_stop,
            assistant_undo,
            assistant_conversations,
            assistant_messages,
            assistant_delete_conversation,
            mobile_qr_cancel,
            mobile_connected,
            mobile_phones,
            mobile_phone_remove,
            mobile_disconnect,
            mobile_attached_conversation,
            mobile_file_send,
            mobile_file_save,
            mobile_file_end,
            lan_conversations,
            lan_messages,
            read_lan_messages,
            delete_lan_conversation,
            send_lan_message,
            send_lan_file,
            save_lan_file,
            stop_lan_file,
            show_lan_file,
            assistant_actions,
            list_medical_alerts,
            save_medical_alert,
            remove_medical_alert,
            list_patient_teeth,
            save_patient_tooth,
            save_teeth_picture,
            patient_history,
            list_local_users,
            refresh_member_details,
            list_work_hours,
            save_work_hours,
            replace_work_day,
            clock_out,
            delete_work_hours,
            save_work_day_note,
            work_hours_summary,
            list_reminders,
            add_reminder,
            delete_reminder,
            list_payments,
            save_payment,
            delete_payment,
            list_treatment_fees,
            list_expense_categories,
            save_expense_category,
            delete_expense_category,
            list_expenses,
            save_expense,
            delete_expense,
            expense_summary,
            list_colleague_payments,
            save_colleague_payment,
            delete_colleague_payment,
            list_invoices,
            invoice_details,
            save_invoice,
            cancel_invoice,
            delete_invoice,
            save_invoice_payment,
            delete_invoice_payment,
            supplier_balances,
            invoice_units,
            financial_report,
            treatments_report,
            list_suppliers,
            save_supplier,
            supplier_page,
            delete_supplier,
            supplier_cities,
            search_suppliers,
            add_found_supplier,
            find_existing_supplier,
            use_existing_supplier,
            create_member,
            find_member,
            add_found_member,
            list_pending_members,
            delete_pending_member,
            member_profile,
            update_member,
            set_member_doctor,
            list_employees,
            employment_history,
            employee_clinics,
            end_employment,
            restart_employment,
            end_my_employment,
            permission_catalog,
            list_roles,
            save_role,
            delete_role,
            assign_role,
            lan_colleagues,
            lan_enabled,
            set_lan_enabled,
            lan_share_computers,
            decide_lan_share,
            lan_conflict_count,
            lan_conflicts,
            choose_lan_conflict,
            languages::get_language_catalog,
            languages::list_installed_languages,
            languages::install_language,
            languages::remove_language,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            // Closing the app always logs out: the server token is ended and the
            // database locked. The window is already gone, so the wait isn't seen.
            if let tauri::RunEvent::Exit = event {
                if let Some(state) = app.try_state::<AuthState>() {
                    if let Some(bridge) = state.phone.get() {
                        bridge.close();
                    }
                    tauri::async_runtime::block_on(end_sessions(&state));
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use phone_bridge::tests::{wanted, TestPhone, PASSWORD};

    fn manager(user_id: [u8; 16]) -> SessionInfo {
        SessionInfo {
            user_id: hex::encode(user_id),
            username: String::new(),
            full_name: String::new(),
            role: localdb::ROLE_MANAGER.into(),
            permissions: roles::all(),
            is_admin: false,
            is_owner: false,
            online: false,
            offline_until: 0,
            billing: None,
            locked: false,
        }
    }

    /// TC-10: every assistant command runs through `with_session`, which refuses a logged-out,
    /// billing-only or locked login before touching any data.
    #[test]
    fn only_an_open_unlocked_session_runs_commands() {
        assert_eq!(unlocked(None).err().map(|e| e.key), Some("errors.notLoggedIn".to_owned()));
        let mut session = Session::for_tests(manager([1u8; 16]), rusqlite::Connection::open_in_memory().unwrap());
        assert!(unlocked(Some(&session)).is_ok());
        session.lock();
        assert_eq!(unlocked(Some(&session)).err().map(|e| e.key), Some(LOCKED_ERROR.to_owned()));
    }

    /// Reading whether the clinic can use the assistant needs `ai.use` and the server; changing it, the owner.
    #[test]
    fn the_assistants_switch_needs_the_owner_online_with_ai_use() {
        const USER: [u8; 16] = [10; 16];
        let dir = std::env::temp_dir().join(format!("dental-lib-access-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = localdb::create(&dir.join(localdb::DATABASE_FILE), &[21u8; 32]).unwrap();
        localdb::record_login(&db, &USER, "user10", "", localdb::ROLE_MANAGER, 1).unwrap();
        let mut session = Session::for_tests(manager(USER), db);
        let key = |session: &Session, owner_only| assistant_access_token(session, owner_only).map(|token| token.to_string()).map_err(|e| e.key);

        assert_eq!(key(&session, false), Err("assistant.offline".into()));
        session.set_token("invented");
        assert_eq!(key(&session, false), Ok("invented".into()));
        assert_eq!(key(&session, true), Err(assistant_access::OWNER_ONLY.into()));
        session.info.is_owner = true;
        assert_eq!(key(&session, true), Ok("invented".into()));

        // The role as it is in the database now, not as it was at login.
        localdb::set_role(&session.db, &USER, localdb::ROLE_STAFF).unwrap();
        for owner_only in [false, true] {
            assert_eq!(key(&session, owner_only), Err("roles.errors.denied".into()));
        }
    }

    #[test]
    fn showing_the_clinic_on_the_website_needs_the_owner_online_with_the_clinics_settings() {
        let mut session = Session::for_tests(manager([11; 16]), rusqlite::Connection::open_in_memory().unwrap());
        let key = |session: &Session| website_owner_token(session).map(|token| token.to_string()).map_err(|e| e.key);

        session.set_token("invented");
        assert_eq!(key(&session), Err(website_listing::OWNER_ONLY.into()));
        session.info.is_owner = true;
        assert_eq!(key(&session), Ok("invented".into()));
        session.info.permissions.retain(|permission| permission != roles::SETTINGS_CLINIC);
        assert_eq!(key(&session), Err("roles.errors.denied".into()));

        let mut offline = Session::for_tests(manager([11; 16]), rusqlite::Connection::open_in_memory().unwrap());
        offline.info.is_owner = true;
        assert_eq!(key(&offline), Err(website_listing::NEEDS_SERVER.into()));
    }

    /// The bridge's host as `BridgeHost`, on a session without the app around it.
    struct SessionHost {
        session: Arc<Mutex<Option<Session>>>,
        live: Arc<Mutex<assistant::Live>>,
        conversation: [u8; 16],
    }

    impl phone_bridge::Host for SessionHost {
        fn verify_password(&self, _: &phone_bridge::Wanted, _: &str) -> Result<(), Message> {
            Ok(())
        }
        fn remember_phone(&self, user_id: &str, device: &phone_keys::Device) -> Option<phone_keys::NewKey> {
            phone_keys::remember(&self.session.lock().unwrap().as_ref()?.db, user_id, device, 5).ok()
        }
        fn knows_phone(&self, _: &str, _: &phone_channel::PhoneKey, _: Option<&phone_channel::AboutPhone>) -> Result<bool, Message> {
            Ok(true)
        }
        fn phone_came(&self, user_id: &str, stored: &phone_keys::StoredId, about: Option<&phone_channel::AboutPhone>) -> Result<bool, Message> {
            phone_keys::came(&self.session.lock().unwrap().as_ref().unwrap().db, user_id, stored, about, 9)
        }
        fn link_changed(&self) {}
        fn mobile_allowed(&self) -> bool {
            true
        }
        fn files_allowed(&self) -> bool {
            true
        }
        fn show_file(&self, _: &phone_files::FileView) {}
        fn connected(&self, phone: &phone_bridge::Phone) -> phone_bridge::Opened {
            phone.attach(self.conversation);
            phone_bridge::Opened::default()
        }
        fn status(&self) -> phone_channel::Status {
            phone_channel::Status::default()
        }
        fn request(&self, _: phone_bridge::Phone, _: phone_channel::Request, _: phone_bridge::Running) {}
        fn record(&self, user_id: &str, event: phone_bridge::Event) {
            record_phone_event(self.session.lock().unwrap().as_ref(), user_id, event, clock::now_millis());
        }
        fn show_qr(&self, _: Option<phone_bridge::QrScreen>) {}
        fn call_attention(&self) {}
        fn detached(&self, conversation: [u8; 16]) {
            if let Some(session) = self.session.lock().unwrap().as_ref() {
                let user_id = &session.info.user_id;
                self.live.lock().unwrap().void_buttons(&session.db, &conversation, user_id, clock::now_millis()).unwrap();
            }
        }
        fn is_idle(&self, conversation: [u8; 16]) -> bool {
            !self.live.lock().unwrap().is_busy(&conversation, clock::now_millis())
        }
        fn take_over(&self, _: &phone_bridge::Phone) {}
    }

    /// A manager's open session with a phone connected to it, showing a conversation of theirs.
    struct Connected {
        session: Arc<Mutex<Option<Session>>>,
        live: Arc<Mutex<assistant::Live>>,
        conversation: [u8; 16],
        bridge: phone_bridge::PhoneBridge,
        /// The phone's own side, kept so its link stays open.
        _phone: TestPhone,
        resume_secret: String,
    }

    impl Connected {
        fn new(name: &str) -> Self {
            const USER: u8 = 10;
            let dir = std::env::temp_dir().join(format!("dental-lib-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let db = localdb::create(&dir.join(localdb::DATABASE_FILE), &[21u8; 32]).unwrap();
            localdb::record_login(&db, &[USER; 16], "user10", "", localdb::ROLE_MANAGER, 1).unwrap();
            let info = manager([USER; 16]);
            let conversation = assistant_history::create_conversation(&db, &info.user_id, assistant_history::ORIGIN_PHONE, 1).unwrap();
            let session = Session::for_tests(info, db);
            let user = wanted(USER, session.data_epoch());
            let session = Arc::new(Mutex::new(Some(session)));
            let live = Arc::new(Mutex::new(assistant::Live::default()));
            let host = SessionHost { session: Arc::clone(&session), live: Arc::clone(&live), conversation };
            let bridge = phone_bridge::PhoneBridge::start(Arc::new(host), "DESKTOP-TEST".into()).unwrap();
            bridge.apply(Some(user));
            let address = std::net::SocketAddr::from(([127, 0, 0, 1], bridge.port()));
            let (_phone, answer) = TestPhone::login(address, "user10", PASSWORD);
            assert_eq!(answer["type"], "connected");
            let resume_secret = answer["resumeSecret"].as_str().unwrap().to_owned();
            Self { session, live, conversation, bridge, _phone, resume_secret }
        }

        /// Runs a `send` for `caller` as `with_conversation` does.
        fn send(&self, caller: Caller) -> Result<assistant::Step, Message> {
            let guard = self.session.lock().unwrap();
            let attached = self.bridge.phone().filter(|phone| phone.conversation() == Some(self.conversation));
            in_conversation(
                guard.as_ref().unwrap(),
                &mut self.live.lock().unwrap(),
                caller,
                attached.as_ref(),
                &self.conversation,
                assistant_dates::Calendar::Persian,
                None,
                None,
                |c, env| c.send(env, "سلام", true, localdb::ROLE_MANAGER, PHONE_LANGUAGE, ""),
            )?
            .0
        }

        fn set_role(&self, role: &str) {
            localdb::set_role(&self.session.lock().unwrap().as_ref().unwrap().db, &[10; 16], role).unwrap();
        }

        fn messages(&self) -> usize {
            let guard = self.session.lock().unwrap();
            let session = guard.as_ref().unwrap();
            assistant_history::open(&session.db, &hex::encode(self.conversation), &session.info.user_id).unwrap().len()
        }
    }

    /// The outcomes of the recorded phone events, also those the log view leaves out, in alphabetical order.
    fn phone_events(session: &Session) -> Vec<String> {
        let mut statement = session.db.prepare("SELECT outcome FROM ai_actions WHERE tool = ?1 ORDER BY outcome").unwrap();
        let events = statement.query_map([assistant_history::PHONE_EVENT], |row| row.get(0)).unwrap();
        events.collect::<rusqlite::Result<_>>().unwrap()
    }

    /// SEC B-2, DBA-021 finding 1 (AC-69, AC-70): however a login ends, the phone ends first, with the
    /// session's lock free, and its one "disconnected" row is written.
    #[test]
    fn a_login_that_ends_logs_its_phone_as_disconnected() {
        let connected = Connected::new("ends");
        let end_phone = || connected.bridge.apply(None);
        assert!(take_after_phone(&connected.session, end_phone, |_| false).is_none(), "not this session");
        assert!(connected.bridge.phone().is_some(), "then its phone stays");

        let session = take_after_phone(&connected.session, end_phone, |session| session.token().is_none()).unwrap();
        assert!(connected.session.lock().unwrap().is_none() && connected.bridge.phone().is_none());
        assert_eq!(phone_events(&session), ["connected_password", "disconnected_session"]);
    }

    /// A login that changed while its phone ended (renewed, or another one) stays open.
    #[test]
    fn the_reason_to_end_a_login_is_checked_again() {
        let connected = Connected::new("again");
        let asked = std::cell::Cell::new(0);
        let once = |_: &Session| {
            asked.set(asked.get() + 1);
            asked.get() == 1
        };
        assert!(take_after_phone(&connected.session, || connected.bridge.apply(None), once).is_none());
        assert!(connected.session.lock().unwrap().is_some());
    }

    /// SEC B-1: the session is locked before its phone ends; the row and the expired card are still written.
    #[test]
    fn a_locked_session_still_logs_its_phone() {
        let connected = Connected::new("lock");
        connected.session.lock().unwrap().as_mut().unwrap().lock();
        connected.bridge.apply(None);
        let guard = connected.session.lock().unwrap();
        assert_eq!(phone_events(guard.as_ref().unwrap()), ["connected_password", "disconnected_session"]);
    }

    /// A colleague sees and removes their own phones, with `mobile.use` only. A removed phone is cut off and does not come back
    /// with what it still holds.
    #[test]
    fn a_removed_phone_is_cut_off() {
        let connected = Connected::new("phones");
        let phone = connected.bridge.phone().unwrap();
        let address = std::net::SocketAddr::from(([127, 0, 0, 1], connected.bridge.port()));
        let id = {
            let mut guard = connected.session.lock().unwrap();
            let session = guard.as_mut().unwrap();
            let listed = own_phones(session, Some(&phone)).unwrap();
            assert_eq!((listed.len(), listed[0].connection, listed[0].phone.last_connected_at), (1, Some(PhoneConnection::Online), 5));
            assert_eq!(own_phones(session, None).unwrap()[0].connection, None);

            let permissions = std::mem::take(&mut session.info.permissions);
            assert_eq!(own_phones(session, None).unwrap_err().key, "roles.errors.denied");
            assert_eq!(forget_own_phone(session, &listed[0].phone.id).unwrap_err().key, "roles.errors.denied");
            session.info.permissions = permissions;
            listed[0].phone.id.clone()
        };

        // Another phone of theirs is removed: this one stays.
        connected.bridge.disconnect_stored(&[0; 32]);
        assert!(connected.bridge.phone().is_some());

        let stored = forget_own_phone(connected.session.lock().unwrap().as_ref().unwrap(), &id).unwrap();
        // Even before its connection is ended here, it does not come back silently.
        let (_, answer) = TestPhone::resume(address, &connected.resume_secret, 0);
        assert_eq!((answer["type"].as_str(), answer["message"]["key"].as_str()), (Some("refused"), Some("mobile.ended.byComputer")));
        connected.bridge.disconnect_stored(&stored);
        assert!(connected.bridge.phone().is_none());
        assert!(own_phones(connected.session.lock().unwrap().as_ref().unwrap(), None).unwrap().is_empty());
    }

    /// `mobile_file_send` needs `mobile.files` in the role as it is now, `mobile_file_save` only `mobile.use`.
    #[test]
    fn a_file_to_the_phone_needs_mobile_files() {
        let connected = Connected::new("files");
        let refused = |permission| require_fresh(connected.session.lock().unwrap().as_ref().unwrap(), permission).err().map(|e| e.key);
        assert_eq!((refused(roles::MOBILE_FILES), refused(roles::MOBILE_USE)), (None, None));
        connected.set_role(localdb::ROLE_STAFF);
        let denied = Some("roles.errors.denied".to_owned());
        assert_eq!((refused(roles::MOBILE_FILES), refused(roles::MOBILE_USE)), (denied.clone(), denied));
    }

    /// The phone starts the download of the speech model only while it is connected and its role, as it is now, allows it.
    #[test]
    fn the_speech_model_from_the_phone_needs_its_permission() {
        let connected = Connected::new("speech");
        let phone = connected.bridge.phone().unwrap();
        let refused = || may_download_speech_model(connected.session.lock().unwrap().as_ref().unwrap(), Caller::Phone(&phone)).err().map(|e| e.key);
        assert_eq!(refused(), None);
        connected.set_role(localdb::ROLE_STAFF);
        assert_eq!(refused().as_deref(), Some(phone_bridge::ROLE_NOT_ALLOWED));
        connected.set_role(localdb::ROLE_MANAGER);
        connected.bridge.apply(None);
        assert_eq!(refused().as_deref(), Some(phone_bridge::NOT_OPEN));
    }

    /// SEC B-3: a phone's request is checked where it runs. Ended before that, or its role changed, it
    /// is refused and writes nothing; while it is connected it works, and the desktop does not.
    #[test]
    fn a_request_of_an_ended_phone_writes_nothing() {
        let connected = Connected::new("caller");
        let phone = connected.bridge.phone().unwrap();
        assert_eq!(connected.send(Caller::Desktop).unwrap_err().key, OPEN_ON_PHONE);

        connected.set_role(localdb::ROLE_STAFF);
        assert_eq!(connected.send(Caller::Phone(&phone)).unwrap_err().key, phone_bridge::ROLE_NOT_ALLOWED);
        connected.set_role(localdb::ROLE_MANAGER);
        assert_eq!(connected.messages(), 0);

        assert!(matches!(connected.send(Caller::Phone(&phone)), Ok(assistant::Step::Send(_))));
        assert_eq!(connected.messages(), 1);
        connected.live.lock().unwrap().clear();

        connected.bridge.apply(None);
        assert_eq!(connected.send(Caller::Phone(&phone)).unwrap_err().key, phone_bridge::NOT_OPEN);
        assert_eq!(connected.messages(), 1);
        assert!(connected.send(Caller::Desktop).is_ok(), "the desktop goes on with the conversation");
    }

    /// DBA-021 finding 2: the origin is the caller's, whatever phone is attached at that moment; a
    /// running turn keeps its own.
    #[test]
    fn the_origin_is_the_callers() {
        let connected = Connected::new("origin");
        let phone = connected.bridge.phone().unwrap();
        let origin = |caller: Caller| {
            let guard = connected.session.lock().unwrap();
            let work = |_: &mut assistant::Conversation, env: &assistant_run::Env| Ok(env.origin);
            let calendar = assistant_dates::Calendar::Persian;
            in_conversation(guard.as_ref().unwrap(), &mut connected.live.lock().unwrap(), caller, None, &connected.conversation, calendar, None, None, work)
                .unwrap()
                .0
                .unwrap()
        };
        assert_eq!(origin(Caller::Phone(&phone)), assistant_history::ORIGIN_PHONE);
        assert_eq!(origin(Caller::Desktop), assistant_history::ORIGIN_DESKTOP);
        connected.send(Caller::Phone(&phone)).unwrap();
        assert_eq!(origin(Caller::Turn), assistant_history::ORIGIN_PHONE);
        assert_eq!(origin(Caller::Desktop), assistant_history::ORIGIN_PHONE);
    }

    /// Every phone event has its text.
    #[test]
    fn every_phone_event_has_a_text() {
        use phone_bridge::{Event, Method};
        let texts: serde_json::Value = serde_json::from_str(include_str!("../../src/locales/fa.json")).unwrap();
        for event in [
            Event::Connected(Method::Password),
            Event::Connected(Method::Qr),
            Event::DisconnectedByPhone,
            Event::DisconnectedByComputer,
            Event::DisconnectedSessionEnded,
            Event::DisconnectedRole,
            Event::Replaced,
            Event::PasswordLocked,
            Event::QrIssued,
        ] {
            assert!(texts["assistant"]["log"]["outcomes"][event.outcome()].is_string(), "{event:?}");
        }
    }
}
