//! Client for the dental server.
//!
//! Uses the Connect protocol for unary calls: the request body is the binary
//! protobuf message, POSTed to `/<package>.<Service>/<Method>`. The server
//! (connect-go) speaks it alongside gRPC; it needs no HTTP/2 framing or
//! trailers, so plain reqwest is enough. Data is protected in transit by TLS
//! (release builds use https only, settings.rs). The database keys are also sealed
//! to a one-time key of the app, in a box the server signs (secure::verify_sealed_box),
//! so they stay safe even if TLS is broken.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;

use crate::proto;
use crate::speech_model::SignedDescription;

// The server address is set in settings.rs.

const TIMEOUT: Duration = Duration::from_secs(15);
/// The connection check should not keep the user waiting long when the server is down.
const HEALTH_TIMEOUT: Duration = Duration::from_secs(5);
/// Logging out is best effort; the server token expires on its own anyway.
const LOGOUT_TIMEOUT: Duration = Duration::from_secs(3);

/// This app's version, sent with every call.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const APP_VERSION_HEADER: &str = "Dental-App-Version";
/// The server's reason for refusing an app older than its minimum version.
pub const UPDATE_REQUIRED: &str = "update_required";
/// The server's reason for refusing a session token it no longer accepts: revoked (the
/// password was reset or changed elsewhere, the account disabled or removed from the
/// clinic, the computer blocked, the subscription ended) or expired.
pub const UNAUTHENTICATED: &str = "unauthenticated";
/// Pushes and pulls may carry up to 500 records.
const SYNC_TIMEOUT: Duration = Duration::from_secs(60);
/// A large file on a slow line; what is missing then is fetched the next time.
const UPDATE_FILE_TIMEOUT: Duration = Duration::from_secs(60 * 60);
const HTTP_NO_CONTENT: u16 = 204;

#[derive(Debug)]
pub enum ApiError {
    /// The server could not be reached (no internet, server down, timeout).
    Network(String),
    /// The server answered with an error. `reason` is a stable code such as "invalid_credentials".
    Server { code: String, reason: String },
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApiError::Network(e) => write!(f, "network error: {e}"),
            ApiError::Server { code, reason } => write!(f, "server error {code}: {reason}"),
        }
    }
}

impl std::error::Error for ApiError {}

/// Connect error body: {"code": "unauthenticated", "message": "invalid_credentials"}.
#[derive(Deserialize)]
struct ConnectError {
    code: String,
    #[serde(default)]
    message: String,
}

#[derive(Clone)]
pub struct Api {
    base_url: String,
    http: reqwest::Client,
    /// Demo mode (demo.rs): no call reaches the server, from any clone.
    in_demo: Arc<AtomicBool>,
}

impl Api {
    pub fn new(base_url: impl Into<String>) -> Self {
        let http = reqwest::Client::builder()
            .build()
            .expect("HTTP client configuration is valid");
        Self { base_url: base_url.into().trim_end_matches('/').to_owned(), http, in_demo: Arc::default() }
    }

    pub fn set_in_demo(&self, in_demo: bool) {
        self.in_demo.store(in_demo, Ordering::SeqCst);
    }

    pub fn in_demo(&self) -> bool {
        self.in_demo.load(Ordering::SeqCst)
    }

    /// Before every request, and before using an answer that was on its way when demo mode began.
    pub fn refuse_in_demo(&self) -> Result<(), ApiError> {
        if self.in_demo() {
            return Err(ApiError::Network("demo mode".into()));
        }
        Ok(())
    }

    /// The speech model on offer (dental-server/internal/releases), if there is one.
    pub async fn speech_model(&self) -> Result<Option<SignedDescription>, ApiError> {
        let response = self.get("speech", 0, TIMEOUT).await?;
        if response.status().as_u16() == HTTP_NO_CONTENT {
            return Ok(None);
        }
        let answer = response.bytes().await.map_err(|e| ApiError::Network(e.to_string()))?;
        SignedDescription::read(&answer).map(Some)
    }

    /// A file on offer, from byte `from` on.
    pub async fn update_file(&self, name: &str, from: u64) -> Result<reqwest::Response, ApiError> {
        self.get(&format!("files/{name}"), from, UPDATE_FILE_TIMEOUT).await
    }

    /// A file of another site than the server, from byte `from` on; also in demo mode.
    pub async fn public_file(&self, url: &str, from: u64) -> Result<reqwest::Response, ApiError> {
        self.get_url(url, from, UPDATE_FILE_TIMEOUT).await
    }

