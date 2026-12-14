#!/bin/zsh
# Renders every variant the landing page uses into site/public/media/, for each story:
#   <story>-{desktop,mobile}-{light,dark}.{mp4,webm}   the loop (H.264 and VP9)
#   <story>-{desktop,mobile}-{light,dark}.webp         poster, frame 0 (equals the loop point)
#   <story>-{desktop,mobile}-{light,dark}-still.webp   the key moment, shown instead of motion
# Stories: hero (the sign-in, top of the page) and code (the one-time code coming back).
# Usage: scripts/render.sh [hero|code] [desktop|mobile] [light|dark]   (no arguments: everything)
set -e -o pipefail
cd "${0:a:h}/.."
OUT=../public/media
mkdir -p "$OUT"
STORIES=(${=1:-hero code})
FORMATS=(${=2:-desktop mobile})
THEMES=(${=3:-light dark})
TMP=$(mktemp -d)
for story in $STORIES; do
  case $story in
    hero) prefix=Hero; key=285 ;;   # 9.5 s: the Mac cursor and the phone's pointer both on Sign in
    code) prefix=Code; key=525 ;;   # 17.5 s: the terminal has the code, the request sits under Recent as Done
  esac
  for format in $FORMATS; do
    case $format in
      desktop) comp=${prefix}Desktop; crf=20; vp9=31 ;;
      mobile)  comp=${prefix}Mobile;  crf=19; vp9=30 ;;
    esac
    for theme in $THEMES; do
      props="{\"theme\":\"$theme\"}"
      base="$OUT/$story-$format-$theme"
      npx remotion render "$comp" "$base.mp4" --codec=h264 --crf=$crf --x264-preset=slow --color-space=bt709 --props="$props" --log=error
      npx remotion render "$comp" "$base.webm" --codec=vp9 --crf=$vp9 --color-space=bt709 --props="$props" --log=error
      npx remotion still "$comp" "$TMP/poster.png" --frame=0 --image-format=png --props="$props" --log=error
      cwebp -quiet -q 84 "$TMP/poster.png" -o "$base.webp"
      npx remotion still "$comp" "$TMP/still.png" --frame=$key --image-format=png --props="$props" --log=error
      cwebp -quiet -q 84 "$TMP/still.png" -o "$base-still.webp"
      ls -la "$base".*
    done
  done
done
rm -rf "$TMP"
