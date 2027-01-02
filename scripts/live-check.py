#!/usr/bin/env python3
"""Run a live session in a pseudo-terminal, act on what happens in it, and record what the editor drew as a film.

What is recorded is the program's own output, drawn by this script (text and in-band pictures). It is not a recording of
a real terminal window, and it has no sound. Pictures come through shared memory, as in Rex.
An OUT that does not end in .mp4 records no film, only the shots. LIVE_CHECK_SCALE=2 draws everything twice as large, as on
a screen with two pixels to the point.
usage: live-check.py BINARY OUT.mp4 COLSxROWS PROJECT 'step' ... -- program args
steps: until:EXPR (over clips, seconds, held, notes, moves, ev, head, over, ends; 400 s at most)   wait:SECONDS   key:NAME or key:x
       text:WORDS   shot:NAME (a PNG beside OUT)   sh:COMMAND   check:EXPR (the run fails when it is false)
       need:EXPR (as check, and the run ends there when it is false)
       clip:EXPR (the playhead goes to the start of that clip of the main track, counted from 0)
"""
import base64, codecs, ctypes, fcntl, io, json, mmap, os, pty, re, select, struct, subprocess, sys, termios, time
from PIL import Image, ImageDraw, ImageFont

K = int(os.environ.get("LIVE_CHECK_SCALE", "1"))
CW, CH = 10 * K, 21 * K
binary, out, size, project, *rest = sys.argv[1:]
cut = rest.index("--")
steps, args = rest[:cut], rest[cut + 1:]
cols, rows = map(int, size.split("x"))
FPS = 24
pid, fd = pty.fork()
if pid == 0:
    os.environ.update(REX_BLOCK="live-check", TCPRO_MUTE="1", TERM="xterm-256color")
    for k in ("VS_INLINE", "SSH_CONNECTION"):
        os.environ.pop(k, None)
    fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, cols * CW, rows * CH))
    os.execv(binary, [binary, *args])
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, cols * CW, rows * CH))

FONT = ImageFont.truetype("/System/Library/Fonts/Menlo.ttc", 16 * K)
BOLD = ImageFont.truetype("/System/Library/Fonts/Menlo.ttc", 16 * K, index=1)
WIDE = ImageFont.truetype("/System/Library/Fonts/Apple Symbols.ttf", 17 * K)
STAR = ImageFont.truetype("/System/Library/Fonts/ZapfDingbats.ttf", 15 * K)
BLANK = (" ", (220, 220, 220), None, False)
grid = [[BLANK] * cols for _ in range(rows)]
paper = Image.new("RGB", (cols * CW, rows * CH), (0, 0, 0))
stale = set(range(rows))
images, places, pending, scaled, tiles = {}, {}, {}, {}, {}
cur = [0, 0]
fg, bg, bold = (220, 220, 220), None, False
TOKEN = re.compile(rb"\x1b_G(.*?)\x1b\\|\x1b\[([0-9;?]*)([a-zA-Z])|(\x1b[^\[_])|([^\x1b]+)", re.S)
buf, dirty = b"", True


libc = ctypes.CDLL(None, use_errno=True)


def shm_read(name, size):
    f = libc.shm_open(name, os.O_RDONLY, 0)
    if f < 0:
        return None
    try:
        with mmap.mmap(f, size, mmap.MAP_SHARED, mmap.PROT_READ) as m:
            return m[:size]
    finally:
        os.close(f)
        libc.shm_unlink(name)


def forget(i):
    for key in [key for key in scaled if key[0] == i]:
        del scaled[key]


def graphics(body):
    ctrl, _, data = body.partition(b";")
    k = dict(p.split(b"=", 1) for p in ctrl.split(b",") if b"=" in p)
    if k.get(b"a") == b"t" and k.get(b"t") == b"s":
        w, h, i = int(k[b"s"]), int(k[b"v"]), int(k[b"i"])
        raw = shm_read(base64.b64decode(data), w * h * 4)
        if raw:
            images[i] = Image.frombuffer("RGBA", (w, h), raw, "raw", "RGBA", 0, 1)
            forget(i)
        return
    if b"i" in k and k.get(b"a") == b"t":
        pending["cur"] = (int(k[b"i"]), [data], int(k.get(b"f", b"100")), int(k.get(b"s", 0)), int(k.get(b"v", 0)))
    elif "cur" in pending and set(k) <= {b"m", b"q"}:
        pending["cur"][1].append(data)
    if "cur" in pending and k.get(b"m", b"0") == b"0" and k.get(b"a") in (b"t", None):
        i, parts, f, w, h = pending.pop("cur")
        raw = base64.b64decode(b"".join(parts))
        images[i] = (Image.open(io.BytesIO(raw)) if f == 100 else Image.frombytes("RGBA" if f == 32 else "RGB", (w, h), raw)).convert("RGBA")
        forget(i)
    a = k.get(b"a")
    if a == b"p":
        places[(int(k[b"i"]), int(k.get(b"p", 0)))] = (cur[0] * CH + int(k.get(b"Y", 0)), cur[1] * CW + int(k.get(b"X", 0)), int(k[b"c"]), int(k[b"r"]), int(k.get(b"z", 0)))
    elif a == b"d":
        if k.get(b"d") in (b"A", b"a"):
            places.clear()
        elif b"i" in k:
            for key in [key for key in places if key[0] == int(k[b"i"])]:
                del places[key]


