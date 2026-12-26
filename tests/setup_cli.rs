//! `agf setup` edits the user's own shell startup file, so it must keep every
//! line it did not write, whatever else runs at the same moment.
//!
//! Unix only: Windows resolves the profile folder without reading the
//! environment, so a test there would edit the real one. The unit tests in
//! `src/shell.rs` and `src/fsx.rs` cover the same code on every platform.
#![cfg(unix)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Child, Command, Stdio};

const MARKER: &str = "# agf - AI Agent Session Finder";

fn setup(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_agf"));
    command
        .args(["setup", "--shell", "zsh"])
        .env_clear()
        .env("HOME", home)
        .stderr(Stdio::piped());
    command
}

#[test]
fn simultaneous_setups_and_another_program_all_keep_their_lines() {
    let home = std::env::temp_dir().join(format!("agf-setup-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(&home).unwrap();
    let rc = home.join(".zshrc");

    for round in 0..5 {
        fs::write(&rc, "export KEEP=1\n").unwrap();
        let mut runs: Vec<Child> = (0..8).map(|_| setup(&home).spawn().unwrap()).collect();
        // Another program appends line after line until every setup is done.
        let mut lines = 0;
        while runs.iter_mut().any(|run| run.try_wait().unwrap().is_none()) {
            let mut file = fs::OpenOptions::new().append(true).open(&rc).unwrap();
            writeln!(file, "export OTHER={lines}").unwrap();
            lines += 1;
        }
        let mut added = 0;
        for run in runs {
            let output = run.wait_with_output().unwrap();
            let message = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{message}");
            added += usize::from(message.contains("Added to"));
        }
        let content = fs::read_to_string(&rc).unwrap();
        assert_eq!(added, 1, "round {round}");
        assert_eq!(content.matches(MARKER).count(), 1, "round {round}");
        assert!(content.starts_with("export KEEP=1\n"), "round {round}");
        let kept = content.matches("export OTHER=").count();
        assert_eq!(kept, lines, "round {round}");
    }

    let before = fs::read(&rc).unwrap();
    let again = setup(&home).output().unwrap();
    assert!(String::from_utf8_lossy(&again.stderr).contains("Already configured"));
    assert_eq!(fs::read(&rc).unwrap(), before);
    let _ = fs::remove_dir_all(home);
}