    async fn get(&self, path: &str, from: u64, timeout: Duration) -> Result<reqwest::Response, ApiError> {
        self.refuse_in_demo()?;
        self.get_url(&format!("{}/updates/{path}", self.base_url), from, timeout).await
    }

    async fn get_url(&self, url: &str, from: u64, timeout: Duration) -> Result<reqwest::Response, ApiError> {
        let mut request = self.http.get(url).timeout(timeout);
        if from > 0 {
            request = request.header("Range", format!("bytes={from}-"));
        }
        let response = request.send().await.map_err(|e| ApiError::Network(e.to_string()))?;
        if !response.status().is_success() {
            return Err(ApiError::Server { code: response.status().to_string(), reason: url.to_owned() });
        }
        Ok(response)
    }

    async fn call<Req: prost::Message, Res: prost::Message + Default>(
        &self,
        service: &str,
        method: &str,
        request: &Req,
        session_token: Option<&str>,
    ) -> Result<Res, ApiError> {
        self.call_with_timeout(service, method, request, session_token, TIMEOUT).await
    }

    async fn call_with_timeout<Req: prost::Message, Res: prost::Message + Default>(
        &self,
        service: &str,
        method: &str,
        request: &Req,
        session_token: Option<&str>,
        timeout: Duration,
    ) -> Result<Res, ApiError> {
        self.refuse_in_demo()?;
        let mut builder = self
            .http
            .post(format!("{}/dental.v1.{service}/{method}", self.base_url))
            .timeout(timeout)
            .header("Content-Type", "application/proto")
            .header("Connect-Protocol-Version", "1")
            // The server refuses apps older than its minimum version (update.rs).
            .header(APP_VERSION_HEADER, APP_VERSION)
            .body(request.encode_to_vec());
        if let Some(token) = session_token {
            builder = builder.bearer_auth(token);
        }

        let response = builder.send().await.map_err(|e| ApiError::Network(e.to_string()))?;
        let status = response.status();
        let body = response.bytes().await.map_err(|e| ApiError::Network(e.to_string()))?;
        self.refuse_in_demo()?;

        if status.is_success() {
            return Res::decode(body.as_ref()).map_err(|e| ApiError::Server {
                code: "internal".into(),
                reason: format!("invalid response: {e}"),
            });
        }
        // Not a Connect error (e.g. a proxy page): treat as unreachable server.
        match serde_json::from_slice::<ConnectError>(&body) {
            Ok(error) => Err(ApiError::Server { code: error.code, reason: error.message }),
            Err(_) => Err(ApiError::Network(format!("unexpected HTTP {status}"))),
        }
    }

    /// Checks that the server is up. Uses a short timeout.
    pub async fn health(&self) -> Result<proto::CheckResponse, ApiError> {
        self.call_with_timeout("HealthService", "Check", &proto::CheckRequest {}, None, HEALTH_TIMEOUT).await
    }

    pub async fn register(&self, request: &proto::RegisterRequest) -> Result<proto::RegisterResponse, ApiError> {
        self.call("InstallationService", "Register", request, None).await
    }

    /// The clinics an account owns or administers. No session: proven with the password.
    pub async fn list_my_clinics(
        &self,
        request: &proto::ListMyClinicsRequest,
    ) -> Result<proto::ListMyClinicsResponse, ApiError> {
        self.call("InstallationService", "ListMyClinics", request, None).await
    }

    /// Iran's provinces and cities, for a new clinic. No session needed.
    pub async fn list_cities(&self) -> Result<proto::ListCitiesResponse, ApiError> {
        self.call("InstallationService", "ListCities", &proto::ListCitiesRequest {}, None).await
    }

    /// Deactivates the session's installation, freeing its place in the clinic's device
    /// limit, and ends its sessions. Clinic owner only.
    pub async fn deactivate(&self, token: &str) -> Result<proto::DeactivateResponse, ApiError> {
        self.call("InstallationService", "Deactivate", &proto::DeactivateRequest {}, Some(token)).await
    }

    /// Whether the session's clinic is shown on the public website. Clinic owner only.
    pub async fn get_website_listing(&self, token: &str) -> Result<proto::GetWebsiteListingResponse, ApiError> {
        self.call("InstallationService", "GetWebsiteListing", &proto::GetWebsiteListingRequest {}, Some(token)).await
    }

