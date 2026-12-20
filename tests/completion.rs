use std::process::{Command, Output};

fn render(shell: &str, outside: &std::path::Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ravel"))
        .arg("--at")
        .arg(outside.join("nonexistent"))
        .args(["completion", shell])
        .current_dir(outside)
        .output()
        .unwrap()
}

#[test]
fn completion_uses_the_compiled_cli_without_a_checkout() {
    let work = tempfile::tempdir().unwrap();
    for shell in ["bash", "elvish", "fish", "powershell", "zsh"] {
        let output = render(shell, work.path());
        assert!(output.status.success(), "{shell}: {output:?}");
        assert!(output.stderr.is_empty(), "{shell}: {output:?}");
        let script = String::from_utf8(output.stdout).unwrap();
        for name in ["ravel", "project", "snapshot", "materialize", "completion"] {
            assert!(script.contains(name), "{shell} omitted {name}");
        }
        if shell == "bash" {
            for (pattern, enabled) in [
                ("ravel,backend)", cfg!(feature = "backend")),
                ("ravel,signature)", cfg!(feature = "signing")),
                ("ravel__subcmd__remote,s3)", cfg!(feature = "s3")),
            ] {
                assert_eq!(script.contains(pattern), enabled, "{pattern}");
            }
        }
        assert!(!script.contains(work.path().to_str().unwrap()));
    }
    assert!(!render("unsupported", work.path()).status.success());
    assert!(std::fs::read_dir(work.path()).unwrap().next().is_none());
}

#[test]
fn completion_does_not_mix_json_with_executable_shell_text() {
    let output = Command::new(env!("CARGO_BIN_EXE_ravel"))
        .args(["--json", "completion", "bash"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let error: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["code"], "COMPLETION");
}

#[test]
fn bash_completion_matches_nested_product_commands() {
    let work = tempfile::tempdir().unwrap();
    let output = render("bash", work.path());
    assert!(output.status.success(), "{output:?}");
    let path = work.path().join("completion.bash");
    std::fs::write(&path, output.stdout).unwrap();
    // The engine never invokes a shell. This uses the runtime where available
    // to exercise the generated Bash completion rather than comparing blobs.
    if !cfg!(target_os = "linux") {
        return;
    }
    let probe = Command::new("bash")
        .args([
            "--noprofile",
            "--norc",
            "-c",
            r#"
                source "$1"
                COMP_WORDS=(ravel project workspace mat)
                COMP_CWORD=3
                _ravel ravel mat workspace
                [[ " ${COMPREPLY[*]} " == *" materialize "* ]] || exit 5
                [[ " ${COMPREPLY[*]} " == *" materialize-lfs "* ]] || exit 6
                COMP_WORDS=(ravel project workspace materialize --)
                COMP_CWORD=4
                _ravel ravel -- materialize
                [[ " ${COMPREPLY[*]} " == *" --into "* ]] || exit 7
                COMP_WORDS=(ravel project workspace materialize-lfs --)
                COMP_CWORD=4
                _ravel ravel -- materialize-lfs
                [[ " ${COMPREPLY[*]} " == *" --store "* ]] || exit 8
                [[ " ${COMPREPLY[*]} " == *" --byte-budget "* ]] || exit 9
            "#,
            "completion-test",
        ])
        .arg(path)
        .output()
        .unwrap();
    assert!(probe.status.success(), "{probe:?}");
}
