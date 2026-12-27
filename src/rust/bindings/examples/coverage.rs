use anyhow::{Context, Result, ensure};
use pyv8c_idl::IdlPackage;
use pyv8c_web::runtime::environment::Environment;
use std::{env, fs, io};

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1).peekable();
    let path = args
        .next()
        .context("coverage <runtime.zip> [environment.json] [--find [Realm:]Interface.member]")?;
    let package = IdlPackage::load(path)?;
    if args.peek().is_some_and(|arg| arg != "--find") {
        let env = args.next().unwrap();
        let _: Environment = serde_json::from_slice(&fs::read(env)?)?;
    }
    let result = if let Some(flag) = args.next() {
        ensure!(flag == "--find", "expected --find");
        let query = args.next().context("missing member")?;
        pyv8c_bindings::find(&package, query.to_str().context("invalid member name")?)?
    } else {
        pyv8c_bindings::coverage(&package)?
    };
    ensure!(args.next().is_none(), "unexpected arguments");
    serde_json::to_writer(io::stdout().lock(), &result)?;
    Ok(())
}
