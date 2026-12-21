use std::{fs, sync::mpsc, time::Duration};

use mallard_desktop::ask::agent_registry::{Agent, Registry};

use super::ask::{agent, agent_registry::FakeRegistry};

const CLAUDE: Agent = Agent {
    id: "claude-acp",
    name: "Claude Code",
};

fn prepare(registry: &Registry) -> String {
    registry
        .prepare(CLAUDE, |_| {}, || true)
        .unwrap()
        .unwrap()
        .version
        .to_string()
}

fn program(registry: &Registry) -> std::path::PathBuf {
    registry
        .installed(CLAUDE)
        .unwrap()
        .config()
        .command()
        .to_path_buf()
}

#[test]
fn an_older_registry_version_never_replaces_a_newer_install() {
    let fake = FakeRegistry::start();
    let registry = fake.registry();
    fake.publish("1.1.0", &agent::args("answer"), false);
    assert_eq!(prepare(&registry), "1.1.0");
    fake.publish("1.0.0", &agent::args("answer"), false);
    assert_eq!(prepare(&registry), "1.1.0");
    assert_eq!(fake.installed(), ["1.1.0"]);
}

#[test]
fn an_update_keeps_the_version_before_it_and_any_newer_one() {
    let fake = FakeRegistry::start();
    let registry = fake.registry();
    for version in ["1.0.0", "1.1.0", "1.2.0"] {
        fake.publish(version, &agent::args("answer"), false);
        assert_eq!(prepare(&registry), version);
    }
    assert_eq!(fake.installed(), ["1.1.0", "1.2.0"]);

    fake.publish("2.0.0", &agent::args("answer"), false);
    assert_eq!(prepare(&registry), "2.0.0");
    let dir = fake.agents.join("claude-acp");
    let aside = fake.agents.join("2.0.0");
    fs::rename(dir.join("2.0.0"), &aside).unwrap();
    fake.publish("1.3.0", &agent::args("answer"), false);
    let mut put_back = Some(|| fs::rename(&aside, dir.join("2.0.0")).unwrap());
    let started = registry
        .prepare(
            CLAUDE,
            |_| {
                if let Some(put_back) = put_back.take() {
                    put_back();
                }
            },
            || true,
        )
        .unwrap()
        .unwrap();
    assert_eq!(started.version.to_string(), "1.3.0");
    assert!(started.config().command().is_file());
    assert_eq!(fake.installed(), ["1.2.0", "1.3.0", "2.0.0"]);
}

#[test]
fn a_launch_command_linking_outside_the_archive_is_refused() {
    let fake = FakeRegistry::start();
    let registry = fake.registry();
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        vec![],
        flate2::Compression::fast(),
    ));
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Symlink);
    header.set_size(0);
    header.set_mode(0o755);
    tar.append_link(&mut header, "claude-agent-acp", "/bin/sh")
        .unwrap();
    fake.publish_tar_gz("1.0.0", tar.into_inner().unwrap().finish().unwrap());
    let error = registry
        .prepare(CLAUDE, |_| {}, || true)
        .unwrap_err()
        .to_string();
    assert!(error.contains("outside"), "{error}");
    assert!(registry.installed(CLAUDE).is_none());
}

#[test]
fn stopping_a_download_without_a_size_takes_effect_at_the_next_chunk() {
    let fake = FakeRegistry::start();
    let registry = fake.registry();
    fake.publish_endless("1.0.0");
    let (done, finished) = mpsc::channel();
    std::thread::spawn(move || {
        let mut calls = 0;
        let result = registry.prepare(
            CLAUDE,
            |_| {},
            || {
                calls += 1;
                calls < 3
            },
        );
        _ = done.send(result.map(|installed| installed.is_none()));
    });
    let stopped = finished
        .recv_timeout(Duration::from_secs(10))
        .expect("the download didn't stop");
    assert!(stopped.unwrap());
}

#[test]
fn a_damaged_install_of_the_same_version_is_reinstalled() {
    let fake = FakeRegistry::start();
    let registry = fake.registry();
    fake.publish("1.0.0", &agent::args("answer"), false);
    prepare(&registry);
    fs::remove_file(program(&registry)).unwrap();
    assert!(registry.installed(CLAUDE).is_none());
    assert_eq!(prepare(&registry), "1.0.0");
    assert!(program(&registry).is_file());
}
