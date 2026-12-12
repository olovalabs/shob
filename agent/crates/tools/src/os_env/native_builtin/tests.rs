use super::*;
use crate::{ExecutionErrorCode, OsExecutionEnv, Shell};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn accepted_literals_match_bash() {
    let dir = tempfile::tempdir().unwrap();
    let bash = OsExecutionEnv::with_cwd(dir.path().to_owned()).with_shell_path("/bin/bash".into());
    if !Path::new("/bin/bash").is_file() {
        return;
    }
    for command in [
        " echo\t ",
        "echo one 'two words' '' three",
        "echo \"two words\"",
        "printf \"%s\\n\" \"ready now\"",
        "printf ready",
        "printf ''",
        "printf 'ready\\n'",
        "printf '%s\\n' 'ready now'",
        "printf '%s' ''",
    ] {
        let mut options = ShellExecOptions {
            inherit_env: false,
            ..Default::default()
        };
        let native = execute(command, dir.path(), None, &mut options)
            .await
            .expect(command)
            .unwrap();
        let spawned = bash.exec(command, options).await.unwrap();
        assert_eq!(
            (native.stdout, native.stderr, native.exit_code),
            (spawned.stdout, spawned.stderr, spawned.exit_code),
            "{command}"
        );
    }
}

#[test]
fn uncertain_syntax_is_not_intercepted() {
    for command in [
        "echo $(pwd)",
        "echo '*.rs'",
        "echo *.rs",
        "echo a > file",
        "echo -n one",
        "echo '\\n'",
        "echo a; false",
        "echo one\necho two",
        "echo a # comment",
        "echo 'hi'there",
        "echo $HOME",
        "echo \"$HOME\"",
        "echo \"`pwd`\"",
        "printf '%d' 4",
        "printf '%s' a b",
        "printf -v x a",
        "X=a echo one",
        "pwd",
        "echo 'oops",
        "echo x\0y",
    ] {
        assert!(render(command).is_none(), "{command}");
    }
    assert!(render(&format!("echo {}", "a".repeat(MAX_COMMAND_BYTES))).is_none());
}

#[tokio::test]
async fn routes_stdout_and_observes_cancellation() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let mut observed = String::new();
    let mut options = ShellExecOptions {
        inherit_env: false,
        output: Some(tx),
        capture_output: false,
        on_stdout: Some(Box::new(|text| observed.push_str(text))),
        ..Default::default()
    };
    let result = execute("echo ready", dir.path(), None, &mut options)
        .await
        .unwrap()
        .unwrap();
    drop(options);
    assert!(result.stdout.is_empty());
    assert_eq!(observed, "ready\n");
    assert!(matches!(rx.try_recv().unwrap(), ShellOutputChunk::Stdout(text) if text == "ready\n"));

    let token = CancellationToken::new();
    let sent = token.clone();
    let mut options = ShellExecOptions {
        inherit_env: false,
        cancel: Some(&token),
        on_stdout: Some(Box::new(move |_| sent.cancel())),
        ..Default::default()
    };
    let result = execute("echo ready", dir.path(), None, &mut options)
        .await
        .unwrap();
    assert_eq!(result.unwrap_err().code, ExecutionErrorCode::Aborted);
}

#[tokio::test]
async fn retains_cwd_errors_and_startup_hooks() {
    let dir = tempfile::tempdir().unwrap();
    if !Path::new("/bin/bash").is_file() {
        return;
    }
    let mut env = OsExecutionEnv::with_cwd(dir.path().to_owned());
    env.native_builtins = true;
    let error = env
        .exec(
            "echo ready",
            ShellExecOptions {
                cwd: Some(dir.path().join("missing")),
                inherit_env: false,
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(error.code, ExecutionErrorCode::SpawnError);

    let init = dir.path().join("init.bash");
    tokio::fs::write(&init, "echo() { printf custom; }\n")
        .await
        .unwrap();
    let output = env
        .exec(
            "echo ready",
            ShellExecOptions {
                env: Some([("BASH_ENV".into(), init.to_str().unwrap().into())].into()),
                inherit_env: false,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(output.stdout, "custom");
}
