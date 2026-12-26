# Live AI Co-Editing Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** While BetterCAD is open, an AI agent can read and change the open part through a local socket, using `bettercad ctl` or `bettercad mcp`, and gets build results and screenshots back.

**Architecture:**
- A GUI-free command layer (`cmd*.rs`) runs every part command against a `&mut Part`. It returns a deferred `finish` step, which runs once the background rebuild is done.
- A Unix-socket transport (`remote.rs`) carries newline-delimited JSON. `session.rs` holds the GUI-free sharing rules and the reply queue.
- `app_remote.rs` wires it all into `App` (undo, refusals, status, screenshots).
- `ctl.rs` and `mcp.rs` are thin clients of the socket. They are generated from the same command table.

**Tech Stack:** Rust 2021, std (`UnixListener`, `mpsc`, threads), serde/serde_json, glam, macroquad 0.4. No new dependencies.

**Spec:** `docs/superpowers/specs/2026-12-26-ai-live-editing-design.md`

**Running cargo:** the README's form is
`CARGO_BUILD_RUSTC=rustc CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=cc cargo …`.
On this NixOS machine the rustup binaries don't run. Use a nix toolchain instead (rustc ≥ 1.87 is needed, because fontdue uses `cast_signed`):
`nix --extra-experimental-features 'nix-command flakes' shell nixpkgs#cargo nixpkgs#rustc nixpkgs#gcc -c env CARGO_BUILD_RUSTC=rustc CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=cc cargo …`.
Below, `$CARGO` means whichever form works. The baseline is 41 passed and 1 ignored.

## Global Constraints

- No new crates. Base64 and JSON-RPC are written by hand.
- The socket, `ctl` and `mcp` are `cfg(unix)` only. On other platforms the app builds without them, and `ctl`/`mcp` print "not supported on this platform" and exit 2.
- Socket path: `$XDG_RUNTIME_DIR/bettercad/<pid>.sock`. Fallback: `/tmp/bettercad-<uid>/<pid>.sock`. The directory is created with mode 0700.
- Wire format: one JSON object per line.
  - Request: `{"id": n, "cmd": "...", "args": {...}}`
  - Response: `{"id": n, "ok": true, "result": ...}` or `{"id": n, "ok": false, "error": "..."}`
- A pending request gives up after 60 s.
- The listener runs in every window session except `--self-test` and `--screenshot`. There is no setting.
- Units are mm and degrees. 3D points are in part coordinates. Sketch points are in the sketch frame.
- Every write is exactly one undo step. A failed write leaves the document unchanged and pushes no undo step.
- Status bar: "Claude connected" while ≥ 1 client is connected. After each write: "Claude: <summary>".
- Claude never saves, opens, creates or exports documents.
- MCP tool names and argument schemas are exactly the command table's.
- Screenshot default size is 1024×768. Width and height must be in 64..=4096.
- The window must never block on the socket: the main loop only uses `try_recv`.

## Review Focus

