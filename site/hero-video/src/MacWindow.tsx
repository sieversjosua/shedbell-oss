import type React from "react";
import { Img, Interactive, interpolate, staticFile, useCurrentFrame, useVideoConfig } from "remotion";
import type { Story } from "./story";
import { Cursor } from "./Cursor";
import type { Theme } from "./theme";
import { palette } from "./theme";

/** The captured Chrome window in points (a landscape 1120 × 700 window; screencapture at 2x: 2240 × 1400 px). */
export const MAC_POINTS = { width: 1120, height: 700 } as const;
const CORNER_RADIUS_POINTS = 10;

/**
 * The window was captured while inactive, so its traffic lights are grey. It is the window being
 * driven, hence the frontmost one on the Mac: paint the lights at their measured centres.
 */
const LIGHTS = [
  { x: 19.75, color: "#ff5f57" },
  { x: 42.75, color: "#febc2e" },
  { x: 65.75, color: "#28c840" },
] as const;
const LIGHT = { y: 20.25, diameter: 12.5 } as const;

type MacWindowProps = {
  readonly style?: React.CSSProperties;
  readonly theme: Theme;
  /** Stage pixels per point. */
  readonly scale: number;
  readonly story: Story;
};

/**
 * Real Chrome, real page. The state swaps on the recording's clock, the cursor moves while the
 * phone's pointer moves, and in the last half second the window dissolves back to its first state.
 */
const MacWindowInner: React.FC<MacWindowProps> = ({ style, theme, scale, story }) => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();
  const t = frame / fps;
  const state = story.mac.stateAt(t);
  const { cues } = story;
  const { moves } = story.mac;
  const colors = palette(theme);

  const reset = interpolate(t, [cues.resetStart, story.durationSeconds - 1 / fps], [0, 1], {
    extrapolateLeft: "clamp",
    extrapolateRight: "clamp",
  });

  // Each move eases from its start point to its end point; between moves the cursor rests.
  const along = (axis: "x" | "y") =>
    interpolate(
      t,
      moves.flatMap((m) => [m.start, m.end]),
      moves.flatMap((m) => [m.from[axis], m.to[axis]]),
      { easing: pointerEase, extrapolateLeft: "clamp", extrapolateRight: "clamp" },
    );
  const cursorX = along("x");
  const cursorY = along("y");

  return (
    <div
      style={{
        position: "relative",
        width: MAC_POINTS.width * scale,
        height: MAC_POINTS.height * scale,
        borderRadius: CORNER_RADIUS_POINTS * scale,
        overflow: "hidden",
        boxShadow: colors.macShadow,
        // The capture has transparent rounded corners; the page itself is #f6f8fa.
        backgroundColor: "#f6f8fa",
        ...style,
      }}
    >
      {story.mac.states.map((s) => {
        const current = s === state;
        const opening = s === story.mac.states[0];
        const opacity = current ? 1 - reset : opening ? reset : 0;
        return (
          <Img
            key={s}
            src={staticFile(`${story.folder}/mac-${s}.png`)}
            style={{
              position: "absolute",
              inset: 0,
              width: "100%",
              height: "100%",
              display: "block",
              opacity,
            }}
          />
        );
      })}
      {LIGHTS.map((light) => (
        <i
          key={light.color}
          style={{
            position: "absolute",
            left: (light.x - LIGHT.diameter / 2) * scale,
            top: (LIGHT.y - LIGHT.diameter / 2) * scale,
            width: LIGHT.diameter * scale,
            height: LIGHT.diameter * scale,
            borderRadius: "50%",
            backgroundColor: light.color,
          }}
        />
      ))}
      <Cursor
        name="Mac cursor"
        style={{
          position: "absolute",
          left: cursorX * scale,
          top: cursorY * scale,
          width: 22 * scale,
          opacity: interpolate(t, [cues.sessionOpen, cues.sessionOpen + 0.3], [0, 1], {
            extrapolateLeft: "clamp",
            extrapolateRight: "clamp",
          }) * (1 - reset),
        }}
      />
    </div>
  );
};

const pointerEase = (x: number) => {
  // Smooth in, smooth out: the phone's drag ramps the pointer the same way.
  return x < 0.5 ? 4 * x * x * x : 1 - Math.pow(-2 * x + 2, 3) / 2;
};

export const MacWindow = Interactive.create({
  Component: MacWindowInner,
  layout: "none",
});
