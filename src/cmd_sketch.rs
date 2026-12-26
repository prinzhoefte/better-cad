//! Sketch commands for remote control: new sketches, the sketch view and batched sketch edits.

use crate::cmd::*;
use crate::cmd_geom::vec3;
use crate::dims::{handle_params, CState, DimKind, GRef, SolveOpts};
use crate::geom::Frame;
use crate::model::*;
use glam::DVec2;
use serde_json::{json, Value};

pub fn run(part: &mut Part, cmd: &str, args: &Value) -> Result<Outcome, String> {
    match cmd {
        "new_sketch" => new_sketch(part, args),
        _ => sketch_edit(part, args),
    }
}

fn new_sketch(part: &mut Part, args: &Value) -> Result<Outcome, String> {
    let on = &args["on"];
    let (frame, support) = match on {
        Value::String(s) => match s.as_str() {
            "xy" => (Frame::xy(), "xy plane".to_string()),
            "yz" => (Frame::yz(), "yz plane".to_string()),
            "zx" => (Frame::zx(), "zx plane".to_string()),
            _ => return Err(format!("unknown plane '{}': use \"xy\", \"yz\" or \"zx\"", s)),
        },
        Value::Object(o) if o.contains_key("plane") => {
            let id = o["plane"].as_u64().ok_or("'plane' must be the id of a Plane feature")? as u32;
            let f = part.ref_plane_frame(id).ok_or_else(|| format!("feature {} is not a Plane", id))?;
            (f, part.feature(id).unwrap().name.clone())
        }
        Value::Object(o) if o.contains_key("face") => {
            let p = vec3(&o["face"]["p"], "face.p")?;
            let n = vec3(&o["face"]["n"], "face.n")?;
            if n.length() < 1e-9 {
                return Err("'face.n' must not be zero".into());
            }
            (Frame::from_normal(p, n), "face".to_string())
        }
        _ => return Err("'on' must be \"xy\", \"yz\", \"zx\", {\"plane\": id} or {\"face\": {\"p\": [..], \"n\": [..]}}".into()),
    };
    let id = part.add_feature(FeatureKind::Sketch(Sketch::new(frame, support)));
    let name = part.feature(id).unwrap().name.clone();
    Ok(wrote(format!("added {}", name), json!({ "id": id, "name": name })))
}

fn pt(v: &Value) -> Option<[f64; 2]> {
    Some(match v {
        Value::Array(a) if a.len() == 2 => [a[0].as_f64()?, a[1].as_f64()?],
        Value::Object(o) => [o.get("x")?.as_f64()?, o.get("y")?.as_f64()?],
        _ => return None,
    })
}

fn state_name(c: CState) -> &'static str {
    match c {
        CState::Under => "under",
        CState::Iso => "ok",
        CState::Over => "over",
        CState::Bad => "bad",
    }
}

/// A sketch as an agent needs it: frame, elements with their key points and handles,
/// constraints with their state, and the overall status.
pub fn sketch_view(s: &Sketch) -> Value {
    let st = s.analyze();
    let pts = |v: Vec<DVec2>| Value::Array(v.iter().map(|p| json!([p.x, p.y])).collect());
    let elements: Vec<Value> = s
        .shapes
        .iter()
        .enumerate()
        .map(|(i, sh)| {
            json!({
                "index": i,
                "shape": sh,
                "construction": s.is_construction(i),
                "reference": s.is_ext(i),
                "key_points": pts(sh.key_points()),
                "handles": pts(sh.handle_points()),
            })
        })
        .collect();
    let constraints: Vec<Value> = s
        .dims
        .iter()
        .enumerate()
        .map(|(i, d)| {
            json!({
                "index": i,
                "kind": d.kind,
                "a": d.a,
                "b": d.b,
                "c": d.c,
                "value": d.value,
                "reference": d.reference,
                "state": st.dims.get(i).map_or("under", |c| state_name(*c)),
            })
        })
        .collect();
    let status = if st.elems.contains(&CState::Bad) {
        "conflict"
    } else if st.elems.contains(&CState::Over) {
        "over"
    } else if !st.elems.is_empty() && st.elems.iter().all(|c| *c == CState::Iso) {
        "fully"
    } else {
        "under"
    };
    let regions = match s.regions() {
        Ok((outer, holes)) => json!({"ok": true, "outer": outer.len(), "holes": holes.len()}),
        Err(e) => json!({"ok": false, "error": e}),
    };
    let f = &s.frame;
    json!({
        "frame": {"o": v3(f.o), "u": v3(f.u), "v": v3(f.v)},
        "elements": elements,
        "constraints": constraints,
        "status": status,
        "regions": regions,
    })
}