1. **The app was killed and left a stale socket:** `ctl` must not hang. It removes the stale file, then reports "not running" (exit 2). Tested in Task 4.
2. **Garbage on the socket** (not JSON, missing `cmd`, unknown command): the client gets an error reply, the connection stays usable, and nothing panics. Tested in Tasks 1 and 4.
3. **A typo in a field name** (`edit_feature {"set":{"lenght":5}}`): it must be refused with the valid field names listed, never silently ignored. Tested in Task 1.
4. **The wrong id or the wrong kind of feature** (`sketch_edit` on a Pad, `edit_feature` on a sketch, an id that doesn't exist): a clear error and an unchanged part. Tested in Tasks 1 and 3.
5. **A screenshot of an empty part, or with absurd sizes** (`width: 0`, `width: 100000`): a size error, or a valid blank-background PNG, never a crash. Tested in Task 6.

---

## File map

| File | Responsibility |
|---|---|
| `src/cmd.rs` (new) | Command table; `run`/`run_sync`; feature commands; build report |
| `src/cmd_geom.rs` (new) | `body`, `faces`, `edges` queries and filters |
| `src/cmd_sketch.rs` (new) | `new_sketch`, sketch view, `sketch_edit` ops |
| `src/remote.rs` (new) | Socket paths, server thread, discovery, client `call`, wire types, base64 |
| `src/session.rs` (new) | `EditState`, `targets`, `blocked`, reply `Queue` (GUI-free) |
| `src/app_remote.rs` (new) | `impl App`: per-frame request handling, status/undo/redo, repair after writes, screenshots |
| `src/ctl.rs` (new) | `bettercad ctl` |
| `src/mcp.rs` (new) | `bettercad mcp` (JSON-RPC over stdio) |
| `src/main.rs` | Plain `fn main` that dispatches `ctl`/`mcp` before any window; start the server |
| `src/app.rs` | New `App` fields `remote`, `rqueue`, `shots` |
| `src/panels.rs:1160` | `draw_status` shows "Claude connected" |
| `src/model.rs:340` | Pull `Part::dependents(id)` out of `delete_feature` |
| `src/sketch.rs`, `src/sketcher.rs:1220` | Pull `check_new_shape` out of `add_shapes_as` |
| `.mcp.json`, `.claude/skills/bettercad/SKILL.md`, `README.md`, `scripts/remote-e2e.sh` | Docs, config, end-to-end check |

---

### Task 1: Command table and feature commands

**Files:**
- Create: `src/cmd.rs` (with `#[cfg(test)] mod tests`)
- Modify: `src/main.rs` (add `mod cmd;`), `src/model.rs:340-360` (`Part::dependents`)

**Interfaces:**
- Produces:
  - `pub struct CmdSpec { pub name: &'static str, pub help: &'static str, pub writes: bool, pub app_level: bool, pub schema: &'static str }`. `schema` is JSON Schema text.
  - `pub static COMMANDS: &[CmdSpec]`, listing every command in the spec: `status tree get_feature body faces edges add_feature edit_feature delete_feature rename suppress hide new_sketch sketch_edit undo redo screenshot`. `app_level` is true for `status undo redo screenshot`. `writes` is true for `add_feature edit_feature delete_feature rename suppress hide new_sketch sketch_edit undo redo`.
  - `pub fn spec(name: &str) -> Option<&'static CmdSpec>`
  - `pub type Finish = Box<dyn FnOnce(&mut Part) -> Result<Value, String>>;`
  - `pub struct Outcome { pub summary: Option<String>, pub finish: Finish }`. `summary` is `Some` for writes, e.g. `"added Pad.2"`, `"changed Pad.1"`, `"deleted Pad.1, EdgeFillet.1"`.
  - `pub fn run(part: &mut Part, cmd: &str, args: &Value) -> Result<Outcome, String>`. It makes the change now. `finish` reads results after the rebuild. It errors for unknown and `app_level` commands.
  - `pub fn run_sync(part: &mut Part, cmd: &str, args: &Value) -> Result<Value, String>`: runs `run`, then `part.ensure_built()`, then `finish`.
  - `pub fn build_report(part: &Part) -> Value`: `{"errors":[{"id","name","error"}], "bbox":{"min":[..],"max":[..]} | null, "volume": f64, "triangles": n}`.
  - `Part::dependents(&self, id: u32) -> Vec<u32>`: `id` plus everything that refers to it, transitively. `delete_feature` uses it.
  - Every write's `finish` result includes `"build": build_report(..)`. `add_feature` and `new_sketch` also return `"id"`.
- Write-command arguments:
  - `add_feature {kind}`: `kind` is `FeatureKind` serde JSON (`{"type":"Pad","sketch":1,"length":20,"symmetric":false,"reverse":false}`), and `Sketch` is refused (use `new_sketch`). For Pad, Pocket, Shaft and Groove, mark their sketch `hidden = true`, as `App::sketch_based` does. Drop `after` (the spec allows it).
  - `edit_feature {id, set}`: serialize the kind to a `Value`, merge the keys of `set` (a key that is missing from the current kind → error `unknown field 'x'; fields: a, b, c`; changing `"type"` → error), deserialize back, then `touch_id`. A sketch is refused: "use sketch_edit".
  - `delete_feature {id}`, `rename {id, name}`, `suppress {id, on}`, `hide {id, on}`.
- Read commands: `tree` gives `[{id,name,type,suppressed,hidden,error,refs}]`, where `type` is `type_name()`. `get_feature {id}` gives `{id,name,hidden,suppressed,kind}`. Task 3 extends this for sketches.

- [ ] **Step 1: Write the failing tests** in `src/cmd.rs`:
  - `table_schemas_parse`: every `COMMANDS[i].schema` parses as JSON with `"type":"object"`; names are unique; `spec("tree").is_some()`.
  - `add_pad_reports_volume`: add a Sketch with `Shape::Rect{cx:0,cy:0,w:40,h:30,r:0}` straight through `part.add_feature` (as in `model.rs` test `pad_pocket`). Then `run_sync(add_feature, {"kind":{"type":"Pad","sketch":s,"length":20,"symmetric":false,"reverse":false}})`. Expect `build.volume` ≈ 24000 (±1e-2), `build.errors` empty, a returned `id`, and the sketch now `hidden`.
  - `edit_feature_changes_length`: `set {"length":10}` → volume ≈ 12000.
  - `edit_feature_rejects_typo`: `set {"lenght":10}` → `Err` containing `"lenght"` and `"length"`. The part is unchanged (still 24000).
  - `edit_feature_rejects_sketch_and_type_change`: `edit_feature` on the sketch → Err containing `"sketch_edit"`. `set {"type":"Pocket"}` → Err.
  - `bad_ids_error`: `get_feature {"id":999}` → Err containing `"999"`. `run(part,"bogus",{})` → Err containing `"unknown command"`. `run(part,"status",{})` → Err (app-level).
  - `delete_reports_dependents`: delete the sketch → summary names both `Sketch.1` and `Pad.1`, and the tree is empty.
  - `tree_lists_errors`: a Pocket on an empty part → that row's `error` is non-null.
- [ ] **Step 2: Run** `$CARGO test cmd::` → expect a FAIL to compile (module missing).
- [ ] **Step 3: Implement** `src/cmd.rs` and `Part::dependents` to match the interfaces above. `mod cmd;` goes in `main.rs`.
- [ ] **Step 4: Run** `$CARGO test` → all pass (41 + new).
- [ ] **Step 5: Commit** `git add src/cmd.rs src/main.rs src/model.rs && git commit -m "Remote commands: table and feature commands"`

### Task 2: Geometry queries (`body`, `faces`, `edges`)

**Files:**
- Create: `src/cmd_geom.rs`. `cmd::run` dispatches `body|faces|edges` to it.

**Interfaces:**
- Consumes: `Part.cache.bodies`, `Mesh::from_solid`, `Mesh::{volume, face_plane, face_axis, tri_pts}`, `dressup::{sharp_edges, edge_ref, find_face}`, `FaceRef`, `EdgeRef`.
- Produces (called from `cmd::run` inside `finish`):
  - `pub fn mesh_before(part: &Part, before: Option<u32>) -> Result<Arc<Mesh>, String>`. With `None`: the finished mesh. With `Some(id)`: the body at `cache.bodies[index_of(id)-1]` (the same as `App::pre_mesh_for`). It errors if `id` is first or unknown.
  - `body {before?}` → the `build_report` fields for that mesh.
  - `faces {before?, normal?, limit?}` → `{"flat":[{"ref":{p,n},"area"}], "round":[{"axis_p","axis_d","r","area"}]}`. `ref.p` is the centroid of the face's **largest triangle**, so `find_face` finds it. `normal` keeps the flat faces with `n·normal > 0.999`. `limit` defaults to 200.
  - `edges {before?, parallel?, convex?, in_box?, near?, on_face?, limit?}` → `[{"a","b","convex","ref":EdgeRef}]`.
    - `parallel`: `"x"|"y"|"z"|[x,y,z]` (|d·v| > 0.999).
    - `in_box`: `{min,max}` (both ends inside).
    - `near`: `[x,y,z]` (only the single nearest edge).
    - `on_face`: `{p,n}` (n1 or n2 ≈ n, and both ends on that plane within 1e-3).

- [ ] **Step 1: Write the failing tests:**
  - `box_has_six_faces`: Box primitive a=10, b=20, c=30 → `faces.flat.len()==6`, the areas sum to 2200 (±1e-6 relative), and every `ref` passes `find_face(&mesh, &ref).is_some()`.
  - `box_vertical_edges`: `edges {"parallel":"z"}` → 4 entries, all `convex: true`.
  - `fillet_from_queried_edges`: take the `ref`s of the edges `{"parallel":"z"}`. `add_feature` a Fillet with radius 2 using them → no build errors, and the volume is less than 6000.
  - `edges_before_fillet`: `edges {"before": fillet_id, "parallel":"z"}` still returns 4.
  - `on_face_filter`: on the box, `edges {"on_face": <the ref from `faces {"normal":[0,0,1]}`>}` → 4 edges.
  - `before_first_feature_errors`: `body {"before": first_id}` → Err.
- [ ] **Step 2: Run** `$CARGO test cmd_geom::` → FAIL.
- [ ] **Step 3: Implement** to the interfaces above.
- [ ] **Step 4: Run** `$CARGO test` → PASS.
- [ ] **Step 5: Commit** `"Remote commands: body, faces and edges queries"`

### Task 3: Sketch commands

**Files:**
- Create: `src/cmd_sketch.rs`
- Modify: `src/sketch.rs` (add `pub fn check_new_shape(s: &Shape) -> Result<(), &'static str>`, moved from the validation at the top of `App::add_shapes_as`), `src/sketcher.rs:1220` (call it), `src/cmd.rs` (dispatch `new_sketch`, `sketch_edit`; `get_feature` on a sketch adds `sketch_view`)

**Interfaces:**
- Produces:
  - `new_sketch {on}`. `on` is `"xy"|"yz"|"zx"` (frames from `App::plane_frame(0|1|2)`, supports `"xy plane"` etc.), `{"plane": id}` (`Part::ref_plane_frame`, support = that feature's name), or `{"face":{p,n}}` (`Frame::from_normal`, support `"face"`). It returns `id`.
  - `pub fn sketch_view(s: &Sketch) -> Value` returns `{frame:{o,u,v}, elements:[{index,shape,construction,reference,key_points:[[x,y]..],handles:[[x,y]..]}], constraints:[{index,kind,a,b,c,value,reference,state}], status, regions}`.
    - `shape` is the `Shape` serde. `kind` is the `DimKind` serde name. `a/b/c` are `GRef` serde (`{"Elem":3}`, `{"Key":[3,1]}`, `"AxisH"`, `"AxisV"`, `"Origin"`).
    - `state` per constraint, from `analyze().dims`: `"under"|"ok"|"over"|"bad"` for `Under|Iso|Over|Bad`.
    - `status`: `"conflict"` if any element is Bad, else `"over"` if any is Over, else `"fully"` if all are Iso (and there is at least one), else `"under"`.
    - `regions`: `{"ok":true,"outer":n,"holes":m}`, or `{"ok":false,"error":msg}` from `Sketch::regions()`.
  - `sketch_edit {id, ops}`. It works on a **clone** of the sketch and writes it back only if every op succeeds. Then `refresh_refs()` and `part.touch_id(id)`. The result is `{"added":[[indices per add op]], "sketch": sketch_view, "build": …}`. Indices in later ops refer to the sketch *as it is after* the earlier ops.
  - Ops (`"op"` key). Every add takes `"construction"` (default false) and uses smart = true:
    - `add` with `shape`, which is one of:
      - `rect{x1,y1,x2,y2}` → `add_rectangle(lo,hi,false,..)`
      - `centered_rect{cx,cy,w,h}` → `add_rectangle(c-h/2,c+h/2,true,..)`
      - `polygon{cx,cy,r,n,rot?}` → `add_polygon`
      - `slot{x1,y1,x2,y2,r}` → `add_slot`
      - `circle{cx,cy,r}`, `line{x1,y1,x2,y2}`, `arc{cx,cy,r,a0,a1}`, `ellipse{cx,cy,a,b,rot?}`, `spline{pts,closed?}`, `point{x,y}`, `axis{x1,y1,x2,y2}` → `Sketch::push`
      - `three_point_arc{p1,p2,p3}` → `arc3`, then `push`
      - `profile{pts,closed?}` → one `push` per line segment (`push` auto-joins touching ends).

      Each shape must pass `check_new_shape` first.
    - `constrain{kind, refs:[GRef..], value?, reference?}` → `make_constraint`. `None` → error "that constraint does not apply to those items". Set `reference`. If `value` is given, set it and run `solve_edit(new index)`; otherwise run `solve()`. If the solve fails → error "cannot satisfy that constraint".
    - `set_dim{index, value}` → set the value, `solve_edit(index)`. On failure → error.
    - `remove_element{index}` → `Sketch::remove`. `remove_constraint{index}` → `dims.remove`.
    - `move_handle{elem, handle, to:[x,y]}`: this replaces the spec's `move_point`, because GUI drags work on handle points. It mirrors `sketcher.rs:724-737` (`set_handle`, `heavy` from `handle_params`, `solve_with`). If it fails → error "the constraints do not let it move there".

- [ ] **Step 1: Write the failing tests:**
  - `rect_is_four_constrained_lines`: `new_sketch {"on":"xy"}`, then `sketch_edit` with `rect` (0,0)-(40,30) → `added[0].len()==4`, 4 elements of type `"Line"`, ≥ 8 constraints (4 coincidence + 4 H/V), status `"under"`, `regions.ok`.
  - `dimension_drives_length`: `constrain {kind:"Length", refs:[{"Elem":0}], value:50}` → line 0 has length 50 (±1e-6).
  - `fully_constrained`: rect plus two lengths, plus the coincidence of the corner `{"Key":[0,0]}` with `"Origin"` → status `"fully"`.
  - `unreachable_value_refused_atomically`: one batch of `[add circle r=5, constrain Radius value=-3]` → Err, and the sketch has 0 elements afterwards (`get_feature`).
  - `batch_indices_shift`: rect, then in a second batch `[remove_element 0, constrain Length refs [{"Elem":0}] value 30]` → OK, with 3 lines.
  - `sketch_edit_on_pad_errors`: `sketch_edit {"id": pad_id, ...}` → Err containing `"not a sketch"`.
  - `pad_of_built_sketch`: a rect with 40/30 lengths, then `add_feature` Pad length 10 → volume ≈ 12000.
  - `sketch_on_face`: a box, then `new_sketch {"on":{"face": <the flat face ref from `faces {"normal":[0,0,1]}`>}}` → the sketch frame normal is (0,0,1), and the frame origin lies on that face.
- [ ] **Step 2: Run** `$CARGO test cmd_sketch::` → FAIL.
- [ ] **Step 3: Implement**, including moving `check_new_shape` (the existing Sketcher behaviour stays the same; the self-test still covers it).
- [ ] **Step 4: Run** `$CARGO test` → PASS.
- [ ] **Step 5: Commit** `"Remote commands: sketches"`

### Task 4: Socket transport

**Files:**
- Create: `src/remote.rs` (all `#[cfg(unix)]` apart from the base64 functions and the wire types)

**Interfaces:**
- Produces:
  - `#[derive(Serialize, Deserialize, Clone, Debug)] pub struct Request { pub id: u64, pub cmd: String, #[serde(default)] pub args: Value }`
  - `#[derive(Serialize, Deserialize, Clone, Debug)] pub struct Response { pub id: u64, pub ok: bool, #[serde(default, skip_serializing_if = "Option::is_none")] pub result: Option<Value>, #[serde(default, skip_serializing_if = "Option::is_none")] pub error: Option<String> }` with `Response::ok(id, v)` and `Response::err(id, msg)`
  - `pub struct Incoming { pub req: Request, pub reply: mpsc::Sender<Response> }`
  - `pub struct Server { pub rx: mpsc::Receiver<Incoming>, pub clients: Arc<AtomicUsize>, path: PathBuf }`. `Drop` removes the socket file.
  - `pub fn socket_dir() -> PathBuf`; `pub fn start_server() -> io::Result<Server>`; `pub fn start_server_at(path: &Path) -> io::Result<Server>`
  - `pub fn find_instance(pick: Option<u32>) -> Result<PathBuf, String>` and `pub fn find_instance_in(dir: &Path, pick: Option<u32>) -> Result<PathBuf, String>`.
    - They try each `*.sock`, newest mtime first. A socket that refuses to connect is deleted.
    - `pick` (or `BETTERCAD_INSTANCE`) chooses `<pid>.sock`.
    - If nothing answers → `Err("BetterCAD is not running: open it first")`.
  - `pub fn call(path: &Path, cmd: &str, args: Value) -> Result<Response, String>`: connect, send one request, read one line, 70 s read timeout.
  - `pub fn base64_encode(b: &[u8]) -> String`, `pub fn base64_decode(s: &str) -> Result<Vec<u8>, String>` (standard alphabet, with padding).
- Server behaviour:
  - There is one thread per connection, which bumps `clients` while it is open.
  - It reads lines. A line that fails to parse is answered directly with `Response::err(0, "bad request: …")`.
  - Otherwise it sends an `Incoming` and waits with `recv_timeout(60 s)`. On a timeout it answers `"BetterCAD took too long to answer"`.
  - The connection stays open for further lines.
  - `start_server` first deletes stale `*.sock` files in the directory (the same connect test as `find_instance_in`).

- [ ] **Step 1: Write the failing tests** (in a temp dir under `std::env::temp_dir()`):
  - `base64_roundtrip`: `""`, `"f"`, `"fo"`, `"foo"`, and bytes 0..=255 round-trip. `base64_encode(b"foo") == "Zm9v"`.
  - `request_reply_roundtrip`: `start_server_at`. A thread answers each `Incoming` with `Response::ok(id, json!({"echo": cmd}))`. `call(path,"tree",json!({}))` → `ok`, `result.echo=="tree"`.
  - `malformed_line_gets_error_and_connection_survives`: on a raw `UnixStream`, write `"not json\n"` → the reply has `ok:false` and contains "bad request". Then a valid request on the same stream → answered.
  - `stale_socket_removed`: create `<dir>/4242.sock` by binding and dropping a `UnixListener` *without* removing it → `find_instance_in(dir, None)` is Err containing "not running", and the file is gone.
  - `newest_instance_wins_and_pick_selects`: two servers → `None` picks the newer one; `Some(pid)` picks the named one.
  - `dir_mode_0700`: after `start_server_at` in a fresh subdir created by `ensure_dir`, the directory's mode & 0o777 == 0o700.
- [ ] **Step 2: Run** `$CARGO test remote::` → FAIL.
- [ ] **Step 3: Implement** to the interfaces above.
- [ ] **Step 4: Run** `$CARGO test` → PASS.
- [ ] **Step 5: Commit** `"Remote control socket"`

### Task 5: Sharing rules, reply queue, app wiring

**Files:**
- Create: `src/session.rs` (GUI-free, with tests), `src/app_remote.rs`
- Modify:
  - `src/main.rs`: a plain `fn main()`. `args[1]=="ctl"` → `std::process::exit(ctl::main(&args[2..]))`. `"mcp"` → `std::process::exit(mcp::main())`. Otherwise `macroquad::Window::from_config(window_conf(), amain())`, where `amain` is the old `async fn main` body. Until Tasks 7 and 8 exist, `ctl::main` and `mcp::main` are stubs that return 2. In `amain`, when neither `--self-test` nor `--screenshot` is given, set `app.remote = remote::start_server().ok()`.
  - `src/app.rs`: add `pub remote: Option<remote::Server>` and `pub rqueue: session::Queue` to `App`. Call `self.remote_frame()` at the end of `App::frame`.
  - `src/panels.rs:1160` `draw_status`: when `remote.clients > 0`, draw "Claude connected" at the right end of the status bar.

**Interfaces:**
- Produces (`session.rs`):
  - `pub struct EditState { pub sketch_open: Option<u32>, pub feature_dialog: Option<u32>, pub modal: bool }`
  - `pub fn targets(part: &Part, cmd: &str, args: &Value) -> Vec<u32>`: the `id` arg for `edit_feature rename suppress hide sketch_edit`, and `part.dependents(id)` for `delete_feature`. Otherwise empty.
  - `pub fn blocked(spec: &CmdSpec, targets: &[u32], st: &EditState) -> Option<String>`.
    - It returns `None` for non-writes.
    - With `modal` set, it returns `"the user has a dialog open"`.
    - When a target equals `sketch_open` or `feature_dialog`, it returns `"the user is editing <name or id>"`. The caller supplies the name; the function returns the id form, and `app_remote` swaps the name in.
  - `pub struct Queue`, with `pub fn push(&mut self, id: u64, reply: Sender<Response>, finish: Finish, summary: Option<String>)` and `pub fn poll(&mut self, part: Option<&mut Part>) -> Vec<String>`.
    - `poll` answers entries in FIFO order, only while `!part.is_building()`.
    - It returns the summaries of the answered writes.
    - It answers with `Err("timed out waiting for the rebuild")` after 60 s.
    - With `part == None`, every entry is answered with an error.
- Produces (`app_remote.rs`, `impl App`):
  - `pub fn edit_state(&self) -> EditState`
    - `sketch_open` comes from `self.sketch.feat`.
    - `feature_dialog` comes from `Dialog::Feature{id}`.
    - `modal` is true for `Dialog::File|Help|About|Options`, or when `menu_open` or `ctx_menu` is set.
  - `pub fn remote_frame(&mut self)`. It drains `remote.rx` with `try_recv`, and for each request:
    1. Unknown command → error.
    2. `blocked` → error.
    3. `app_level` commands → handled here (`status`, `undo`/`redo` via `do_undo`/`do_redo`, answered at once with `{"undo_steps","redo_steps"}`; `screenshot` → Task 6).
    4. Otherwise there must be `self.part_mut()`; if not → `"assembly commands are not supported yet: open a part, or edit a component's part"`.
    5. For writes: `let snap = self.doc.clone()`, then `cmd::run`.
       - `Ok`: push `snap` onto `undo` (cap 60, clear `redo`, `dirty = true`), call `after_remote_write()`, and queue the finish.
       - `Err`: `self.doc = snap` and reply with the error.
    6. Then `rqueue.poll(self.part_mut())`. For each returned summary, `self.say(&format!("Claude: {s}"))`.
  - `fn remote_status(&self) -> Value` returns `{document:"part"|"product", name, path, unsaved, workbench, building, editing:{sketch, feature_dialog, tool}, selection, undo_steps, redo_steps}`.
    - `selection` maps `Sel`:
      - `{"kind":"feature","id","name"}`
      - `{"kind":"face","p","n"}`, with p and n in part coordinates (as stored)
      - `{"kind":"plane","plane":"xy"|"yz"|"zx"}`
      - `{"kind":"component","id"}`
      - `{"kind":"none"}`
  - `fn after_remote_write(&mut self)` repairs only what no longer exists:
    - It leaves the Sketcher if `self.sketch`'s feature is gone.
    - It closes `Dialog::Feature` if its feature is gone.
    - It drops `sel` if it names a missing feature.
    - It clears `pre_mesh`.
    - It never closes dialogs that are still valid.

- [ ] **Step 1: Write the failing tests** (`session.rs`):
  - `edits_to_open_sketch_blocked`: `blocked(spec("sketch_edit"), &[3], &EditState{sketch_open:Some(3),..})` → `Some` containing "editing". Target `[4]` → `None`. `spec("tree")` with `modal: true` → `None`.
  - `modal_blocks_writes`: `add_feature` with `modal: true` → `Some("the user has a dialog open")`.
  - `delete_targets_include_dependents`: sketch plus pad; `targets(part,"delete_feature",{"id":sketch})` contains both ids.
  - `queue_waits_for_build`: a Box part after `run`/`edit_feature` (dirty) → `push`, then `poll` → nothing is received on the channel. Then `part.ensure_built()`, `poll` → the reply arrives with `ok:true`, and `poll` returned one summary.
  - `queue_fifo_and_no_part`: push 2 entries, then `poll(None)` → both are answered in order with `ok:false`.
- [ ] **Step 2: Run** `$CARGO test session::` → FAIL.
- [ ] **Step 3: Implement** `session.rs`, `app_remote.rs`, the `main.rs` restructure, and the `App` fields and status line.
- [ ] **Step 4: Run** `$CARGO test` → PASS. Run `$CARGO build --release` → OK. Run the GUI self-test (`./target/release/bettercad --self-test /tmp/claude-…/st.json` under Xvfb; see Task 9 for the environment) → same PASS count as before the change.
- [ ] **Step 5: Commit** `"Remote control in the app: sharing rules, undo, status"`

### Task 6: Screenshots

**Files:**
- Modify: `src/app_remote.rs`, `src/view.rs`

**Interfaces:**
- Consumes: `App::draw_scene`, `Renderer`, `View`, `quat_from_back_up`, the standard-view vectors that the View toolbar passes to `App::set_view` (reuse them; don't invent new ones).
- Produces:
  - `View::fitted(&self, b: &Aabb, rot: Quat, aspect: f32) -> View`: a copy fitted without animation. `fit`'s maths takes `aspect` as a parameter instead of `sw()/sh()`.
  - `screenshot {view?: "current"|"iso"|"front"|"back"|"top"|"bottom"|"left"|"right", width?, height?, edges?, realistic?}` → `{"png_base64", "width", "height", "view"}`.
    - The scene is rendered into a `render_target` (MSAA if macroquad 0.4 offers it) from a temporary `View`: `current` uses `self.view` with the aspect adjusted; named views use `fitted` on `scene_bbox()`.
    - The background is the normal viewport background.
    - `edges` and `realistic` override `show_edges` and `realistic` for this render only, and are restored afterwards.
    - The pixels are read **on the next frame** (the request is parked in `App::shots`), flipped vertically, and PNG-encoded with `Image::export_png` to a temp file that is read back and deleted.
    - Width or height outside 64..=4096 → error `"width and height must be between 64 and 4096"`.
    - The user's `self.view` must be identical before and after.

- [ ] **Step 1: Write the failing test** (`view.rs`): `fitted_does_not_animate_and_frames_box`. For a box (0..10)³ with aspect 2.0, `fitted` returns `anim == None`, `target` ≈ (5,5,5), and `rot` equal to the given one. The source view is unchanged.
- [ ] **Step 2: Run** `$CARGO test view::` → FAIL.
- [ ] **Step 3: Implement** `fitted` and the screenshot path.
- [ ] **Step 4: Run** `$CARGO test` → PASS. The end-to-end check (Task 9) covers the real render: a box part's `iso` screenshot decodes as a PNG of the requested size, and the centre pixel differs from the corner pixel. An empty part gives a valid PNG. `width: 0` gives the size error.
- [ ] **Step 5: Commit** `"Remote screenshots from any standard view"`

### Task 7: `bettercad ctl`

**Files:**
- Create: `src/ctl.rs`

**Interfaces:**
- Consumes: `remote::{find_instance, call, base64_decode}`, `cmd::{COMMANDS, spec}`.
- Produces:
  - `pub fn main(args: &[String]) -> i32`, with usage `ctl [--instance PID] [--out FILE] <command> [json-args]`, and `ctl --help`.
  - `pub fn parse(args: &[String]) -> Result<CtlArgs, String>`, where `pub struct CtlArgs { pub instance: Option<u32>, pub out: Option<PathBuf>, pub cmd: String, pub args: Value }`. `json-args` defaults to `{}` and must be a JSON object.
  - `--help` prints one line per `COMMANDS` entry (`name  help`), then the usage. It exits 0.
  - Success: the `result` is printed as pretty JSON. If `--out` is given and the result has `png_base64`, the decoded PNG is written there and `{"saved": path, "width", "height"}` is printed instead.
  - Exit codes: 0 for ok. 1 for an `ok:false` reply, an unknown command (checked locally, error lists close names), or bad JSON. 2 when there is no instance (message on stderr).

- [ ] **Step 1: Write the failing tests:**
  - `parse_full`: `["--instance","12","--out","a.png","screenshot","{\"view\":\"iso\"}"]` gives instance 12, out `a.png`, cmd `screenshot`, `args.view == "iso"`.
  - `parse_defaults_args`: `["tree"]` gives `args == {}`.
  - `parse_rejects_non_object`: `["tree","[1]"]` → Err.
  - `unknown_command_exit_1`: `main(&["bogus".into()]) == 1`.
  - `no_instance_exit_2`: with `XDG_RUNTIME_DIR` pointed at an empty temp dir, `main(&["tree".into()]) == 2`. Set the env var inside the test and run this test serially, e.g. by putting both env-var tests in one `#[test]`.
- [ ] **Step 2: Run** `$CARGO test ctl::` → FAIL.
- [ ] **Step 3: Implement** to the interfaces above.
- [ ] **Step 4: Run** `$CARGO test` → PASS. Run `./target/release/bettercad ctl --help` → it lists 17 commands and opens no window.
- [ ] **Step 5: Commit** `"bettercad ctl: command-line client"`

### Task 8: `bettercad mcp`

**Files:**
- Create: `src/mcp.rs`

**Interfaces:**
- Consumes: `cmd::COMMANDS`, `remote::{find_instance, call}`.
- Produces:
  - `pub fn main() -> i32`: reads stdin line by line, writes one JSON line per reply to stdout (flushing each), and sends logs only to stderr. It returns 0 on EOF.
  - `pub fn handle(msg: &Value, call: &mut dyn FnMut(&str, Value) -> Result<Value, String>) -> Option<Value>`. It returns `None` for notifications (no `id`).
    - `initialize` → `{protocolVersion, capabilities:{tools:{}}, serverInfo:{name:"bettercad", version: env!("CARGO_PKG_VERSION")}}`. `protocolVersion` echoes the client's version if it is in `["2025-06-18","2025-03-26","2024-11-05"]`, and is `"2025-06-18"` otherwise.
    - `ping` → `{}`.
    - `tools/list` → `{tools:[{name, description: help, inputSchema: parsed schema}]}`, one per `COMMANDS` entry.
    - `tools/call {name, arguments}` → `call(name, arguments or {})`.
      - `Ok(v)` with `png_base64` → `content:[{type:"image", data, mimeType:"image/png"}, {type:"text", text:"<w>×<h> screenshot (<view>)"}]`.
      - `Ok(v)` otherwise → `content:[{type:"text", text: pretty(v)}]`.
      - `Err(e)` (including an unknown tool) → `content:[{type:"text", text:e}], isError:true`.
    - Any other method → JSON-RPC error `-32601` "method not found". A line that isn't JSON → error `-32700` with `id: null`.
  - The real `call` runs `find_instance(env pick)` and then `remote::call` on every call (so it survives app restarts). `Response.ok == false` → `Err(error)`.

- [ ] **Step 1: Write the failing tests** (with a fake `call`):
  - `initialize_echoes_known_version`: `"2025-03-26"` is echoed. `"1999-01-01"` → `"2025-06-18"`. `serverInfo.name == "bettercad"`.
  - `notification_has_no_reply`: `{"jsonrpc":"2.0","method":"notifications/initialized"}` → `None`.
  - `tools_list_matches_table`: the length equals `COMMANDS.len()`, and every `inputSchema.type == "object"`.
  - `call_text_and_image`: the fake returns `{"a":1}` → a text content containing `"a"`. The fake returns `{"png_base64":"AAAA","width":64,"height":64,"view":"iso"}` → `content[0].type == "image"`.
  - `call_error_is_tool_error`: the fake returns `Err("BetterCAD is not running: open it first")` → `isError == true`, and the text matches.
  - `unknown_method_and_bad_json`: `{"id":1,"method":"foo"}` → `error.code == -32601`. `handle_line("{")` → `-32700`. Add `pub fn handle_line(line: &str, call: …) -> Option<String>` to wrap the parsing.
- [ ] **Step 2: Run** `$CARGO test mcp::` → FAIL.
- [ ] **Step 3: Implement** to the interfaces above.
- [ ] **Step 4: Run** `$CARGO test` → PASS. Then `printf '{"jsonrpc":"2.0","id":1,"method":"tools/list"}\n' | ./target/release/bettercad mcp` → one JSON line with 17 tools.
- [ ] **Step 5: Commit** `"bettercad mcp: MCP server over stdio"`

### Task 9: Skill, MCP config, README, end-to-end check

**Files:**
- Create: `.mcp.json`, `.claude/skills/bettercad/SKILL.md`, `scripts/remote-e2e.sh`
- Modify: `README.md` (a new "Working with an AI" section after "Command line"; add `ctl`/`mcp` rows to the command-line table; add the new files to the Development file table)

**Content decisions:**
- `.mcp.json`: `{"mcpServers":{"bettercad":{"command":"./target/release/bettercad","args":["mcp"]}}}`. The README says to build the release binary first.
- `SKILL.md`:
  - Frontmatter: `name: bettercad`, plus a description saying to use it when the user has BetterCAD open and wants help creating or changing the model.
  - Body sections:
    - **the working loop:** `status` → `tree` → change → read `build.errors` in the reply → `screenshot` to look;
    - **units and frames:** mm and degrees; sketch coordinates are in the sketch frame from `get_feature`;
    - **sketch indices:** element indices and key points, `GRef` JSON forms, and how indices shift within a batch;
    - **picking geometry:** edges and faces through `edges`/`faces` filters, or from `status.selection`;
    - **sharing:** refusals mean the user is busy (wait or ask); never save;
    - **worked example:** an 80×50×10 plate with a Ø20 through-pocket in the centre and 5 mm fillets on the four vertical edges, as exact `ctl` lines;
    - **naming:** MCP tool names = `ctl` command names.
- `scripts/remote-e2e.sh BIN`:
  - It starts `Xvfb :97`, then `BIN` on `DISPLAY=:97` with `XDG_RUNTIME_DIR` set to a fresh temp dir.
  - It waits up to 20 s for `BIN ctl status` to succeed, then runs the worked example from the skill.
  - It asserts: `build.errors` is empty; `body.volume` (expected ≈ 36 644 = 80·50·10 − π·10²·10 − 4·(25 − 25π/4)·10) lies between 36 000 and 37 000; `screenshot {"view":"iso"}` with `--out` writes a PNG whose first 8 bytes are the PNG signature; `screenshot {"width":0}` exits 1; `undo` then `tree` shows one fewer feature.
  - It kills both processes. On NixOS, run it inside a nix shell that provides `libGL`, `libX11` and `libXi` on `LD_LIBRARY_PATH` (document this at the top of the script).

- [ ] **Step 1:** Write `scripts/remote-e2e.sh` (the failing check: it fails until the docs' worked example is right).
- [ ] **Step 2: Run** `$CARGO build --release && scripts/remote-e2e.sh ./target/release/bettercad` → expect it to fail before the example is written, then iterate until every assertion passes.
- [ ] **Step 3:** Write `SKILL.md` (with the example matching the script exactly), `.mcp.json` and the README section.
- [ ] **Step 4: Run** the e2e script → all assertions PASS. Run `$CARGO test` → PASS. Run the GUI `--self-test` → the same PASS count as the baseline.
- [ ] **Step 5: Commit** `"AI co-editing: skill, MCP config, README, end-to-end check"`
