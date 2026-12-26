//! `bettercad mcp`: an MCP server over stdio (JSON-RPC 2.0, one message per line) that turns
//! tool calls into commands for the running BetterCAD. The tools are the command table.

use crate::cmd::COMMANDS;
use serde_json::{json, Value};
use std::io::{BufRead, Write};

const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

pub fn main() -> i32 {
    let stdin = std::io::stdin();
    let mut out = std::io::stdout();
    let mut call = forward;
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if let Some(reply) = handle_line(&line, &mut call) {
            if writeln!(out, "{}", reply).and_then(|_| out.flush()).is_err() {
                break;
            }
        }
    }
    0
}

/// The tool every other tool's `instance` refers to.
pub const INSTANCES: &str = "instances";

/// Takes `instance` out of a tool's arguments: which window to talk to, if the caller said.
/// It is an MCP-level argument, so the app never sees it.
pub fn take_instance(args: &mut Value) -> Result<Option<u32>, String> {
    match args.as_object_mut().and_then(|o| o.remove("instance")) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_u64().filter(|n| *n <= u32::MAX as u64) {
            Some(n) => Ok(Some(n as u32)),
            None => Err("'instance' must be a process id, e.g. 7008 (the instances tool lists them)".into()),
        },
    }
}

/// A tool call sent on to the running app (found again on every call, so a restarted app
/// is picked up).
#[cfg(unix)]
fn forward(name: &str, mut args: Value) -> Result<Value, String> {
    if name == INSTANCES {
        return Ok(json!({ "instances": crate::remote::instances() }));
    }
    let pick = take_instance(&mut args)?;
    let path = crate::remote::find_instance(pick)?;
    let r = crate::remote::call(&path, name, args)?;
    if r.ok {
        Ok(r.result.unwrap_or(Value::Null))
    } else {
        Err(r.error.unwrap_or_else(|| "failed".into()))
    }
}

#[cfg(not(unix))]
fn forward(_name: &str, _args: Value) -> Result<Value, String> {
    Err("not supported on this platform".into())
}

/// A command's argument schema with the optional `instance` added.
fn with_instance(schema: &str) -> Value {
    let mut v = serde_json::from_str::<Value>(schema).unwrap_or_else(|_| json!({"type": "object", "properties": {}}));
    if !v["properties"].is_object() {
        v["properties"] = json!({});
    }
    v["properties"]["instance"] = json!({
        "type": "integer",
        "description": "process id of the BetterCAD window to use (see instances); default is the most recently started"
    });
    v
}

/// One line in, at most one line out.
pub fn handle_line(line: &str, call: &mut dyn FnMut(&str, Value) -> Result<Value, String>) -> Option<String> {
    if line.trim().is_empty() {
        return None;
    }
    let reply = match serde_json::from_str::<Value>(line) {
        Ok(msg) => handle(&msg, call)?,
        Err(e) => json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("parse error: {}", e)}}),
    };
    Some(reply.to_string())
}

