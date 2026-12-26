#!/usr/bin/env bash
# End-to-end check of remote control: starts BetterCAD on a virtual screen, builds a part
# through `bettercad ctl` (the worked example from .claude/skills/bettercad/SKILL.md) and
# checks the answers.
#
# usage: scripts/remote-e2e.sh path/to/bettercad
#
# Needs Xvfb and python3. If DISPLAY is set, that display is used instead of starting Xvfb.
# On NixOS the window also needs libGL, libX11, libXi and libXcursor on LD_LIBRARY_PATH, e.g.
#   export LD_LIBRARY_PATH=$(nix build --no-link --print-out-paths nixpkgs#libGL \
#     nixpkgs#xorg.libX11 nixpkgs#xorg.libXi nixpkgs#xorg.libXcursor | sed 's|$|/lib|' | paste -sd:):/run/opengl-driver/lib
set -u
BIN=$(realpath "${1:?usage: $0 path/to/bettercad}")
TMP=$(mktemp -d)
export XDG_RUNTIME_DIR=$TMP
unset BETTERCAD_INSTANCE
FAILS=0
XVFB=
APP=

cleanup() {
    [ -n "$APP" ] && kill "$APP" 2>/dev/null
    [ -n "$XVFB" ] && kill "$XVFB" 2>/dev/null
    rm -rf "$TMP"
}
trap cleanup EXIT

check() { # check <name> <condition result 0/1> <detail>
    if [ "$2" = 0 ]; then echo "PASS $1: $3"; else echo "FAIL $1: $3"; FAILS=$((FAILS + 1)); fi
}
ctl() { "$BIN" ctl "$@"; }
# json <python expression on the parsed JSON `j`> < json
json() { python3 -c "import json,sys; j=json.load(sys.stdin); print($1)"; }

if [ -z "${DISPLAY:-}" ]; then
    Xvfb :97 -screen 0 1440x900x24 >/dev/null 2>&1 &
    XVFB=$!
    export DISPLAY=:97
    sleep 1
fi
"$BIN" >"$TMP/app.log" 2>&1 &
APP=$!

for _ in $(seq 1 40); do
    ctl status >/dev/null 2>&1 && break
    sleep 0.5
done
check "app answers" "$(ctl status >/dev/null 2>&1; echo $?)" "bettercad ctl status"

# --- the worked example: a plate with a hole and rounded corners
S1=$(ctl new_sketch '{"on":"xy"}' | json 'j["id"]')
ctl sketch_edit "{\"id\":$S1,\"ops\":[{\"op\":\"add\",\"shape\":\"centered_rect\",\"cx\":0,\"cy\":0,\"w\":80,\"h\":50}]}" >/dev/null
PAD=$(ctl add_feature "{\"kind\":{\"type\":\"Pad\",\"sketch\":$S1,\"length\":10,\"symmetric\":false,\"reverse\":false}}" | json 'j["id"]')
TOP=$(ctl faces '{"normal":[0,0,1]}' | json 'json.dumps(j["flat"][0]["ref"])')
S2=$(ctl new_sketch "{\"on\":{\"face\":$TOP}}" | json 'j["id"]')
ctl sketch_edit "{\"id\":$S2,\"ops\":[{\"op\":\"add\",\"shape\":\"circle\",\"cx\":0,\"cy\":0,\"r\":10}]}" >/dev/null
ctl add_feature "{\"kind\":{\"type\":\"Pocket\",\"sketch\":$S2,\"depth\":10,\"through\":true,\"reverse\":false}}" >/dev/null
REFS=$(ctl edges '{"parallel":"z","convex":true}' | json 'json.dumps([e["ref"] for e in j])')
NREFS=$(echo "$REFS" | json 'len(j)')
check "corner edges" "$([ "$NREFS" = 4 ]; echo $?)" "$NREFS vertical outside edges"
FIL=$(ctl add_feature "{\"kind\":{\"type\":\"Fillet\",\"edges\":$REFS,\"radius\":5}}")
ERRS=$(echo "$FIL" | json 'len(j["build"]["errors"])')
check "no build errors" "$([ "$ERRS" = 0 ]; echo $?)" "$ERRS errors after the fillet"
VOL=$(ctl body | json 'j["volume"]')
check "volume" "$(python3 -c "import sys; sys.exit(0 if 36000 < $VOL < 37000 else 1)"; echo $?)" "$VOL mm3 (expected about 36644)"

# --- looking
ctl --out "$TMP/iso.png" screenshot '{"view":"iso","width":800,"height":600}' >/dev/null
SIG=$(head -c 8 "$TMP/iso.png" 2>/dev/null | od -An -tx1 | tr -d ' \n')
check "screenshot" "$([ "$SIG" = 89504e470d0a1a0a ]; echo $?)" "PNG signature $SIG"
ctl screenshot '{"width":0}' >/dev/null 2>&1
check "screenshot size refused" "$([ $? = 1 ]; echo $?)" "width 0 exits 1"

# --- undo is shared with the user
N1=$(ctl tree | json 'len(j)')
ctl undo >/dev/null
N2=$(ctl tree | json 'len(j)')
check "undo" "$([ $((N1 - 1)) = "$N2" ]; echo $?)" "$N1 features, then $N2 after undo"

# --- refusals are clear and change nothing
ctl edit_feature "{\"id\":$PAD,\"set\":{\"lenght\":5}}" >/dev/null 2>"$TMP/err.txt"
check "typo refused" "$(grep -q length "$TMP/err.txt"; echo $?)" "$(cat "$TMP/err.txt")"

kill "$APP" 2>/dev/null
wait "$APP" 2>/dev/null
APP=
"$BIN" ctl tree >/dev/null 2>&1
check "not running" "$([ $? = 2 ]; echo $?)" "ctl exits 2 once BetterCAD is closed"

echo
if [ "$FAILS" = 0 ]; then echo "all checks passed"; else echo "$FAILS check(s) failed"; fi
exit "$FAILS"
