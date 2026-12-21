use std::{
    ffi::OsString,
    io::Read as _,
    process::{Command, Stdio},
    sync::{LazyLock, mpsc},
    time::Duration,
};

const MARK: &str = "__MALLARD_PATH__";
const TIMEOUT: Duration = Duration::from_secs(5);

static AGENT_PATH: LazyLock<Option<OsString>> = LazyLock::new(|| {
    let login = if cfg!(target_os = "macos") {
        login_shell_path()
    } else {
        None
    };
    login.map(|login| merged(&login, std::env::var_os("PATH").as_deref()))
});

pub fn warm() {
    std::thread::spawn(|| LazyLock::force(&AGENT_PATH));
}

pub fn agent_path() -> Option<&'static OsString> {
    AGENT_PATH.as_ref()
}

pub fn ready() -> bool {
    LazyLock::get(&AGENT_PATH).is_some()
}

fn login_shell_path() -> Option<String> {
    let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/zsh".into());
    let mut command = Command::new(shell);
    command.args([
        "-l",
        "-i",
        "-c",
        &format!("printf '{MARK}'; printenv PATH; printf '{MARK}'"),
    ]);
    output_between_marks(command, TIMEOUT)
}

fn output_between_marks(mut command: Command, timeout: Duration) -> Option<String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (found, result) = mpsc::channel();
    std::thread::spawn(move || {
        let mut seen = Vec::new();
        let mut chunk = [0; 8192];
        while let Ok(n @ 1..) = stdout.read(&mut chunk) {
            seen.extend_from_slice(&chunk[..n]);
            if let Some(path) = marked(&String::from_utf8_lossy(&seen)) {
                _ = found.send(path);
                return;
            }
        }
    });
    let path = result.recv_timeout(timeout).ok();
    _ = child.kill();
    _ = child.wait();
    path
}

fn marked(output: &str) -> Option<String> {
    let (_, rest) = output.split_once(MARK)?;
    let (path, _) = rest.split_once(MARK)?;
    let path = path.trim_end_matches(['\n', '\r']);
    (!path.is_empty()).then(|| path.to_owned())
}

fn merged(login: &str, current: Option<&std::ffi::OsStr>) -> OsString {
    let mut dirs: Vec<std::path::PathBuf> = std::env::split_paths(login).collect();
    for dir in current.map(std::env::split_paths).into_iter().flatten() {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    std::env::join_paths(dirs).unwrap_or_else(|_| login.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_path_past_startup_noise() {
        let out = format!("Welcome!\n{MARK}/opt/homebrew/bin:/usr/bin{MARK}bye");
        assert_eq!(marked(&out).as_deref(), Some("/opt/homebrew/bin:/usr/bin"));
        assert_eq!(marked("no markers"), None);
        assert_eq!(marked(&format!("{MARK}{MARK}")), None);
        assert_eq!(
            marked(&format!("{MARK}/usr/bin:/bin\n{MARK}")).as_deref(),
            Some("/usr/bin:/bin")
        );
    }

    #[test]
    fn a_chatty_shell_with_a_lingering_child_answers_promptly() {
        let mut shell = Command::new("/bin/sh");
        shell.args([
            "-c",
            &format!("head -c 1048576 /dev/zero; printf '{MARK}'; printenv PATH; printf '{MARK}'; sleep 30"),
        ]);
        let start = std::time::Instant::now();
        let path = output_between_marks(shell, Duration::from_secs(10));
        assert_eq!(path, std::env::var("PATH").ok());
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn login_entries_come_first_without_duplicates() {
        let path = merged(
            "/Users/me/.local/bin:/opt/homebrew/bin:/usr/bin",
            Some("/usr/bin:/bin".as_ref()),
        );
        assert_eq!(path, "/Users/me/.local/bin:/opt/homebrew/bin:/usr/bin:/bin");
    }
}
