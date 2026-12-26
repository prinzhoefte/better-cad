//! Sharing the open document between the user and an agent: which remote writes must wait
//! because the user is editing the same thing, and the replies that wait for a rebuild.


use crate::cmd::{CmdSpec, Finish};
use crate::model::Part;
use crate::remote::{Response, REPLY_TIMEOUT};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::mpsc::Sender;
use std::time::Instant;

/// What the user is in the middle of.
#[derive(Clone, Copy, Debug, Default)]
pub struct EditState {
    /// the sketch open in the Sketcher
    pub sketch_open: Option<u32>,
    /// the feature whose definition dialog is open (also while picking edges or faces for it)
    pub feature_dialog: Option<u32>,
    /// a file browser, Help, About, Options or a menu is open
    pub modal: bool,
}

/// The features a write command changes.
pub fn targets(part: &Part, cmd: &str, args: &Value) -> Vec<u32> {
    let Some(id) = args["id"].as_u64().map(|i| i as u32) else { return vec![] };
    match cmd {
        "edit_feature" | "rename" | "suppress" | "hide" | "sketch_edit" => vec![id],
        "delete_feature" => part.dependents(id),
        _ => vec![],
    }
}

/// Why a command has to wait for the user, if it does. Reads never wait; writes wait while a
/// modal dialog or a feature dialog is open, and while the user sketches in what they change.
pub fn blocked(spec: &CmdSpec, targets: &[u32], st: &EditState) -> Option<String> {
    if !spec.writes {
        return None;
    }
    if st.modal {
        return Some("the user has a dialog open".into());
    }
    let busy = |t: u32| Some(format!("the user is editing feature {}: wait until they finish, or ask them", t));
    // Cancel in a feature dialog undoes the last step, so nothing may come in between; and
    // undo / redo must not take back the user's own steps while they edit
    if let Some(t) = st.feature_dialog {
        return busy(t);
    }
    if matches!(spec.name, "undo" | "redo") {
        if let Some(t) = st.sketch_open {
            return busy(t);
        }
    }
    targets.iter().find(|t| Some(**t) == st.sketch_open).and_then(|t| busy(*t))
}

struct Pending {
    id: u64,
    reply: Sender<Response>,
    finish: Finish,
    summary: Option<String>,
    since: Instant,
}

/// Replies waiting for the part to finish rebuilding, answered in order.
#[derive(Default)]
pub struct Queue {
    items: VecDeque<Pending>,
}