fn sketch_edit(part: &mut Part, args: &Value) -> Result<Outcome, String> {
    let id = feature_id(part, args)?;
    let f = part.feature(id).unwrap();
    let FeatureKind::Sketch(orig) = &f.kind else { return Err(format!("feature {} ({}) is not a sketch", id, f.name)) };
    let name = f.name.clone();
    let ops = args["ops"].as_array().ok_or("'ops' must be a list of operations")?;
    // work on a copy: the sketch changes only if every operation succeeds
    let mut sk = orig.clone();
    let mut added = vec![];
    for (k, op) in ops.iter().enumerate() {
        match apply(&mut sk, op) {
            Ok(Some(idx)) => added.push(json!(idx)),
            Ok(None) => {}
            Err(e) => return Err(format!("operation {} ({}): {}", k, op["op"].as_str().unwrap_or("?"), e)),
        }
    }
    sk.refresh_refs();
    let view = sketch_view(&sk);
    part.feature_mut(id).unwrap().kind = FeatureKind::Sketch(sk);
    part.touch_id(id);
    Ok(wrote(format!("edited {}", name), json!({ "added": added, "sketch": view })))
}

fn num(op: &Value, k: &str) -> Result<f64, String> {
    op[k].as_f64().ok_or_else(|| format!("needs a number '{}'", k))
}

fn point(op: &Value, k: &str) -> Result<DVec2, String> {
    pt(&op[k]).map(|p| DVec2::new(p[0], p[1])).ok_or_else(|| format!("needs a point '{}': [x, y]", k))
}

fn points(op: &Value, k: &str) -> Result<Vec<DVec2>, String> {
    let a = op[k].as_array().ok_or_else(|| format!("needs '{}': a list of [x, y] points", k))?;
    a.iter().map(|v| pt(v).map(|p| DVec2::new(p[0], p[1])).ok_or_else(|| format!("'{}' must be a list of [x, y] points", k))).collect()
}

fn check(s: &Shape) -> Result<(), String> {
    check_new_shape(s).map_err(|e| e.to_string())
}

/// Whether a constraint reference names an element (and key point) that exists.
fn check_ref(sk: &Sketch, r: &GRef) -> Result<(), String> {
    match *r {
        GRef::Elem(i) if i >= sk.shapes.len() => Err(format!("there is no element {}", i)),
        GRef::Key(i, _) if i >= sk.shapes.len() => Err(format!("there is no element {}", i)),
        GRef::Key(i, k) if k >= sk.shapes[i].key_points().len() => Err(format!("element {} has no key point {}", i, k)),
        _ => Ok(()),
    }
}

fn positive(kind: DimKind, v: f64) -> Result<(), String> {
    if kind != DimKind::Angle && v <= 0.0 {
        return Err(format!("a {} must be greater than 0", kind.name().to_lowercase()));
    }
    Ok(())
}

