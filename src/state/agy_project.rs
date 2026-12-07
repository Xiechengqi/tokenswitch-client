use super::*;
use crate::domain::accounts::agy_project::{
    PaidTier, ProjectAction, ProjectEligibility, ProjectOperation, ProjectOrigin, ProjectRecord,
    ProjectStatus, ProjectView, PROFILE_KEY,
};
use crate::domain::accounts::{
    agy,
    oauth::{OAuthErrorKind, OAuthTokenResponse},
};
use crate::proxy::antigravity_oauth::aicode::{Discovery, UnavailableGrant};
use crate::proxy::antigravity_oauth::{
    self, aicode, AntigravityRoute, ControlFailure, OnboardResult, ProjectLookup,
};
use crate::proxy::{provider_ops::ProviderExecution, ProxyError};
use axum::http::StatusCode;

const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(10);
const AICODE_TIMEOUT: Duration = Duration::from_secs(5);
const ONBOARD_TIMEOUT: Duration = Duration::from_secs(6);
const POLL_INTERVAL: Duration = Duration::from_millis(750);
const POLL_ATTEMPTS: usize = 3;
const PROJECT_TTL: Duration = Duration::from_secs(300);
const MAX_PROJECT_CACHE_ENTRIES: usize = 256;

type ProjectCacheKey = (u64, u64, u64, [u8; 32]);
pub(super) type ProjectCache = Mutex<BTreeMap<ProjectCacheKey, (AntigravityRoute, Instant)>>;

#[derive(Debug, thiserror::Error)]
pub(crate) enum ProjectControlError {
    #[error("Antigravity account not found")]
    NotFound,
    #[error("Antigravity account credentials changed; check the Project again")]
    Conflict,
    #[error("Antigravity Project management requires the current one-time-code authorization")]
    ReauthorizationRequired,
    #[error("Antigravity Project management is temporarily unavailable")]
    Unavailable,
}

impl ProjectControlError {
    fn proxy_error(self) -> ProxyError {
        use axum::http::StatusCode;
        ProxyError {
            status: match self {
                Self::NotFound | Self::Conflict => StatusCode::CONFLICT,
                Self::ReauthorizationRequired => StatusCode::UNAUTHORIZED,
                Self::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
            },
            message: self.to_string(),
        }
    }
}

#[derive(Clone, Copy)]
enum ProjectWrite {
    CredentialEvidence,
    OperationReceipt,
}

