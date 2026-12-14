import type React from "react";
import { Interactive, interpolate, useCurrentFrame, useVideoConfig } from "remotion";
import type { Story, TerminalPart } from "./story";
import type { Theme } from "./theme";
import { palette } from "./theme";

type TerminalProps = {
  readonly style?: React.CSSProperties;
  readonly theme: Theme;
  readonly width: number;
  readonly height: number;
  readonly fontSize: number;
  readonly story: Story;
};

const MONO = 'ui-monospace, "SF Mono", Menlo, Consolas, monospace';

const TONES: Record<NonNullable<TerminalPart["tone"]>, React.CSSProperties> = {
  muted: { color: "rgba(255,255,255,0.45)" },
  code: { color: "#ffd60a", fontWeight: 700 },
  ok: { color: "#30d158" },
};

/**
 * The agent's terminal: it is working, it stalls waiting for a human, and it continues once the
 * phone taps Done. Dark in both colour schemes, like a terminal.
 */
const TerminalInner: React.FC<TerminalProps> = ({ style, theme, width, height, fontSize, story }) => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();
  const t = frame / fps;
  const colors = palette(theme);
  const unit = fontSize;

  const reset = interpolate(t, [story.cues.resetStart, story.durationSeconds - 1 / fps], [0, 1], {
    extrapolateLeft: "clamp",
    extrapolateRight: "clamp",
  });
  const { lines } = story.terminal;
  const printed = lines.filter((l) => t >= l.at).length;
  const caretOn = Math.floor(t * 2) % 2 === 0;
  // The caret sits on the last printed line, back on the first once the reset has mostly faded.
  const caretLine = reset > 0.5 ? 0 : printed - 1;

  const line = (index: number, parts: readonly TerminalPart[]) => {
    // The opening line stays through the reset; the rest fade out with it.
    const shown = index < printed ? (index === 0 ? 1 : 1 - reset) : 0;
    return (
      <div key={index} style={{ opacity: shown, whiteSpace: "pre", height: unit * 1.7, display: "flex", alignItems: "center" }}>
        {parts.map((part, i) => (
          <span key={i} style={part.tone ? TONES[part.tone] : undefined}>
            {part.text}
          </span>
        ))}
        <i
          style={{
            display: "inline-block",
            marginLeft: unit * 0.2,
            width: unit * 0.58,
            height: unit * 1.1,
            backgroundColor: "rgba(255,255,255,0.92)",
            opacity: caretLine === index && caretOn ? 1 : 0,
          }}
        />
      </div>
    );
  };

  return (
    <div
      style={{
        position: "relative",
        width,
        height,
        borderRadius: unit * 0.6,
        overflow: "hidden",
        backgroundColor: "#0c0c0c",
        boxShadow: colors.terminalShadow,
        color: "rgba(255,255,255,0.92)",
        fontFamily: MONO,
        fontSize,
        fontWeight: 500,
        letterSpacing: "-0.01em",
        ...style,
      }}
    >
      <div
        style={{
          height: unit * 1.9,
          display: "flex",
          alignItems: "center",
          gap: unit * 0.42,
          paddingLeft: unit * 0.8,
          backgroundColor: "#1c1c1c",
          borderBottom: "1px solid rgba(255,255,255,0.06)",
        }}
      >
        {/* Not the frontmost window (Chrome is), so its lights are grey like on a real Mac. */}
        {[0, 1, 2].map((i) => (
          <i key={i} style={{ width: unit * 0.62, height: unit * 0.62, borderRadius: "50%", backgroundColor: "#4a4a4a" }} />
        ))}
      </div>
      <div style={{ padding: `${unit * 0.9}px ${unit * 1.1}px` }}>
        {lines.map((l, i) => line(i, l.parts))}
      </div>
    </div>
  );
};

export const Terminal = Interactive.create({
  Component: TerminalInner,
  layout: "none",
});