impl Queue {
    pub fn push(&mut self, id: u64, reply: Sender<Response>, finish: Finish, summary: Option<String>) {
        self.items.push_back(Pending { id, reply, finish, summary, since: Instant::now() });
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Answers what can be answered: everything, once the part is not rebuilding. Returns the
    /// summaries of the writes answered.
    pub fn poll(&mut self, mut part: Option<&mut Part>) -> Vec<String> {
        let mut done = vec![];
        while let Some(front) = self.items.front() {
            let resp = match part.as_deref_mut() {
                None => Response::err(front.id, "the part is no longer open"),
                Some(p) if p.is_building() => {
                    if front.since.elapsed() < REPLY_TIMEOUT {
                        break;
                    }
                    Response::err(front.id, "timed out waiting for the rebuild")
                }
                Some(p) => {
                    let it = self.items.pop_front().unwrap();
                    let r = match (it.finish)(p) {
                        Ok(v) => Response::ok(it.id, v),
                        Err(e) => Response::err(it.id, e),
                    };
                    done.extend(it.summary);
                    let _ = it.reply.send(r);
                    continue;
                }
            };
            let it = self.items.pop_front().unwrap();
            let _ = it.reply.send(resp);
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::{run, spec};
    use crate::model::*;
    use glam::DVec3;
    use serde_json::json;
    use std::sync::mpsc;

    fn st() -> EditState {
        EditState { sketch_open: None, feature_dialog: None, modal: false }
    }

    #[test]
    fn edits_to_open_sketch_blocked() {
        let s = EditState { sketch_open: Some(3), ..st() };
        assert!(blocked(spec("sketch_edit").unwrap(), &[3], &s).unwrap().contains("editing"));
        assert!(blocked(spec("sketch_edit").unwrap(), &[4], &s).is_none());
        let d = EditState { feature_dialog: Some(5), ..st() };
        assert!(blocked(spec("edit_feature").unwrap(), &[5], &d).is_some());
        assert!(blocked(spec("tree").unwrap(), &[], &EditState { modal: true, ..st() }).is_none());
    }

    #[test]
    fn feature_dialog_blocks_all_writes() {
        // Cancel in the dialog undoes the last step, which must still be the user's
        let d = EditState { feature_dialog: Some(5), ..st() };
        assert!(blocked(spec("add_feature").unwrap(), &[], &d).unwrap().contains("feature 5"));
        assert!(blocked(spec("edit_feature").unwrap(), &[7], &d).is_some());
        assert!(blocked(spec("undo").unwrap(), &[], &d).is_some());
        assert!(blocked(spec("faces").unwrap(), &[], &d).is_none());
    }

    #[test]
    fn undo_waits_while_sketching() {
        let s = EditState { sketch_open: Some(2), ..st() };
        assert!(blocked(spec("undo").unwrap(), &[], &s).unwrap().contains("feature 2"));
        assert!(blocked(spec("redo").unwrap(), &[], &s).is_some());
        assert!(blocked(spec("undo").unwrap(), &[], &st()).is_none());
        // other writes may go on while the user sketches something else
        assert!(blocked(spec("add_feature").unwrap(), &[], &s).is_none());
    }

    #[test]
    fn modal_blocks_writes() {
        let m = EditState { modal: true, ..st() };
        assert_eq!(blocked(spec("add_feature").unwrap(), &[], &m).as_deref(), Some("the user has a dialog open"));
    }

    #[test]
    fn delete_targets_include_dependents() {
        let mut p = Part::new("P");
        let s = p.add_feature(FeatureKind::Sketch(Sketch::new(crate::geom::Frame::xy(), "xy plane".into())));
        let pad = p.add_feature(FeatureKind::Pad { sketch: s, length: 5.0, symmetric: false, reverse: false });
        let t = targets(&p, "delete_feature", &json!({"id": s}));
        assert!(t.contains(&s) && t.contains(&pad));
        assert_eq!(targets(&p, "rename", &json!({"id": pad})), vec![pad]);
        assert!(targets(&p, "add_feature", &json!({})).is_empty());
    }

    fn box_part() -> (Part, u32) {
        let mut p = Part::new("B");
        let id = p.add_feature(FeatureKind::Primitive { prim: PrimKind::Box, pos: DVec3::ZERO, a: 10.0, b: 10.0, c: 10.0, axis: Axis3::Z, subtract: false });
        p.ensure_built();
        (p, id)
    }

    #[test]
    fn queue_waits_for_build() {
        let (mut p, id) = box_part();
        let o = run(&mut p, "edit_feature", &json!({"id": id, "set": {"a": 20.0}})).unwrap();
        let (tx, rx) = mpsc::channel();
        let mut q = Queue::default();
        q.push(9, tx, o.finish, o.summary);
        assert!(q.poll(Some(&mut p)).is_empty());
        assert!(rx.try_recv().is_err());
        p.ensure_built();
        let done = q.poll(Some(&mut p));
        assert_eq!(done, vec!["changed Box.1".to_string()]);
        let r = rx.try_recv().unwrap();
        assert!(r.ok && r.id == 9);
        assert!((r.result.unwrap()["build"]["volume"].as_f64().unwrap() - 2000.0).abs() < 1e-6);
        assert!(q.is_empty());
    }

    #[test]
    fn queue_fifo_and_no_part() {
        let (mut p, _) = box_part();
        let (tx, rx) = mpsc::channel();
        let mut q = Queue::default();
        for id in [1, 2] {
            let o = run(&mut p, "tree", &json!({})).unwrap();
            q.push(id, tx.clone(), o.finish, o.summary);
        }
        q.poll(None);
        let a = rx.try_recv().unwrap();
        let b = rx.try_recv().unwrap();
        assert_eq!((a.id, a.ok, b.id, b.ok), (1, false, 2, false));
    }
}
