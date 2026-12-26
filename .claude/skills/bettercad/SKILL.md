---
name: bettercad
description: Use when the user has BetterCAD open and wants help creating or changing the part they are working on (sketches, pads, pockets, fillets, any feature), or asks you to look at, measure or check their model. Works on the live document through the bettercad MCP tools or `bettercad ctl`.
---

# Working on the open BetterCAD model

BetterCAD listens on a local socket while it is open. Every command acts on the document
the user has open, right away: they see each change in the window, and Ctrl+Z undoes it.
The MCP tools (`bettercad` server, see `.mcp.json`) and `bettercad ctl <command> '<json>'`
are the same commands with the same arguments. Use whichever is available. With ctl, run
the binary the user runs (usually `./target/release/bettercad`); `ctl --help` lists the commands.

## Which window

The user may have more than one BetterCAD open, each with its own part. `instances` lists them:
the process id of each, what it has open, and which one is the default (the most recently
started). Every other command takes an optional `instance` with a pid from that list; with ctl
it is `--instance PID`. Without it, commands go to the default window — so if two are open, call
`instances` first and say which part you are working on, instead of guessing.

## The loop

1. `status`: what is open, the workbench, what the user is editing, and **what they have
   selected**. When they say "this face", read the face's `{p, n}` from `selection`.
2. `tree`: the features with their ids, types and rebuild errors.
3. Change something. Every write answers once the part has rebuilt, with
   `build: {errors, bbox, volume, triangles}`. **Read `build.errors` every time.** If a
   feature is listed there, it did not work. Fix it or undo it.
4. `screenshot` (`{"view": "iso"}`, or `front|back|top|bottom|left|right|current`) to look.
   The user's camera never moves. With ctl add `--out file.png` and open the file.

## Sharing the document

- If a write comes back with "the user is editing …" or "the user has a dialog open",
  they are busy with that feature. Wait or ask them; don't retry in a loop. Reads always work.
- **Never save.** There is no save command. Saving is the user's job; tell them when the model
  is ready.
- Each write is one undo step. `undo` / `redo` act on the shared history, which may hold the
  user's own steps too: only undo what you just did.
- Assemblies: only the part of the component being edited is reachable.

## Units and coordinates

- Millimetres and degrees.
- 3D points `[x, y, z]` are in part coordinates.
- Sketch points are 2D in the sketch's own frame. `get_feature` on a sketch returns
  `sketch.frame` (`o`, `u`, `v`): a sketch point (x, y) sits at `o + x·u + y·v`.
- `new_sketch` with `"xy"`, `"yz"` or `"zx"`, `{"plane": id}` (a Plane feature) or
  `{"face": {"p": [..], "n": [..]}}` (a flat face from `faces` or from the selection).

## Features

`add_feature {"kind": …}` takes the feature in its file form, tagged by `"type"`:

