use std::cmp::Reverse;

use foundry_ai::{Lifecycle, Route};

use crate::sources::accounts::Kind;

const ANTHROPIC_MODELS: [(&str, &str); 3] = [
    ("claude-opus-5-5", "Opus 5.5"),
    ("claude-sonnet-5-5", "Sonnet 5.5"),
    ("claude-haiku-5-5", "Haiku 5.5"),
];

pub(super) fn for_account(kind: Kind) -> Vec<(&'static str, &'static str)> {
    match kind {
        Kind::AnthropicApiKey => ANTHROPIC_MODELS.to_vec(),
        Kind::FoundryToken => {
            let mut models: Vec<_> = foundry_ai::models()
                .iter()
                .filter(|m| m.route == Route::AnthropicMessages && m.lifecycle == Lifecycle::Ga)
                .collect();
            models.sort_by_key(|m| newest_first(m.id));
            models
                .iter()
                .map(|m| {
                    let name = m.display_name;
                    (m.id, name.strip_prefix("Claude ").unwrap_or(name))
                })
                .collect()
        }
    }
}

pub fn default_model(kind: Kind) -> String {
    for_account(kind)
        .first()
        .map_or_else(String::new, |(id, _)| (*id).to_owned())
}

pub(super) fn name(kind: Kind, model: &str) -> String {
    for_account(kind)
        .into_iter()
        .find(|(id, _)| *id == model)
        .map_or(model, |(_, name)| name)
        .to_owned()
}

fn newest_first(id: &str) -> (usize, Reverse<Vec<u32>>) {
    let (family, version) = id
        .strip_prefix("claude-")
        .and_then(|rest| rest.split_once('-'))
        .unwrap_or((id, ""));
    let rank = ["opus", "sonnet", "haiku"]
        .iter()
        .position(|f| *f == family)
        .unwrap_or(usize::MAX);
    let version = version.split('.').map(|n| n.parse().unwrap_or(0)).collect();
    (rank, Reverse(version))
}
