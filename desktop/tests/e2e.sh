#!/usr/bin/env bash
# End-to-end check of the engine: fake phone -> compositor -> recording + RTMP.
set -euo pipefail
cd "$(dirname "$0")/.."
work=$(mktemp -d)
export HOME="$work" XDG_CONFIG_HOME="$work/.config"
ffmpeg -y -v error -f lavfi -i testsrc2=size=1280x720:rate=30 -t 3 -c:v libx264 -preset ultrafast -tune zerolatency -g 30 \
  -bsf:v h264_metadata=aud=insert -f h264 "$work/in.h264"
ffmpeg -y -v error -listen 1 -i rtmp://127.0.0.1:19350/live/key -c copy "$work/stream.flv" & rtmp=$!
mkdir -p "$XDG_CONFIG_HOME/camera-studio"
echo '{"Custom RTMP.url":"rtmp://127.0.0.1:19350/live/key"}' > "$XDG_CONFIG_HOME/camera-studio/stream.json"
mkfifo "$work/cmd"
CAMERA_STUDIO_SECONDS=14 target/release/camera-studio --headless "--dest.Custom RTMP=true" --out.both=true \
  --out.separate=true --virtualCamera=false --fx.background=Blur --fx.ar=Sparkle ${E2E_ARGS:-} < "$work/cmd" > "$work/app.log" 2>&1 & app=$!
exec 3>"$work/cmd"
# The first start after a build can take a while.
for _ in $(seq 100); do grep -q '^pair: ' "$work/app.log" && break; sleep 0.1; done
url=$(grep -m1 '^pair: ' "$work/app.log" | cut -d' ' -f2)
python3 tests/fake_phone.py "$url" "$work/in.h264" 11 & phone=$!
sleep 3
# Record and go live the way the UI does: through the config, from a paired "Stream Deck" stand-in.
python3 - "$url" <<'PY'
import json, socket, ssl, struct, sys, time, urllib.parse
q = dict(urllib.parse.parse_qsl(sys.argv[1].split("?", 1)[1]))
# A wrong code must be refused.
ctx = ssl._create_unverified_context()
s = ctx.wrap_socket(socket.create_connection((q["h"], int(q["p"]))))
body = json.dumps({"hello": {"token": "0" * 32}}).encode()
s.sendall(struct.pack(">BI", 1, len(body)) + body)
s.settimeout(3)
assert s.recv(10) == b"", "wrong token was accepted"
PY
printf 'record=true\nlive=true\n' >&3
sleep 5
printf 'record=false\nlive=false\n' >&3
wait $phone
wait $app
kill $rtmp 2>/dev/null || true; wait $rtmp 2>/dev/null || true
cat "$work/app.log"
for f in "$work"/Videos/Camera\ Studio/* "$work/stream.flv"; do
  [ -e "$f" ] || continue
  echo "== ${f##*/}"
  ffprobe -v error -show_entries stream=codec_name,width,height -show_entries format=duration -of compact=nk=0 "$f"
done
echo "$work"