/// One sketch operation. Returns the indices of the elements an `add` made.
fn apply(sk: &mut Sketch, op: &Value) -> Result<Option<Vec<usize>>, String> {
    let kind = op["op"].as_str().ok_or("each operation needs \"op\"")?;
    match kind {
        "add" => add(sk, op).map(Some),
        "constrain" => {
            let kind: DimKind = serde_json::from_value(op["kind"].clone()).map_err(|_| format!("unknown constraint kind {}", op["kind"]))?;
            let refs: Vec<GRef> = serde_json::from_value(op["refs"].clone()).map_err(|e| format!("invalid 'refs' ({}): use {{\"Elem\": i}}, {{\"Key\": [i, k]}}, \"AxisH\", \"AxisV\" or \"Origin\"", e))?;
            for r in &refs {
                check_ref(sk, r)?;
            }
            let mut d = sk.make_constraint(kind, &refs).ok_or("that constraint does not apply to those items")?;
            d.reference = op["reference"].as_bool().unwrap_or(false);
            let value = op["value"].as_f64();
            if let (Some(v), false) = (value, d.reference) {
                if kind.is_geometric() {
                    return Err(format!("{} has no value", kind.name()));
                }
                positive(kind, v)?;
                d.value = v;
            }
            sk.dims.push(d);
            let i = sk.dims.len() - 1;
            let ok = if sk.dims[i].reference { true } else if value.is_some() { sk.solve_edit(i) } else { sk.solve() };
            if !ok {
                return Err("cannot satisfy that constraint together with the others".into());
            }
            Ok(None)
        }
        "set_dim" => {
            let i = op["index"].as_u64().ok_or("needs 'index' (of the constraint)")? as usize;
            let v = num(op, "value")?;
            let d = sk.dims.get_mut(i).ok_or_else(|| format!("there is no constraint {}", i))?;
            if d.kind.is_geometric() {
                return Err(format!("constraint {} ({}) has no value", i, d.kind.name()));
            }
            if d.reference {
                return Err(format!("constraint {} is a reference dimension: it only shows the value", i));
            }
            positive(d.kind, v)?;
            d.value = v;
            if !sk.solve_edit(i) {
                return Err("cannot reach that value".into());
            }
            Ok(None)
        }
        "remove_element" => {
            let i = op["index"].as_u64().ok_or("needs 'index'")? as usize;
            if i >= sk.shapes.len() {
                return Err(format!("there is no element {}", i));
            }
            sk.remove(i);
            Ok(None)
        }
        "remove_constraint" => {
            let i = op["index"].as_u64().ok_or("needs 'index'")? as usize;
            if i >= sk.dims.len() {
                return Err(format!("there is no constraint {}", i));
            }
            sk.dims.remove(i);
            Ok(None)
        }
        "move_handle" => {
            let e = op["elem"].as_u64().ok_or("needs 'elem'")? as usize;
            let h = op["handle"].as_u64().ok_or("needs 'handle'")? as usize;
            let to = point(op, "to")?;
            if e >= sk.shapes.len() {
                return Err(format!("there is no element {}", e));
            }
            if sk.is_ext(e) {
                return Err(format!("element {} is a locked reference", e));
            }
            if h >= sk.shapes[e].handle_points().len() {
                return Err(format!("element {} has no handle {}", e, h));
            }
            let orig = sk.shapes.clone();
            sk.shapes[e].set_handle(h, to);
            let heavy = handle_params(&sk.shapes[e], h).into_iter().map(|p| (e, p)).collect();
            if !sk.solve_with(&SolveOpts { heavy, lock: vec![] }) {
                sk.shapes = orig;
                return Err("the constraints do not let it move there".into());
            }
            Ok(None)
        }
        _ => Err(format!("unknown operation '{}': use add, constrain, set_dim, remove_element, remove_constraint or move_handle", kind)),
    }
}