def sgr(params):
    global fg, bg, bold
    p = [int(x or 0) for x in params.split(";")]
    j = 0
    while j < len(p):
        if p[j] == 0:
            fg, bg, bold = (220, 220, 220), None, False
        elif p[j] == 1:
            bold = True
        elif p[j] in (38, 48) and p[j + 1] == 2:
            c = tuple(p[j + 2:j + 5])
            fg, bg = (c, bg) if p[j] == 38 else (fg, c)
            j += 4
        j += 1


dec = codecs.getincrementaldecoder("utf-8")("replace")


def feed(data):
    global buf, dirty
    buf += data
    end = 0
    for m in TOKEN.finditer(buf):
        if m.start() != end:
            break
        if m.group(5) is not None and m.end() == len(buf) and False:
            break
        end = m.end()
        if m.group(1) is not None:
            graphics(m.group(1))
        elif m.group(3):
            p, c = m.group(2).decode(), m.group(3).decode()
            if c == "H":
                y, x = (p.split(";") + ["1"])[:2] if p else ("1", "1")
                cur[:] = [int(y or 1) - 1, int(x or 1) - 1]
            elif c == "m":
                sgr(p)
            elif c == "J":
                for y in range(rows):
                    grid[y] = [BLANK] * cols
                    stale.add(y)
            elif c == "K":
                for x in range(cur[1], cols):
                    grid[cur[0]][x] = BLANK
                stale.add(cur[0])
        elif m.group(5):
            for ch in dec.decode(m.group(5)):
                if ch == "\r":
                    cur[1] = 0
                elif ch == "\n":
                    cur[0] = min(rows - 1, cur[0] + 1)
                elif ch >= " " and cur[0] < rows and cur[1] < cols:
                    grid[cur[0]][cur[1]] = (ch, fg, bg, bold)
                    stale.add(cur[0])
                    cur[1] += 1
    if end:
        dirty = True
    buf = buf[end:]


