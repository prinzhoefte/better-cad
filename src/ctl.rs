//! `bettercad ctl`: send one command to the running BetterCAD and print the answer.

use crate::cmd::{spec, COMMANDS};
use serde_json::{json, Value};
use std::path::PathBuf;

const USAGE: &str = "usage: bettercad ctl [--instance PID] [--out FILE.png] <command> [json-args]
  e.g. bettercad ctl edit_feature '{\"id\":4,\"set\":{\"length\":25}}'
       bettercad ctl --out view.png screenshot '{\"view\":\"iso\"}'
       bettercad ctl instances
With several windows open, --instance PID (or $BETTERCAD_INSTANCE) picks one; the default is
the most recently started.
Exit codes: 0 done, 1 the command failed, 2 BetterCAD is not running.";

pub struct CtlArgs {
    pub instance: Option<u32>,
    pub out: Option<PathBuf>,
    pub cmd: String,
    pub args: Value,
}

pub fn parse(args: &[String]) -> Result<CtlArgs, String> {
    let (mut instance, mut out, mut rest) = (None, None, vec![]);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--instance" => instance = Some(it.next().and_then(|v| v.parse().ok()).ok_or("--instance needs a process id")?),
            "--out" => out = Some(PathBuf::from(it.next().ok_or("--out needs a file name")?)),
            _ => rest.push(a.clone()),
        }
    }
    let mut rest = rest.into_iter();
    let cmd = rest.next().ok_or("which command? (bettercad ctl --help lists them)")?;
    let args = match rest.next() {
        None => json!({}),
        Some(t) => {
            let v: Value = serde_json::from_str(&t).map_err(|e| format!("the arguments are not valid JSON ({})", e))?;
            if !v.is_object() {
                return Err("the arguments must be a JSON object, e.g. '{\"id\": 3}'".into());
            }
            v
        }
    };
    if let Some(extra) = rest.next() {
        return Err(format!("unexpected '{}': put all arguments in one JSON object", extra));
    }
    Ok(CtlArgs { instance, out, cmd, args })
}

fn help() -> String {
    let w = COMMANDS.iter().map(|c| c.name.len()).max().unwrap_or(0);
    let mut s = String::from("Commands (BetterCAD must be open):\n");
    for c in COMMANDS {
        s += &format!("  {:w$}  {}\n", c.name, c.help, w = w);
    }
    s += &format!("  {:w$}  {}\n", crate::mcp::INSTANCES, crate::remote::INSTANCES_HELP, w = w);
    s + "\n" + USAGE
}

pub fn main(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("{}", help());
        return 0;
    }
    let a = match parse(args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("bettercad ctl: {}\n{}", e, USAGE);
            return 1;
        }
    };
    if a.cmd != crate::mcp::INSTANCES && spec(&a.cmd).is_none() {
        let mut names: Vec<&str> = COMMANDS.iter().map(|c| c.name).collect();
        names.push(crate::mcp::INSTANCES);
        eprintln!("bettercad ctl: unknown command '{}'. Commands: {}", a.cmd, names.join(", "));
        return 1;
    }
    run(a)
}

#[cfg(unix)]
fn run(a: CtlArgs) -> i32 {
    use crate::remote::{base64_decode, call, find_instance, instances};
    if a.cmd == crate::mcp::INSTANCES {
        println!("{}", serde_json::to_string_pretty(&json!({ "instances": instances() })).unwrap_or_default());
        return 0;
    }
    let path = match find_instance(a.instance) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("bettercad ctl: {}", e);
            return 2;
        }
    };
    let r = match call(&path, &a.cmd, a.args) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("bettercad ctl: {}", e);
            return 2;
        }
    };
    if !r.ok {
        eprintln!("bettercad ctl: {}", r.error.unwrap_or_else(|| "failed".into()));
        return 1;
    }
    let mut result = r.result.unwrap_or(Value::Null);
    if let (Some(out), Some(b64)) = (&a.out, result["png_base64"].as_str()) {
        let saved = base64_decode(b64).and_then(|png| std::fs::write(out, png).map_err(|e| e.to_string()));
        if let Err(e) = saved {
            eprintln!("bettercad ctl: could not save {} ({})", out.display(), e);
            return 1;
        }
        result = json!({"saved": out, "width": result["width"], "height": result["height"], "view": result["view"]});
    }
    println!("{}", serde_json::to_string_pretty(&result).unwrap_or_default());
    0
}

#[cfg(not(unix))]
fn run(_a: CtlArgs) -> i32 {
    eprintln!("bettercad ctl: not supported on this platform");
    2
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parse_full() {
        let a = parse(&s(&["--instance", "12", "--out", "a.png", "screenshot", "{\"view\":\"iso\"}"])).unwrap();
        assert_eq!(a.instance, Some(12));
        assert_eq!(a.out, Some(std::path::PathBuf::from("a.png")));
        assert_eq!(a.cmd, "screenshot");
        assert_eq!(a.args["view"], "iso");
    }

    #[test]
    fn parse_defaults_args() {
        let a = parse(&s(&["tree"])).unwrap();
        assert_eq!(a.args, serde_json::json!({}));
        assert_eq!(a.instance, None);
    }

    #[test]
    fn parse_rejects_bad_input() {
        assert!(parse(&s(&["tree", "[1]"])).is_err());
        assert!(parse(&s(&["tree", "{"])).is_err());
        assert!(parse(&s(&[])).is_err());
        assert!(parse(&s(&["--instance", "x", "tree"])).is_err());
    }

    #[test]
    fn exit_codes() {
        assert_eq!(main(&s(&["bogus"])), 1);
        assert_eq!(main(&s(&["tree", "nope"])), 1);
        assert_eq!(main(&s(&["--help"])), 0);
        // no instance: point the socket directory at an empty folder
        let d = std::env::temp_dir().join(format!("bc-ctl-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::env::set_var("XDG_RUNTIME_DIR", &d);
        std::env::remove_var("BETTERCAD_INSTANCE");
        assert_eq!(main(&s(&["tree"])), 2);
    }
}
