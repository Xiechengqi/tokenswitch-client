//! The tenant move uses the same writer order and atomic graph commit as a
//! workspace rebind. The caller owns the move gate and runs to completion.
use super::*;

impl ServerStateInner {
    pub(crate) async fn commit_workspace_move(
        &self,
        mut providers: ProviderStore,
        accounts: AccountStore,
        shares: ShareStore,
        prepare: impl FnOnce(&ProviderStore, &AccountStore, &ShareStore) -> anyhow::Result<()>,
    ) -> anyhow::Result<()> {
        let _backup = self.backup_operations.lock().await;
        let _references = self.reference_mutations.lock().await;
        let _lifecycle = self.share_lifecycle.lock().await;
        let _commit = self.provider_commits.lock().await;
        let _transaction = self.codex_workspace_rebind_transactions.lock().await;
        let _quota = self.share_quota_mutations.lock().await;
        let _accounts = self.accounts_persistence.gate.lock().await;
        let _shares = self.shares_persistence.gate.lock().await;
        anyhow::ensure!(!self.lifecycle_stopping() && self.market_workspace.access().2);
        self.recover_pending_codex_workspace_rebind_transaction("workspace move")?;
        let mut current = self.providers.write().await;
        let mut logins = self.accounts.write().await;
        let mut links = self.shares.write().await;
        providers.set_runtime_defaults(current.runtime_defaults().clone());
        providers.validate_for_commit()?;
        providers.rebuild_runtime_index(&accounts)?;
        providers.promote_to_s2(&self.config_dir)?;
        providers.rebuild_runtime_index(&accounts)?;
        crate::domain::sharing::subscription_identity::validate_subscription_reference_graph(
            &providers, &accounts, &shares,
        )?;
        prepare(&current, &logins, &links)?;
        blocking_store_operation(|| {
            if crate::repository::server_sqlite::is_committed(&self.config_dir)? {
                crate::repository::server_sqlite::persist_reference_graph(
                    &self.config_dir,
                    &providers,
                    &accounts,
                    &shares,
                )?;
            } else {
                prepare_codex_workspace_rebind_transaction(
                    &self.config_dir,
                    &logins,
                    &current,
                    &links,
                    &accounts,
                    &providers,
                    &shares,
                )?;
                if let Err(error) = apply_codex_workspace_rebind_transaction(&self.config_dir) {
                    self.begin_shutdown();
                    return Err(error);
                }
            }
            Ok(())
        })?;
        *current = providers;
        *logins = accounts;
        *links = shares;
        self.accounts_persistence.mark_published();
        self.shares_persistence.mark_published();
        self.router_share_sync_wakeup.notify_one();
        Ok(())
    }
}