    /// Shows the session's clinic on the public website, or takes it off. Clinic owner only.
    pub async fn set_website_listing(
        &self,
        token: &str,
        listed: bool,
    ) -> Result<proto::SetWebsiteListingResponse, ApiError> {
        self.call("InstallationService", "SetWebsiteListing", &proto::SetWebsiteListingRequest { listed }, Some(token)).await
    }

    /// Until when the server refuses logins on an installation after too many wrong
    /// passwords (login_lockout.rs). No session: proven with the installation secret.
    pub async fn get_login_lockout(
        &self,
        request: &proto::GetLoginLockoutRequest,
    ) -> Result<proto::GetLoginLockoutResponse, ApiError> {
        self.call("InstallationService", "GetLoginLockout", request, None).await
    }

    pub async fn sign_up(&self, request: &proto::SignUpRequest) -> Result<proto::SignUpResponse, ApiError> {
        self.call("AuthService", "SignUp", request, None).await
    }

    pub async fn login(&self, request: &proto::LoginRequest) -> Result<proto::LoginResponse, ApiError> {
        self.call("AuthService", "Login", request, None).await
    }

    /// No session needed: proven with the current password. Ends the account's sessions.
    pub async fn change_password(
        &self,
        request: &proto::ChangePasswordRequest,
    ) -> Result<proto::ChangePasswordResponse, ApiError> {
        self.call("AuthService", "ChangePassword", request, None).await
    }

    pub async fn confirm_key_rotation(
        &self,
        token: &str,
        new_version: u32,
    ) -> Result<proto::ConfirmKeyRotationResponse, ApiError> {
        let request = proto::ConfirmKeyRotationRequest { new_version };
        self.call("AuthService", "ConfirmKeyRotation", &request, Some(token)).await
    }

    /// Who may log in on the session's installation, and with `include_ended` also
    /// those whose employment ended. Any member may call it.
    pub async fn list_members(&self, token: &str, include_ended: bool) -> Result<proto::ListMembersResponse, ApiError> {
        self.call("MemberService", "ListMembers", &proto::ListMembersRequest { include_ended }, Some(token)).await
    }

    /// The owner's clinics where an account works or worked. The clinic owner only.
    pub async fn list_employee_clinics(
        &self,
        token: &str,
        request: &proto::ListEmployeeClinicsRequest,
    ) -> Result<proto::ListEmployeeClinicsResponse, ApiError> {
        self.call("MemberService", "ListEmployeeClinics", request, Some(token)).await
    }

    /// Ends another member's employment, here or at several of the owner's clinics. The clinic owner only.
    pub async fn end_employment(
        &self,
        token: &str,
        request: &proto::EndEmploymentRequest,
    ) -> Result<proto::EndEmploymentResponse, ApiError> {
        self.call("MemberService", "EndEmployment", request, Some(token)).await
    }

    /// Ends the session user's own employment; their sessions in this clinic end with it.
    pub async fn end_my_employment(
        &self,
        token: &str,
        request: &proto::EndMyEmploymentRequest,
    ) -> Result<proto::EndMyEmploymentResponse, ApiError> {
        self.call("MemberService", "EndMyEmployment", request, Some(token)).await
    }

    /// Starts a new employment period for a member whose employment ended, here or at
    /// several of the owner's clinics. The clinic owner only.
    pub async fn restart_employment(
        &self,
        token: &str,
        request: &proto::RestartEmploymentRequest,
    ) -> Result<proto::RestartEmploymentResponse, ApiError> {
        self.call("MemberService", "RestartEmployment", request, Some(token)).await
    }

    /// A member's employment events at this clinic, oldest first. Any member may call it.
    pub async fn list_employment_history(
        &self,
        token: &str,
        request: &proto::ListEmploymentHistoryRequest,
    ) -> Result<proto::ListEmploymentHistoryResponse, ApiError> {
        self.call("MemberService", "ListEmploymentHistory", request, Some(token)).await
    }

    /// The account with an identification code; NOT_FOUND "user_not_found" if none. Clinic admins only.
    pub async fn find_user(&self, token: &str, request: &proto::FindUserRequest) -> Result<proto::FindUserResponse, ApiError> {
        self.call("MemberService", "FindUser", request, Some(token)).await
    }

    /// An account for someone who has none, with a temporary password; returns the
    /// existing one if the identity already has an account. Clinic admins only.
    pub async fn create_user(
        &self,
        token: &str,
        request: &proto::CreateUserRequest,
    ) -> Result<proto::CreateUserResponse, ApiError> {
        self.call("MemberService", "CreateUser", request, Some(token)).await
    }

