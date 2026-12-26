#!/usr/bin/env python3
"""Pretend to be a paired phone: connect over TLS and stream H.264 + audio.

usage: fake_phone.py 'camerastudio://pair?...' video.h264 [seconds]
"""
import base64, hashlib, json, re, socket, ssl, struct, sys, time, urllib.parse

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
send(1, json.dumps({"hello": {"token": q["t"], "name": "Fake phone"}}).encode())
start, n = time.time(), 0
while time.time() - start < seconds:
    send(2, bytes([0, 0]) + units[n % len(units)])
    tone = b"".join(struct.pack("<h", 6000 if (i // 48) % 2 else -6000) for i in range(1600))
    send(3, tone)
    n += 1
    time.sleep(max(0, start + n / 30 - time.time()))
print("sent", n, "frames")
