use std::{sync::Arc, time::Duration};

use anyhow::{Context as _, Result, anyhow};
use async_channel::Receiver;
use foundry_ai::{FoundryConfig, SessionId};
use mallard_bill::{
    ask::{Ask, AskEvent, Failure},
    harness::{
        CancellationToken,
        anthropic::{Auth, Config, Secret},
    },
    local::Local,
    place::Place,
};
use mallard_sources::Source;
use tokio::sync::oneshot;

use crate::{
    ask::{
        conversation::{Host, Update},
        rejection::Rejection,
    },
    sources::accounts::{Account, Kind},
};

pub fn start(
    account: &Account,
    secret: Secret,
    model: &str,
    source: Source,
    question: String,
) -> Result<(Host, Receiver<Update>)> {
    let kind = account.kind();
    let (tx, rx) = async_channel::unbounded();
    let place = match source {
        Source::Lake(lake) => Place::Lake(lake),
        other => {
            let record = tx.clone();
            Place::Local(Local::new(
                other,
                Arc::new(move |event| _ = record.try_send(AskEvent::Recorded(event).into())),
            ))
        }
    };
    let ask = Ask {
        config: config(account, secret, model)?,
        place,
        agent: match kind {
            Kind::AnthropicApiKey => format!("Bill ({model})"),
            Kind::FoundryToken => format!("Bill (Foundry, {model})"),
        },
        question,
    };
    let (prompts, input) = async_channel::bounded(1);
    let (cancel, stop) = oneshot::channel();
    crate::runtime::handle().spawn(async move {
        let token = CancellationToken::new();
        let conversation = ask.run(&input, &tx, &token);
        tokio::pin!(conversation);
        let result = tokio::select! {
            result = &mut conversation => result,
            _ = async { tokio::select! { _ = stop => {}, _ = tx.closed() => {} } } => {
                token.cancel();
                tokio::time::timeout(Duration::from_secs(1), conversation)
                    .await
                    .unwrap_or(Ok(()))
            }
        };
        let update = match result {
            Err(Failure::Model(error)) => Update::Rejected(Rejection::new(kind, error)),
            Err(Failure::Other(error)) => AskEvent::Stopped(Err(error)).into(),
            Ok(()) => AskEvent::Stopped(Ok(())).into(),
        };
        _ = tx.send(update).await;
    });
    Ok((Host::new(prompts, cancel), rx))
}

fn config(account: &Account, secret: Secret, model: &str) -> Result<Config> {
    match account {
        Account::AnthropicApiKey => Ok(Config::anthropic(secret, model)),
        Account::FoundryToken { stack } => {
            let foundry = FoundryConfig::new(stack, secret.expose()).map_err(|e| anyhow!("{e}"))?;
            let model = foundry_ai::model(model).with_context(|| {
                format!("Foundry’s catalog doesn’t list {model}. Choose another model.")
            })?;
            let session = SessionId::new(uuid::Uuid::new_v4().to_string())?;
            let headers = foundry
                .headers()
                .into_iter()
                .chain([session.header()])
                .map(|(name, value)| (name.to_owned(), value.to_owned()))
                .collect();
            Ok(Config {
                service: "Foundry",
                base_url: foundry.base_url(model.route),
                auth: Auth::Bearer(Secret::new(foundry.token())),
                headers,
                ..Config::anthropic(secret, model.rid)
            })
        }
    }
}
