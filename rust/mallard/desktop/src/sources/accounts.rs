use anyhow::{Result, ensure};
use mallard_bill::harness::anthropic::Secret;
use mallard_sources::foundry::stack_url;
use serde::{Deserialize, Serialize};

use super::keychain;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    AnthropicApiKey,
    FoundryToken,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::AnthropicApiKey => "Anthropic API key",
            Kind::FoundryToken => "Foundry token",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Account {
    AnthropicApiKey,
    FoundryToken {
        #[serde(rename = "baseUrl")]
        stack: String,
    },
}

impl Account {
    pub fn foundry(url: &str) -> Result<Self> {
        Ok(Self::FoundryToken {
            stack: stack_url(url)?,
        })
    }

    pub fn kind(&self) -> Kind {
        match self {
            Self::AnthropicApiKey => Kind::AnthropicApiKey,
            Self::FoundryToken { .. } => Kind::FoundryToken,
        }
    }

    pub fn stack(&self) -> Option<&str> {
        match self {
            Self::AnthropicApiKey => None,
            Self::FoundryToken { stack } => Some(stack),
        }
    }

    fn name(&self) -> Result<String> {
        match self {
            Self::AnthropicApiKey => Ok("anthropic-api-key".into()),
            Self::FoundryToken { stack } => {
                ensure!(
                    stack_url(stack)? == *stack,
                    "Reconnect Foundry with your stack’s HTTPS address."
                );
                Ok(format!("foundry-token@{stack}"))
            }
        }
    }

    pub(crate) fn migrate_foundry(accounts: &[Self]) -> Result<()> {
        let mut stacks = accounts.iter().filter(|a| a.kind() == Kind::FoundryToken);
        let Some(account) = stacks.next() else {
            return Ok(());
        };
        ensure!(
            stacks.next().is_none(),
            "Choose a stack and reconnect Foundry."
        );
        if let Some(token) = keychain::get("foundry-token")? {
            if account.secret()?.is_none() {
                account.store(&token)?;
            }
            keychain::delete("foundry-token")?;
        }
        Ok(())
    }

    pub fn secret(&self) -> Result<Option<Secret>> {
        Ok(keychain::get(&self.name()?)?.map(Secret::new))
    }

    pub fn store(&self, secret: &str) -> Result<Secret> {
        let secret = secret.trim();
        ensure!(!secret.is_empty(), "Paste your {}.", self.kind().label());
        ensure!(
            secret.bytes().all(|b| b.is_ascii_graphic()),
            "That doesn’t look like your {}: it has spaces or other characters it can’t contain. Copy it again.",
            self.kind().label()
        );
        keychain::set(
            &self.name()?,
            &format!("Mallard: {}", self.kind().label()),
            secret,
        )?;
        Ok(Secret::new(secret))
    }

    pub fn remove(&self) -> Result<()> {
        keychain::delete(&self.name()?)
    }
}
