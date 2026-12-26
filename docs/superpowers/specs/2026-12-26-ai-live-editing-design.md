# Live co-editing with an AI: control socket, `bettercad ctl`, MCP server

Date: 2026-12-26
Status: draft for approval

## Intent

The user wants to open a model in BetterCAD and work on it together with Claude (or any
AI agent running in a terminal) at the same time. The user works in the window. Claude makes
changes from the terminal, and those changes appear in the open document straight away. Claude
gets feedback on every change: did it rebuild, what errors came up, what the part measures and
what it looks like.

Today Claude could only hand-write `.bcpart` JSON. That route is fragile: constraints point
at sketch elements by array index, and fillets find edges by a stored midpoint and normals. It
is also blind, because nothing reports whether a feature built. And it can't share an open
document: reloading the file throws away the user's undo history and any unsaved work.

## Goals

- While BetterCAD runs, an agent can read and change the **open** document without the
  user doing anything.
- Every change is visible in the window right away and is one undo step. Ctrl+Z undoes
  Claude's changes the same way it undoes the user's.
- Every change returns its result: rebuild errors, bounding box and volume. The reply waits
  until the background rebuild has finished.
- Claude can see the model: a screenshot of the user's current view, or of a named view,
  without moving the user's camera.
- Claude can see what the user has selected, so "round this edge" works with the user
  pointing and Claude acting.
- Three ways in, all backed by **one** command table:
  1. a local socket in the running app,
  2. `bettercad ctl <command> [json-args]`, a command-line client,
  3. `bettercad mcp`, an MCP server over stdio that forwards to the socket.
- A skill file in the repo, so a fresh Claude session knows how to use all of this.

## Non-goals (for now)

- Assemblies. Part commands work on the part being edited. In an assembly, that is the
  active component's part (`App::part_mut()`). Product-level commands (components, assembly
  constraints, Update) come later.
- Opening, saving, creating or exporting documents. Saving stays the user's job.
- Reordering features, unless the model already supports it cheaply.
- Remote or network access. Only local processes of the same user can connect.
- Windows and macOS support for the socket. It is compiled for `cfg(unix)` only. On other
  platforms the app builds and runs without it.

## Anti-goals (a failure even if it technically works)

- Claude's changes corrupt or silently discard what the user is in the middle of.
- Claude edits without seeing the outcome, e.g. a feature that fails to build is reported as
  success.
- `ctl`, MCP and the skill drift apart and describe different commands.
- The window stutters or freezes while it waits on the socket.

## Constraints from the existing code

- The modelling core (`model`, `geom`, `sketch`, `dims`, `dressup`, `measure`) does not use
  macroquad. `App` (in `app.rs`) does, and it needs a GL context.
- Rebuilds run in a background thread. `Part::poll_build()` is called every frame, and
  `Part::is_building()` tells whether a rebuild is still running.
- Undo works on whole-document snapshots: `App::checkpoint()` pushes `doc.clone()`. After
  undo or redo, `after_history()` repairs the UI state.
- Sketch helpers that behave like the GUI tools already exist: `Sketch::add_rectangle`,
  `add_polygon`, `add_slot`, `push`, `make_constraint`, `solve`, `analyze`.
- `main` is `#[macroquad::main]`, so the window opens before the arguments are read. The
  `ctl` and `mcp` subcommands must branch off **before** any window is created. That means a
  plain `fn main()` that dispatches the subcommands and otherwise starts macroquad
  (`macroquad::Window::from_config`).
- The only dependencies are serde, serde_json, glam and macroquad. Prefer std (`UnixListener`,
  `mpsc`, threads). Base64 for PNG images is small enough to write by hand.

## Approaches considered

| | Approach | Trade-off |
|---|---|---|
| A | Claude edits the file on disk; the app watches it and reloads | Least code. But reloading loses undo, selection and unsaved work, concurrent edits overwrite each other, and Claude can't see the user's view or selection. |
| **B** | **The running app takes commands on a local socket; `bettercad ctl` is the client** | One live document, real undo, the user's selection and view are readable. Needs a command layer inside the app. |
| C | MCP server | Typed tools and real images for Claude. It is a thin layer on B, not an alternative to it. |

**Chosen: B and C together.** The user picked B and then asked for C to be included. C
forwards to B, so both share the command table.

## Design

### Architecture

```
 Claude ──MCP stdio──▶ bettercad mcp ─┐
 Claude ──Bash──────▶ bettercad ctl ─┤ newline-delimited JSON
                                      ▼
                      Unix socket (in the running BetterCAD)
                                      │ listener thread per connection
                                      ▼  mpsc: (Request, reply Sender)
                      main loop: App::frame() drains requests,
                      runs them against App, replies now or later
```

