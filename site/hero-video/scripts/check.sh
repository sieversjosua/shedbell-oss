#!/bin/zsh
# Checks a rendered loop: a contact sheet of every 0.5 s, the first/last frame difference (the loop
# point), and the frame count. Usage: scripts/check.sh ../public/media/hero-desktop-light.mp4 out-dir
set -e -o pipefail
IN=$1
OUT=${2:-/tmp/hero-check}
mkdir -p "$OUT"
name=${IN:t:r}
ffprobe -v error -show_entries stream=codec_name,width,height,nb_frames,pix_fmt,color_space,color_range:format=duration,size,bit_rate -of default=nw=1 "$IN"
ffmpeg -v error -y -i "$IN" -vf "fps=2,scale=480:-1,tile=6x6:padding=4:color=gray" "$OUT/$name-sheet.png"
ffmpeg -v error -y -i "$IN" -vf "select='eq(n\,0)'" -frames:v 1 "$OUT/$name-first.png"
ffmpeg -v error -y -sseof -0.05 -i "$IN" -frames:v 1 -update 1 "$OUT/$name-last.png"
python3 -I - "$OUT/$name-first.png" "$OUT/$name-last.png" <<'EOF'
import sys
import numpy as np
from PIL import Image
a = np.asarray(Image.open(sys.argv[1]).convert("RGB")).astype(int)
b = np.asarray(Image.open(sys.argv[2]).convert("RGB")).astype(int)
d = np.abs(a - b)
print(f"loop point: mean |first-last| = {d.mean():.3f}, pixels differing by >24: {(d.max(axis=2) > 24).sum()}")
print(f"corners: {a[4,4]} {a[-4,-4]}")
EOF
echo "sheet: $OUT/$name-sheet.png"
