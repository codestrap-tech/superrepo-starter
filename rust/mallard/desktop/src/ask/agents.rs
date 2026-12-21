use agent_client_protocol::AcpAgentConfig;
use anyhow::{Context as _, Result, anyhow};
use serde::{Deserialize, Serialize};

use crate::{
    art::lab::Lab,
    ask::agent_registry::{Agent as RegistryAgent, Registry},
    sources::accounts::Kind,
};

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", from = "Stored")]
pub enum AgentChoice {
    #[default]
    Claude,
    Codex,
    Antigravity,
    Custom(String),
    Bill {
        account: Kind,
        model: String,
    },
}

pub const ACP_AGENTS: &[AgentChoice] = &[
    AgentChoice::Claude,
    AgentChoice::Codex,
    AgentChoice::Antigravity,
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
enum Stored {
    Claude,
    Codex,
    #[serde(alias = "gemini")]
    Antigravity,
    Custom(String),
    Bill(StoredBill),
    BillFoundry(String),
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StoredBill {
    Model(String),
    Account { account: Kind, model: String },
}

impl From<Stored> for AgentChoice {
    fn from(stored: Stored) -> Self {
        match stored {
            Stored::Claude => Self::Claude,
            Stored::Codex => Self::Codex,
            Stored::Antigravity => Self::Antigravity,
            Stored::Custom(command) => Self::Custom(command),
            Stored::Bill(StoredBill::Account { account, model }) => Self::Bill { account, model },
            Stored::Bill(StoredBill::Model(model)) => Self::Bill {
                account: Kind::AnthropicApiKey,
                model,
            },
            Stored::BillFoundry(model) => Self::Bill {
                account: Kind::FoundryToken,
                model,
            },
        }
    }
}

pub enum Launch {
    Command(AcpAgentConfig),
    Registry(RegistryAgent),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Readiness {
    Ready,
    InstallsOnFirstUse,
    Missing(&'static str),
}

const CLAUDE: RegistryAgent = RegistryAgent {
    id: "claude-acp",
    name: "Claude Code",
};

impl AgentChoice {
    pub(crate) fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Claude => CLAUDE.name,
            Self::Codex => "Codex",
            Self::Antigravity => "Antigravity",
            Self::Custom(_) => "Custom command",
            Self::Bill {
                account: Kind::AnthropicApiKey,
                ..
            } => "Bill (Anthropic API)",
            Self::Bill {
                account: Kind::FoundryToken,
                ..
            } => "Bill (Foundry)",
        }
    }

    pub fn lab(&self) -> Lab {
        match self {
            Self::Claude => Lab::Claude,
            Self::Codex => Lab::OpenAi,
            Self::Antigravity => Lab::Antigravity,
            Self::Custom(_) => Lab::Custom,
            Self::Bill {
                account: Kind::AnthropicApiKey,
                ..
            } => Lab::Anthropic,
            Self::Bill {
                account: Kind::FoundryToken,
                ..
            } => Lab::Palantir,
        }
    }

    pub fn bill(&self) -> Option<(Kind, &str)> {
        match self {
            Self::Bill { account, model } => Some((*account, model)),
            _ => None,
        }
    }

    pub fn same_agent(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Custom(_), Self::Custom(_)) => true,
            (Self::Bill { account, .. }, Self::Bill { account: other, .. }) => account == other,
            _ => self == other,
        }
    }

    fn command(&self) -> Option<(&str, Option<&'static str>)> {
        match self {
            Self::Claude | Self::Bill { .. } => None,
            Self::Codex => Some((
                "codex-acp",
                Some("npm install -g @agentclientprotocol/codex-acp"),
            )),
            Self::Antigravity => Some(("agy acp", Some("brew install --cask antigravity-cli"))),
            Self::Custom(cmd) => Some((cmd.as_str(), None)),
        }
    }

    pub fn readiness(&self, registry: &Registry) -> Readiness {
        if self.bill().is_some() {
            return Readiness::Ready;
        }
        match self.command() {
            None => match registry.installed(CLAUDE) {
                Some(_) => Readiness::Ready,
                None => Readiness::InstallsOnFirstUse,
            },
            Some((_, None)) => Readiness::Ready,
            Some((_, Some(install))) => match self.launch() {
                Ok(_) => Readiness::Ready,
                Err(_) => Readiness::Missing(install),
            },
        }
    }

    pub fn launch(&self) -> Result<Launch> {
        anyhow::ensure!(self.bill().is_none(), "Bill isn’t an ACP agent.");
        let Some((command, install)) = self.command() else {
            return Ok(Launch::Registry(CLAUDE));
        };
        let args = shell_words::split(command).context("Check the quotes in the agent command.")?;
        let (program, args) = args
            .split_first()
            .context("Enter the command that starts your ACP agent.")?;
        let search = crate::ask::login_path::agent_path();
        let found = match search {
            Some(dirs) => {
                let cwd = std::env::current_dir()
                    .ok()
                    .or_else(dirs::home_dir)
                    .unwrap_or_else(|| "/".into());
                which::which_in(program, Some(dirs), cwd)
            }
            None => which::which(program),
        };
        let path = found.map_err(|_| {
            match install {
                Some(install) => anyhow!("Couldn’t find {program}. Choose Custom command to enter its full path, or install it with {install}."),
                None => anyhow!("Couldn’t find {program}. Enter its full executable path."),
            }
        })?;
        Ok(Launch::Command(with_agent_path(
            AcpAgentConfig::new(path).args(args.iter().cloned()),
        )))
    }
}

pub(crate) fn with_agent_path(config: AcpAgentConfig) -> AcpAgentConfig {
    match crate::ask::login_path::agent_path() {
        Some(dirs) => config.env("PATH", dirs.to_string_lossy()),
        None => config,
    }
}
