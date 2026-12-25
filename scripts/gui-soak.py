#!/usr/bin/env python3
"""Randomized GUI soak test for waypaint (runs INSIDE the Fedora VM).

Drives the real binary under headless sway with seeded random
input: evdev pointer drags/wheel, wtype key chords (tool switches,
undo/redo, crop, copy/paste, save, zoom). Asserts after every step
that the app is alive, scans the app log for panics periodically,
and finally saves and validates the resulting PNG.

Usage (in the guest):
    mkdir -p ~/tmp/wp-soak
    scp target/release/waypaint fedora-vm:~/tmp/wp-test/waypaint
    scp scripts/gui-soak.py fedora-vm:~/tmp/wp-test/gui-soak.py
    ssh fedora-vm "WP_BIN=~/tmp/wp-test/waypaint python3 ~/tmp/wp-test/gui-soak.py [steps]"

Requires in the guest: sway, grim, wtype, python3-PIL, python3-evdev.
Never run pointer/keyboard injection on the host session.
"""
import glob
import os
import random
import shutil
import subprocess
import sys
import time

from PIL import Image, ImageDraw
from evdev import UInput, ecodes as e

ROOT = os.path.expanduser("~/tmp/wp-soak")
R = os.path.join(ROOT, "run")
BIN = os.environ.get("WP_BIN", os.path.expanduser("~/tmp/wp-test/waypaint"))
STEPS = int(sys.argv[1]) if len(sys.argv) > 1 else 350
SEED = 20261225

shutil.rmtree(R, ignore_errors=True)
os.makedirs(R)
os.chmod(R, 0o700)
doc_png = os.path.join(ROOT, "work.png")
img = Image.new("RGB", (320, 240), (255, 255, 255))
d = ImageDraw.Draw(img)
d.rectangle([0, 0, 319, 239], outline=(0, 0, 255), width=4)
d.rectangle([50, 40, 120, 100], fill=(255, 0, 0))
d.ellipse([180, 120, 260, 190], fill=(0, 180, 0))
img.save(doc_png)

env = dict(os.environ)
env["XDG_RUNTIME_DIR"] = R
env["WLR_BACKENDS"] = "headless"
env["WLR_RENDERER"] = "pixman"
env.pop("WLR_LIBINPUT_NO_DEVICES", None)
open(os.path.join(ROOT, "sway.conf"), "w").write("")
sl = open(os.path.join(ROOT, "sway.log"), "w")
sway = subprocess.Popen(
    ["sway", "-c", os.path.join(ROOT, "sway.conf")],
    env=env, stdout=sl, stderr=sl, start_new_session=True,
)
wl = None
for _ in range(60):
    time.sleep(0.2)
    if os.path.isdir(R):
        for f in sorted(os.listdir(R)):
            if f.startswith("wayland-") and not f.endswith(".lock"):
                wl = f
                break
    if wl:
        break
print("sway socket:", wl, "pid", sway.pid, flush=True)
assert wl, "no sway socket (see sway.log)"
env["WAYLAND_DISPLAY"] = wl
for f in glob.glob(os.path.join(R, "sway-ipc.*")):
    env["SWAYSOCK"] = f
al = open(os.path.join(ROOT, "app.log"), "w")
app = subprocess.Popen([BIN, doc_png], env=env, stdout=al, stderr=al, start_new_session=True)
time.sleep(2.5)
assert app.poll() is None, f"app died at startup rc={app.poll()}"
if "SWAYSOCK" in env:
    subprocess.run(["swaymsg", "[app_id=waypaint]", "focus"],
                   env=env, capture_output=True, timeout=10)
time.sleep(0.5)


def shot(name):
    p = os.path.join(ROOT, name)
    subprocess.run(["grim", p], env=env, check=True, capture_output=True, timeout=20)
    return p


def wtype(*args):
    r = subprocess.run(["wtype", *args], env=env, capture_output=True, timeout=20)
    if r.returncode != 0:
        print("wtype fail", args, r.stderr.decode()[:160], flush=True)
    time.sleep(0.25)


def chord(*keys):
    args = []
    for m in keys[:-1]:
        args += ["-M", m]
    args += ["-k", keys[-1]]
    for m in reversed(keys[:-1]):
        args += ["-m", m]
    wtype(*args)


def shift_letter(ch):
    wtype("-M", "shift", "-k", ch, "-m", "shift")


ptr = UInput(
    {e.EV_REL: [e.REL_X, e.REL_Y, e.REL_WHEEL], e.EV_KEY: [e.BTN_LEFT]},
    name="waypaint-soak-relptr",
)
cur = [0, 0]
time.sleep(0.8)


def rel(dx, dy):
    if dx:
        ptr.write(e.EV_REL, e.REL_X, int(dx))
    if dy:
        ptr.write(e.EV_REL, e.REL_Y, int(dy))
    ptr.syn()


def clamp_origin():
    for _ in range(40):
        rel(-80, -80)
        time.sleep(0.006)
    cur[0] = 0
    cur[1] = 0


