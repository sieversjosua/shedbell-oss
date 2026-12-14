import { z } from "zod";

export const heroSchema = z.object({
  /** Matches the page's colour scheme; the video's background must equal the page background. */
  theme: z.enum(["light", "dark"]),
});

export type HeroProps = z.infer<typeof heroSchema>;

export type Theme = HeroProps["theme"];

export const palette = (theme: Theme) =>
  theme === "dark"
    ? {
        background: "#000000",
        macShadow: "0 18px 50px rgba(0, 0, 0, 0.7), 0 0 0 1px rgba(255, 255, 255, 0.16)",
        phoneShadow: "0 22px 56px rgba(0, 0, 0, 0.7)",
        phoneEdge: "rgba(255, 255, 255, 0.26)",
        terminalShadow: "0 16px 44px rgba(0, 0, 0, 0.7), 0 0 0 1px rgba(255, 255, 255, 0.14)",
      }
    : {
        background: "#ffffff",
        macShadow: "0 18px 50px rgba(0, 0, 0, 0.16), 0 0 0 1px rgba(0, 0, 0, 0.1)",
        phoneShadow: "0 22px 56px rgba(0, 0, 0, 0.2)",
        phoneEdge: "rgba(0, 0, 0, 0.45)",
        terminalShadow: "0 16px 44px rgba(0, 0, 0, 0.26), 0 0 0 1px rgba(0, 0, 0, 0.35)",
      };
