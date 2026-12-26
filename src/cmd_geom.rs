//! Geometry queries for remote commands: the body's size and volume, its faces and edges.

use crate::cmd::*;
use crate::geom::Mesh;
use crate::model::*;
use glam::DVec3;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

pub fn run(part: &mut Part, cmd: &str, args: &Value) -> Result<Outcome, String> {
    let before = match &args["before"] {
        Value::Null => None,
        v => Some(v.as_u64().ok_or("'before' must be a feature id")? as u32),
    };
    if let Some(id) = before {
        // checked now, so a bad id is reported straight away
        match part.index_of(id) {
            None => return Err(format!("there is no feature with id {}", id)),
            Some(0) => return Err(format!("feature {} is the first feature: there is no body before it", id)),
            _ => {}
        }
    }
    let args = args.clone();
    let cmd = cmd.to_string();
    Ok(read(move |p| {
        let m = mesh_before(p, before)?;
        match cmd.as_str() {
            "body" => Ok(mesh_report(p, &m)),
            "faces" => faces(&m, &args),
            _ => edges(&m, &args),
        }
    }))
}

/// The finished mesh, or the mesh of the body just before feature `before`.
pub fn mesh_before(part: &Part, before: Option<u32>) -> Result<Arc<Mesh>, String> {
    let Some(id) = before else { return Ok(part.mesh_live()) };
    let idx = part.index_of(id).ok_or_else(|| format!("there is no feature with id {}", id))?;
    if idx == 0 {
        return Err(format!("feature {} is the first feature: there is no body before it", id));
    }
    let body = part.cache.bodies.get(idx - 1).ok_or("the part has not been rebuilt that far")?;
    Ok(Arc::new(Mesh::from_solid(body)))
}

pub(crate) fn vec3(v: &Value, what: &str) -> Result<DVec3, String> {
    let a = v.as_array().filter(|a| a.len() == 3).ok_or_else(|| format!("'{}' must be [x, y, z]", what))?;
    let n: Vec<f64> = a.iter().filter_map(|x| x.as_f64()).collect();
    if n.len() != 3 {
        return Err(format!("'{}' must be [x, y, z]", what));
    }
    Ok(DVec3::new(n[0], n[1], n[2]))
}

fn limit(args: &Value) -> usize {
    args["limit"].as_u64().map_or(200, |l| l as usize)
}

fn tri_area(m: &Mesh, t: usize) -> f64 {
    let p = m.tri_pts(t);
    (p[1] - p[0]).cross(p[2] - p[0]).length() * 0.5
}

fn faces(m: &Mesh, args: &Value) -> Result<Value, String> {
    let normal = match &args["normal"] {
        Value::Null => None,
        v => Some(vec3(v, "normal")?.normalize_or_zero()),
    };
    // a smooth face made of one flat face is flat; one made of many is round
    let mut groups: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for t in 0..m.tris.len() {
        groups.entry(m.smooth[t]).or_default().push(t);
    }
    let (mut flat, mut round) = (vec![], vec![]);
    for tris in groups.values() {
        let area: f64 = tris.iter().map(|&t| tri_area(m, t)).sum();
        let mut ids: Vec<u32> = tris.iter().map(|&t| m.face[t]).collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.len() == 1 {
            // a point surely on the face: the centre of its largest triangle
            let big = *tris.iter().max_by(|a, b| tri_area(m, **a).total_cmp(&tri_area(m, **b))).unwrap();
            let p = m.tri_pts(big);
            let n = m.tri_normal[big];
            if normal.map_or(true, |w| n.dot(w) > 0.999) {
                flat.push(json!({"ref": {"p": v3((p[0] + p[1] + p[2]) / 3.0), "n": v3(n)}, "area": area}));
            }
        } else if normal.is_none() {
            if let Some((q, d, r)) = m.face_axis(tris[0]) {
                round.push(json!({"axis_p": v3(q), "axis_d": v3(d), "r": r, "area": area}));
            }
        }
    }
    let n = limit(args);
    flat.truncate(n);
    round.truncate(n);
    Ok(json!({"flat": flat, "round": round}))
}

