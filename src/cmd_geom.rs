//! Geometry queries for remote commands: the body's size and volume, its faces and edges.

use crate::cmd::*;
use crate::model::*;
use serde_json::Value;

pub fn run(_part: &mut Part, cmd: &str, _args: &Value) -> Result<Outcome, String> {
    match cmd {
        "body" => Ok(read(|p| Ok(build_report(p)))),
        _ => Err(format!("'{}' is not available yet", cmd)),
    }
}
