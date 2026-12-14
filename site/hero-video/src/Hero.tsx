import type React from "react";
import { Interactive, useCurrentFrame, useVideoConfig } from "remotion";
import { framingAt } from "./camera";
import type { Layout } from "./layouts";
import { MacWindow } from "./MacWindow";
import { Phone } from "./Phone";
import type { Story } from "./story";
import { Terminal } from "./Terminal";
import type { Theme } from "./theme";
import { palette } from "./theme";

type SceneProps = {
  readonly theme: Theme;
  readonly layout: Layout;
  readonly story: Story;
};

/**
 * One continuous shot. The stage holds the Mac's Chrome window, the agent's terminal and the
 * iPhone; the camera starts wide, eases toward the phone when the push arrives, pulls back to hold
 * both devices before the phone pinches into the page and drives the Mac, and returns to the
 * opening framing.
 */
const SceneInner: React.FC<SceneProps> = ({ theme, layout, story }) => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();
  const t = frame / fps;
  const colors = palette(theme);
  const { wide, phone, both } = layout.camera;
  const { cues } = story;

  const cam = framingAt(
    [
      { t: 0, framing: wide },
      { t: 1.0, framing: wide },
      { t: cues.bannerTap - 0.6, framing: phone },
      { t: cues.sessionOpen + 0.45, framing: phone },
      { t: cues.pinchStart - 0.1, framing: both },
      { t: cues.tapDone + 0.1, framing: both },
      { t: cues.resetStart - 0.1, framing: wide },
    ],
    t,
  );

  return (
    <div style={{ position: "absolute", inset: 0, backgroundColor: colors.background, overflow: "hidden" }}>
      <div
        style={{
          position: "absolute",
          left: 0,
          top: 0,
          width: layout.width,
          height: layout.height,
          transformOrigin: "0 0",
          translate: `${layout.width / 2 - cam.x * cam.scale}px ${layout.height / 2 - cam.y * cam.scale}px`,
          scale: String(cam.scale),
        }}
      >
        <MacWindow
          name="Chrome on the Mac"
          theme={theme}
          scale={layout.mac.scale}
          story={story}
          style={{ position: "absolute", left: layout.mac.x, top: layout.mac.y }}
        />
        <Terminal
          name="Agent terminal"
          theme={theme}
          story={story}
          width={layout.terminal.width}
          height={layout.terminal.height}
          fontSize={layout.terminal.fontSize}
          style={{ position: "absolute", left: layout.terminal.x, top: layout.terminal.y }}
        />
        <Phone
          name="iPhone"
          theme={theme}
          height={layout.phone.height}
          story={story}
          style={{ position: "absolute", left: layout.phone.x, top: layout.phone.y }}
        />
      </div>
    </div>
  );
};

export const Scene = Interactive.create({
  Component: SceneInner,
  layout: "absolute-fill",
});