fn add(sk: &mut Sketch, op: &Value) -> Result<Vec<usize>, String> {
    let c = op["construction"].as_bool().unwrap_or(false);
    let shape = op["shape"].as_str().ok_or("needs 'shape'")?;
    let idx = match shape {
        "rect" | "centered_rect" => {
            let (lo, hi, centred) = if shape == "rect" {
                let (a, b) = (DVec2::new(num(op, "x1")?, num(op, "y1")?), DVec2::new(num(op, "x2")?, num(op, "y2")?));
                (a.min(b), a.max(b), false)
            } else {
                let (m, h) = (DVec2::new(num(op, "cx")?, num(op, "cy")?), DVec2::new(num(op, "w")?.abs(), num(op, "h")?.abs()) * 0.5);
                (m - h, m + h, true)
            };
            let (m, d) = ((lo + hi) * 0.5, hi - lo);
            check(&Shape::Rect { cx: m.x, cy: m.y, w: d.x, h: d.y, r: 0.0 })?;
            sk.add_rectangle(lo, hi, centred, c, true)
        }
        "polygon" => {
            let (cx, cy, r, n) = (num(op, "cx")?, num(op, "cy")?, num(op, "r")?.abs(), num(op, "n")?.round());
            let rot = op["rot"].as_f64().unwrap_or(0.0);
            if !(3.0..=64.0).contains(&n) {
                return Err("'n' must be between 3 and 64".into());
            }
            check(&Shape::Polygon { cx, cy, r, n, rot })?;
            sk.add_polygon(DVec2::new(cx, cy), r, n as usize, rot, c, true)
        }
        "slot" => {
            let s = Shape::Slot { x1: num(op, "x1")?, y1: num(op, "y1")?, x2: num(op, "x2")?, y2: num(op, "y2")?, r: num(op, "r")?.abs() };
            check(&s)?;
            let Shape::Slot { x1, y1, x2, y2, r } = s else { unreachable!() };
            sk.add_slot(DVec2::new(x1, y1), DVec2::new(x2, y2), r, c, true)
        }
        "profile" => {
            let p = points(op, "pts")?;
            if p.len() < 2 {
                return Err("a profile needs at least 2 points".into());
            }
            let mut segs: Vec<(DVec2, DVec2)> = p.windows(2).map(|w| (w[0], w[1])).collect();
            if op["closed"].as_bool().unwrap_or(false) && p.len() > 2 {
                segs.push((p[p.len() - 1], p[0]));
            }
            let lines: Vec<Shape> = segs.iter().map(|(a, b)| Shape::Line { x1: a.x, y1: a.y, x2: b.x, y2: b.y }).collect();
            for l in &lines {
                check(l)?;
            }
            lines.into_iter().map(|l| sk.push(l, c)).collect()
        }
        _ => {
            let s = match shape {
                "circle" => Shape::Circle { cx: num(op, "cx")?, cy: num(op, "cy")?, r: num(op, "r")?.abs() },
                "line" => Shape::Line { x1: num(op, "x1")?, y1: num(op, "y1")?, x2: num(op, "x2")?, y2: num(op, "y2")? },
                "axis" => Shape::Axis { x1: num(op, "x1")?, y1: num(op, "y1")?, x2: num(op, "x2")?, y2: num(op, "y2")? },
                "arc" => Shape::Arc { cx: num(op, "cx")?, cy: num(op, "cy")?, r: num(op, "r")?.abs(), a0: num(op, "a0")?, a1: num(op, "a1")? },
                "ellipse" => Shape::Ellipse { cx: num(op, "cx")?, cy: num(op, "cy")?, a: num(op, "a")?.abs(), b: num(op, "b")?.abs(), rot: op["rot"].as_f64().unwrap_or(0.0) },
                "spline" => Shape::Spline { pts: points(op, "pts")?, closed: op["closed"].as_bool().unwrap_or(false) },
                "point" => Shape::Point { x: num(op, "x")?, y: num(op, "y")? },
                "three_point_arc" => arc3(point(op, "p1")?, point(op, "p2")?, point(op, "p3")?).ok_or("those three points lie on one line")?,
                _ => return Err(format!("unknown shape '{}': use rect, centered_rect, circle, line, arc, three_point_arc, polygon, slot, ellipse, spline, profile, point or axis", shape)),
            };
            check(&s)?;
            vec![sk.push(s, c)]
        }
    };
    // SmartPick constraints hold already; this just makes them exact (as the Sketcher does)
    sk.solve();
    Ok(idx)
}

#[cfg(test)]
mod tests {
    use crate::cmd::*;
    use crate::model::*;
    use glam::DVec3;
    use serde_json::{json, Value};

    fn sketch_part() -> (Part, u32) {
        let mut p = Part::new("S");
        let r = run_sync(&mut p, "new_sketch", &json!({"on": "xy"})).unwrap();
        (p, r["id"].as_u64().unwrap() as u32)
    }

    fn edit(p: &mut Part, id: u32, ops: Value) -> Result<Value, String> {
        run_sync(p, "sketch_edit", &json!({"id": id, "ops": ops}))
    }

    fn rect(p: &mut Part, id: u32) -> Value {
        edit(p, id, json!([{"op": "add", "shape": "rect", "x1": 0, "y1": 0, "x2": 40, "y2": 30}])).unwrap()
    }

    fn line_len(v: &Value, i: usize) -> f64 {
        let s = &v["sketch"]["elements"][i]["shape"];
        let (dx, dy) = (s["x2"].as_f64().unwrap() - s["x1"].as_f64().unwrap(), s["y2"].as_f64().unwrap() - s["y1"].as_f64().unwrap());
        dx.hypot(dy)
    }

