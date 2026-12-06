import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";
import type { VisualizerState, VisualizerTone } from "../components/ui/ai-voice-visualizer";

type AssistantPhase = VisualizerState | "confirming" | "error";
type AssistantStateSnapshot = { state: AssistantPhase; message?: string | null };

export function useAssistantState() {
  const [phase, setPhase] = useState<AssistantPhase>("idle");
  const [level, setLevel] = useState(0);
  const [message, setMessage] = useState<string | null>(null);

  useEffect(() => {
    let disposed = false;
    let cleanups: UnlistenFn[] = [];

    void Promise.all([
      listen<AssistantStateSnapshot>("assistant-state", (event) => {
        const nextPhase = event.payload.state;
        setPhase(nextPhase);
        setMessage(nextPhase === "error" ? event.payload.message ?? null : null);
        if (nextPhase !== "listening") setLevel(0);
      }),
      listen<number>("assistant-level", (event) => {
        if (!Number.isFinite(event.payload)) return;
        setLevel(Math.min(1, Math.max(0, event.payload)));
      }),
    ])
      .then(async (unlisteners) => {
        if (disposed) {
          unlisteners.forEach((unlisten) => unlisten());
          return;
        }
        cleanups = unlisteners;
        const snapshot = await invoke<AssistantStateSnapshot>("get_assistant_state");
        if (!disposed) {
          setPhase(snapshot.state);
          setMessage(snapshot.state === "error" ? snapshot.message ?? null : null);
        }
      })
      .catch((error) => {
        console.error("[crowkey] assistant state initialization failed", error);
      });

    return () => {
      disposed = true;
      cleanups.forEach((unlisten) => unlisten());
    };
  }, []);

  const tone: VisualizerTone = phase === "confirming" ? "warning" : phase === "error" ? "error" : "default";
  const state: VisualizerState = phase === "confirming" || phase === "error" ? "idle" : phase;

  return { state, tone, level: phase === "listening" ? level : 0, message };
}
