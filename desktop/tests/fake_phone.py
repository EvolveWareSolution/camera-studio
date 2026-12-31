#!/usr/bin/env python3
"""Pretend to be a paired phone: connect over TLS and stream H.264 + audio.

usage: fake_phone.py 'camerastudio://pair?...' video.h264 [seconds]
"""
import base64, hashlib, json, re, select, socket, ssl, struct, sys, time, urllib.parse

q = dict(urllib.parse.parse_qsl(sys.argv[1].split("?", 1)[1]))
data = open(sys.argv[2], "rb").read()
seconds = float(sys.argv[3]) if len(sys.argv) > 3 else 10
# Access units are delimited by AUD NAL units (ffmpeg -bsf:v h264_metadata=aud=insert).
starts = [m.start() for m in re.finditer(rb"\x00\x00\x00\x01\x09", data)]
units = [data[a:b] for a, b in zip(starts, starts[1:] + [len(data)])]

ctx = ssl.create_default_context()
ctx.check_hostname, ctx.verify_mode = False, ssl.CERT_NONE
s = ctx.wrap_socket(socket.create_connection((q["h"], int(q["p"]))))
pin = base64.urlsafe_b64encode(hashlib.sha256(s.getpeercert(True)).digest()).decode().rstrip("=")
assert pin == q["f"], "certificate does not match the pairing code"
send = lambda kind, body: s.sendall(struct.pack(">BI", kind, len(body)) + body)
clock = lambda: time.monotonic_ns() // 1000
inbox = b""
def answer_pings():
    """Read what has arrived, without waiting. One thread, as TLS sockets need."""
    global inbox
    while s.pending() or select.select([s], [], [], 0)[0]:
        if not (got := s.recv(4096)):
            return
        inbox += got
    while len(inbox) >= 5 and len(inbox) >= 5 + (size := struct.unpack(">I", inbox[1:5])[0]):
        message, inbox = json.loads(inbox[5:5 + size]), inbox[5 + size:]
        if "ping" in message:
            send(1, json.dumps({"pong": message["ping"], "t": clock()}).encode())
send(1, json.dumps({"hello": {"token": q["t"], "name": "Fake phone"}}).encode())
start, n = time.time(), 0
while time.time() - start < seconds:
    # Pretend the picture was captured 20 ms ago.
    send(2, bytes([0, 16]) + struct.pack(">qI", clock() - 20000, 20000) + units[n % len(units)])
    tone = b"".join(struct.pack("<h", 6000 if (i // 48) % 2 else -6000) for i in range(1600))
    # 33 ms of sound recorded just before now.
    send(4, struct.pack(">q", clock() - 40000) + tone)
    if n % 30 == 0:
        send(1, json.dumps({"stages": {"camera": 12000, "encoded": 20000, "queue": 1000}}).encode())
    n += 1
    while True:
        answer_pings()
        if (left := start + n / 30 - time.time()) <= 0:
            break
        time.sleep(min(left, 0.002))
print("sent", n, "frames")
