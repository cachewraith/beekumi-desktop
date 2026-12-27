#!/usr/bin/env python3
"""Stand-in for a CLI's own screen as it starts (#296).

Waits FAKE_START seconds (a real CLI's own start), then asks the terminal for its background
colour, its size in pixels and its device attributes, as claude and others do, and draws what
came back. What is typed shows in its message box, also what was typed before it was up; each
size the terminal takes later is counted. FAKE_START_ERROR=1 ends it with an error first;
FAKE_ECHO=1 leaves the answers unread, so they land in the message box (as agy does); FAKE_PRINT=1
prints a line every 50 ms; FAKE_LOG=<file> gets each screen it draws. FAKE_RAW_LATE=<seconds> prints a line
first and sets raw mode only that much later, as a CLI that loads for a while does; FAKE_GOT=<file>
gets what was typed, as it came, on Ctrl+D."""
import os, re, select, signal, sys, termios, time, tty

if sys.argv[1:2] == ["--version"]:
    print("0.0.0 (fake start)")
    sys.exit(0)
fd = sys.stdin.fileno()
old = termios.tcgetattr(fd)
if os.environ.get("FAKE_RAW_LATE"):
    print("Loading…", flush=True)
    time.sleep(float(os.environ["FAKE_RAW_LATE"]))
tty.setraw(fd, termios.TCSADRAIN)
resizes = 0


def on_resize(*_):
    global resizes
    resizes += 1


signal.signal(signal.SIGWINCH, on_resize)
time.sleep(float(os.environ.get("FAKE_START", "0")))
if os.environ.get("FAKE_START_ERROR"):
    termios.tcsetattr(fd, termios.TCSADRAIN, old)
    sys.exit(3)


def out(s):
    sys.stdout.write(s)
    sys.stdout.flush()


def read(wait):
    if not select.select([fd], [], [], wait)[0]:
        return ""
    data = os.read(fd, 4096).decode("utf-8", "replace")
    if os.environ.get("FAKE_GOT"):
        with open(os.environ["FAKE_GOT"], "a", newline="") as got:
            got.write(data)
    return data


box, got, asked = "", "", time.time()
out("\x1b[?2004h\x1b]11;?\x1b\\\x1b[14t\x1b[c")
if not os.environ.get("FAKE_ECHO"):
    while "c" not in re.sub(r"\x1b\][^\x1b\x07]*", "", got) and time.time() - asked < 1:
        got += read(0.05)
waited = (time.time() - asked) * 1000
colour = re.search(r"\x1b\]11;rgb:(\w+)/(\w+)/(\w+)(?:\x1b\\|\x07)", got)
pixels = re.search(r"\x1b\[4;(\d+);(\d+)t", got)
attrs = re.search(r"\x1b\[\?[\d;]*c", got)
box = got
for m in (colour, pixels, attrs):
    if m:
        box = box.replace(m.group(0), "")
light = colour and sum(int(c, 16) for c in colour.groups()) > 3 * 0x7FFF
size = os.get_terminal_size(fd)


def draw():
    now = os.get_terminal_size(fd)
    order = "colour first" if colour and attrs and colour.start() < attrs.start() else "-"
    rows = [
        f"fake CLI, started at {size.columns}x{size.lines}, now {now.columns}x{now.lines}, {resizes} resizes",
        f"background {'/'.join(colour.groups()) if colour else 'not said'}: "
        f"{'light' if light else 'dark'} theme, {order}",
        f"pixels {pixels.group(2) + 'x' + pixels.group(1) if pixels else 'not said'}, waited {waited:.0f} ms",
        f"> {box!r}",
    ]
    if os.environ.get("FAKE_LOG"):
        with open(os.environ["FAKE_LOG"], "a") as log:
            log.write(f"{os.getpid()} {rows}\n")
    out("\x1b[H" + "".join(f"\x1b[2K{r[:now.columns - 1]}\r\n" for r in rows))


out("\x1b[2J")
draw()
n, drawn = 0, resizes
while True:
    typed = read(0.05 if os.environ.get("FAKE_PRINT") else 0.5)
    if "\x04" in typed:
        break
    box += typed
    if typed or resizes != drawn:
        drawn = resizes
        draw()
    if os.environ.get("FAKE_PRINT"):
        n += 1
        out(f"\x1b[6;1H\x1b[2Kline {n} {time.time():.2f}")
termios.tcsetattr(fd, termios.TCSADRAIN, old)
