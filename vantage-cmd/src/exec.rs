//! Subprocess execution with a locked-down environment.
//!
//! Synchronous on purpose: callers run this inside
//! `tokio::task::spawn_blocking`, so the std blocking call never stalls
//! the async runtime. The child gets a *cleared* environment plus only
//! the declared vars (and optionally `PATH`/`HOME`).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::Arc;

use indexmap::IndexMap;
use vantage_core::{Result, error};

/// Runs the locked command. `program` and `env` come from the datasource,
/// never from the script; `env` is the declared environment only, so an
/// executor must not add the host's own variables to it.
pub trait CmdExecutor: Send + Sync {
    fn run(
        &self,
        program: &str,
        args: &[String],
        env: &[(String, String)],
        stdin: Option<&[u8]>,
    ) -> std::io::Result<Output>;
}

/// The default executor: a local child process with a cleared environment,
/// plus `PATH`/`HOME` when `pass_path`. A `base_dir` resolves a relative
/// program path and is the child's working directory.
#[derive(Clone, Debug, Default)]
pub struct LocalExecutor {
    pass_path: bool,
    base_dir: Option<Arc<Path>>,
}

impl LocalExecutor {
    pub fn new(pass_path: bool, base_dir: Option<Arc<Path>>) -> Self {
        Self {
            pass_path,
            base_dir,
        }
    }
}

impl CmdExecutor for LocalExecutor {
    fn run(
        &self,
        program: &str,
        args: &[String],
        env: &[(String, String)],
        stdin: Option<&[u8]>,
    ) -> std::io::Result<Output> {
        let base_dir = self.base_dir.as_deref();
        let mut cmd = std::process::Command::new(resolve_program(program, base_dir));
        cmd.args(args);
        cmd.env_clear();

        if let Some(dir) = base_dir {
            cmd.current_dir(dir);
        }

        if self.pass_path {
            if let Ok(path) = std::env::var("PATH") {
                cmd.env("PATH", path);
            }
            if let Ok(home) = std::env::var("HOME") {
                cmd.env("HOME", home);
            }
        }
        cmd.envs(env.iter().map(|(k, v)| (k, v)));

        let Some(input) = stdin else {
            return cmd.output();
        };
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn()?;
        let mut pipe = child.stdin.take().expect("stdin is piped");
        let input = input.to_vec();
        let writer = std::thread::spawn(move || pipe.write_all(&input));
        let output = child.wait_with_output()?;
        writer
            .join()
            .map_err(|_| std::io::Error::other("stdin writer panicked"))??;
        Ok(output)
    }
}

/// Captured result of a single command invocation.
#[derive(Clone, Debug)]
pub struct CmdOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

/// Resolve the program to execute. A `command` that contains a path
/// separator but isn't absolute (e.g. `./scripts/gh-stats.py`) is resolved
/// against `base_dir`; bare names (e.g. `gh`) are left untouched so the OS
/// can find them on `PATH`, and absolute paths pass through.
fn resolve_program(command: &str, base_dir: Option<&Path>) -> PathBuf {
    match base_dir {
        Some(dir) if command.contains('/') && !Path::new(command).is_absolute() => {
            dir.join(command)
        }
        _ => PathBuf::from(command),
    }
}

/// Run `command` with `args` and the declared `env` through `executor`.
/// Returns the captured output; a non-zero exit is *not* an error here —
/// the Rhai script decides what to do with `exit_code`.
pub(crate) fn run_command(
    executor: &dyn CmdExecutor,
    command: &str,
    args: &[String],
    env: &IndexMap<String, String>,
) -> Result<CmdOutput> {
    let env: Vec<(String, String)> = env.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let output = executor.run(command, args, &env, None).map_err(|e| {
        error!(
            "failed to execute command",
            command = command.to_string(),
            detail = e.to_string()
        )
    })?;

    Ok(CmdOutput {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        exit_code: output.status.code().unwrap_or(-1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_name_is_left_for_path_lookup() {
        // No base dir, and with one: a bare command name is never rewritten.
        assert_eq!(resolve_program("gh", None), PathBuf::from("gh"));
        assert_eq!(
            resolve_program("gh", Some(Path::new("/inv"))),
            PathBuf::from("gh")
        );
    }

    #[test]
    fn relative_path_resolves_against_base_dir() {
        assert_eq!(
            resolve_program("./scripts/gh-stats.py", Some(Path::new("/inv"))),
            PathBuf::from("/inv/./scripts/gh-stats.py")
        );
        assert_eq!(
            resolve_program("scripts/gh-stats.py", Some(Path::new("/inv"))),
            PathBuf::from("/inv/scripts/gh-stats.py")
        );
    }

    #[test]
    fn relative_path_without_base_dir_is_unchanged() {
        assert_eq!(
            resolve_program("./scripts/x.py", None),
            PathBuf::from("./scripts/x.py")
        );
    }

    #[test]
    fn absolute_path_passes_through() {
        assert_eq!(
            resolve_program("/usr/bin/gh", Some(Path::new("/inv"))),
            PathBuf::from("/usr/bin/gh")
        );
    }
}