    /// Lets an account log in to the session's clinic. Clinic admins only.
    pub async fn add_member(
        &self,
        token: &str,
        request: &proto::AddMemberRequest,
    ) -> Result<proto::AddMemberResponse, ApiError> {
        self.call("MemberService", "AddMember", request, Some(token)).await
    }

    /// Marks a member's account as a doctor or not. Clinic admins only; a registered
    /// member's needs the clinic owner.
    pub async fn set_member_doctor(
        &self,
        token: &str,
        request: &proto::SetMemberDoctorRequest,
    ) -> Result<proto::SetMemberDoctorResponse, ApiError> {
        self.call("MemberService", "SetMemberDoctor", request, Some(token)).await
    }

    /// The details of a member who has not registered yet. Any clinic member.
    pub async fn get_member_profile(
        &self,
        token: &str,
        request: &proto::GetMemberProfileRequest,
    ) -> Result<proto::GetMemberProfileResponse, ApiError> {
        self.call("MemberService", "GetMemberProfile", request, Some(token)).await
    }

    /// Changes every detail of a member who has not registered yet. Any clinic member.
    pub async fn update_member(
        &self,
        token: &str,
        request: &proto::UpdateMemberRequest,
    ) -> Result<proto::UpdateMemberResponse, ApiError> {
        self.call("MemberService", "UpdateMember", request, Some(token)).await
    }

    /// Short timeout: it also runs while the app closes, which must not hang when the server is down.
    pub async fn logout(&self, token: &str) -> Result<proto::LogoutResponse, ApiError> {
        self.call_with_timeout("AuthService", "Logout", &proto::LogoutRequest {}, Some(token), LOGOUT_TIMEOUT)
            .await
    }

    /// A new offline grant for the session, before the one it has expires. Same token and keys.
    /// With `peer_public_key`, the session's key pair is certified again too.
    pub async fn renew_access(&self, token: &str, peer_public_key: Option<[u8; 32]>) -> Result<proto::RenewAccessResponse, ApiError> {
        let request = proto::RenewAccessRequest { peer_public_key: peer_public_key.map(Vec::from).unwrap_or_default() };
        self.call("AuthService", "RenewAccess", &request, Some(token)).await
    }

    /// The logged-in user's own account details. A restricted session may call it too.
    pub async fn get_profile(&self, token: &str) -> Result<proto::GetProfileResponse, ApiError> {
        self.call("AuthService", "GetProfile", &proto::GetProfileRequest {}, Some(token)).await
    }

    /// Changes the logged-in user's full name, phone and email. A restricted session may call it too.
    pub async fn update_profile(
        &self,
        token: &str,
        request: &proto::UpdateProfileRequest,
    ) -> Result<proto::UpdateProfileResponse, ApiError> {
        self.call("AuthService", "UpdateProfile", request, Some(token)).await
    }

    /// Downloadable interface languages. No session needed.
    pub async fn list_languages(&self) -> Result<proto::ListLanguagesResponse, ApiError> {
        self.call("LanguageService", "ListLanguages", &proto::ListLanguagesRequest {}, None).await
    }

    /// The server address, e.g. for the updater's endpoint (update.rs).
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Sends changed patients and treatments (sync.rs).
    pub async fn push(&self, token: &str, request: &proto::PushRequest) -> Result<proto::PushResponse, ApiError> {
        self.call_with_timeout("SyncService", "Push", request, Some(token), SYNC_TIMEOUT).await
    }

    /// Fetches the clinic's records changed after `since_revision` (sync.rs).
    pub async fn pull(&self, token: &str, since_revision: i64) -> Result<proto::PullResponse, ApiError> {
        let request = proto::PullRequest { since_revision };
        self.call_with_timeout("SyncService", "Pull", &request, Some(token), SYNC_TIMEOUT).await
    }

    /// Suppliers on the server the clinic does not use yet (suppliers.rs).
    pub async fn search_suppliers(
        &self,
        token: &str,
        request: &proto::SearchSuppliersRequest,
    ) -> Result<proto::SearchSuppliersResponse, ApiError> {
        self.call("SupplierService", "SearchSuppliers", request, Some(token)).await
    }