- **Socket path:** `$XDG_RUNTIME_DIR/bettercad/<pid>.sock`. If `XDG_RUNTIME_DIR` is unset,
  use `/tmp/bettercad-<uid>/<pid>.sock`. The directory is created with mode 0700. The socket
  is removed on exit, and stale sockets (no process with that pid) are cleaned up at startup.
- **Discovery:** `ctl` and `mcp` connect to the single live instance. If there are several,
  they pick the most recently started one. `--instance <pid>` (or `BETTERCAD_INSTANCE`)
  chooses one explicitly.
- **Always on:** the listener starts with every window session (not in `--self-test` or
  `--screenshot` runs). There is no setting.
- **Wire format:** one JSON object per line.
  - Request: `{"id": 1, "cmd": "tree", "args": {...}}`
  - Response: `{"id": 1, "ok": true, "result": ...}` or `{"id": 1, "ok": false, "error": "..."}`
  - A screenshot result carries `{"png_base64": "..."}`.
- **No blocking in the frame:** the main loop only uses `try_recv`. A request that has to
  wait (for a rebuild, or for a frame to render before a screenshot) is parked in a pending
  list with its reply sender, and is answered on a later frame. A pending request gives up
  after 60 s.
- **Visible presence:** while at least one client is connected, the status bar shows
  "Claude connected". Each change sets the status line to say what happened, e.g.
  "Claude: added Pad.2".

### Command table

All three front ends use one table, defined once in Rust (e.g. `src/remote.rs`). Each entry
has: name, a one-line description, a JSON Schema for its arguments, and whether it writes.
`ctl --help` and MCP `tools/list` are generated from it, and the skill file describes the
same commands.

Units are millimetres and degrees. 3D positions are in the part's coordinates. Sketch
positions are 2D in that sketch's frame, which `get_feature` reports.

**Read (never refused):**

- `status`: document kind and name, file path, unsaved changes, workbench, whether a rebuild
  is running, what the user is editing (open sketch id, open feature dialog id, active tool),
  and the **current selection**. A selected face is given as `{p, n}` in part coordinates,
  ready to pass to the commands that take a face.
- `tree`: features in order, each with `{id, name, type, suppressed, hidden, error, refs}`.
- `get_feature {id}`: the feature's full settings, in the same JSON form as the `.bcpart`
  file (`FeatureKind` serde). For a sketch it adds:
  - the frame;
  - the elements, each with index, kind, parameters, construction and reference flags, and
    numbered key points (these are the indices `GRef::Key` uses);
  - the constraints, each with index, kind, references, value and whether it is satisfied;
  - the status from `analyze()` (under, fully or over-constrained, or conflicting);
  - whether the sketch forms closed regions.
- `body {before?: id}`: bounding box, volume and triangle count of the finished body, or of
  the body just before feature `id`.
- `faces {before?: id, filter?}`: flat faces `{p, n, area}` and round faces
  `{axis_p, axis_d, r}`. Each comes with a `ref` that can be pasted straight into Draft,
  Shell, Thickness, a sketch support or a RefPlane.
- `edges {before?: id, filter?}`: sharp edges `{a, b, convex}`, each with a ready-made
  `EdgeRef` for Fillet and Chamfer.
  - The filter can narrow by a bounding box, a direction (parallel to x/y/z or a vector),
    convex or concave, or "nearest to point p".
  - `before` matters because a fillet's edges belong to the body *before* that fillet, the
    same as `App::pre_mesh_for`.

**Write (one undo step per call):**

- `add_feature {kind, after?}`: any non-sketch `FeatureKind` in its serde JSON form. It is
  appended at the end, or inserted after feature `after` if the model allows that cheaply
  (otherwise the builder may leave `after` out). Returns the new id and the rebuild result.
- `edit_feature {id, set}`: a merge of the given fields into the feature's settings, e.g.
  `{"length": 25}` for a Pad.
- `delete_feature {id}`: returns what `Part::delete_feature` reports about the features that
  depended on it.
- `rename {id, name}`, `suppress {id, on}`, `hide {id, on}`.
- `new_sketch {on}`, where `on` is one of:
  - `"xy" | "yz" | "zx"`,
  - `{"plane": <RefPlane id>}`,
  - `{"face": {p, n}}`, the same face-sketch path the GUI uses (`App::sketch_on_face`
    logic, without opening the Sketcher).

  Returns the sketch id.
- `sketch_edit {id, ops: [...]}`: a batch of sketch operations applied in order, then
  solved. The whole batch is one undo step, and if any op fails, none of them is applied.
  The ops:
  - `add`: `rect`, `centered_rect`, `circle`, `line`, `arc`, `three_point_arc`, `polygon`,
    `slot`, `ellipse`, `spline`, `profile`, `point` or `axis`, plus `construction`. Each
    goes through the same helpers as the GUI tools, so a rectangle becomes four joined lines
    with H/V constraints. The op returns the new element indices.
  - `constrain {kind, refs, value?, reference?}`: built with `make_constraint` and solved. A
    value the solver can't reach is refused, exactly as in the GUI.
  - `set_dim {index, value}`: changes a dimension's value.
  - `remove_element {index}` and `remove_constraint {index}`.
  - `move_point {elem, key, to}`: a drag, which the constraints limit just as they limit a
    drag in the GUI.

  The reply is the updated sketch, in the same form as `get_feature`.
