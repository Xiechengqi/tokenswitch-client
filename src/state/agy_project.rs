use super::*;
use crate::domain::accounts::agy_project::{
    ProjectAction, ProjectEligibility, ProjectOperation, ProjectRecord, ProjectStatus, ProjectView,
    PROFILE_KEY,
};
use crate::proxy::antigravity_oauth::{self, ControlFailure, OnboardResult, ProjectLookup};
use crate::proxy::{provider_ops::ProviderExecution, ProxyError};

const LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
const ONBOARD_TIMEOUT: Duration = Duration::from_secs(6);
const POLL_INTERVAL: Duration = Duration::from_millis(750);
const POLL_ATTEMPTS: usize = 3;
const PROJECT_TTL: Duration = Duration::from_secs(300);
const MAX_PROJECT_CACHE_ENTRIES: usize = 256;

type ProjectCacheKey = (u64, u64, [u8; 32]);
pub(super) type ProjectCache = Mutex<BTreeMap<ProjectCacheKey, (String, Instant)>>;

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
            Sha256::digest(bearer).into(),
        )
    }
}

impl ServerStateInner {
    pub(crate) async fn resolve_agy_project(
        &self,
        execution: &ProviderExecution,
        accounts: &AccountStore,
        bearer: &str,
        timeout: Duration,
    ) -> Result<String, ProxyError> {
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
        self.ensure_project_read_allowed(&target).await?;
        let deadline = Instant::now() + timeout.min(LOOKUP_TIMEOUT);
        let _guard = timeout_at(
            deadline,
            self.agy_project_locks.lock(ProviderType::AgyOAuth, id),
        )
        .await
        .map_err(|_| ProjectControlError::Unavailable.proxy_error())?;
        self.ensure_project_read_allowed(&target).await?;
        let key = target.cache_key(bearer);
        if let Some(project) = self.agy_projects.lock().ok().and_then(|projects| {
            projects
                .get(&key)
                .filter(|(_, expires)| *expires > Instant::now())
                .map(|(project, _)| project.clone())
        }) {
            return Ok(project);
        }
        let client = self.http_client().await;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(ProjectControlError::Unavailable.proxy_error());
        }
        let lookup = antigravity_oauth::lookup_project(&client, bearer, remaining)
            .await
            .map_err(|failure| failure.error)?;
        self.ensure_project_read_allowed(&target).await?;
        match lookup.eligibility {
            ProjectEligibility::Ready(project) => {
                self.cache_agy_project(key, &project);
                Ok(project)
            }
            eligibility => Err(antigravity_oauth::project_error(eligibility.status())),
        }
    }

    async fn ensure_project_read_allowed(&self, target: &ProjectAccount) -> Result<(), ProxyError> {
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
        let record = ProjectRecord::from_account(account);
        if record.operation.is_some() {
            return Err(antigravity_oauth::project_error(record.view().status));
        }
        Ok(())
    }

    fn cache_agy_project(&self, key: ProjectCacheKey, project: &str) {
        if let Ok(mut projects) = self.agy_projects.lock() {
            let now = Instant::now();
            projects.retain(|_, (_, expires)| *expires > now);
            if projects.len() < MAX_PROJECT_CACHE_ENTRIES || projects.contains_key(&key) {
                projects.insert(key, (project.into(), now + PROJECT_TTL));
            }
        }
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
            cache.retain(|(incarnation, _, _), _| *incarnation != initial.incarnation);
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
        let lookup = antigravity_oauth::lookup_project(&client, bearer, LOOKUP_TIMEOUT).await;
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
            ..
        }) = &lookup
        {
            return self
                .confirm_project(&target, &client, &mut record, project)
                .await;
        }

        if record.operation.is_some() || action == ProjectAction::Check {
            return self
                .write_project_record(&target, &mut record, ProjectWrite::CredentialEvidence)
                .await;
        }
        let Ok(ProjectLookup {
            origin,
            eligibility: ProjectEligibility::SetupRequired(tier),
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
                ..
            }) => {
                self.confirm_project(&current, client, record, &project)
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
        let models = antigravity_oauth::models(
            client,
            ProviderType::ANTIGRAVITY_OAUTH_ORIGIN,
            bearer,
            project,
            LOOKUP_TIMEOUT,
        )
        .await;
        record.catalog_ready = Some(models.as_ref().is_ok_and(|models| !models.is_empty()));
        let view = self
            .write_project_record(target, record, ProjectWrite::CredentialEvidence)
            .await?;
        if models.is_ok() {
            self.cache_agy_project(target.cache_key(bearer), project);
        }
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
