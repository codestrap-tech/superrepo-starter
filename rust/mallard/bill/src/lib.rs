pub mod ask;
pub mod local;
#[cfg(feature = "rmcp")]
pub mod mcp;
pub mod place;
pub mod tools;

pub use mallard_harness as harness;
use mallard_harness::{
    Agent,
    anthropic::{Anthropic, Config},
};

pub const SYSTEM: &str = "You are Bill, the analyst built into Mallard. Answer the user's questions about their data with the Mallard tools, and ground every claim in a read. When you have the answer, write it for the user in short Markdown, then record it with the answer tool in the same reply.";

pub fn system_prompt(place: &place::Place) -> String {
    format!(
        "{SYSTEM}\n\n{}\n\n{}\n\nThe journey for each question is already open, so the question argument can be left out.",
        place.guide(),
        tools::INSTRUCTIONS
    )
}

pub fn bill(
    config: Config,
    place: &place::Place,
    tools: tools::Tools,
) -> anyhow::Result<Agent<tools::Tools>> {
    Ok(Agent::new(
        Anthropic::new(config)?,
        system_prompt(place),
        tools,
    ))
}
