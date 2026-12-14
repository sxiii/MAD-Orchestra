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

/// Collect every `--flag` mentioned in a `--help` output. Prose mentions
/// carry trailing punctuation (e.g. ``--json-logs`)``), so keep only the
/// trailing `[a-z0-9-]` run of each token.
fn flags_in_help(help: &str) -> Vec<String> {
    let mut flags: Vec<String> = help
        .split_whitespace()
        .filter_map(|w| {
            let f = w.strip_prefix("--")?;
            let end = f
                .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'))
                .unwrap_or(f.len());
            if end == 0 {
                None
            } else {
                Some(format!("--{}", &f[..end]))
            }
        })
        .collect();
    flags.sort();
    flags.dedup();
    flags
}

/// Every flag the CLI currently exposes must appear in the generated
/// bash/zsh scripts — catches flags added without completion coverage
/// (e.g. a hand-rolled completion or a renamed flag).
#[test]
fn bash_and_zsh_cover_every_current_flag() {
    // Top-level help lists the subcommands; probe each one for its flags.
    let top = completions_cmd("bash"); // ensures the binary runs at all
    assert!(top.status.success());
    let help = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["--help"])
        .output()
        .unwrap();
    let help = String::from_utf8(help.stdout).unwrap();
    let mut subcommands: Vec<String> = Vec::new();
    let mut in_commands = false;
    for line in help.lines() {
        if line.starts_with("Commands:") {
            in_commands = true;
            continue;
        }
        if !in_commands {
            continue;
        }
        // Subcommand entries are indented two spaces; the section ends at
        // the next unindented line (or a blank line).
        match line.strip_prefix("  ") {
            Some(rest) => {
                if let Some(name) = rest.split_whitespace().next() {
                    subcommands.push(name.to_string());
                }
            }
            None => break,
        }
    }
    assert!(!subcommands.is_empty(), "no subcommands parsed from help");

    // All flags: top level plus one --help probe per subcommand.
    let mut all_flags = flags_in_help(&help);
    for sub in &subcommands {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
            .args([sub.as_str(), "--help"])
            .output()
            .unwrap_or_else(|e| panic!("--help for `{sub}`: {e}"));
        // `help` is a clap builtin without its own flag surface in scripts.
        if sub == "help" {
            continue;
        }
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        all_flags.extend(flags_in_help(&text));
    }
    all_flags.sort();
    all_flags.dedup();
    assert!(
        all_flags.len() > 20,
        "expected a rich flag surface, got {all_flags:?}"
    );

    for shell in ["bash", "zsh"] {
        let out = completions_cmd(shell);
        assert!(out.status.success(), "{shell} failed");
        let script = String::from_utf8(out.stdout).unwrap();
        for flag in &all_flags {
            assert!(
                script.contains(flag.as_str()),
                "{shell} completions miss {flag} (flags: {:?})",
                all_flags
            );
        }
    }
}

#[test]
fn unknown_shell_is_rejected() {
    let out = completions_cmd("not-a-shell");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("not-a-shell"), "{stderr}");
}

#[test]
fn install_writes_to_standard_home_locations() {
    // `--install` writes to $HOME-relative standard dirs; point HOME at a
    // temp dir so the test never touches the real home.
    let home = tempfile::tempdir().unwrap();
    for (shell, rel) in [
        (
            "bash",
            ".local/share/bash-completion/completions/mad-orchestra.bash",
        ),
        ("zsh", ".local/share/zsh/site-functions/_mad-orchestra"),
        ("fish", ".config/fish/completions/mad-orchestra.fish"),
    ] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
            .args(["completions", shell, "--install"])
            .env("HOME", home.path())
            .output()
            .expect("running mad-orchestra completions --install");
        assert!(
            out.status.success(),
            "{shell} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let path = home.path().join(rel);
        let script = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
        assert!(
            script.contains("mad-orchestra"),
            "{shell} script looks wrong"
        );
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(stdout.contains(&path.display().to_string()), "{stdout}");
    }
}

#[test]
fn install_rejects_powershell() {
    let home = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["completions", "powershell", "--install"])
        .env("HOME", home.path())
        .output()
        .expect("running mad-orchestra completions --install");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("bash, zsh, and fish"), "{stderr}");
    // Nothing was written.
    assert!(!home.path().join(".config").exists());
}