async fn projectless_route(
    client: &reqwest::Client,
    bearer: &str,
    origin: ProjectOrigin,
) -> Result<Option<AntigravityRoute>, ControlFailure> {
    match antigravity_oauth::models(client, origin.url(), bearer, None, LOOKUP_TIMEOUT).await {
        Ok(models) if !models.is_empty() => Ok(Some(AntigravityRoute::Projectless {
            origin,
            catalog: Arc::new(models),
        })),
        Ok(_) => Ok(None),
        Err(error)
            if matches!(
                error.error.status,
                StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

#[derive(Clone)]
struct ProjectAccount {
    account: Account,
    incarnation: u64,
}

impl ProjectAccount {
    fn capture(
        store: &AccountStore,
        id: &str,
        generation: u64,
    ) -> Result<Self, ProjectControlError> {
        let account = store
            .accounts
            .iter()
            .find(|account| account.id == id)
            .ok_or(ProjectControlError::NotFound)?;
        if account.auth_identity_generation != generation {
            return Err(ProjectControlError::Conflict);
        }
        if !crate::domain::accounts::agy::issued_to_this_client(account) || account.needs_relogin {
            return Err(ProjectControlError::ReauthorizationRequired);
        }
        Ok(Self {
            account: account.clone(),
            incarnation: store
                .account_incarnation(id)
                .ok_or(ProjectControlError::Conflict)?,
        })
    }

    fn bearer(&self) -> Result<&str, ProjectControlError> {
        self.account
            .access_token
            .as_deref()
            .filter(|token| !token.trim().is_empty())
            .ok_or(ProjectControlError::ReauthorizationRequired)
    }

    fn matches(&self, account: &Account, write: ProjectWrite) -> bool {
        account.auth_identity_generation == self.account.auth_identity_generation
            && crate::domain::accounts::agy::issued_to_this_client(account)
            && (matches!(write, ProjectWrite::OperationReceipt)
                || (!account.needs_relogin
                    && native_refresh_snapshot_matches(account, &self.account)))
    }

    fn cache_key(&self, bearer: &str) -> ProjectCacheKey {
        (
            self.incarnation,
            self.account.auth_identity_generation,
            self.account.token_refresh_generation,
            Sha256::digest(bearer).into(),
        )
    }
}

impl ServerStateInner {
    pub(crate) async fn resolve_antigravity_route(
        self: &Arc<Self>,
        execution: &ProviderExecution,
        accounts: &AccountStore,
        bearer: &str,
        timeout: Duration,
    ) -> Result<AntigravityRoute, ProxyError> {
        let Some((ProviderType::AgyOAuth, id, generation)) =
            execution.managed_account_identity_target()
        else {
            return Err(ProxyError::bad_request(
                "Antigravity requires a bound one-time code account",
            ));
        };
        let target = ProjectAccount::capture(accounts, id, generation)
            .map_err(ProjectControlError::proxy_error)?;
        if target.bearer().map_err(ProjectControlError::proxy_error)? != bearer {
            return Err(ProjectControlError::Conflict.proxy_error());
        }
        let deadline = Instant::now() + timeout.min(DISCOVERY_TIMEOUT);
        let _guard = timeout_at(
            deadline,
            self.agy_project_locks.lock(ProviderType::AgyOAuth, id),
        )
        .await
        .map_err(|_| ProjectControlError::Unavailable.proxy_error())?;
        let mut record = self.current_project_record(&target).await?;
        let project_pending = record.operation.is_some();
        let key = target.cache_key(bearer);
        if let Some(route) = self.agy_projects.lock().ok().and_then(|projects| {
            projects
                .get(&key)
                .filter(|(route, expires)| {
                    *expires > Instant::now()
                        && (!project_pending || !matches!(route, AntigravityRoute::Project { .. }))
                })
                .map(|(route, _)| route.clone())
        }) {
            return Ok(route);
        }
        let client = self.http_client().await;
        let (aicode_unavailable, cloud_lookup) = match self
            .discover_aicode(&target, &client, deadline)
            .await
            .map_err(|failure| failure.error)?
        {
            Discovery::Granted((route, expires)) => {
                self.current_project_record(&target).await?;
                self.cache_agy_route(key, route.clone(), expires);
                return Ok(route);
            }
            Discovery::Unavailable(reason) => (reason, None),
            Discovery::CloudCode(lookup, reason) => (reason, Some(lookup)),
        };
        let lookup = match cloud_lookup {
            Some(lookup) => lookup,
            None => timeout_at(
                deadline,
                antigravity_oauth::lookup_project(&client, bearer, LOOKUP_TIMEOUT),
            )
            .await
            .map_err(|_| ProjectControlError::Unavailable.proxy_error())?
            .map_err(|failure| failure.error)?,
        };
        let route = match lookup.eligibility {
            ProjectEligibility::Ready(project)
                if !project_pending
                    || matches!(record.operation, Some(ProjectOperation::Unconfirmed)) =>
            {
                if project_pending {
                    // With no named operation or expected Project left to verify, a fresh
                    // eligible lookup is sufficient to reconcile the receipt without resubmitting.
                    record.status = ProjectStatus::Ready;
                    record.operation = None;
                    record.catalog_ready = None;
                    self.write_project_record(
                        &target,
                        &mut record,
                        ProjectWrite::CredentialEvidence,
                    )
                    .await
                    .map_err(|error| {
                        error.downcast::<ProjectControlError>().map_or_else(
                            |_| ProjectControlError::Unavailable.proxy_error(),
                            ProjectControlError::proxy_error,
                        )
                    })?;
                }
                AntigravityRoute::Project {
                    origin: lookup.origin,
                    id: project,
                }
            }
            eligibility @ (ProjectEligibility::Ready(_)
            | ProjectEligibility::SetupRequired(_)
            | ProjectEligibility::Missing) => {
                let catalog =
                    timeout_at(deadline, projectless_route(&client, bearer, lookup.origin))
                        .await
                        .map_err(|_| ProjectControlError::Unavailable.proxy_error())?;
                let status = if project_pending {
                    record.view().status
                } else {
                    eligibility.status()
                };
                catalog
                    .map_err(|failure| failure.error)
                    .and_then(|route| route.ok_or_else(|| antigravity_oauth::project_error(status)))
                    .map_err(|mut error| {
                        if error.status == StatusCode::FORBIDDEN {
                            let project = match eligibility {
                                ProjectEligibility::Ready(_) => "Google reported a Project while its setup is still being verified.",
                                ProjectEligibility::SetupRequired(_) => "Google reported eligibility for Project setup.",
                                _ => "Google returned no usable Cloud Code Project.",
                            };
                            error.message.push_str(&format!(" {} {project}", aicode_unavailable.message()));
                            if let PaidTier::Granted(tier) = &lookup.paid_tier {
                                error.message.push_str(&format!(" Google confirmed Cloud Code paid tier {tier}."));
                            }
                        }
                        error
                    })?
            }
            eligibility => return Err(antigravity_oauth::project_error(eligibility.status())),
        };
        self.current_project_record(&target).await?;
        self.cache_agy_route(key, route.clone(), Instant::now() + PROJECT_TTL);
        Ok(route)
    }

    async fn current_project_record(
        &self,
        target: &ProjectAccount,
    ) -> Result<ProjectRecord, ProxyError> {
        if self.credential_persistence_degraded() || self.is_shutting_down() {
            return Err(ProjectControlError::Unavailable.proxy_error());
        }
        let accounts = self.accounts.read().await;
        let id = &target.account.id;
        let Some(account) = accounts.find_for_provider(ProviderType::AgyOAuth, Some(id)) else {
            return Err(ProjectControlError::Conflict.proxy_error());
        };
        if accounts.account_incarnation(id) != Some(target.incarnation)
            || !target.matches(account, ProjectWrite::CredentialEvidence)
        {
            return Err(ProjectControlError::Conflict.proxy_error());
        }
        Ok(ProjectRecord::from_account(account))
    }

    fn cache_agy_route(&self, key: ProjectCacheKey, route: AntigravityRoute, expires: Instant) {
        if let Ok(mut projects) = self.agy_projects.lock() {
            let now = Instant::now();
            projects.retain(|_, (_, expires)| *expires > now);
            if projects.len() < MAX_PROJECT_CACHE_ENTRIES || projects.contains_key(&key) {
                projects.insert(key, (route, expires));
            }
        }
    }

    pub(crate) fn invalidate_agy_aicode_token(&self, rejected_bearer: &str) {
        if let Ok(mut routes) = self.agy_projects.lock() {
            routes.retain(|_, (route, _)| {
                !matches!(route, AntigravityRoute::AICode(grant) if grant.bearer() == rejected_bearer)
            });
        }
    }

    async fn discover_aicode(
        self: &Arc<Self>,
        target: &ProjectAccount,
        client: &reqwest::Client,
        deadline: Instant,
    ) -> Result<Discovery<(AntigravityRoute, Instant)>, ControlFailure> {
        if !target.account.scopes.is_empty()
            && !target
                .account
                .scopes
                .iter()
                .any(|scope| scope == agy::AICODE_SCOPE)
        {
            return Ok(Discovery::Unavailable(
                UnavailableGrant::AccountScopeMissing,
            ));
        }
        let state = self.clone();
        let target = target.clone();
        let client = client.clone();
        // A scoped refresh can return a credential receipt after the caller disconnects.
        tokio::spawn(async move {
            state
                .discover_aicode_owned(&target, &client, deadline)
                .await
        })
        .await
        .map_err(|_| ControlFailure::unavailable(ProjectControlError::Unavailable.proxy_error()))?
    }

    async fn discover_aicode_owned(
        &self,
        target: &ProjectAccount,
        client: &reqwest::Client,
        deadline: Instant,
    ) -> Result<Discovery<(AntigravityRoute, Instant)>, ControlFailure> {
        let deadline = deadline.min(Instant::now() + AICODE_TIMEOUT);
        let unavailable =
            || ControlFailure::unavailable(ProjectControlError::Unavailable.proxy_error());
        let request = agy::aicode_refresh_request(&target.account).map_err(|_| {
            ControlFailure::unavailable(ProjectControlError::ReauthorizationRequired.proxy_error())
        })?;
        // The same refresh credential backs both OAuth grants.
        let refresh_guard = timeout_at(
            deadline,
            self.account_refresh_locks
                .lock(ProviderType::AgyOAuth, &target.account.id),
        )
        .await
        .map_err(|_| unavailable())?;
        self.current_project_record(target)
            .await
            .map_err(ControlFailure::unavailable)?;
        let started = Instant::now();
        let response = timeout_at(
            deadline,
            crate::clients::oauth::refresh::execute_oauth_json_request(
                client,
                ProviderType::AgyOAuth,
                &request,
                "Antigravity AICode token refresh",
            ),
        )
        .await
        .map_err(|_| unavailable())?;
        let response = match response {
            Ok(response) => response,
            Err(error) if error.kind == OAuthErrorKind::Unsupported => {
                return Ok(Discovery::Unavailable(
                    UnavailableGrant::ScopedExchangeRejected,
                ));
            }
            Err(error) => {
                if error.immediate_relogin {
                    self.require_agy_reauthorization(
                        target,
                        "Google rejected the Antigravity authorization grant",
                    )
                    .await
                    .map_err(ControlFailure::unavailable)?;
                }
                let status = if error.immediate_relogin {
                    StatusCode::UNAUTHORIZED
                } else {
                    StatusCode::from_u16(error.status_code).unwrap_or(StatusCode::BAD_GATEWAY)
                };
                return Err(ControlFailure::unavailable(ProxyError {
                    status,
                    message: error.message,
                }));
            }
        };
        if response
            .get("refresh_token")
            .or_else(|| response.get("refreshToken"))
            .and_then(Value::as_str)
            .is_some_and(|rotated| {
                !rotated.is_empty() && target.account.refresh_token.as_deref() != Some(rotated)
            })
        {
            // The scoped exchange has no receipt that authorizes replacing the broader grant.
            self.require_agy_reauthorization(
                target,
                "Google rotated the refresh token during a scoped Antigravity grant",
            )
            .await
            .map_err(ControlFailure::unavailable)?;
            return Err(ControlFailure::unavailable(
                ProjectControlError::ReauthorizationRequired.proxy_error(),
            ));
        }
        let token: OAuthTokenResponse = serde_json::from_value(response).map_err(|_| {
            ControlFailure::unavailable(ProxyError::bad_gateway(
                "Invalid Antigravity AICode token response",
            ))
        })?;
        drop(refresh_guard);
        if !token
            .scope
            .as_deref()
            .is_some_and(|scope| scope.split_whitespace().eq([agy::AICODE_SCOPE]))
        {
            return Ok(Discovery::Unavailable(UnavailableGrant::ScopedTokenMissing));
        }
        agy::validate_token_response(&token, false)
            .map_err(|message| ControlFailure::unavailable(ProxyError::bad_gateway(message)))?;
        if target.account.access_token.as_deref() == Some(&token.access_token) {
            return Err(ControlFailure::unavailable(ProxyError::bad_gateway(
                "Google returned the original token for the scoped Antigravity AICode grant",
            )));
        }
        let lifetime =
            Duration::from_secs(token.expires_in.unwrap_or(0).saturating_sub(30).max(0) as u64)
                .min(PROJECT_TTL);
        let expires = started + lifetime;
        let remaining = deadline
            .min(expires)
            .saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(unavailable());
        }
        let cloud_bearer = target
            .bearer()
            .map_err(|error| ControlFailure::unavailable(error.proxy_error()))?;
        Ok(
            match aicode::discover(client, token.access_token, cloud_bearer, remaining).await? {
                Discovery::Granted(grant) => {
                    Discovery::Granted((AntigravityRoute::AICode(Arc::new(grant)), expires))
                }
                Discovery::Unavailable(reason) => Discovery::Unavailable(reason),
                Discovery::CloudCode(lookup, reason) => Discovery::CloudCode(lookup, reason),
            },
        )
    }

    async fn require_agy_reauthorization(
        &self,
        target: &ProjectAccount,
        message: &'static str,
    ) -> Result<(), ProxyError> {
        self.try_mutate_accounts_immediate(|store| {
            let id = &target.account.id;
            if store.account_incarnation(id) != Some(target.incarnation)
                || !store
                    .find_for_provider(ProviderType::AgyOAuth, Some(id))
                    .is_some_and(|account| {
                        target.matches(account, ProjectWrite::CredentialEvidence)
                    })
            {
                return Err(ProjectControlError::Conflict.proxy_error());
            }
            store.mark_native_refresh_failure_with_relogin_hint(
                id,
                message.into(),
                OAuthErrorKind::ProviderRejected,
                true,
            );
            Ok(())
        })
        .await
        .map_err(|_| ProjectControlError::Unavailable.proxy_error())?
    }

    pub(crate) async fn manage_agy_project(
        self: &Arc<Self>,
        id: String,
        generation: u64,
        action: ProjectAction,
    ) -> anyhow::Result<ProjectView> {
        let state = self.clone();
        // The server owns the outcome and persists the operation receipt even if the HTTP caller leaves.
        tokio::spawn(async move {
            state
                .manage_agy_project_inner(&id, generation, action)
                .await
        })
        .await?
    }

    async fn manage_agy_project_inner(
        self: &Arc<Self>,
        id: &str,
        generation: u64,
        action: ProjectAction,
    ) -> anyhow::Result<ProjectView> {
        let initial = ProjectAccount::capture(&*self.accounts.read().await, id, generation)?;
        let _operation_guard = self
            .agy_project_locks
            .lock(ProviderType::AgyOAuth, id)
            .await;
        self.ensure_project_control_available()?;
        let before_refresh = self.reload_project_account(&initial).await?;
        let mut record = ProjectRecord::from_account(&before_refresh.account);
        if record != ProjectRecord::from_account(&initial.account)
            && (action == ProjectAction::Check
                || record.view().status != ProjectStatus::SetupRequired)
        {
            return Ok(record.view());
        }
        if let Ok(mut cache) = self.agy_projects.lock() {
            cache.retain(|(incarnation, _, _, _), _| *incarnation != initial.incarnation);
        }

        let refresh = self
            .refresh_managed_account_if_needed_for_generation(
                ProviderType::AgyOAuth,
                id,
                generation,
            )
            .await;
        self.ensure_project_control_available()?;
        let target = self.reload_project_account(&initial).await?;
        record = ProjectRecord::from_account(&target.account);
        record.catalog_ready = None;
        if refresh.is_err() {
            record.status = ProjectStatus::Unavailable;
            return self
                .write_project_record(&target, &mut record, ProjectWrite::CredentialEvidence)
                .await;
        }
        let bearer = target.bearer()?;
        let client = self.http_client().await;
        let cloud_lookup = if record.operation.is_none() {
            match self
                .discover_aicode(&target, &client, Instant::now() + AICODE_TIMEOUT)
                .await
            {
                Ok(Discovery::Granted((route, expires))) => {
                    return self
                        .confirm_projectless_route(&target, &mut record, route, expires)
                        .await;
                }
                Ok(Discovery::Unavailable(_)) => None,
                Ok(Discovery::CloudCode(lookup, _)) => Some(lookup),
                Err(failure) => {
                    record.status = failure.status;
                    return self
                        .write_project_record(
                            &target,
                            &mut record,
                            ProjectWrite::CredentialEvidence,
                        )
                        .await;
                }
            }
        } else {
            None
        };
        let lookup = match cloud_lookup {
            Some(lookup) => Ok(lookup),
            None => antigravity_oauth::lookup_project(&client, bearer, LOOKUP_TIMEOUT).await,
        };
        record.status = match &lookup {
            Ok(result) => result.eligibility.status(),
            Err(failure) => failure.status,
        };
        if matches!(record.operation, Some(ProjectOperation::Polling { .. }))
            && matches!(
                record.status,
                ProjectStatus::Ready | ProjectStatus::Missing | ProjectStatus::SetupRequired
            )
        {
            return self
                .poll_project_operation(
                    &target,
                    &client,
                    &mut record,
                    Instant::now() + ONBOARD_TIMEOUT,
                )
                .await;
        }
        if let Ok(ProjectLookup {
            eligibility: ProjectEligibility::Ready(project),
            origin,
            ..
        }) = &lookup
        {
            return self
                .confirm_project(&target, &client, &mut record, *origin, project)
                .await;
        }

        if let (
            None,
            Ok(ProjectLookup {
                origin,
                eligibility: ProjectEligibility::SetupRequired(_) | ProjectEligibility::Missing,
                ..
            }),
        ) = (&record.operation, &lookup)
        {
            match projectless_route(&client, bearer, *origin).await {
                Ok(Some(route)) => {
                    return self
                        .confirm_projectless_route(
                            &target,
                            &mut record,
                            route,
                            Instant::now() + PROJECT_TTL,
                        )
                        .await;
                }
                Ok(None) => {}
                Err(failure)
                    if record.status == ProjectStatus::SetupRequired
                        && failure.is_unclassified_forbidden() =>
                {
                    record.catalog_ready = Some(false);
                }
                Err(failure) => {
                    record.status = failure.status;
                    self.write_project_record(
                        &target,
                        &mut record,
                        ProjectWrite::CredentialEvidence,
                    )
                    .await?;
                    return Err(failure.error.into());
                }
            }
        }

        if record.operation.is_some() || action == ProjectAction::Check {
            return self
                .write_project_record(&target, &mut record, ProjectWrite::CredentialEvidence)
                .await;
        }
        let Ok(ProjectLookup {
            origin,
            eligibility: ProjectEligibility::SetupRequired(tier),
            ..
        }) = lookup
        else {
            return self
                .write_project_record(&target, &mut record, ProjectWrite::CredentialEvidence)
                .await;
        };

        // An unknown POST outcome stays recorded so a later check can reconcile it without sending another POST.
        self.ensure_project_control_available()?;
        record.operation = Some(ProjectOperation::Unconfirmed);
        self.write_project_record(&target, &mut record, ProjectWrite::CredentialEvidence)
            .await?;
        if let Err(error) = self.ensure_project_control_available() {
            record.status = ProjectStatus::Unavailable;
            record.operation = None;
            self.write_project_record(&target, &mut record, ProjectWrite::OperationReceipt)
                .await?;
            return Err(error);
        }
        let deadline = Instant::now() + ONBOARD_TIMEOUT;
        match antigravity_oauth::onboard_project(&client, origin, bearer, &tier, ONBOARD_TIMEOUT)
            .await
        {
            Ok(OnboardResult::Pending { name }) => {
                record.operation = Some(ProjectOperation::Polling { origin, name });
                self.write_project_record(&target, &mut record, ProjectWrite::OperationReceipt)
                    .await?;
                self.poll_project_operation(&target, &client, &mut record, deadline)
                    .await
            }
            Ok(OnboardResult::Complete(project_id)) => {
                self.verify_onboarded_project(&target, &client, &mut record, project_id)
                    .await
            }
            Err(failure) => {
                record.status = failure.status;
                if failure.rejected || failure.terminal {
                    record.operation = None;
                }
                self.write_project_record(&target, &mut record, ProjectWrite::OperationReceipt)
                    .await
            }
        }
    }

    async fn poll_project_operation(
        &self,
        target: &ProjectAccount,
        client: &reqwest::Client,
        record: &mut ProjectRecord,
        deadline: Instant,
    ) -> anyhow::Result<ProjectView> {
        let Some(ProjectOperation::Polling { origin, name }) = record.operation.clone() else {
            return self
                .write_project_record(target, record, ProjectWrite::CredentialEvidence)
                .await;
        };
        for _ in 0..POLL_ATTEMPTS {
            sleep(POLL_INTERVAL.min(deadline.saturating_duration_since(Instant::now()))).await;
            self.ensure_project_control_available()?;
            let current = self.reload_project_account(target).await?;
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match antigravity_oauth::poll_project(
                client,
                origin,
                current.bearer()?,
                &name,
                remaining,
            )
            .await
            {
                Ok(OnboardResult::Pending { .. }) => {}
                Ok(OnboardResult::Complete(project_id)) => {
                    return self
                        .verify_onboarded_project(target, client, record, project_id)
                        .await
                }
                Err(ControlFailure {
                    status,
                    terminal,
                    error,
                    ..
                }) => {
                    record.status = status;
                    if terminal {
                        record.operation = None;
                    } else if matches!(
                        error.status,
                        axum::http::StatusCode::NOT_FOUND | axum::http::StatusCode::GONE
                    ) {
                        record.operation = Some(ProjectOperation::Unconfirmed);
                    }
                    return self
                        .write_project_record(target, record, ProjectWrite::OperationReceipt)
                        .await;
                }
            }
        }
        self.write_project_record(target, record, ProjectWrite::OperationReceipt)
            .await
    }

    async fn verify_onboarded_project(
        &self,
        target: &ProjectAccount,
        client: &reqwest::Client,
        record: &mut ProjectRecord,
        project_id: String,
    ) -> anyhow::Result<ProjectView> {
        record.operation = Some(ProjectOperation::Verifying { project_id });
        self.write_project_record(target, record, ProjectWrite::OperationReceipt)
            .await?;
        self.ensure_project_control_available()?;
        let current = self.reload_project_account(target).await?;
        match antigravity_oauth::lookup_project(client, current.bearer()?, LOOKUP_TIMEOUT).await {
            Ok(ProjectLookup {
                eligibility: ProjectEligibility::Ready(project),
                origin,
                ..
            }) => {
                self.confirm_project(&current, client, record, origin, &project)
                    .await
            }
            result => {
                record.status = match result {
                    Ok(result) => result.eligibility.status(),
                    Err(failure) => failure.status,
                };
                self.write_project_record(&current, record, ProjectWrite::CredentialEvidence)
                    .await
            }
        }
    }

    async fn confirm_project(
        &self,
        target: &ProjectAccount,
        client: &reqwest::Client,
        record: &mut ProjectRecord,
        origin: ProjectOrigin,
        project: &str,
    ) -> anyhow::Result<ProjectView> {
        if matches!(&record.operation, Some(ProjectOperation::Verifying { project_id }) if project_id != project)
        {
            record.status = ProjectStatus::Unavailable;
            return self
                .write_project_record(target, record, ProjectWrite::CredentialEvidence)
                .await;
        }
        record.status = ProjectStatus::Ready;
        record.operation = None;
        let bearer = target.bearer()?;
        let catalog =
            antigravity_oauth::models(client, origin.url(), bearer, Some(project), LOOKUP_TIMEOUT)
                .await;
        record.catalog_ready = Some(catalog.as_ref().is_ok_and(|models| !models.is_empty()));
        let view = self
            .write_project_record(target, record, ProjectWrite::CredentialEvidence)
            .await?;
        if catalog.is_ok() {
            self.cache_agy_route(
                target.cache_key(bearer),
                AntigravityRoute::Project {
                    origin,
                    id: project.into(),
                },
                Instant::now() + PROJECT_TTL,
            );
        }
        Ok(view)
    }

    async fn confirm_projectless_route(
        &self,
        target: &ProjectAccount,
        record: &mut ProjectRecord,
        route: AntigravityRoute,
        expires: Instant,
    ) -> anyhow::Result<ProjectView> {
        record.status = ProjectStatus::ReadyWithoutProject;
        record.catalog_ready = Some(true);
        let view = self
            .write_project_record(target, record, ProjectWrite::CredentialEvidence)
            .await?;
        self.cache_agy_route(target.cache_key(target.bearer()?), route, expires);
        Ok(view)
    }

    fn ensure_project_control_available(&self) -> anyhow::Result<()> {
        anyhow::ensure!(
            !self.credential_persistence_degraded() && !self.is_shutting_down(),
            ProjectControlError::Unavailable
        );
        Ok(())
    }

    async fn reload_project_account(
        &self,
        target: &ProjectAccount,
    ) -> anyhow::Result<ProjectAccount> {
        let current = ProjectAccount::capture(
            &*self.accounts.read().await,
            &target.account.id,
            target.account.auth_identity_generation,
        )?;
        anyhow::ensure!(
            current.incarnation == target.incarnation,
            ProjectControlError::Conflict
        );
        Ok(current)
    }

    async fn write_project_record(
        &self,
        target: &ProjectAccount,
        record: &mut ProjectRecord,
        write: ProjectWrite,
    ) -> anyhow::Result<ProjectView> {
        if matches!(write, ProjectWrite::CredentialEvidence) {
            self.ensure_project_control_available()?;
        }
        record.checked_at_ms = Some(now_ms_i64());
        let value = serde_json::to_value(&*record)?;
        self.try_mutate_accounts_immediate(|store| {
            anyhow::ensure!(
                store.account_incarnation(&target.account.id) == Some(target.incarnation),
                ProjectControlError::Conflict
            );
            let account = store
                .accounts
                .iter_mut()
                .find(|account| account.id == target.account.id)
                .ok_or(ProjectControlError::Conflict)?;
            anyhow::ensure!(
                target.matches(account, write),
                ProjectControlError::Conflict
            );
            let profile = account
                .profile
                .as_mut()
                .and_then(Value::as_object_mut)
                .ok_or(ProjectControlError::Conflict)?;
            profile.insert(PROFILE_KEY.into(), value);
            Ok::<_, anyhow::Error>(record.view())
        })
        .await?
    }
}