    #[test]
    fn rect_is_four_constrained_lines() {
        let (mut p, id) = sketch_part();
        let r = rect(&mut p, id);
        assert_eq!(r["added"][0].as_array().unwrap().len(), 4);
        let els = r["sketch"]["elements"].as_array().unwrap();
        assert_eq!(els.len(), 4);
        assert!(els.iter().all(|e| e["shape"]["type"] == "Line"), "{}", r);
        assert!(els[0]["key_points"].as_array().unwrap().len() >= 2);
        assert!(r["sketch"]["constraints"].as_array().unwrap().len() >= 8);
        assert_eq!(r["sketch"]["status"], "under");
        assert_eq!(r["sketch"]["regions"]["ok"], true, "{}", r);
        let f = run_sync(&mut p, "get_feature", &json!({"id": id})).unwrap();
        assert_eq!(f["sketch"]["elements"].as_array().unwrap().len(), 4);
        assert_eq!(f["sketch"]["frame"]["u"], json!([1.0, 0.0, 0.0]));
    }

    #[test]
    fn dimension_drives_length() {
        let (mut p, id) = sketch_part();
        rect(&mut p, id);
        let r = edit(&mut p, id, json!([{"op": "constrain", "kind": "Length", "refs": [{"Elem": 0}], "value": 50}])).unwrap();
        assert!((line_len(&r, 0) - 50.0).abs() < 1e-6, "{}", line_len(&r, 0));
        let n = r["sketch"]["constraints"].as_array().unwrap().len();
        let r = edit(&mut p, id, json!([{"op": "set_dim", "index": n - 1, "value": 60}])).unwrap();
        assert!((line_len(&r, 0) - 60.0).abs() < 1e-6);
    }

    #[test]
    fn fully_constrained() {
        let (mut p, id) = sketch_part();
        // away from the origin, so SmartPick does not tie a corner to it already
        edit(&mut p, id, json!([{"op": "add", "shape": "rect", "x1": 10, "y1": 10, "x2": 50, "y2": 40}])).unwrap();
        let r = edit(
            &mut p,
            id,
            json!([
                {"op": "constrain", "kind": "Length", "refs": [{"Elem": 0}], "value": 40},
                {"op": "constrain", "kind": "Length", "refs": [{"Elem": 1}], "value": 30},
                {"op": "constrain", "kind": "Coincidence", "refs": [{"Key": [0, 0]}, "Origin"]}
            ]),
        )
        .unwrap();
        assert_eq!(r["sketch"]["status"], "fully", "{}", r["sketch"]);
    }