/// Answers one JSON-RPC message; notifications (no id) get no answer.
pub fn handle(msg: &Value, call: &mut dyn FnMut(&str, Value) -> Result<Value, String>) -> Option<Value> {
    let id = msg.get("id")?.clone();
    let ok = |result: Value| Some(json!({"jsonrpc": "2.0", "id": id, "result": result}));
    let params = &msg["params"];
    match msg["method"].as_str().unwrap_or("") {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or("");
            let version = VERSIONS.iter().find(|v| **v == asked).unwrap_or(&VERSIONS[0]);
            ok(json!({
                "protocolVersion": version,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "bettercad", "version": env!("CARGO_PKG_VERSION")},
                "instructions": "Tools to read and change the part open in BetterCAD while the user works on it. Start with status and tree; every change returns the rebuild result; use screenshot to look. If more than one BetterCAD window may be open, call instances first and pass the pid you want as `instance`; without it every tool goes to the most recently started window.",
            }))
        }
        "ping" => ok(json!({})),
        "tools/list" => {
            let mut tools: Vec<Value> = COMMANDS.iter().map(|c| json!({"name": c.name, "description": c.help, "inputSchema": with_instance(c.schema)})).collect();
            tools.push(json!({"name": INSTANCES, "description": crate::remote::INSTANCES_HELP, "inputSchema": {"type": "object", "properties": {}}}));
            ok(json!({ "tools": tools }))
        }
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or("");
            let args = match &params["arguments"] {
                Value::Null => json!({}),
                a => a.clone(),
            };
            let result = if name != INSTANCES && crate::cmd::spec(name).is_none() {
                Err(format!("unknown tool '{}'", name))
            } else {
                call(name, args)
            };
            ok(match result {
                Ok(v) if v["png_base64"].is_string() => json!({"content": [
                    {"type": "image", "data": v["png_base64"], "mimeType": "image/png"},
                    {"type": "text", "text": format!("{}×{} screenshot ({})", v["width"], v["height"], v["view"].as_str().unwrap_or("current"))}
                ]}),
                Ok(v) => json!({"content": [{"type": "text", "text": serde_json::to_string_pretty(&v).unwrap_or_default()}]}),
                Err(e) => json!({"content": [{"type": "text", "text": e}], "isError": true}),
            })
        }
        m => Some(json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": format!("method not found: {}", m)}})),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn never(_: &str, _: Value) -> Result<Value, String> {
        panic!("not called")
    }

    #[test]
    fn every_tool_takes_an_instance_and_instances_is_listed() {
        let r = handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}), &mut never).unwrap();
        let tools = r["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), COMMANDS.len() + 1);
        for t in tools {
            let instance = &t["inputSchema"]["properties"]["instance"];
            if t["name"] == INSTANCES {
                assert!(instance.is_null(), "the instances tool itself takes no instance");
            } else {
                assert_eq!(instance["type"], "integer", "{} has no instance argument", t["name"]);
            }
        }
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(names.contains(&INSTANCES), "{:?}", names);
        // the schema of a command that takes arguments keeps them
        let pad = tools.iter().find(|t| t["name"] == "add_feature").unwrap();
        assert!(pad["inputSchema"]["properties"]["kind"].is_object());
        assert_eq!(pad["inputSchema"]["required"][0], "kind");
    }

    #[test]
    fn instances_is_callable_as_a_tool() {
        let mut call = |name: &str, _: Value| {
            assert_eq!(name, INSTANCES);
            Ok(json!({"instances": [{"pid": 7, "default": true}]}))
        };
        let r = handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "instances"}}), &mut call).unwrap();
        assert!(r["result"]["isError"].is_null(), "{}", r);
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("\"pid\": 7"), "{}", r);
    }

    #[test]
    fn take_instance_reads_a_pid_and_removes_it() {
        let mut args = json!({"id": 4, "instance": 7008});
        assert_eq!(take_instance(&mut args).unwrap(), Some(7008));
        assert_eq!(args, json!({"id": 4}), "the app must not see 'instance'");

        let mut args = json!({"id": 4});
        assert_eq!(take_instance(&mut args).unwrap(), None);
        assert_eq!(take_instance(&mut json!({"instance": null})).unwrap(), None);
        assert_eq!(take_instance(&mut json!({})).unwrap(), None);

        for bad in [json!({"instance": "7008"}), json!({"instance": -1}), json!({"instance": 1.5}), json!({"instance": 99999999999i64})] {
            let e = take_instance(&mut bad.clone()).unwrap_err();
            assert!(e.contains("process id"), "{} -> {}", bad, e);
        }
    }

    #[test]
    fn initialize_echoes_known_version() {
        let r = handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}}), &mut never).unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(r["result"]["serverInfo"]["name"], "bettercad");
        assert!(r["result"]["capabilities"]["tools"].is_object());
        assert_eq!(r["id"], 1);
        let r = handle(&json!({"jsonrpc": "2.0", "id": 2, "method": "initialize", "params": {"protocolVersion": "1999-01-01"}}), &mut never).unwrap();
        assert_eq!(r["result"]["protocolVersion"], "2025-06-18");
    }

    #[test]
    fn notification_has_no_reply() {
        assert!(handle(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}), &mut never).is_none());
    }

    #[test]
    fn ping_and_tools_list_matches_table() {
        let r = handle(&json!({"jsonrpc": "2.0", "id": "a", "method": "ping"}), &mut never).unwrap();
        assert_eq!(r["result"], json!({}));
        assert_eq!(r["id"], "a");
        let r = handle(&json!({"jsonrpc": "2.0", "id": 3, "method": "tools/list"}), &mut never).unwrap();
        let tools = r["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), crate::cmd::COMMANDS.len() + 1, "every command, plus instances");
        assert!(tools.iter().all(|t| t["inputSchema"]["type"] == "object" && t["description"].is_string()));
    }

    #[test]
    fn call_text_and_image() {
        let mut fake = |name: &str, args: Value| -> Result<Value, String> {
            assert_eq!(args, json!({}));
            Ok(if name == "screenshot" { json!({"png_base64": "AAAA", "width": 64, "height": 64, "view": "iso"}) } else { json!({"a": 1}) })
        };
        let r = handle(&json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "tree"}}), &mut fake).unwrap();
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("\"a\""));
        assert!(r["result"]["isError"] != true);
        let r = handle(&json!({"jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": {"name": "screenshot", "arguments": {}}}), &mut fake).unwrap();
        assert_eq!(r["result"]["content"][0]["type"], "image");
        assert_eq!(r["result"]["content"][0]["data"], "AAAA");
        assert_eq!(r["result"]["content"][0]["mimeType"], "image/png");
    }

    #[test]
    fn call_error_is_tool_error() {
        let mut fake = |_: &str, _: Value| -> Result<Value, String> { Err("BetterCAD is not running: open it first".into()) };
        let r = handle(&json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "tree", "arguments": {}}}), &mut fake).unwrap();
        assert_eq!(r["result"]["isError"], true);
        assert_eq!(r["result"]["content"][0]["text"], "BetterCAD is not running: open it first");
        let r = handle(&json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": "nope"}}), &mut never).unwrap();
        assert_eq!(r["result"]["isError"], true);
    }

    #[test]
    fn unknown_method_and_bad_json() {
        let r = handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "foo"}), &mut never).unwrap();
        assert_eq!(r["error"]["code"], -32601);
        let line = handle_line("{", &mut never).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["error"]["code"], -32700);
        assert!(v["id"].is_null());
        assert!(handle_line("   ", &mut never).is_none());
    }
}
