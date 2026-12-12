use std::path::Path;
use std::time::Duration;

use super::{check_cancel_exec, ExecutionError, ShellExecOptions, ShellOutput, ShellOutputChunk};

#[cfg(test)]
mod tests;

const MAX_COMMAND_BYTES: usize = 1024;

fn word<'a>(input: &mut &'a str) -> Option<&'a str> {
    *input = input.trim_start_matches([' ', '\t']);
    let (value, rest) = if let Some(quote @ ('\'' | '"')) = input.chars().next() {
        let (value, rest) = input[1..].split_once(quote)?;
        if !rest.is_empty() && !rest.starts_with([' ', '\t']) {
            return None;
        }
        (value, rest)
    } else {
        let end = input.find([' ', '\t']).unwrap_or(input.len());
        if end == 0 {
            return None;
        }
        let (value, rest) = input.split_at(end);
        if !literal(value) {
            return None;
        }
        (value, rest)
    };
    *input = rest;
    Some(value)
}

fn literal(value: &str) -> bool {
    value.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b' ' | b'.' | b'/' | b'_' | b'-' | b':' | b',' | b'+' | b'=' | b'@'
            )
    })
}

// Recognize literal forms only; anything requiring Bash parsing falls through.
fn render(command: &str) -> Option<(&'static [&'static str], String)> {
    if command.len() > MAX_COMMAND_BYTES {
        return None;
    }
    let mut args = command.trim_matches([' ', '\t']);
    let name = word(&mut args)?;
    let mut stdout = String::new();
    match name {
        "echo" => {
            let mut first = true;
            while !args.is_empty() {
                let arg = word(&mut args)?;
                if !literal(arg) || arg.starts_with('-') {
                    return None;
                }
                if !first {
                    stdout.push(' ');
                }
                stdout.push_str(arg);
                first = false;
            }
            stdout.push('\n');
            Some((
                &[
                    "BASH_FUNC_echo%%",
                    "BASH_FUNC_echo()",
                    "__BASH_FUNC<echo>()",
                    "echo",
                ],
                stdout,
            ))
        }
        "printf" => {
            let format = word(&mut args)?;
            let (format, newline) = match format.strip_suffix("\\n") {
                Some(format) => (format, true),
                None => (format, false),
            };
            let text = if format == "%s" {
                let text = word(&mut args)?;
                if !literal(text) {
                    return None;
                }
                text
            } else if literal(format) && !format.starts_with('-') {
                format
            } else {
                return None;
            };
            if !args.is_empty() {
                return None;
            }
            stdout.push_str(text);
            if newline {
                stdout.push('\n');
            }
            Some((
                &[
                    "BASH_FUNC_printf%%",
                    "BASH_FUNC_printf()",
                    "__BASH_FUNC<printf>()",
                    "printf",
                ],
                stdout,
            ))
        }
        _ => None,
    }
}

pub(super) async fn execute(
    command: &str,
    cwd: &Path,
    timeout: Option<Duration>,
    options: &mut ShellExecOptions<'_>,
) -> Option<Result<ShellOutput, ExecutionError>> {
    if cwd.as_os_str().is_empty()
        || options.shell.is_some()
        || options.env.as_ref().is_some_and(|env| !env.is_empty())
    {
        return None;
    }
    let (function_exports, stdout) = render(command)?;
    if options.inherit_env
        && [
            "BASH_ENV",
            "ENV",
            "SHELLOPTS",
            "BASHOPTS",
            "POSIXLY_CORRECT",
            "BASH_XTRACEFD",
            "SSH_CLIENT",
            "SSH2_CLIENT",
            "LD_PRELOAD",
            "LD_AUDIT",
            "LD_DEBUG",
            "LD_TRACE_LOADED_OBJECTS",
            "DYLD_INSERT_LIBRARIES",
        ]
        .into_iter()
        .chain(function_exports.iter().copied())
        .any(|name| std::env::var_os(name).is_some())
    {
        return None;
    }
    let cancel = options.cancel;
    let cancelled = async {
        match cancel {
            Some(token) => token.cancelled().await,
            None => std::future::pending().await,
        }
    };
    tokio::pin!(cancelled);
    // A trailing `/.` requires search permission on the directory, like chdir.
    let metadata = tokio::fs::metadata(cwd.join("."));
    let checked = tokio::select! {
        biased;
        _ = &mut cancelled => return Some(Err(ExecutionError::aborted())),
        result = async {
            match timeout {
                Some(duration) => tokio::time::timeout(duration, metadata).await,
                None => Ok(metadata.await),
            }
        } => result,
    };
    match checked {
        Ok(Ok(_)) => {}
        Ok(Err(_)) => return None,
        Err(_) => {
            return Some(Err(ExecutionError::timeout(
                options.timeout.unwrap_or_default() as u64,
            )))
        }
    }
    let mut result = ShellOutput {
        stdout: String::new(),
        stderr: String::new(),
        exit_code: 0,
    };
    if !stdout.is_empty() {
        if let Some(callback) = &mut options.on_stdout {
            callback(&stdout);
        }
        if let Some(output) = &options.output {
            if options.capture_output {
                result.stdout = stdout.clone();
            }
            tokio::select! {
                biased;
                _ = &mut cancelled => return Some(Err(ExecutionError::aborted())),
                _ = output.send(ShellOutputChunk::Stdout(stdout)) => {},
            }
        } else if options.capture_output {
            result.stdout = stdout;
        }
    }
    Some(check_cancel_exec(cancel).map(|()| result))
}