fn dist_point_seg(p: DVec3, a: DVec3, b: DVec3) -> f64 {
    let ab = b - a;
    let t = if ab.length_squared() > 0.0 { ((p - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
    (a + ab * t - p).length()
}

fn edges(m: &Mesh, args: &Value) -> Result<Value, String> {
    let parallel = match &args["parallel"] {
        Value::Null => None,
        Value::String(s) => Some(match s.to_lowercase().as_str() {
            "x" => DVec3::X,
            "y" => DVec3::Y,
            "z" => DVec3::Z,
            _ => return Err("'parallel' must be \"x\", \"y\", \"z\" or [x, y, z]".into()),
        }),
        v => Some(vec3(v, "parallel")?.normalize_or_zero()),
    };
    let convex = args["convex"].as_bool();
    let in_box = match &args["in_box"] {
        Value::Null => None,
        v => Some((vec3(&v["min"], "in_box.min")?, vec3(&v["max"], "in_box.max")?)),
    };
    let on_face = match &args["on_face"] {
        Value::Null => None,
        v => Some((vec3(&v["p"], "on_face.p")?, vec3(&v["n"], "on_face.n")?.normalize_or_zero())),
    };
    let near = match &args["near"] {
        Value::Null => None,
        v => Some(vec3(v, "near")?),
    };
    let inside = |p: DVec3, (lo, hi): (DVec3, DVec3)| (p.cmpge(lo - 1e-6) & p.cmple(hi + 1e-6)).all();
    let mut list: Vec<SharpEdge> = sharp_edges(m)
        .into_iter()
        .filter(|e| {
            let d = (e.b - e.a).normalize_or_zero();
            parallel.map_or(true, |v| d.dot(v).abs() > 0.999)
                && convex.map_or(true, |c| e.convex == c)
                && in_box.map_or(true, |bx| inside(e.a, bx) && inside(e.b, bx))
                && on_face.map_or(true, |(p, n)| (e.n1.dot(n) > 0.999 || e.n2.dot(n) > 0.999) && (e.a - p).dot(n).abs() < 1e-3 && (e.b - p).dot(n).abs() < 1e-3)
        })
        .collect();
    if let Some(q) = near {
        list.sort_by(|x, y| dist_point_seg(q, x.a, x.b).total_cmp(&dist_point_seg(q, y.a, y.b)));
        list.truncate(1);
    }
    list.truncate(limit(args));
    Ok(Value::Array(list.iter().map(|e| json!({"a": v3(e.a), "b": v3(e.b), "convex": e.convex, "ref": edge_ref(e)})).collect()))
}

#[cfg(test)]
mod tests {
    use crate::cmd::*;
    use crate::model::*;
    use glam::DVec3;
    use serde_json::{json, Value};

    fn boxed() -> (Part, u32) {
        let mut p = Part::new("B");
        let id = p.add_feature(FeatureKind::Primitive { prim: PrimKind::Box, pos: DVec3::ZERO, a: 10.0, b: 20.0, c: 30.0, axis: Axis3::Z, subtract: false });
        p.ensure_built();
        (p, id)
    }

    fn top_ref(p: &mut Part) -> Value {
        let f = run_sync(p, "faces", &json!({"normal": [0, 0, 1]})).unwrap();
        let flat = f["flat"].as_array().unwrap();
        assert_eq!(flat.len(), 1, "{}", f);
        flat[0]["ref"].clone()
    }

    #[test]
    fn box_has_six_faces() {
        let (mut p, _) = boxed();
        let f = run_sync(&mut p, "faces", &json!({})).unwrap();
        let flat = f["flat"].as_array().unwrap();
        assert_eq!(flat.len(), 6, "{}", f);
        let area: f64 = flat.iter().map(|x| x["area"].as_f64().unwrap()).sum();
        assert!((area - 2200.0).abs() < 2200.0 * 1e-6, "{}", area);
        let m = p.mesh();
        for x in flat {
            let r: FaceRef = serde_json::from_value(x["ref"].clone()).unwrap();
            assert!(find_face(&m, &r).is_some(), "{}", x);
        }
        assert_eq!(f["round"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn box_vertical_edges() {
        let (mut p, _) = boxed();
        let e = run_sync(&mut p, "edges", &json!({"parallel": "z"})).unwrap();
        let e = e.as_array().unwrap();
        assert_eq!(e.len(), 4);
        assert!(e.iter().all(|x| x["convex"] == true));
        let all = run_sync(&mut p, "edges", &json!({})).unwrap();
        assert_eq!(all.as_array().unwrap().len(), 12);
    }

    #[test]
    fn fillet_from_queried_edges() {
        let (mut p, _) = boxed();
        let e = run_sync(&mut p, "edges", &json!({"parallel": "z"})).unwrap();
        let refs: Vec<Value> = e.as_array().unwrap().iter().map(|x| x["ref"].clone()).collect();
        let r = run_sync(&mut p, "add_feature", &json!({"kind": {"type": "Fillet", "edges": refs, "radius": 2.0}})).unwrap();
        assert_eq!(r["build"]["errors"].as_array().unwrap().len(), 0, "{}", r);
        let v = r["build"]["volume"].as_f64().unwrap();
        assert!(v < 6000.0 - 1.0 && v > 5800.0, "{}", v);
        let fid = r["id"].as_u64().unwrap();
        let before = run_sync(&mut p, "edges", &json!({"before": fid, "parallel": "z"})).unwrap();
        assert_eq!(before.as_array().unwrap().len(), 4);
        let b = run_sync(&mut p, "body", &json!({"before": fid})).unwrap();
        assert!((b["volume"].as_f64().unwrap() - 6000.0).abs() < 1e-3, "{}", b);
    }

    #[test]
    fn on_face_filter() {
        let (mut p, _) = boxed();
        let top = top_ref(&mut p);
        let e = run_sync(&mut p, "edges", &json!({"on_face": top})).unwrap();
        assert_eq!(e.as_array().unwrap().len(), 4, "{}", e);
    }

    #[test]
    fn near_and_box_and_limit() {
        let (mut p, _) = boxed();
        let all = run_sync(&mut p, "edges", &json!({})).unwrap();
        let bb = run_sync(&mut p, "body", &json!({})).unwrap()["bbox"].clone();
        let max = bb["max"].clone();
        let n = run_sync(&mut p, "edges", &json!({"near": max})).unwrap();
        assert_eq!(n.as_array().unwrap().len(), 1);
        let inb = run_sync(&mut p, "edges", &json!({"in_box": bb})).unwrap();
        assert_eq!(inb.as_array().unwrap().len(), all.as_array().unwrap().len());
        let l = run_sync(&mut p, "edges", &json!({"limit": 3})).unwrap();
        assert_eq!(l.as_array().unwrap().len(), 3);
        assert!(run_sync(&mut p, "edges", &json!({"parallel": "w"})).is_err());
    }

    #[test]
    fn before_first_feature_errors() {
        let (mut p, id) = boxed();
        assert!(run_sync(&mut p, "body", &json!({"before": id})).is_err());
        assert!(run_sync(&mut p, "faces", &json!({"before": 77})).is_err());
    }
}
