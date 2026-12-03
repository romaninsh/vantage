use vantage_rhai::{Block, Env, Host, Limits};

fn run(host: &Host, script: &str) -> Result<(), vantage_rhai::RhaiError> {
    host.compile(&Block::from(script))?.run(&Env::new())
}

#[test]
fn host_engine_has_no_int_sleep() {
    let host = Host::builder(Limits::background()).build();
    let err = run(&host, "sleep(1)").unwrap_err().to_string();
    assert!(err.contains("Function not found: sleep"), "{err}");
}

#[test]
fn host_engine_has_no_float_sleep() {
    let host = Host::builder(Limits::background()).build();
    let err = run(&host, "sleep(1.0)").unwrap_err().to_string();
    assert!(err.contains("Function not found: sleep"), "{err}");
}

#[test]
fn a_vocab_can_still_register_sleep() {
    let host = Host::builder(Limits::background())
        .vocab_fn(|e| {
            e.register_fn("sleep", |_: i64| ());
        })
        .build();
    run(&host, "sleep(1)").unwrap();
}
