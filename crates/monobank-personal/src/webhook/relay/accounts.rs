//! Which accounts' events a relay passes on: the owner's, plus those listed.

use std::collections::HashSet;
use std::time::Duration;

use tokio::time::{Instant, timeout};

use crate::client::Client;
use crate::client_info::AccountId;
use crate::webhook::WebhookEvent;

/// The bank answers `/personal/client-info` once per 60 s.
const CLIENT_INFO_INTERVAL: Duration = Duration::from_secs(60);
/// How long a delivery waits for the account list: the bank hangs up after 5 s.
const ACCOUNTS_WAIT: Duration = Duration::from_secs(3);

/// The accounts whose events a relay passes on (maintainer, 2026-12-17).
pub(crate) enum Accounts {
    /// Every account the token's webhook carries ([`relay_any_account`]).
    ///
    /// [`relay_any_account`]: crate::webhook::ReceiverBuilder::relay_any_account
    Any,
    /// The listed ones, and with a bank source the owner's accounts and jars from
    /// client-info.
    Listed {
        extra: HashSet<String>,
        owner: Option<OwnerAccounts>,
    },
}

impl Accounts {
    pub(crate) fn listed(extra: &[AccountId], owner: Option<Client>) -> Self {
        Self::Listed {
            extra: extra.iter().map(|id| id.as_str().to_owned()).collect(),
            owner: owner.map(OwnerAccounts::new),
        }
    }

    /// Whether the event's account is one whose events are passed on. An event without
    /// an account (a type the SDK does not know yet) only with [`Accounts::Any`].
    pub(crate) async fn allow(&self, event: &WebhookEvent) -> bool {
        let Self::Listed { extra, owner } = self else {
            return true;
        };
        let Some(account) = event.as_statement_item().map(|e| e.account.as_str()) else {
            return false;
        };
        if extra.contains(account) {
            return true;
        }
        match owner {
            Some(owner) => owner.contains(account).await,
            None => false,
        }
    }
}

/// The owner's account and jar ids from client-info, fetched when an event names an
/// account not in the list and the bank's limit allows a call.
pub(crate) struct OwnerAccounts {
    client: Client,
    state: tokio::sync::Mutex<OwnerState>,
}

#[derive(Default)]
struct OwnerState {
    ids: HashSet<String>,
    last_attempt: Option<Instant>,
}

impl OwnerAccounts {
    fn new(client: Client) -> Self {
        Self {
            client,
            state: tokio::sync::Mutex::new(OwnerState::default()),
        }
    }

    /// Whether `account` is the owner's. When it cannot be told (the list could not be
    /// fetched, or the last fetch was under 60 s ago), the answer is no: the event is
    /// processed but not passed on.
    async fn contains(&self, account: &str) -> bool {
        let deadline = Instant::now() + ACCOUNTS_WAIT;
        // One fetch at a time; the others wait for its list.
        let Ok(mut state) = tokio::time::timeout_at(deadline, self.state.lock()).await else {
            return false;
        };
        if state.ids.contains(account) {
            return true;
        }
        let now = Instant::now();
        if state
            .last_attempt
            .is_some_and(|last| now.saturating_duration_since(last) < CLIENT_INFO_INTERVAL)
        {
            return false;
        }
        state.last_attempt = Some(now);
        match timeout(
            deadline.saturating_duration_since(now),
            self.client.client_info(),
        )
        .await
        {
            Ok(Ok(info)) => {
                state.ids = info
                    .accounts
                    .iter()
                    .map(|a| a.id.as_str().to_owned())
                    .chain(info.jars.iter().map(|j| j.id.as_str().to_owned()))
                    .collect();
                state.ids.contains(account)
            }
            Ok(Err(error)) => {
                tracing::warn!(
                    %error,
                    "monobank relay: the owner's accounts could not be read from client-info; \
                     events of accounts not known yet are not relayed until a later read"
                );
                false
            }
            Err(_elapsed) => {
                tracing::warn!(
                    "monobank relay: reading the owner's accounts from client-info took too \
                     long; events of accounts not known yet are not relayed until a later read"
                );
                false
            }
        }
    }
}