def tile(cell):
    t = tiles.get(cell)
    if t is None:
        ch, f, b, strong = cell
        t = Image.new("RGB", (CW, CH), b or (0, 0, 0))
        d = ImageDraw.Draw(t)
        if ch == "█":
            d.rectangle((0, 0, CW, CH), fill=f)
        elif ch in "│┌┐└┘╭╮╰╯├┤":
            m, n, e = CW // 2, CH // 2, K - 1
            if ch in "│├┤" or ch in "└┘╰╯":
                d.rectangle((m, 0, m + e, n), fill=f)
            if ch in "│├┤" or ch in "┌┐╭╮":
                d.rectangle((m, n, m + e, CH), fill=f)
            if ch in "┌└├╭╰":
                d.rectangle((m, n, CW, n + e), fill=f)
            if ch in "┐┘┤╮╯":
                d.rectangle((0, n, m, n + e), fill=f)
        elif ch in "▏▌░":
            d.rectangle((0, 0, {"▏": K, "▌": CW // 2 - 1}.get(ch, CW), CH), fill=tuple(int(v * 0.3) for v in f) if ch == "░" else f)
        elif ch in "─━":
            d.rectangle((0, CH // 2 - K * (ch == "━"), CW, CH // 2 + K * (ch == "━") + K - 1), fill=f)
        elif ch in "☺⋈◌⬡":
            small = WIDE.font_variant(size=int(WIDE.size * min(1, CW / WIDE.getlength(ch))))
            d.text((CW / 2, CH / 2), ch, font=small, fill=f, anchor="mm")
        elif ch != " ":
            d.text((0, K), ch, font=STAR if ch in "✻✓✦" else BOLD if strong else FONT, fill=f)
        tiles[cell] = t
    return t


def picture():
    for y in stale:
        for x, cell in enumerate(grid[y]):
            paper.paste(tile(cell), (x * CW, y * CH))
    stale.clear()
    im = paper.copy()
    for (i, _), (y, x, c, r, _) in sorted(places.items(), key=lambda p: p[1][4]):
        if i in images:
            k = (i, c, r)
            if k not in scaled:
                scaled[k] = images[i] if images[i].size == (c * CW, r * CH) else images[i].resize((c * CW, r * CH), Image.BILINEAR)
            im.paste(scaled[k], (x, y), scaled[k])
    return im


film = out.endswith(".mp4")
enc = film and subprocess.Popen(["ffmpeg", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", f"{cols*CW}x{rows*CH}", "-r", str(FPS), "-i", "-", "-vf", "crop=trunc(iw/2)*2:trunc(ih/2)*2", "-c:v", "h264_videotoolbox", "-b:v", "9M", "-pix_fmt", "yuv420p", out], stdin=subprocess.PIPE)
start, written, last, alive = time.time(), 0, None, True


slow = []  # seconds this script spent on its own drawing, and gaps in what the editor sent
heard = time.time()


def pump(secs):
    """Keep reading and filming for a while."""
    global written, last, dirty, alive, heard
    until = time.time() + secs
    while alive:
        now = time.time()
        due = start + written / FPS
        if now >= due:
            if film and (dirty or last is None):
                last, dirty = picture().tobytes(), False
                slow.append(("draw", round(time.time() - now, 3), round(now - start, 2)))
            n = max(1, int((time.time() - start) * FPS) - written + 1)
            t0 = time.time()
            for _ in range(n if film else 0):
                enc.stdin.write(last)
            slow.append(("encode", round(time.time() - t0, 3), round(t0 - start, 2)))
            written += n
            due = start + written / FPS
        if now >= until:
            return
        r, _, _ = select.select([fd], [], [], max(0, min(due, until) - time.time()))
        if r:
            try:
                data = os.read(fd, 1 << 20)
            except OSError:
                data = b""
            if not data:
                alive = False
                return
            t0 = time.time()
            slow.append(("silence", round(t0 - heard, 3), round(t0 - start, 2)))
            feed(data)
            heard = time.time()
            slow.append(("read", round(heard - t0, 3), round(t0 - start, 2)))


def state():
    ev = [json.loads(l) for l in open(f"{project}/.vs/events.jsonl")]
    head = json.load(open(f"{project}/timeline.json"))
    main = next(k for k in head["tracks"] if k["kind"] == "video")["clips"]
    held = False
    for e in ev:
        held = {"live_hold": True, "live_play": False}.get(e["kind"], held)
    # The line each agent ends a turn with: Claude Code, Codex, pi.
    said = open(f"{project}/.vs/live-agent.log").read() if os.path.exists(f"{project}/.vs/live-agent.log") else ""
    ends = sum(said.count(k) for k in ('"type":"result"', '"type":"turn.completed"', '"type":"turn.failed"', '"type":"agent_end"'))
    return {"ev": ev, "head": head, "clips": len(main), "main": main, "held": held, "notes": [n for n in head.get("notes", []) if n["state"] == "open"],
            "moves": [e for e in ev if e["actor"] == "agent" and e.get("why")], "ends": ends, "over": ends > 0,
            "seconds": max([c["at_ticks"] + c["duration_ticks"] for c in main], default=0) / 240000}


KEYS = {"space": " ", "enter": "\r", "esc": "\x1b", "left": "\x1b[D", "right": "\x1b[C", "up": "\x1b[A", "down": "\x1b[B", "tab": "\t", "ctrl-c": "\x03", "ctrl-e": "\x05", "delete": "\x1b[3~", "home": "\x1b[H"}
bad = 0
for s in steps:
    verb, _, what = s.partition(":")
    print(f"{time.time()-start:7.2f}  {s}", flush=True)
    if verb == "wait":
        pump(float(what))
    elif verb == "until":
        t0 = time.time()
        while alive and time.time() - t0 < 400:
            try:
                if eval(what, state()):
                    break
            except (FileNotFoundError, ValueError, StopIteration):
                pass
            pump(0.04)
        else:
            print("         never came", flush=True)
            bad += 1
    elif verb == "key":
        os.write(fd, KEYS.get(what, what).encode())
        pump(0.12)
    elif verb == "clip":
        n = int(eval(what, state()))
        print(f"         clip {n + 1}: {state()['main'][n]['name']}", flush=True)
        for k in ["home"] + ["down"] * n:
            os.write(fd, KEYS[k].encode())
            pump(0.15)
    elif verb == "text":
        for ch in what:
            os.write(fd, ch.encode())
            pump(0.05)
    elif verb == "click":  # column,row, counted from 1
        col, row = what.split(",")
        os.write(fd, f"\x1b[<0;{col};{row}M\x1b[<0;{col};{row}m".encode())
        pump(0.12)
    elif verb == "shot":
        pump(0.05)
        picture().save(f"{os.path.splitext(out)[0]}-{what}.png")
    elif verb == "sh":
        job = subprocess.Popen(what, shell=True)
        while job.poll() is None:
            pump(0.05)
    elif verb in ("check", "need"):
        ok = bool(eval(what, state()))
        bad += not ok
        print("         " + ("true" if ok else "FALSE"), flush=True)
        if verb == "need" and not ok:
            break
if alive:
    os.write(fd, b"\x03")
    pump(1.5)
if film:
    enc.stdin.close()
    enc.wait()
for kind in ("draw", "encode", "read", "silence"):
    v = sorted((x[1:] for x in slow if x[0] == kind), reverse=True)
    if v:
        print(f"{kind}: {len(v)} times, middle {v[len(v)//2][0]} s, slowest {v[:4]}")
print(f"{written/FPS:.1f} s of film in {out}" if film else "no film asked for")
sys.exit(1 if bad else 0)
