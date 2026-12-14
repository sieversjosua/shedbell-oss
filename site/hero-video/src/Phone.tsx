import type React from "react";
import {
  Img,
  Interactive,
  interpolate,
  OffthreadVideo,
  Sequence,
  staticFile,
  Track,
  useCurrentFrame,
  useVideoConfig,
} from "remotion";
import type { Story } from "./story";
import type { Theme } from "./theme";
import { palette } from "./theme";

/** The recording is 906 × 1970 (the simulator's 1206 × 2622 screen, scaled). */
const SCREEN_ASPECT = 906 / 1970;
/** Proportions of an iPhone 16 Pro, relative to the screen width. */
const BEZEL = 0.028;
const SCREEN_RADIUS = 0.155;
const ISLAND = { width: 0.31, height: 0.088, top: 0.03 };

type PhoneProps = {
  readonly style?: React.CSSProperties;
  readonly theme: Theme;
  /** Outer height of the phone body. */
  readonly height: number;
  readonly story: Story;
};

export const phoneWidth = (height: number): number => {
  const screenHeight = height / (1 + 2 * BEZEL * SCREEN_ASPECT);
  const screenWidth = screenHeight * SCREEN_ASPECT;
  return screenWidth * (1 + 2 * BEZEL);
};

/**
 * The real app, recorded in the simulator, inside a clean iPhone body. The clips are the recording
 * with its dead stretches cut; the first frame is held before the push arrives and the screen
 * dissolves back to it at the end so the loop closes.
 */
const PhoneInner: React.FC<PhoneProps> = ({ style, theme, height, story }) => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();
  const t = frame / fps;
  const colors = palette(theme);

  const screenHeight = height / (1 + 2 * BEZEL * SCREEN_ASPECT);
  const screenWidth = screenHeight * SCREEN_ASPECT;
  const bezel = screenWidth * BEZEL;
  const width = screenWidth + 2 * bezel;
  const radius = screenWidth * SCREEN_RADIUS;

  const reset = interpolate(t, [story.cues.resetStart, story.durationSeconds - 1 / fps], [0, 1], {
    extrapolateLeft: "clamp",
    extrapolateRight: "clamp",
  });

  const button = (side: "left" | "right", top: number, length: number) => (
    <i
      style={{
        position: "absolute",
        [side]: -bezel * 0.5,
        top: top * height,
        width: bezel * 0.5,
        height: length * height,
        borderRadius: bezel * 0.2,
        backgroundColor: "#1a1a1a",
        boxShadow: `0 0 0 1px ${colors.phoneEdge}`,
      }}
    />
  );

  return (
    <div style={{ position: "relative", width, height, ...style }}>
      {button("left", 0.185, 0.03)}
      {button("left", 0.245, 0.06)}
      {button("left", 0.318, 0.06)}
      {button("right", 0.27, 0.095)}
      <div
        style={{
          position: "absolute",
          inset: 0,
          borderRadius: radius + bezel,
          backgroundColor: "#0a0a0a",
          boxShadow: `${colors.phoneShadow}, 0 0 0 1px ${colors.phoneEdge}`,
        }}
      />
      <div
        style={{
          position: "absolute",
          left: bezel,
          top: bezel,
          width: screenWidth,
          height: screenHeight,
          borderRadius: radius,
          overflow: "hidden",
          backgroundColor: "#000",
        }}
      >
        <Track name="Phone recording">
          <Img
            name="First frame, held"
            src={staticFile(`${story.folder}/first-frame.png`)}
            durationInFrames={Math.round(story.stillUntil * fps)}
            style={{ position: "absolute", inset: 0, width: "100%", height: "100%" }}
          />
          {story.clips.map((clip) => (
            <Sequence
              key={clip.name}
              name={clip.name}
              from={Math.round(clip.from * fps)}
              durationInFrames={Math.round(clip.duration * fps)}
              layout="none"
            >
              <OffthreadVideo
                src={staticFile(`${story.folder}/recording.mp4`)}
                trimBefore={Math.round(clip.src * fps)}
                durationInFrames={Math.round(clip.duration * fps)}
                muted
                style={{ position: "absolute", inset: 0, width: "100%", height: "100%" }}
              />
            </Sequence>
          ))}
          <Img
            name="First frame, loop reset"
            src={staticFile(`${story.folder}/first-frame.png`)}
            from={Math.round(story.cues.resetStart * fps)}
            style={{ position: "absolute", inset: 0, width: "100%", height: "100%", opacity: reset }}
          />
        </Track>
        <div
          style={{
            position: "absolute",
            left: (screenWidth - screenWidth * ISLAND.width) / 2,
            top: screenWidth * ISLAND.top,
            width: screenWidth * ISLAND.width,
            height: screenWidth * ISLAND.height,
            borderRadius: screenWidth * ISLAND.height,
            backgroundColor: "#000",
          }}
        />
      </div>
    </div>
  );
};

export const Phone = Interactive.create({
  Component: PhoneInner,
  layout: "none",
});