    /// A patient's history in every clinic. The server logs the view.
    pub async fn patient_history(
        &self,
        token: &str,
        identity: proto::PersonIdentity,
    ) -> Result<proto::GetPatientHistoryResponse, ApiError> {
        let request = proto::GetPatientHistoryRequest { identity: Some(identity) };
        self.call("PatientService", "GetPatientHistory", &request, Some(token)).await
    }

    // --- Subscriptions (billing.rs): the clinic owner's session, full or billing-only ---

    pub async fn list_plans(&self, token: &str) -> Result<proto::BillingServiceListPlansResponse, ApiError> {
        self.call("BillingService", "ListPlans", &proto::BillingServiceListPlansRequest {}, Some(token)).await
    }

    pub async fn billing_status(&self, token: &str) -> Result<proto::GetBillingStatusResponse, ApiError> {
        self.call("BillingService", "GetBillingStatus", &proto::GetBillingStatusRequest {}, Some(token)).await
    }

    pub async fn quote_payment(
        &self,
        token: &str,
        request: &proto::QuotePaymentRequest,
    ) -> Result<proto::QuotePaymentResponse, ApiError> {
        self.call("BillingService", "QuotePayment", request, Some(token)).await
    }

    pub async fn create_payment(
        &self,
        token: &str,
        request: &proto::CreatePaymentRequest,
    ) -> Result<proto::CreatePaymentResponse, ApiError> {
        self.call("BillingService", "CreatePayment", request, Some(token)).await
    }

    pub async fn list_my_payments(&self, token: &str) -> Result<proto::ListMyPaymentsResponse, ApiError> {
        self.call("BillingService", "ListMyPayments", &proto::ListMyPaymentsRequest {}, Some(token)).await
    }

    pub async fn cancel_payment(&self, token: &str, id: Vec<u8>) -> Result<proto::CancelPaymentResponse, ApiError> {
        self.call("BillingService", "CancelPayment", &proto::CancelPaymentRequest { id }, Some(token)).await
    }

    pub async fn create_ai_top_up(
        &self,
        token: &str,
        request: &proto::CreateAiTopUpRequest,
    ) -> Result<proto::CreateAiTopUpResponse, ApiError> {
        self.call("BillingService", "CreateAiTopUp", request, Some(token)).await
    }

    /// This month's.
    pub async fn my_ai_usage(&self, token: &str) -> Result<proto::GetMyAiUsageResponse, ApiError> {
        self.call("BillingService", "GetMyAiUsage", &proto::GetMyAiUsageRequest::default(), Some(token)).await
    }

    // --- The assistant (assistant_server.rs, assistant_access.rs) ---

    pub async fn start_turn(
        &self,
        token: &str,
        request: &proto::StartTurnRequest,
        timeout: Duration,
    ) -> Result<proto::StartTurnResponse, ApiError> {
        self.call_with_timeout("AssistantService", "StartTurn", request, Some(token), timeout).await
    }

    pub async fn submit_tool_results(
        &self,
        token: &str,
        request: &proto::SubmitToolResultsRequest,
        timeout: Duration,
    ) -> Result<proto::SubmitToolResultsResponse, ApiError> {
        self.call_with_timeout("AssistantService", "SubmitToolResults", request, Some(token), timeout).await
    }

    pub async fn cancel_turn(
        &self,
        token: &str,
        request: &proto::CancelTurnRequest,
        timeout: Duration,
    ) -> Result<proto::CancelTurnResponse, ApiError> {
        self.call_with_timeout("AssistantService", "CancelTurn", request, Some(token), timeout).await
    }

    /// Whether the session's clinic can use the assistant now. Any member may call it.
    pub async fn get_assistant_access(
        &self,
        token: &str,
        request: &proto::GetAssistantAccessRequest,
    ) -> Result<proto::GetAssistantAccessResponse, ApiError> {
        self.call("AssistantService", "GetAssistantAccess", request, Some(token)).await
    }

    /// Turns the assistant on or off for the session's clinic. The clinic owner only.
    pub async fn set_clinic_ai_enabled(
        &self,
        token: &str,
        request: &proto::SetClinicAiEnabledRequest,
    ) -> Result<proto::SetClinicAiEnabledResponse, ApiError> {
        self.call("AssistantService", "SetClinicAiEnabled", request, Some(token)).await
    }

    pub async fn get_language(&self, code: &str) -> Result<proto::GetLanguageResponse, ApiError> {
        let request = proto::GetLanguageRequest { code: code.to_owned() };
        self.call("LanguageService", "GetLanguage", &request, None).await
    }
}
