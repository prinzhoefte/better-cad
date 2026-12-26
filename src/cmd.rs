//! Commands an agent (e.g. Claude) sends to the running app to read and change the part being
//! edited. One table describes them all; the socket, `bettercad ctl` and `bettercad mcp` all
//! use it.


use crate::model::*;
use serde_json::{json, Value};

/// One command: its name, what it does, whether it changes the document, whether the app
/// (not the part) runs it, and a JSON Schema of its arguments.
pub struct CmdSpec {
    pub name: &'static str,
    pub help: &'static str,
    pub writes: bool,
    pub app_level: bool,
    pub schema: &'static str,
}

macro_rules! cmd {
    ($name:expr, $help:expr, $writes:expr, $app:expr, $schema:expr) => {
        CmdSpec { name: $name, help: $help, writes: $writes, app_level: $app, schema: $schema }
    };
}

pub static COMMANDS: &[CmdSpec] = &[
    cmd!("status", "What is open, what the user is editing and has selected, undo steps.", false, true, r#"{"type":"object","properties":{}}"#),
    cmd!("tree", "The features of the part in order: id, name, type, suppressed, hidden, rebuild error, the features it is built from.", false, false, r#"{"type":"object","properties":{}}"#),
    cmd!(
        "get_feature",
        "One feature's full settings (the .bcpart JSON form). For a sketch also its frame, elements with key points and handles, constraints and whether it is fully constrained.",
        false,
        false,
        r#"{"type":"object","properties":{"id":{"type":"integer","description":"feature id (from tree)"}},"required":["id"]}"#
    ),
    cmd!(
        "body",
        "Bounding box, volume and triangle count of the finished body, or of the body just before feature `before`; plus the rebuild errors.",
        false,
        false,
        r#"{"type":"object","properties":{"before":{"type":"integer","description":"feature id: measure the body just before it"}}}"#
    ),
    cmd!(
        "faces",
        "Flat faces (ref {p,n} and area) and round faces (axis and radius) of the body. A flat face's ref can be passed to Draft/Shell/Thickness, RefPlane or new_sketch.",
        false,
        false,
        r#"{"type":"object","properties":{"before":{"type":"integer","description":"feature id: faces of the body just before it"},"normal":{"type":"array","items":{"type":"number"},"description":"only flat faces facing this way [x,y,z]"},"limit":{"type":"integer","description":"at most this many (default 200)"}}}"#
    ),
    cmd!(
        "edges",
        "Sharp edges of the body, each with a ready EdgeRef for Fillet / Chamfer. Use before=<fillet id> for the edges a fillet works on.",
        false,
        false,
        r#"{"type":"object","properties":{"before":{"type":"integer","description":"feature id: edges of the body just before it"},"parallel":{"description":"\"x\", \"y\", \"z\" or a direction [x,y,z]"},"convex":{"type":"boolean","description":"only outside (true) or inside (false) edges"},"in_box":{"type":"object","description":"{min:[x,y,z], max:[x,y,z]}: both ends inside"},"near":{"type":"array","items":{"type":"number"},"description":"only the one edge nearest to this point"},"on_face":{"type":"object","description":"{p,n} of a flat face (from faces or the selection): its edges"},"limit":{"type":"integer","description":"at most this many (default 200)"}}}"#
    ),
    cmd!(
        "add_feature",
        "Add any feature except a sketch. kind is the FeatureKind JSON, e.g. {\"type\":\"Pad\",\"sketch\":1,\"length\":20,\"symmetric\":false,\"reverse\":false}. Returns its id and the rebuild result.",
        true,
        false,
        r#"{"type":"object","properties":{"kind":{"type":"object","description":"FeatureKind JSON with a \"type\" tag"}},"required":["kind"]}"#
    ),
    cmd!(
        "edit_feature",
        "Change some settings of a feature, e.g. {\"id\":4,\"set\":{\"length\":25}}. Unknown fields are refused. Sketches use sketch_edit.",
        true,
        false,
        r#"{"type":"object","properties":{"id":{"type":"integer"},"set":{"type":"object","description":"fields of the feature's kind to change"}},"required":["id","set"]}"#
    ),
    cmd!("delete_feature", "Delete a feature and every feature built from it.", true, false, r#"{"type":"object","properties":{"id":{"type":"integer"}},"required":["id"]}"#),
    cmd!("rename", "Rename a feature.", true, false, r#"{"type":"object","properties":{"id":{"type":"integer"},"name":{"type":"string"}},"required":["id","name"]}"#),
    cmd!("suppress", "Suppress (on=true) or unsuppress a feature.", true, false, r#"{"type":"object","properties":{"id":{"type":"integer"},"on":{"type":"boolean"}},"required":["id","on"]}"#),
    cmd!("hide", "Hide (on=true) or show a feature.", true, false, r#"{"type":"object","properties":{"id":{"type":"integer"},"on":{"type":"boolean"}},"required":["id","on"]}"#),
    cmd!(
        "new_sketch",
        "Start an empty sketch on \"xy\", \"yz\", \"zx\", {\"plane\": <Plane feature id>} or {\"face\": {p,n}}. Returns its id.",
        true,
        false,
        r#"{"type":"object","properties":{"on":{"description":"\"xy\" | \"yz\" | \"zx\" | {\"plane\": id} | {\"face\": {\"p\":[x,y,z],\"n\":[x,y,z]}}"}},"required":["on"]}"#
    ),
    cmd!(
        "sketch_edit",
        "Apply a batch of sketch operations (add shapes, constrain, set_dim, remove, move_handle), all or nothing, then solve. Returns the new element indices and the updated sketch.",
        true,
        false,
        r#"{"type":"object","properties":{"id":{"type":"integer","description":"sketch feature id"},"ops":{"type":"array","items":{"type":"object"},"description":"[{\"op\":\"add\",\"shape\":\"rect\",\"x1\":0,\"y1\":0,\"x2\":40,\"y2\":30}, {\"op\":\"constrain\",\"kind\":\"Length\",\"refs\":[{\"Elem\":0}],\"value\":40}, ...]"}},"required":["id","ops"]}"#
    ),
    cmd!("undo", "Undo the last step (the user's or Claude's), like Ctrl+Z.", true, true, r#"{"type":"object","properties":{}}"#),
    cmd!("redo", "Redo, like Ctrl+Y.", true, true, r#"{"type":"object","properties":{}}"#),
    cmd!(
        "screenshot",
        "A PNG of the 3D view: the user's current view or a standard one. The user's camera does not move.",
        false,
        true,
        r#"{"type":"object","properties":{"view":{"type":"string","enum":["current","iso","front","back","top","bottom","left","right"]},"width":{"type":"integer","description":"64..4096, default 1024"},"height":{"type":"integer","description":"64..4096, default 768"},"edges":{"type":"boolean"},"realistic":{"type":"boolean"}}}"#
    ),
];

pub fn spec(name: &str) -> Option<&'static CmdSpec> {
    COMMANDS.iter().find(|c| c.name == name)
}

/// Reads the results once the part has been rebuilt.
pub type Finish = Box<dyn FnOnce(&mut Part) -> Result<Value, String>>;

pub struct Outcome {
    /// what a write did, e.g. "added Pad.2" (None for reads)
    pub summary: Option<String>,
    pub finish: Finish,
}

/// Runs a part command: the change happens now, the reply is read by `finish` once the part
/// has rebuilt.
pub fn run(part: &mut Part, cmd: &str, args: &Value) -> Result<Outcome, String> {
    let sp = spec(cmd).ok_or_else(|| format!("unknown command '{}'", cmd))?;
    if sp.app_level {
        return Err(format!("'{}' is run by the app, not on a part", cmd));
    }
    let empty = json!({});
    let args = if args.is_null() { &empty } else { args };
    if !args.is_object() {
        return Err("the arguments must be a JSON object".into());
    }
    match cmd {
        "tree" => Ok(read(|p| Ok(tree(p)))),
        "get_feature" => {
            let id = feature_id(part, args)?;
            Ok(read(move |p| get_feature(p, id)))
        }
        "body" | "faces" | "edges" => crate::cmd_geom::run(part, cmd, args),
        "add_feature" => add_feature(part, args),
        "edit_feature" => edit_feature(part, args),
        "delete_feature" => {
            let id = feature_id(part, args)?;
            let names = part.delete_feature(id);
            Ok(wrote(format!("deleted {}", names.join(", ")), json!({ "deleted": names })))
        }
        "rename" => {
            let id = feature_id(part, args)?;
            let name = args["name"].as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or("'name' must be a non-empty string")?.to_string();
            let f = part.feature_mut(id).unwrap();
            let old = std::mem::replace(&mut f.name, name.clone());
            Ok(wrote(format!("renamed {} to {}", old, name), json!({})))
        }
        "suppress" | "hide" => {
            let id = feature_id(part, args)?;
            let on = args["on"].as_bool().ok_or("'on' must be true or false")?;
            let f = part.feature_mut(id).unwrap();
            let name = f.name.clone();
            let what = if cmd == "suppress" {
                f.suppressed = on;
                part.touch_id(id);
                if on { "suppressed" } else { "unsuppressed" }
            } else {
                f.hidden = on;
                if on { "hid" } else { "showed" }
            };
            Ok(wrote(format!("{} {}", what, name), json!({})))
        }
        "new_sketch" | "sketch_edit" => crate::cmd_sketch::run(part, cmd, args),
        _ => Err(format!("'{}' is not available", cmd)),
    }
}

/// `run`, then wait for the rebuild, then read the result (for tests and tools without a window).
pub fn run_sync(part: &mut Part, cmd: &str, args: &Value) -> Result<Value, String> {
    let o = run(part, cmd, args)?;
    part.ensure_built();
    (o.finish)(part)
}

pub(crate) fn read(f: impl FnOnce(&mut Part) -> Result<Value, String> + 'static) -> Outcome {
    Outcome { summary: None, finish: Box::new(f) }
}

/// A write's outcome: `extra` plus the rebuild report under "build".
pub(crate) fn wrote(summary: String, extra: Value) -> Outcome {
    Outcome {
        summary: Some(summary),
        finish: Box::new(move |p| {
            let mut v = extra;
            v["build"] = build_report(p);
            Ok(v)
        }),
    }
}

/// The `id` argument, checked to name a feature of the part.
pub(crate) fn feature_id(part: &Part, args: &Value) -> Result<u32, String> {
    let id = args["id"].as_u64().ok_or("'id' must be a feature id (a whole number, see tree)")? as u32;
    part.feature(id).map(|_| id).ok_or_else(|| format!("there is no feature with id {}", id))
}

pub(crate) fn v3(v: glam::DVec3) -> Value {
    json!([v.x, v.y, v.z])
}

/// Rebuild errors plus size and volume of a mesh.
pub fn mesh_report(part: &Part, m: &crate::geom::Mesh) -> Value {
    let errors: Vec<Value> = part
        .features
        .iter()
        .filter_map(|f| part.cache.errors.get(&f.id).map(|e| json!({"id": f.id, "name": f.name, "error": e})))
        .collect();
    let bbox = if m.bbox.valid() { json!({"min": v3(m.bbox.min), "max": v3(m.bbox.max)}) } else { Value::Null };
    json!({"errors": errors, "bbox": bbox, "volume": m.volume(), "triangles": m.tris.len()})
}

/// Rebuild errors, bounding box, volume and triangle count of the finished part.
pub fn build_report(part: &Part) -> Value {
    mesh_report(part, &part.mesh_live())
}

fn tree(p: &Part) -> Value {
    Value::Array(
        p.features
            .iter()
            .map(|f| {
                json!({
                    "id": f.id,
                    "name": f.name,
                    "type": f.kind.type_name(),
                    "suppressed": f.suppressed,
                    "hidden": f.hidden,
                    "error": p.cache.errors.get(&f.id),
                    "refs": f.kind.refs(),
                })
            })
            .collect(),
    )
}

fn get_feature(p: &mut Part, id: u32) -> Result<Value, String> {
    let f = p.feature(id).ok_or_else(|| format!("there is no feature with id {}", id))?;
    let mut kind = serde_json::to_value(&f.kind).map_err(|e| e.to_string())?;
    if let FeatureKind::Import { tris, .. } = &f.kind {
        kind["tris"] = json!(format!("({} triangles)", tris.len()));
    }
    let mut v = json!({"id": f.id, "name": f.name, "hidden": f.hidden, "suppressed": f.suppressed, "error": p.cache.errors.get(&id), "kind": kind});
    if let FeatureKind::Sketch(s) = &f.kind {
        v["sketch"] = crate::cmd_sketch::sketch_view(s);
    }
    Ok(v)
}

/// The features a kind is built from must exist, and sketch-based ones must use a sketch.
fn check_refs(part: &Part, kind: &FeatureKind, own: Option<u32>) -> Result<(), String> {
    for r in kind.refs() {
        if Some(r) == own || part.feature(r).is_none() {
            return Err(format!("feature {} (used by this feature) does not exist", r));
        }
    }
    if let Some(s) = kind.sketch_ref() {
        if !matches!(part.feature(s).map(|f| &f.kind), Some(FeatureKind::Sketch(_))) {
            return Err(format!("feature {} is not a sketch", s));
        }
    }
    Ok(())
}

fn add_feature(part: &mut Part, args: &Value) -> Result<Outcome, String> {
    let kind: FeatureKind = serde_json::from_value(args["kind"].clone()).map_err(|e| format!("invalid 'kind': {}", e))?;
    if matches!(kind, FeatureKind::Sketch(_)) {
        return Err("use new_sketch to make a sketch".into());
    }
    check_refs(part, &kind, None)?;
    if let Some(s) = kind.sketch_ref() {
        // as in the GUI: the sketch a Pad / Pocket / Shaft / Groove uses is hidden
        part.feature_mut(s).unwrap().hidden = true;
    }
    let id = part.add_feature(kind);
    let name = part.feature(id).unwrap().name.clone();
    Ok(wrote(format!("added {}", name), json!({ "id": id, "name": name })))
}

fn edit_feature(part: &mut Part, args: &Value) -> Result<Outcome, String> {
    let id = feature_id(part, args)?;
    let set = args["set"].as_object().ok_or("'set' must be an object of the fields to change")?;
    let f = part.feature(id).unwrap();
    if matches!(f.kind, FeatureKind::Sketch(_)) {
        return Err("sketches are changed with sketch_edit".into());
    }
    let mut v = serde_json::to_value(&f.kind).map_err(|e| e.to_string())?;
    let obj = v.as_object_mut().ok_or("this feature has no settings")?;
    let fields: Vec<String> = obj.keys().filter(|k| *k != "type").cloned().collect();
    for (k, val) in set {
        if k == "type" {
            return Err("the type of a feature cannot change: delete it and add a new one".into());
        }
        if !obj.contains_key(k) {
            return Err(format!("unknown field '{}'; the fields of {} are: {}", k, f.kind.type_name(), fields.join(", ")));
        }
        obj.insert(k.clone(), val.clone());
    }
    let kind: FeatureKind = serde_json::from_value(v).map_err(|e| format!("invalid value: {}", e))?;
    check_refs(part, &kind, Some(id))?;
    let f = part.feature_mut(id).unwrap();
    f.kind = kind;
    let name = f.name.clone();
    part.touch_id(id);
    Ok(wrote(format!("changed {}", name), json!({})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::Frame;
    use serde_json::json;

    fn rect_part() -> (Part, u32) {
        let mut p = Part::new("P");
        let s = p.add_feature(FeatureKind::Sketch(Sketch {
            frame: Frame::xy(),
            support: "xy plane".into(),
            shapes: vec![Shape::Rect { cx: 0.0, cy: 0.0, w: 40.0, h: 30.0, r: 0.0 }],
            construction: vec![],
            dims: vec![],
            ext: vec![],
            version: 1,
        }));
        (p, s)
    }

    fn padded() -> (Part, u32, u32) {
        let (mut p, s) = rect_part();
        let r = run_sync(&mut p, "add_feature", &json!({"kind": {"type": "Pad", "sketch": s, "length": 20.0, "symmetric": false, "reverse": false}})).unwrap();
        let pad = r["id"].as_u64().unwrap() as u32;
        (p, s, pad)
    }

    fn volume(p: &mut Part) -> f64 {
        run_sync(p, "body", &json!({})).unwrap()["volume"].as_f64().unwrap()
    }

    #[test]
    fn table_schemas_parse() {
        let mut names = std::collections::HashSet::new();
        for c in COMMANDS {
            let v: Value = serde_json::from_str(c.schema).unwrap_or_else(|e| panic!("{}: {}", c.name, e));
            assert_eq!(v["type"], "object", "{}", c.name);
            assert!(names.insert(c.name), "duplicate {}", c.name);
        }
        assert_eq!(COMMANDS.len(), 17);
        assert!(spec("tree").is_some());
        assert!(spec("nope").is_none());
    }

    #[test]
    fn add_pad_reports_volume() {
        let (mut p, s) = rect_part();
        let r = run_sync(&mut p, "add_feature", &json!({"kind": {"type": "Pad", "sketch": s, "length": 20.0, "symmetric": false, "reverse": false}})).unwrap();
        assert!(r["id"].as_u64().is_some());
        let v = r["build"]["volume"].as_f64().unwrap();
        assert!((v - 24000.0).abs() < 1e-2, "{}", v);
        assert_eq!(r["build"]["errors"].as_array().unwrap().len(), 0);
        assert!(p.feature(s).unwrap().hidden);
    }

    #[test]
    fn add_feature_summary() {
        let (mut p, s) = rect_part();
        let o = run(&mut p, "add_feature", &json!({"kind": {"type": "Pad", "sketch": s, "length": 5.0, "symmetric": false, "reverse": false}})).unwrap();
        assert_eq!(o.summary.as_deref(), Some("added Pad.1"));
    }

    #[test]
    fn edit_feature_changes_length() {
        let (mut p, _, pad) = padded();
        run_sync(&mut p, "edit_feature", &json!({"id": pad, "set": {"length": 10.0}})).unwrap();
        let v = volume(&mut p);
        assert!((v - 12000.0).abs() < 1e-2, "{}", v);
    }

    #[test]
    fn edit_feature_rejects_typo() {
        let (mut p, _, pad) = padded();
        let e = run_sync(&mut p, "edit_feature", &json!({"id": pad, "set": {"lenght": 10.0}})).unwrap_err();
        assert!(e.contains("lenght") && e.contains("length"), "{}", e);
        let v = volume(&mut p);
        assert!((v - 24000.0).abs() < 1e-2, "{}", v);
    }

    #[test]
    fn edit_feature_rejects_sketch_and_type_change() {
        let (mut p, s, pad) = padded();
        let e = run_sync(&mut p, "edit_feature", &json!({"id": s, "set": {"support": "x"}})).unwrap_err();
        assert!(e.contains("sketch_edit"), "{}", e);
        assert!(run_sync(&mut p, "edit_feature", &json!({"id": pad, "set": {"type": "Pocket"}})).is_err());
        assert!(run_sync(&mut p, "edit_feature", &json!({"id": pad, "set": {"length": "ten"}})).is_err());
    }

    #[test]
    fn bad_ids_error() {
        let (mut p, _, _) = padded();
        let e = run_sync(&mut p, "get_feature", &json!({"id": 999})).unwrap_err();
        assert!(e.contains("999"), "{}", e);
        assert!(run(&mut p, "bogus", &json!({})).err().unwrap().contains("unknown command"));
        assert!(run(&mut p, "status", &json!({})).is_err());
        assert!(run(&mut p, "rename", &json!({"name": "x"})).is_err());
    }

    #[test]
    fn rename_suppress_hide() {
        let (mut p, _, pad) = padded();
        run_sync(&mut p, "rename", &json!({"id": pad, "name": "Base"})).unwrap();
        assert_eq!(p.feature(pad).unwrap().name, "Base");
        run_sync(&mut p, "suppress", &json!({"id": pad, "on": true})).unwrap();
        assert!(p.feature(pad).unwrap().suppressed);
        assert!(volume(&mut p) < 1.0);
        run_sync(&mut p, "hide", &json!({"id": pad, "on": true})).unwrap();
        assert!(p.feature(pad).unwrap().hidden);
    }

    #[test]
    fn delete_reports_dependents() {
        let (mut p, s, _) = padded();
        let o = run(&mut p, "delete_feature", &json!({"id": s})).unwrap();
        let sum = o.summary.unwrap();
        assert!(sum.contains("Sketch.1") && sum.contains("Pad.1"), "{}", sum);
        let t = run_sync(&mut p, "tree", &json!({})).unwrap();
        assert_eq!(t.as_array().unwrap().len(), 0);
    }

    #[test]
    fn tree_lists_errors() {
        let (mut p, s) = rect_part();
        run_sync(&mut p, "add_feature", &json!({"kind": {"type": "Pocket", "sketch": s, "depth": 5.0, "through": false, "reverse": false}})).unwrap();
        let t = run_sync(&mut p, "tree", &json!({})).unwrap();
        let rows = t.as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1]["type"], "Pocket");
        assert!(!rows[1]["error"].is_null(), "{}", t);
    }

    #[test]
    fn get_feature_returns_kind() {
        let (mut p, _, pad) = padded();
        let f = run_sync(&mut p, "get_feature", &json!({"id": pad})).unwrap();
        assert_eq!(f["kind"]["type"], "Pad");
        assert_eq!(f["kind"]["length"], 20.0);
        assert_eq!(f["name"], "Pad.1");
    }
}