| type | fields |
|---|---|
| `Pad` | `sketch, length, symmetric, reverse` |
| `Pocket` | `sketch, depth, through, reverse` |
| `Shaft`, `Groove` | `sketch, angle, axis_h` (turns about the sketch's axis element; without one about its V axis, or H if `axis_h`) |
| `Hole` | `pos, dir, diameter, depth, through, htype` (0 simple, 1 counterbored, 2 countersunk), `d2, depth2, angle2` |
| `Primitive` | `prim` (`Box`, `Cylinder`, `Sphere`), `pos, a, b, c, axis` (`X`, `Y`, `Z`), `subtract` |
| `Fillet` | `edges` (list of edge refs), `radius` |
| `Chamfer` | `edges`, `length` |
| `Draft` | `faces` (face refs), `angle, neutral, reverse` |
| `Shell`, `Thickness` | `faces, thickness` |
| `Mirror`, `Symmetry` | `plane` (`X`, `Y`, `Z`) |
| `RectPattern` | `feature, dir, count, step, dir2, count2, step2` |
| `CircPattern` | `feature, axis, count, total` |
| `Translate`, `Rotate`, `Scale` | `v`, `axis + angle`, `factor` |
| `RefPlane` | `base` (0 xy, 1 yz, 2 zx, 3 a face), `face, offset` |
| `Loft` | `sections` (sketch ids), `remove` |
| `Sweep` | `profile, path, remove` (rib / slot) |
| `Split` | `base, plane, offset, flip` |
| `Stiffener` | `sketch, thickness, depth, reverse` |

`get_feature` on an existing feature shows the exact form. `edit_feature {"id", "set": {…}}`
changes only the fields you give and refuses unknown ones. A Pad, Pocket, Shaft or Groove
hides its sketch, as in the GUI.

## Picking edges and faces

Never invent edge or face coordinates. Ask the model:

- `edges` gives sharp edges, each with a ready `ref` to put in `Fillet.edges` / `Chamfer.edges`.
  Filters: `parallel` (`"x"|"y"|"z"|[x,y,z]`), `convex` (true = outside edges), `in_box`
  (`{min,max}`), `near` (the one edge nearest a point), `on_face` (`{p,n}`, e.g. the user's
  selected face), `limit`.
- `faces` gives flat faces with a `ref` `{p, n}` (for Draft/Shell/Thickness, RefPlane, new_sketch)
  and an `area`, plus round faces (axis, radius). Filter: `normal`.
- `before: <feature id>` gives the edges/faces/body just *before* that feature. A fillet's
  edges belong to the body before the fillet.

## Sketches

`sketch_edit {"id", "ops": [...]}` applies the operations in order, **all or nothing**, and
returns `added` (the element indices each `add` made) and the updated `sketch`. Within one
batch, indices refer to the sketch as it is after the earlier operations.

- `{"op":"add","shape":…}`. Every add takes `"construction": true` to make a helper element.
  The shapes:
  - `rect` `x1,y1,x2,y2`
  - `centered_rect` `cx,cy,w,h`
  - `circle` `cx,cy,r`
  - `line` `x1,y1,x2,y2`
  - `arc` `cx,cy,r,a0,a1` (counter-clockwise, degrees)
  - `three_point_arc` `p1,p2,p3`
  - `polygon` `cx,cy,r,n,rot`
  - `slot` `x1,y1,x2,y2,r`
  - `ellipse` `cx,cy,a,b,rot`
  - `spline` `pts,closed`
  - `profile` `pts,closed`, which makes joined lines
  - `point` `x,y`
  - `axis` `x1,y1,x2,y2`

  Shapes behave as in the Sketcher: a rectangle is 4 joined lines with H/V constraints, and
  points that touch get joined.
- `{"op":"constrain","kind":K,"refs":[…],"value":v}`. The kinds:
  - with a value: `Length`, `Distance`, `Radius`, `Diameter`, `Angle`, `MajorAxis`, `MinorAxis`;
  - without one: `Coincidence`, `Concentric`, `Tangent`, `Parallel`, `Perpendicular`,
    `Horizontal`, `Vertical`, `Midpoint`, `Equidistant`, `Symmetry`, `Fix`.

  The refs are `{"Elem": i}` (a whole element), `{"Key": [i, k]}` (key point k of element i:
  see `key_points` in the sketch view; for a line 0 = start, 1 = end, 2 = middle),
  `"Origin"`, `"AxisH"` or `"AxisV"`. Add `"reference": true` for a driven dimension. A value
  the sketch cannot reach is refused.
- `{"op":"set_dim","index":c,"value":v}` changes a dimension (c is its index in `constraints`).
- `{"op":"remove_element","index":i}`, `{"op":"remove_constraint","index":c}`.
- `{"op":"move_handle","elem":i,"handle":h,"to":[x,y]}` drags handle h (see `handles`), limited
  by the constraints like a drag in the GUI.

The sketch view's `status` is `under`, `fully`, `over` or `conflict`, and `regions.ok` says
whether it closes into shapes a Pad can use. Prefer fully constrained sketches when the user
cares about exact sizes.

## Worked example: plate with a hole and rounded corners

An 80 × 50 × 10 plate, a Ø20 hole through its middle, and 5 mm fillets on the four vertical
edges. With ctl (each line reads ids from the previous answers; the MCP tools take the same JSON):

```
bettercad ctl new_sketch '{"on":"xy"}'                                   # -> {"id": 1, ...}
bettercad ctl sketch_edit '{"id":1,"ops":[{"op":"add","shape":"centered_rect","cx":0,"cy":0,"w":80,"h":50}]}'
bettercad ctl add_feature '{"kind":{"type":"Pad","sketch":1,"length":10,"symmetric":false,"reverse":false}}'   # -> id 2, volume 40000
bettercad ctl faces '{"normal":[0,0,1]}'                                 # -> flat[0].ref = the top face {p, n}
bettercad ctl new_sketch '{"on":{"face":<that ref>}}'                    # -> id 3
bettercad ctl sketch_edit '{"id":3,"ops":[{"op":"add","shape":"circle","cx":0,"cy":0,"r":10}]}'
bettercad ctl add_feature '{"kind":{"type":"Pocket","sketch":3,"depth":10,"through":true,"reverse":false}}'
bettercad ctl edges '{"parallel":"z","convex":true}'                     # -> 4 edges; collect their "ref"s
bettercad ctl add_feature '{"kind":{"type":"Fillet","edges":[<the 4 refs>],"radius":5}}'
bettercad ctl body                                                       # -> volume about 36650, no errors
bettercad ctl --out plate.png screenshot '{"view":"iso"}'
```

`scripts/remote-e2e.sh` runs exactly these steps as a test.
