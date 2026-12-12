//! CLI test: `mad-orchestra completions <shell>` — emits a shell completion
//! script; needs no project.toml, agents/, database, or engine.

fn completions_cmd(shell: &str) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["completions", shell])
        .output()
        .expect("running mad-orchestra completions")
}

#[test]
fn bash_completion_mentions_subcommands() {
    let out = completions_cmd("bash");
    assert!(
        out.status.success(),
        "completions failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(!stdout.is_empty());
    // Spot-check that the CLI's own surface leaked into the script.
    assert!(stdout.contains("mad-orchestra"), "{stdout}");
    assert!(stdout.contains("validate"), "{stdout}");
    assert!(stdout.contains("--project"), "{stdout}");
}

#[test]
fn zsh_and_fish_produce_scripts() {
    for shell in ["zsh", "fish"] {
        let out = completions_cmd(shell);
        assert!(
            out.status.success(),
            "{shell} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!out.stdout.is_empty(), "{shell} produced no output");
    }
}

#[test]
fn unknown_shell_is_rejected() {
    let out = completions_cmd("not-a-shell");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("not-a-shell"), "{stderr}");
}
