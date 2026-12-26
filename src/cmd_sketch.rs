//! Sketch commands for remote control: new sketches, the sketch view and batched sketch edits.

use crate::cmd::*;
use crate::model::*;
use serde_json::{json, Value};

pub fn run(_part: &mut Part, cmd: &str, _args: &Value) -> Result<Outcome, String> {
    Err(format!("'{}' is not available yet", cmd))
}

pub fn sketch_view(_s: &Sketch) -> Value {
    json!({})
}