def move_to(x, y):
    # 6px steps: precision doesn't matter for fuzzing (targets are
    # large), speed does. Tracked position is approximate.
    while abs(cur[0] - x) > 5 or abs(cur[1] - y) > 5:
        dx = max(-6, min(6, x - cur[0]))
        dy = max(-6, min(6, y - cur[1]))
        rel(dx, dy)
        cur[0] += dx
        cur[1] += dy
        time.sleep(0.003)
    time.sleep(0.08)


def button(down):
    ptr.write(e.EV_KEY, e.BTN_LEFT, 1 if down else 0)
    ptr.syn()
    time.sleep(0.06)


def drag(x0, y0, x1, y1):
    clamp_origin()
    move_to(x0, y0)
    button(True)
    steps = 16
    for i in range(1, steps + 1):
        move_to(x0 + (x1 - x0) * i // steps, y0 + (y1 - y0) * i // steps)
    button(False)
    time.sleep(0.2)


def wheel(n):
    for _ in range(abs(n) * 10):
        ptr.write(e.EV_REL, e.REL_WHEEL, 1 if n > 0 else -1)
        ptr.syn()
    time.sleep(0.15)


def panic_scan():
    try:
        return "panicked" in open(os.path.join(ROOT, "app.log")).read()
    except Exception:
        return False


rng = random.Random(SEED)
TOOLS = ["m", "b", "p", "e", "g", "i", "l", "r", "u", "z", "t"]
KEY_OPS = [
    lambda: chord("ctrl", "z"),
    lambda: chord("ctrl", "y"),
    lambda: chord("ctrl", "shift", "z"),
    lambda: chord("ctrl", "a"),
    lambda: chord("ctrl", "0"),
    lambda: chord("ctrl", "equal"),
    lambda: chord("ctrl", "minus"),
    lambda: chord("ctrl", "s"),
    lambda: shift_letter("x"),
    lambda: wtype("-k", "Delete"),
    lambda: wtype("-k", "Escape"),
    lambda: wtype("-k", "bracketleft"),
    lambda: wtype("-k", "bracketright"),
]

failed = None
try:
    shot("soak-000.png")
    for step in range(STEPS):
        op = rng.randrange(10)
        if op <= 3:
            # Tool switch + canvas drag.
            shift_letter(rng.choice(TOOLS))
            x0 = rng.randint(200, 950)
            y0 = rng.randint(180, 620)
            x1 = max(120, min(1050, x0 + rng.randint(-260, 260)))
            y1 = max(120, min(680, y0 + rng.randint(-200, 200)))
            drag(x0, y0, x1, y1)
        elif op == 4:
            # Select + crop.
            shift_letter("m")
            x0 = rng.randint(220, 700)
            y0 = rng.randint(200, 500)
            drag(x0, y0, x0 + rng.randint(30, 220), y0 + rng.randint(30, 160))
            chord("ctrl", "shift", "x")
        elif op == 5:
            # Select + copy.
            shift_letter("m")
            x0 = rng.randint(220, 700)
            y0 = rng.randint(200, 500)
            drag(x0, y0, x0 + rng.randint(30, 220), y0 + rng.randint(30, 160))
            chord("ctrl", "c")
        elif op == 6:
            chord("ctrl", "v")
        elif op == 7:
            rng.choice(KEY_OPS)()
        elif op == 8:
            # Wheel pan over the canvas.
            clamp_origin()
            move_to(rng.randint(200, 950), rng.randint(180, 620))
            wheel(rng.choice([-2, -1, 1, 2]))
        else:
            # Save + undo/redo pair.
            chord("ctrl", "s")
            chord(rng.choice(["z", "y"]))
        if app.poll() is not None:
            failed = f"app exited rc={app.poll()} at step {step} op={op}"
            break
        if step % 50 == 49:
            shot(f"soak-{step + 1:03d}.png")
            if panic_scan():
                failed = f"panic in app log by step {step}"
                break
            print(f"step {step + 1}/{STEPS} ok", flush=True)
    else:
        shot("soak-final.png")
        chord("ctrl", "s")
        time.sleep(1.0)
        saved = Image.open(doc_png)
        saved.load()
        assert saved.size[0] >= 1 and saved.size[1] >= 1
        print(f"saved image OK: size={saved.size} mode={saved.mode}", flush=True)
finally:
    try:
        ptr.close()
    except Exception:
        pass
    for p in (app, sway):
        try:
            if p.poll() is None:
                p.terminate()
        except Exception:
            pass
    time.sleep(0.5)
    for p in (app, sway):
        try:
            if p.poll() is None:
                p.kill()
        except Exception:
            pass

if failed:
    print("SOAK FAIL:", failed, flush=True)
    print("app log tail:", open(os.path.join(ROOT, "app.log")).read()[-800:], flush=True)
    sys.exit(1)
print(f"SOAK PASS: {STEPS} steps, seed={SEED}, artifacts in {ROOT}", flush=True)
