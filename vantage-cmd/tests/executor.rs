//! The executor seam: a host can run the locked command somewhere else (a
//! container) by installing its own [`CmdExecutor`]. The script still only
//! supplies argv.

use std::os::unix::process::ExitStatusExt;
use std::process::{ExitStatus, Output};
use std::sync::{Arc, Mutex};

use ciborium::Value as CborValue;
use vantage_cmd::{Cmd, CmdExecutor, CmdSpec};
use vantage_dataset::prelude::ReadableValueSet;
use vantage_table::table::Table;
use vantage_types::EmptyEntity;

type Call = (String, Vec<String>, Vec<(String, String)>);

#[derive(Default)]
struct Recording {
    calls: Mutex<Vec<Call>>,
}

impl CmdExecutor for Recording {
    fn run(
        &self,
        program: &str,
        args: &[String],
        env: &[(String, String)],
        stdin: Option<&[u8]>,
    ) -> std::io::Result<Output> {
        assert!(stdin.is_none());
        self.calls
            .lock()
            .unwrap()
            .push((program.to_string(), args.to_vec(), env.to_vec()));
        Ok(Output {
            status: ExitStatus::from_raw(3 << 8),
            stdout: b"out".to_vec(),
            stderr: b"boom".to_vec(),
        })
    }
}

#[tokio::test]
async fn a_custom_executor_receives_the_locked_command_and_declared_env_only() {
    let script = r#"
        let out = run(["-resize", "50%", "a b \"c\".png"]);
        [#{ name: "r", code: out.exit_code, err: out.stderr, out: out.stdout }]
    "#;
    let recording = Arc::new(Recording::default());
    let cmd = Cmd::new("magick")
        .with_env("MAGICK_HOME", "/opt/magick")
        .with_pass_path(true)
        .with_table("items", CmdSpec::new(script).with_env("LANG", "C"))
        .with_executor(recording.clone());
    let table = Table::<Cmd, EmptyEntity>::new("items", cmd).with_id_column("name");

    let rows = table.list_values().await.unwrap();

    let calls = recording.calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        [(
            "magick".to_string(),
            ["-resize", "50%", "a b \"c\".png"]
                .map(String::from)
                .to_vec(),
            [("MAGICK_HOME", "/opt/magick"), ("LANG", "C")]
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .to_vec(),
        )]
    );
    assert_eq!(rows["r"]["code"], CborValue::from(3_i64));
    assert_eq!(rows["r"]["err"], CborValue::from("boom"));
    assert_eq!(rows["r"]["out"], CborValue::from("out"));
}
