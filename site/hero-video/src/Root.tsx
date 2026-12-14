import type React from "react";
import { Composition } from "remotion";
import { Scene } from "./Hero";
import { DESKTOP, MOBILE, type Layout } from "./layouts";
import { CODE, SIGN_IN } from "./stories";
import { FPS, type Story } from "./story";
import { heroSchema, type HeroProps } from "./theme";

const variants: readonly { id: string; story: Story; layout: Layout }[] = [
  { id: "HeroDesktop", story: SIGN_IN, layout: DESKTOP },
  { id: "HeroMobile", story: SIGN_IN, layout: MOBILE },
  { id: "CodeDesktop", story: CODE, layout: DESKTOP },
  { id: "CodeMobile", story: CODE, layout: MOBILE },
];

const scenes = variants.map(({ id, story, layout }) => {
  const Component: React.FC<HeroProps> = ({ theme }) => <Scene theme={theme} layout={layout} story={story} />;
  Component.displayName = id;
  return { id, story, layout, Component };
});

export const RemotionRoot: React.FC = () => {
  return (
    <>
      {scenes.map(({ id, story, layout, Component }) => (
        <Composition
          key={id}
          id={id}
          component={Component}
          schema={heroSchema}
          durationInFrames={Math.round(story.durationSeconds * FPS)}
          fps={FPS}
          width={layout.width}
          height={layout.height}
          defaultProps={{ theme: "light" }}
        />
      ))}
    </>
  );
};
