//! The running app's side of remote control: requests from the socket are run here, between
//! frames, on the document the user has open.

use crate::app::*;
use crate::cmd;
use crate::model::*;
use crate::remote::{Incoming, Response};
use crate::session::{self, EditState};
use serde_json::{json, Value};

const PLANES: [&str; 3] = ["xy", "yz", "zx"];

impl App {
    /// What the user is in the middle of, for deciding which remote writes must wait.
    pub fn edit_state(&self) -> EditState {
        EditState {
            sketch_open: self.sketch.as_ref().map(|s| s.feat),
            feature_dialog: match self.dialog {
                Dialog::Feature { id, .. } => Some(id),
                _ => None,
            },
            modal: matches!(self.dialog, Dialog::File(_) | Dialog::Help | Dialog::About | Dialog::Options) || self.menu_open.is_some() || self.ctx_menu.is_some(),
        }
    }

    /// Runs the requests that came in since the last frame and answers those that are ready.
    pub fn remote_frame(&mut self) {
        let mut incoming = vec![];
        if let Some(srv) = &self.remote {
            while let Ok(i) = srv.rx.try_recv() {
                incoming.push(i);
            }
        }
        for inc in incoming {
            self.remote_request(inc);
        }
        let mut q = std::mem::take(&mut self.rqueue);
        let done = q.poll(self.part_mut());
        self.rqueue = q;
        for s in done {
            self.say(&format!("Claude: {}", s));
        }
    }

    fn remote_request(&mut self, inc: Incoming) {
        let Incoming { req, reply } = inc;
        let id = req.id;
        let fail = |msg: String| {
            let _ = reply.send(Response::err(id, msg));
        };
        let Some(sp) = cmd::spec(&req.cmd) else {
            return fail(format!("unknown command '{}'", req.cmd));
        };
        let args = if req.args.is_null() { json!({}) } else { req.args.clone() };
        let st = self.edit_state();
        let tg = self.part().map(|p| session::targets(p, &req.cmd, &args)).unwrap_or_default();
        if let Some(why) = session::blocked(sp, &tg, &st) {
            // name the feature the user is editing
            let named = tg.iter().find(|t| Some(**t) == st.sketch_open || Some(**t) == st.feature_dialog).and_then(|t| self.part().and_then(|p| p.feature(*t)).map(|f| (*t, f.name.clone())));
            let why = match named {
                Some((t, n)) => why.replace(&format!("feature {}", t), &format!("{} (feature {})", n, t)),
                None => why,
            };
            return fail(why);
        }
        match req.cmd.as_str() {
            "status" => {
                let _ = reply.send(Response::ok(id, self.remote_status()));
            }
            "undo" | "redo" => {
                let undo = req.cmd == "undo";
                if (undo && self.undo.is_empty()) || (!undo && self.redo.is_empty()) {
                    return fail(format!("nothing to {}", req.cmd));
                }
                if undo {
                    self.do_undo();
                } else {
                    self.do_redo();
                }
                self.say(&format!("Claude: {} the last step", if undo { "undid" } else { "redid" }));
                let _ = reply.send(Response::ok(id, json!({"undo_steps": self.undo.len(), "redo_steps": self.redo.len()})));
            }
            "screenshot" => self.remote_screenshot(id, &args, reply),
            name => {
                if self.part().is_none() {
                    return fail("assembly commands are not supported yet: open a part, or edit a component's part".into());
                }
                let snap = sp.writes.then(|| self.doc.clone());
                match cmd::run(self.part_mut().unwrap(), name, &args) {
                    Ok(o) => {
                        if let Some(snap) = snap {
                            // one undo step, like the user's own changes
                            self.undo.push(snap);
                            if self.undo.len() > 60 {
                                self.undo.remove(0);
                            }
                            self.redo.clear();
                            self.dirty = true;
                            self.after_remote_write();
                        }
                        self.rqueue.push(id, reply, o.finish, o.summary);
                    }
                    Err(e) => {
                        if let Some(snap) = snap {
                            self.doc = snap;
                        }
                        fail(e)
                    }
                }
            }
        }
    }

    /// Repairs what a remote change took away: the Sketcher or a dialog on a deleted feature,
    /// a selection of one. Everything still valid stays as the user left it.
    fn after_remote_write(&mut self) {
        let exists = |a: &App, id: u32| a.part().map_or(false, |p| p.feature(id).is_some());
        if let Some(fid) = self.sketch.as_ref().map(|s| s.feat) {
            if !exists(self, fid) {
                if let Some(sk) = self.sketch.take() {
                    let (r, t, d) = sk.prev_view;
                    self.view.animate_to(r, t, d);
                }
            }
        }
        if let Dialog::Feature { id, .. } = self.dialog {
            if !exists(self, id) {
                self.dialog = Dialog::None;
            }
        }
        if let Sel::Feature(id) = self.sel {
            if !exists(self, id) {
                self.sel = Sel::None;
            }
        }
        self.pre_mesh = None;
    }

    fn remote_status(&self) -> Value {
        let v3 = cmd::v3;
        let selection = match self.sel {
            Sel::Feature(id) => json!({"kind": "feature", "id": id, "name": self.part().and_then(|p| p.feature(id)).map(|f| f.name.clone())}),
            Sel::Face { p, n, .. } => json!({"kind": "face", "p": v3(p), "n": v3(n)}),
            Sel::Plane(i) => json!({"kind": "plane", "plane": PLANES[(i as usize).min(2)]}),
            Sel::Comp(id) => json!({"kind": "component", "id": id}),
            Sel::Root => json!({"kind": "root"}),
            Sel::Constraint(i) => json!({"kind": "constraint", "index": i}),
            Sel::None => json!({"kind": "none"}),
        };
        let st = self.edit_state();
        json!({
            "document": if matches!(self.doc, Doc::Part(_)) { "part" } else { "product" },
            "name": self.doc_name(),
            "path": self.path,
            "unsaved": self.dirty,
            "workbench": self.workbench(),
            "building": self.part().map_or(false, |p| p.is_building()),
            "editing": {"sketch": st.sketch_open, "feature_dialog": st.feature_dialog, "dialog_open": st.modal, "tool": format!("{:?}", self.tool)},
            "selection": selection,
            "undo_steps": self.undo.len(),
            "redo_steps": self.redo.len(),
        })
    }

    fn remote_screenshot(&mut self, id: u64, _args: &Value, reply: std::sync::mpsc::Sender<Response>) {
        let _ = reply.send(Response::err(id, "screenshots are not available yet"));
    }
}