    #[test]
    fn unreachable_value_refused_atomically() {
        let (mut p, id) = sketch_part();
        let e = edit(&mut p, id, json!([{"op": "add", "shape": "circle", "cx": 0, "cy": 0, "r": 5}, {"op": "constrain", "kind": "Radius", "refs": [{"Elem": 0}], "value": -3}]));
        assert!(e.is_err());
        let f = run_sync(&mut p, "get_feature", &json!({"id": id})).unwrap();
        assert_eq!(f["sketch"]["elements"].as_array().unwrap().len(), 0);
        // two dimensions that contradict each other
        let e = edit(
            &mut p,
            id,
            json!([
                {"op": "add", "shape": "circle", "cx": 0, "cy": 0, "r": 5},
                {"op": "constrain", "kind": "Radius", "refs": [{"Elem": 0}], "value": 5},
                {"op": "constrain", "kind": "Diameter", "refs": [{"Elem": 0}], "value": 14}
            ]),
        );
        assert!(e.unwrap_err().contains("cannot"));
        let f = run_sync(&mut p, "get_feature", &json!({"id": id})).unwrap();
        assert_eq!(f["sketch"]["elements"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn batch_indices_shift() {
        let (mut p, id) = sketch_part();
        rect(&mut p, id);
        let r = edit(&mut p, id, json!([{"op": "remove_element", "index": 0}, {"op": "constrain", "kind": "Length", "refs": [{"Elem": 0}], "value": 30}])).unwrap();
        assert_eq!(r["sketch"]["elements"].as_array().unwrap().len(), 3);
        assert!((line_len(&r, 0) - 30.0).abs() < 1e-6);
    }

    #[test]
    fn sketch_edit_on_pad_errors() {
        let (mut p, id) = sketch_part();
        rect(&mut p, id);
        let pad = run_sync(&mut p, "add_feature", &json!({"kind": {"type": "Pad", "sketch": id, "length": 10.0, "symmetric": false, "reverse": false}})).unwrap()["id"].as_u64().unwrap();
        let e = edit(&mut p, pad as u32, json!([])).unwrap_err();
        assert!(e.contains("not a sketch"), "{}", e);
        assert!(edit(&mut p, id, json!([{"op": "explode"}])).is_err());
        assert!(edit(&mut p, id, json!([{"op": "add", "shape": "blob"}])).is_err());
        assert!(edit(&mut p, id, json!([{"op": "add", "shape": "circle", "cx": 0, "cy": 0, "r": 0}])).is_err());
    }

    #[test]
    fn pad_of_built_sketch() {
        let (mut p, id) = sketch_part();
        rect(&mut p, id);
        edit(&mut p, id, json!([{"op": "constrain", "kind": "Length", "refs": [{"Elem": 0}], "value": 40}, {"op": "constrain", "kind": "Length", "refs": [{"Elem": 1}], "value": 30}])).unwrap();
        let r = run_sync(&mut p, "add_feature", &json!({"kind": {"type": "Pad", "sketch": id, "length": 10.0, "symmetric": false, "reverse": false}})).unwrap();
        let v = r["build"]["volume"].as_f64().unwrap();
        assert!((v - 12000.0).abs() < 1e-2, "{}", v);
    }

    #[test]
    fn other_shapes_and_move_handle() {
        let (mut p, id) = sketch_part();
        let r = edit(
            &mut p,
            id,
            json!([
                {"op": "add", "shape": "polygon", "cx": 100, "cy": 0, "r": 10, "n": 6},
                {"op": "add", "shape": "slot", "x1": 0, "y1": 50, "x2": 20, "y2": 50, "r": 4},
                {"op": "add", "shape": "three_point_arc", "p1": [0, 100], "p2": [10, 110], "p3": [20, 100]},
                {"op": "add", "shape": "profile", "pts": [[200, 0], [220, 0], [220, 20]], "closed": true},
                {"op": "add", "shape": "point", "x": -50, "y": -50, "construction": true},
                {"op": "add", "shape": "line", "x1": -100, "y1": 0, "x2": -80, "y2": 0}
            ]),
        )
        .unwrap();
        let added = r["added"].as_array().unwrap();
        assert_eq!(added.len(), 6);
        assert_eq!(added[3].as_array().unwrap().len(), 3);
        let line = added[5][0].as_u64().unwrap() as usize;
        let r = edit(&mut p, id, json!([{"op": "move_handle", "elem": line, "handle": 0, "to": [-120, 0]}])).unwrap();
        let s = &r["sketch"]["elements"][line]["shape"];
        assert!((s["x1"].as_f64().unwrap() + 120.0).abs() < 1e-6, "{}", s);
    }

    #[test]
    fn sketch_on_face() {
        let mut p = Part::new("F");
        p.add_feature(FeatureKind::Primitive { prim: PrimKind::Box, pos: DVec3::ZERO, a: 10.0, b: 20.0, c: 30.0, axis: Axis3::Z, subtract: false });
        p.ensure_built();
        let f = run_sync(&mut p, "faces", &json!({"normal": [0, 0, 1]})).unwrap();
        let face = f["flat"][0]["ref"].clone();
        let r = run_sync(&mut p, "new_sketch", &json!({"on": {"face": face}})).unwrap();
        let id = r["id"].as_u64().unwrap() as u32;
        let FeatureKind::Sketch(s) = &p.feature(id).unwrap().kind else { panic!() };
        assert!((s.frame.n() - DVec3::Z).length() < 1e-9);
        let pz = face["p"][2].as_f64().unwrap();
        assert!((s.frame.o.z - pz).abs() < 1e-9);
        assert!(run_sync(&mut p, "new_sketch", &json!({"on": "ab"})).is_err());
        assert!(run_sync(&mut p, "new_sketch", &json!({"on": {"plane": 1}})).is_err());
    }
}
