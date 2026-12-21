use mallard_desktop::ask::agents::AgentChoice;
use std::{path::Path, sync::OnceLock};

#[path = "../../../test-support/client_bin.rs"]
mod client_bin;

pub const QUESTION: &str = "How many invoices are overdue?";

pub fn args(mode: &str) -> Vec<String> {
    static CLIENT: OnceLock<std::path::PathBuf> = OnceLock::new();
    let client = CLIENT.get_or_init(client_bin::binary);
    vec![
        client.parent().unwrap().to_str().unwrap().to_owned(),
        mode.to_owned(),
    ]
}

pub fn command(mode: &str, pid_file: Option<&Path>) -> AgentChoice {
    let mut argv = vec![
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/mallard-demo-agent"
        )
        .to_owned(),
    ];
    argv.extend(args(mode));
    if let Some(path) = pid_file {
        argv.push(path.to_str().unwrap().to_owned());
    }
    AgentChoice::Custom(shell_words::join(argv))
}