- `undo`, `redo`: the same as Ctrl+Z / Ctrl+Y. These undo *anyone's* last step, which is
  intended, because the history is shared.

**Look:**

- `screenshot {view?, width?, height?, edges?, realistic?}`
  - `view` is one of `current`, `iso`, `front`, `back`, `top`, `bottom`, `left`, `right`.
    Default `current`.
  - The viewport only (no toolbars), rendered offscreen at the requested size (default
    1024×768) from a temporary camera. Named views are fitted to the part. **The user's
    camera and window are untouched.**
  - Returns a PNG.

### Sharing the document with the user

Requests run between frames, on the main thread, so they never race the UI. The rules:

- **Read commands** always run.
- A **write** to feature X is refused with "the user is editing X" when the user has:
  - the Sketcher open on X,
  - a feature dialog open for X, or
  - a dress-up pick in progress for X.

  Nothing changes in that case.
- **While any feature dialog is open, every write waits** (changed during the build): Cancel
  in a feature dialog undoes the last step, which must still be the user's. For the same
  reason, `undo` and `redo` wait while the Sketcher is open.
- **Writes to other features** go through. After any write, the app runs the same repair as
  after undo or redo (`after_history`-style): drop the selection and drags that no longer
  exist, and close the Sketcher if its sketch was deleted.
- While a **modal dialog** is open (file browser, Help, About, Options), writes are refused
  with "the user has a dialog open". Reads still work.
- If the document is an assembly with no active component, part commands are refused with a
  message saying that assembly commands aren't supported yet.

### `bettercad ctl`

`bettercad ctl <command> [json-args]`, e.g. `bettercad ctl edit_feature '{"id":4,"set":{"length":25}}'`.

- It prints the JSON result to stdout, and exits with 1 on `ok: false` or 2 when no
  BetterCAD instance is running (with a message that says so).
- `--out file.png` saves a screenshot to a file instead of printing base64.
- `bettercad ctl --help` lists the commands, generated from the table.

### `bettercad mcp`

An MCP server over stdio (JSON-RPC 2.0, newline-delimited), written by hand with serde_json.

- It handles `initialize`, `notifications/initialized`, `ping`, `tools/list` and
  `tools/call`. Other requests get the standard "method not found" error.
- Tools are generated from the command table, with the same names and argument schemas.
- A screenshot returns MCP image content (`{"type":"image","data":<base64>,"mimeType":"image/png"}`).
  Everything else returns the result JSON as text.
- A command error, or no running instance, returns `isError: true` with a plain message such
  as "BetterCAD is not running: open it first". The server does not crash.
- It connects to the app per call (or reconnects when the connection drops), so it survives
  the app being restarted.
- The repo gets a `.mcp.json` that runs the release binary with `mcp`. The README explains
  building it first.

### Skill file

`.claude/skills/bettercad/SKILL.md` covers:

- when to use it (the user has BetterCAD open and wants help with the model);
- the working loop: `status` → `tree` → change → check the errors in the reply → `screenshot`
  to look;
- units and frames, and how sketch element indices and key points work;
- how to pick edges and faces with `edges`/`faces` and their filters, or from the user's
  selection;
- one worked example: a plate with a pocket and filleted corners.

It names both the MCP tools and the `ctl` equivalents. The README gets a short section on
working with an AI.

### Testing

- Unit tests for the command executor without a window. Keep the part-level logic in
  functions that take `&mut Part` (or the sketch), so they can be tested the way the model
  tests already are: add a sketch, constrain it, pad it, fillet edges found with the `edges`
  filter, check volume and errors, check that a refused write changes nothing.
- Unit tests for the JSON-RPC layer of the MCP server: initialize, tools/list, a call
  against a fake socket.
- An end-to-end check under `xvfb-run`: start the app, run a short `ctl` script, check the
  results and the screenshot file.

## Left to the builder

- Module layout (e.g. `remote.rs` for the socket and table, `commands.rs` for execution).
- How the offscreen screenshot is rendered (a macroquad render target with a temporary
  camera is the expected route).
- The exact JSON shapes of replies, as long as they carry what is listed above.
- Whether `add_feature` supports `after` (see above).
- The `faces`/`edges` filter details beyond the ones listed.

## Calls made without asking the user

- The socket is always on, with no setting. It is limited to the user's own account through
  a 0700 directory.
- Writes to a feature the user is editing are refused, not merged.
- Claude never saves.
- Parts first. Assemblies are out of scope for this round.
- The skill lives in the repo (`.claude/skills/`), so it travels with the project.
