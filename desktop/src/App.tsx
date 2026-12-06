import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";
import mailAccessDefinition from "../shared/mail-access-levels.json";
import { AIVoiceVisualizer, type VisualizerState, type VisualizerTone } from "./components/ui/ai-voice-visualizer";
import { useAssistantState } from "./hooks/useAssistantState";

type MailAccessDefinition = { key: string; label: string; scopes: string[] };
const MAIL_ACCESS_LEVELS = mailAccessDefinition.levels as MailAccessDefinition[];
type MailAccessLevel = (typeof MAIL_ACCESS_LEVELS)[number]["key"];
type MailPermissionKey = "list" | "read" | "search" | "draft" | "send";
type MailStatus = {
  provider: "local" | "gmail" | string;
  gmailStatus: "Not connected" | "Connecting" | "Connected" | "Needs reconnect" | "Setup needed" | string;
  gmailEmail?: string | null;
  accessLevel: MailAccessLevel;
  setupNeeded: boolean;
  permissions: Record<MailPermissionKey, "always" | "ask" | "block" | string>;
  statusReason?: string | null;
};
type Gesture = { type: string; side: number; time: number };
type ApprovalPrompt = { id: string; summary: string };
type Status = {
  connected: boolean;
  connecting?: boolean;
  device_name?: string | null;
  trigger_action?: number;
  trigger_label?: string;
  error?: string;
};
type AudioDeviceInfo = {
  input_device: string;
  input_device_name: string;
  output_device: string;
  output_device_name: string;
  current_input: string;
  current_output: string;
  available_inputs: string[];
  available_outputs: string[];
};
type RuntimeSnapshot = {
  status: Status;
  gestures: Gesture[];
  recording: { type: string };
  conversation?: { user: string; assistant: string } | null;
  current_transcript?: string | null;
  current_assistant_response?: string | null;
  pending_approval?: ApprovalPrompt | null;
  last_error?: { message: string; detail?: string } | null;
  ai_provider?: string;
  ai_model?: string;
};
type VoiceEvent = {
  type?: string;
  user?: string;
  assistant?: string;
  message?: string;
  detail?: string;
};
type MemoryFact = {
  id: string;
  text: string;
  category: string;
  created_at: string;
  updated_at: string;
  source: string;
  status: string;
};
type Reminder = {
  id: string;
  text: string;
  created_at: string;
  due_at: string;
  status: "pending" | "delivered" | "done" | "snoozed" | "cancelled" | string;
  delivered_at?: string | null;
  repeat: string;
};
type Bill = {
  id: string;
  payee: string;
  amount: number;
  currency: string;
  due_date: string;
  status: "due" | "paid" | "cancelled" | string;
  created_at: string;
  paid_at?: string | null;
  source: "sample" | "user" | "email" | string;
  simulated_receipt_id?: string | null;
};

type CalendarAccessLevel = "read_only" | "read_add" | "full";
type CalendarStatus = {
  provider: "local" | "google" | string;
  google_status: "Not connected" | "Connecting" | "Connected" | "Needs reconnect" | "Setup needed" | string;
  google_email?: string | null;
  access_level: CalendarAccessLevel;
  setup_needed: boolean;
  permissions: Record<string, "always" | "ask" | "block" | string>;
};

function App() {
  const assistant = useAssistantState();
  const [status, setStatus] = useState<Status>({ connected: false });
  const [lastError, setLastError] = useState<{ message: string; detail?: string } | null>(null);
  const [currentTranscript, setCurrentTranscript] = useState("");
  const [assistantResponse, setAssistantResponse] = useState("");
  const [pendingApproval, setPendingApproval] = useState<ApprovalPrompt | null>(null);
  const [activity, setActivity] = useState<Array<{ id: number; label: string; time: string }>>([]);
  const [page, setPage] = useState<"home" | "connections">("home");
  const [audioDevices, setAudioDevices] = useState<AudioDeviceInfo | null>(null);

  useEffect(() => {
    const recordActivity = (label: string, timestamp?: string) => {
      const occurredAt = timestamp ? new Date(timestamp) : new Date();
      setActivity((current) => [{
        id: Date.now() + Math.random(),
        label,
        time: occurredAt.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" }),
      }, ...current].slice(0, 20));
    };
    const applySnapshot = (snapshot: RuntimeSnapshot) => {
      if (snapshot.status) setStatus(snapshot.status);
      if (snapshot.current_transcript) setCurrentTranscript(snapshot.current_transcript);
      if (snapshot.current_assistant_response !== undefined) {
        setAssistantResponse(snapshot.current_assistant_response ?? "");
      } else if (snapshot.conversation?.assistant) {
        setAssistantResponse(snapshot.conversation.assistant);
      }
      if (snapshot.pending_approval !== undefined) setPendingApproval(snapshot.pending_approval);
      if (snapshot.last_error?.message) setLastError(snapshot.last_error);
    };
    let disposed = false;
    let cleanups: Array<() => void> = [];
    const refreshAudioDevices = () => {
      void invoke<AudioDeviceInfo>("get_audio_devices").then((value) => {
        if (!disposed) setAudioDevices(value);
      }).catch((error) => {
        console.debug("[crowkey] audio device status unavailable", error);
      });
    };
    refreshAudioDevices();

    void Promise.all([
      listen<Status>("earbuds_status", (event) => setStatus(event.payload)),
      listen<Gesture>("gesture", (event) => {
        recordActivity(`Earbud gesture · ${event.payload.type}`);
      }),
      listen<VoiceEvent>("voice_state", (event) => {
        if ((event.payload.type === "transcript" || event.payload.type === "approval_transcript") && event.payload.user) {
          setCurrentTranscript(event.payload.user);
          setAssistantResponse("");
          recordActivity(event.payload.type === "approval_transcript" ? "Voice approval response received" : "Voice request received");
        }
        if (event.payload.type === "assistant_response" && event.payload.assistant) {
          setAssistantResponse(event.payload.assistant);
        }
        if (event.payload.type === "conversation") {
          if (event.payload.assistant) setAssistantResponse(event.payload.assistant);
          setLastError(null);
          recordActivity("Assistant response completed");
        }
        if (event.payload.type === "error" && event.payload.message) {
          setLastError({ message: event.payload.message, detail: event.payload.detail });
          recordActivity("Assistant encountered an error");
        }
      }),
      listen<ApprovalPrompt | null>("approval-requested", (event) => {
        setPendingApproval(event.payload);
        if (event.payload) recordActivity("Approval requested");
      }),
      listen<{ approved: boolean }>("approval-resolved", (event) => {
        recordActivity(event.payload.approved ? "Action approved" : "Action denied");
      }),
      listen<{ action: string; time: string; result: string }>("mail-activity", (event) => {
        recordActivity(`Mail ${event.payload.action} · ${event.payload.result}`, event.payload.time);
      }),
      listen<{ action: string; time: string; result: string }>("memory-activity", (event) => {
        recordActivity(`Memory ${event.payload.action} · ${event.payload.result}`, event.payload.time);
      }),
      listen<{ action: string; bill_id?: string | null; time: string; result: string }>("bill-activity", (event) => {
        recordActivity(`Payments ${event.payload.action} · ${event.payload.result}`, event.payload.time);
      }),
    ]).then(async (unlisteners) => {
      if (disposed) {
        unlisteners.forEach((unlisten) => unlisten());
        return;
      }
      cleanups = unlisteners;
      const snapshot = await invoke<RuntimeSnapshot>("get_runtime_status");
      if (!disposed) applySnapshot(snapshot);
    }).catch((error) => {
      console.error("[crowkey] Home initialization failed", error);
    });

    const snapshotPoll = window.setInterval(() => {
      void invoke<RuntimeSnapshot>("get_runtime_status").then(applySnapshot).catch((error) => {
        console.debug("[crowkey] runtime snapshot unavailable", error);
      });
    }, 500);
    const audioDevicesPoll = window.setInterval(refreshAudioDevices, 5000);

    return () => {
      disposed = true;
      window.clearInterval(snapshotPoll);
      window.clearInterval(audioDevicesPoll);
      cleanups.forEach((cleanup) => cleanup());
    };
  }, []);

  return (
    <main className="min-h-screen overflow-auto bg-crow-bg">
      {page === "connections" ? (
        <ConnectionsPage onBack={() => setPage("home")} />
      ) : (
        <Home
          status={status}
          state={assistant.state}
          tone={assistant.tone}
          level={assistant.level}
          assistantMessage={assistant.message}
          transcript={currentTranscript}
          assistantResponse={assistantResponse}
          pendingApproval={pendingApproval}
          lastError={lastError}
          onDismissError={() => setLastError(null)}
          onOpenConnections={() => setPage("connections")}
          activity={activity}
          audioDevices={audioDevices}
        />
      )}
    </main>
  );
}

function Home({
  status,
  state,
  tone,
  level,
  assistantMessage,
  transcript,
  assistantResponse,
  pendingApproval,
  lastError,
  onDismissError,
  onOpenConnections,
  activity,
  audioDevices,
}: {
  status: Status;
  state: VisualizerState;
  tone: VisualizerTone;
  level: number;
  assistantMessage: string | null;
  transcript: string;
  assistantResponse: string;
  pendingApproval: ApprovalPrompt | null;
  lastError: { message: string; detail?: string } | null;
  onDismissError: () => void;
  onOpenConnections: () => void;
  activity: Array<{ id: number; label: string; time: string }>;
  audioDevices: AudioDeviceInfo | null;
}) {
  const [activityOpen, setActivityOpen] = useState(false);
  const [memoryOpen, setMemoryOpen] = useState(false);
  const [upcomingBills, setUpcomingBills] = useState<Bill[]>([]);
  const [billError, setBillError] = useState("");
  const assistantWords = assistantResponse.trim().split(/\s+/).filter(Boolean);
  const [visibleWordCount, setVisibleWordCount] = useState(0);

  useEffect(() => {
    let disposed = false;
    const refresh = () => {
      void invoke<Bill[]>("list_bills", { filter: "all" }).then((bills) => {
        if (!disposed) {
          const now = new Date();
          const today = `${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, "0")}-${String(now.getDate()).padStart(2, "0")}`;
          setUpcomingBills(bills.filter((bill) => bill.status === "due" && bill.due_date >= today));
          setBillError("");
        }
      }).catch((error) => {
        if (!disposed) setBillError(`Couldn't load bills: ${String(error)}`);
      });
    };
    refresh();
    const poll = window.setInterval(refresh, 30000);
    return () => {
      disposed = true;
      window.clearInterval(poll);
    };
  }, []);

  useEffect(() => {
    if (state !== "speaking" || assistantWords.length === 0) {
      setVisibleWordCount(assistantWords.length);
      return;
    }

    let wordCount = 1;
    setVisibleWordCount(wordCount);
    if (wordCount >= assistantWords.length) return;

    const timer = window.setInterval(() => {
      wordCount += 1;
      setVisibleWordCount(wordCount);
      if (wordCount >= assistantWords.length) window.clearInterval(timer);
    }, 360);
    return () => window.clearInterval(timer);
  }, [assistantResponse, state]);

  const displayedAssistantResponse = state === "speaking"
    ? assistantWords.slice(0, visibleWordCount).join(" ")
    : assistantResponse;
  const caption = pendingApproval
    ? "Waiting for your approval"
    : tone === "error"
      ? assistantMessage || "Something went wrong"
      : ({
          idle: status.connected ? "Triple-tap your earbuds to talk to Crowkey" : "Connect your earbuds to get started",
          listening: "Listening",
          thinking: "Thinking",
          speaking: "Speaking",
        } satisfies Record<VisualizerState, string>)[state];
  const statusLabel = status.connected
    ? `${status.device_name || "Earbuds"} connected`
    : status.connecting
      ? "Connecting earbuds"
      : "Earbuds disconnected";

  return (
    <div className="home-shell">
      <header className="home-header">
        <div className="home-header-status">
          <span className={`status-dot ${status.connected ? "is-connected" : status.connecting ? "is-connecting" : ""}`} />
          <span>{statusLabel}</span>
          {audioDevices && (
            <small className="home-audio-devices">
              Mic: {audioDevices.current_input} · Output: {audioDevices.current_output}
            </small>
          )}
        </div>
        <div className="home-model">Crowkey</div>
        <div className="home-header-actions">
          <button type="button" className="home-link" onClick={() => setMemoryOpen((open) => !open)}>Memory</button>
          <button type="button" className="home-link" onClick={onOpenConnections}>Connections</button>
        </div>
      </header>

      <main className="home-main">
        <section className="home-hero" aria-live="polite">
          <AIVoiceVisualizer state={state} tone={tone} level={level} size="lg" bars={9} waveformWhenIdle className="home-wave" />
          {(assistantResponse || transcript) && (
            <p className="home-transcript-label">
              {assistantResponse ? (state === "speaking" ? "Crowkey is saying" : "Crowkey said") : "You said"}
            </p>
          )}
          <h1 className="home-transcript">
            {assistantResponse ? displayedAssistantResponse : transcript || "Ready when you are"}
          </h1>
          <p className={`home-caption ${tone === "error" ? "is-error" : ""}`}>{caption}</p>
        </section>

        <aside className="home-bills-panel" aria-label="Upcoming simulated bills">
          <div className="home-bills-heading"><strong>Upcoming bills</strong><span>Simulated</span></div>
          {upcomingBills.length ? upcomingBills.map((bill) => (
            <div className="home-bill-row" key={bill.id}>
              <span>{bill.payee}</span>
              <time>{new Date(`${bill.due_date}T00:00:00`).toLocaleDateString([], { day: "numeric", month: "short" })}</time>
            </div>
          )) : billError ? <p className="home-bills-error" role="alert">{billError}</p> : <p className="home-bills-empty">No upcoming bills.</p>}
        </aside>

        {lastError && (
          <div className="home-error" role="alert">
            <span>{lastError.message === "invalid calendar and time" ? "I couldn't read that date, can you say it again?" : lastError.message}</span>
            <button type="button" onClick={onDismissError} aria-label="Dismiss error">×</button>
          </div>
        )}

        {pendingApproval && (
          <section className="approval-card" aria-label="Action approval request">
            <p className="approval-summary">{pendingApproval.summary}</p>
            <p className="approval-hint">Listening for your voice · say “yes” to approve or “no” to deny</p>
          </section>
        )}
      </main>

      <MemoryPanel open={memoryOpen} onClose={() => setMemoryOpen(false)} />

      <button type="button" className="activity-toggle" onClick={() => setActivityOpen((open) => !open)} aria-expanded={activityOpen}>
        Activity log
      </button>
      {activityOpen && (
        <aside className="activity-panel" aria-label="Recent activity">
          <div className="activity-panel-heading">
            <strong>Recent activity</strong>
            <button type="button" onClick={() => setActivityOpen(false)} aria-label="Close activity log">×</button>
          </div>
          {activity.length ? activity.map((item) => (
            <div key={item.id} className="activity-item"><span>{item.label}</span><time>{item.time}</time></div>
          )) : <p className="activity-empty">Activity will appear here.</p>}
        </aside>
      )}
    </div>
  );
}

function MemoryPanel({ open, onClose }: { open: boolean; onClose: () => void }) {
  const [facts, setFacts] = useState<MemoryFact[]>([]);
  const [reminders, setReminders] = useState<Reminder[]>([]);
  const [speakWhenDue, setSpeakWhenDue] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    let disposed = false;
    const refresh = async () => {
      try {
        const [savedFacts, savedReminders, preferences] = await Promise.all([
          invoke<MemoryFact[]>("list_memory_facts"),
          invoke<Reminder[]>("list_memory_reminders", { range: "all" }),
          invoke<{ speak_reminders_when_due: boolean }>("get_memory_preferences"),
        ]);
        if (disposed) return;
        setFacts(savedFacts);
        setReminders(savedReminders);
        setSpeakWhenDue(preferences.speak_reminders_when_due);
        setError("");
      } catch (reason) {
        if (!disposed) setError(`Couldn't load memory: ${String(reason)}`);
      }
    };
    void refresh();
    const poll = window.setInterval(() => { void refresh(); }, 30000);
    let unlisten: (() => void) | undefined;
    void listen<Reminder[]>("memory-reminders-due", () => { void refresh(); })
      .then((cleanup) => {
        if (disposed) cleanup();
        else unlisten = cleanup;
      })
      .catch((reason) => {
        if (!disposed) setError(`Couldn't listen for reminders: ${String(reason)}`);
      });
    return () => {
      disposed = true;
      window.clearInterval(poll);
      unlisten?.();
    };
  }, []);

  const runAction = async (action: () => Promise<void>) => {
    try {
      await action();
      const [savedFacts, savedReminders] = await Promise.all([
        invoke<MemoryFact[]>("list_memory_facts"),
        invoke<Reminder[]>("list_memory_reminders", { range: "all" }),
      ]);
      setFacts(savedFacts);
      setReminders(savedReminders);
      setError("");
    } catch (reason) {
      setError(`Couldn't update memory: ${String(reason)}`);
    }
  };

  const forgetAll = () => {
    if (!window.confirm("Delete all saved memories and reminders from this PC? This cannot be undone.")) return;
    void runAction(async () => { await invoke("forget_everything_memory"); });
  };

  const exportData = async () => {
    try {
      const data = await invoke<string>("export_memory");
      const url = URL.createObjectURL(new Blob([data], { type: "application/json" }));
      const link = document.createElement("a");
      link.href = url;
      link.download = "crowkey-memory.json";
      link.click();
      URL.revokeObjectURL(url);
      setError("");
    } catch (reason) {
      setError(`Couldn't export memory: ${String(reason)}`);
    }
  };

  const dueReminders = reminders.filter((reminder) => reminder.status === "delivered");
  const displayDate = (raw: string) => new Date(raw).toLocaleDateString([], { day: "numeric", month: "long" });

  return (
    <>
      {dueReminders.length > 0 && (
        <section className="reminder-due-card" aria-label="Due reminders" aria-live="polite">
          <strong>Due reminder{dueReminders.length === 1 ? "" : "s"}</strong>
          {dueReminders.map((reminder) => (
            <div className="reminder-due-item" key={reminder.id}>
              <p>On {displayDate(reminder.created_at)}, you asked me to remind you about {reminder.text}.</p>
              <div>
                <button type="button" onClick={() => void runAction(async () => {
                  await invoke("complete_memory_reminder", { id: reminder.id });
                })}>Done</button>
                <button type="button" onClick={() => void runAction(async () => {
                  await invoke("snooze_memory_reminder", {
                    id: reminder.id,
                    newWhen: new Date(Date.now() + 60 * 60 * 1000).toISOString(),
                  });
                })}>Snooze one hour</button>
              </div>
            </div>
          ))}
        </section>
      )}

      {open && (
        <aside className="memory-panel" aria-label="Memory">
          <div className="memory-panel-heading">
            <div>
              <strong>Memory</strong>
              <span>Stored locally on this PC. Never uploaded.</span>
            </div>
            <button type="button" onClick={onClose} aria-label="Close memory panel">×</button>
          </div>
          <label className="memory-speak-setting">
            <input
              type="checkbox"
              checked={speakWhenDue}
              onChange={(event) => {
                const enabled = event.currentTarget.checked;
                setSpeakWhenDue(enabled);
                void invoke<boolean>("set_speak_reminders_when_due", { enabled })
                  .then(setSpeakWhenDue)
                  .catch((reason) => setError(`Couldn't save reminder setting: ${String(reason)}`));
              }}
            />
            <span>Speak reminders when due <small>Uses the Windows voice locally.</small></span>
          </label>
          <section className="memory-list-section">
            <h2>Saved facts</h2>
            {facts.length ? facts.map((fact) => (
              <div className="memory-list-item" key={fact.id}>
                <p>{fact.text}</p>
                <button type="button" onClick={() => void runAction(async () => {
                  await invoke("delete_memory_fact", { id: fact.id });
                })} aria-label="Delete saved fact">Delete</button>
              </div>
            )) : <p className="memory-empty">No saved facts.</p>}
          </section>
          <section className="memory-list-section">
            <h2>Reminders</h2>
            {reminders.length ? reminders.map((reminder) => (
              <div className="memory-list-item" key={reminder.id}>
                <p><strong>{displayDate(reminder.due_at)}</strong> · {reminder.text}</p>
                <button type="button" onClick={() => void runAction(async () => {
                  await invoke("cancel_memory_reminder", { id: reminder.id });
                })} aria-label="Delete reminder">Delete</button>
              </div>
            )) : <p className="memory-empty">No upcoming reminders.</p>}
          </section>
          {error && <p className="memory-error" role="alert">{error}</p>}
          <div className="memory-panel-actions">
            <button type="button" onClick={() => void exportData()}>Export my data</button>
            <button type="button" onClick={forgetAll}>Delete all my data</button>
          </div>
        </aside>
      )}
    </>
  );
}

function ConnectionsPage({ onBack }: { onBack: () => void }) {
  const [calendar, setCalendar] = useState<CalendarStatus>({
    provider: "local",
    google_status: "Not connected",
    google_email: null,
    access_level: "read_only",
    setup_needed: true,
    permissions: {
      list_events: "always",
      find_free_slot: "always",
      add_event: "ask",
      move_event: "ask",
      rename_event: "ask",
      delete_event: "ask",
    },
  });
  const [testResult, setTestResult] = useState("");
  const [savedAccessLevel, setSavedAccessLevel] = useState<CalendarAccessLevel>("read_only");
  const [busy, setBusy] = useState(false);
  const [mail, setMail] = useState<MailStatus>({
    provider: "local",
    gmailStatus: "Not connected",
    gmailEmail: null,
    accessLevel: MAIL_ACCESS_LEVELS[0]?.key || "read_only",
    setupNeeded: true,
    permissions: { list: "always", read: "always", search: "always", draft: "always", send: "ask" },
  });
  const [mailBusy, setMailBusy] = useState(false);
  const [mailConnecting, setMailConnecting] = useState(false);
  const [mailMessage, setMailMessage] = useState("");
  const [audioDevices, setAudioDevices] = useState<AudioDeviceInfo | null>(null);
  const [audioBusy, setAudioBusy] = useState(false);
  const [audioMessage, setAudioMessage] = useState("");
  const [bills, setBills] = useState<Bill[]>([]);
  const [billsBusy, setBillsBusy] = useState(false);
  const [billsMessage, setBillsMessage] = useState("");

  useEffect(() => {
    let disposed = false;
    const cleanups: Array<() => void> = [];
    void listen<CalendarStatus>("calendar-status", (event) => {
      if (!disposed) setCalendar((current) => ({
        ...current,
        ...event.payload,
        access_level: event.payload.access_level || current.access_level,
        permissions: event.payload.permissions || current.permissions,
      }));
    }).then((unlisten) => {
      if (disposed) unlisten();
      else cleanups.push(unlisten);
    });
    void listen<MailStatus>("mail-status", (event) => {
      if (!disposed) setMail(event.payload);
    }).then((unlisten) => {
      if (disposed) unlisten();
      else cleanups.push(unlisten);
    });
    void invoke<CalendarStatus>("calendar_status").then((value) => {
      if (!disposed) setCalendar(value);
      if (!disposed) setSavedAccessLevel(value.access_level);
      void invoke<{ access_level: CalendarAccessLevel; permissions: Record<string, string> }>("calendar_get_permissions").then((permissions) => {
        if (!disposed) setCalendar((current) => ({
          ...current,
          access_level: permissions.access_level,
          permissions: permissions.permissions,
        }));
      }).catch(() => undefined);
    }).catch(() => undefined);
    void invoke<MailStatus>("mail_status").then((value) => {
      if (!disposed) setMail(value);
    }).catch((error) => {
      if (!disposed) setMailMessage(`Couldn't load mail settings: ${String(error)}`);
    });
    void invoke<AudioDeviceInfo>("get_audio_devices").then((value) => {
      if (!disposed) setAudioDevices(value);
    }).catch((error) => {
      if (!disposed) setAudioMessage(`Couldn't load audio devices: ${String(error)}`);
    });
    void invoke<Bill[]>("list_bills", { filter: "all" }).then((value) => {
      if (!disposed) setBills(value);
    }).catch((error) => {
      if (!disposed) setBillsMessage(`Couldn't load bills: ${String(error)}`);
    });
    return () => {
      disposed = true;
      cleanups.forEach((cleanup) => cleanup());
    };
  }, []);

  const resetDemoBills = async () => {
    if (!window.confirm("Restore the four sample bills? User-added bills will be kept.")) return;
    setBillsBusy(true);
    try {
      await invoke("reset_demo_bills");
      setBills(await invoke<Bill[]>("list_bills", { filter: "all" }));
      setBillsMessage("Sample bills restored.");
    } catch (error) {
      setBillsMessage(`Couldn't reset demo bills: ${String(error)}`);
    } finally {
      setBillsBusy(false);
    }
  };

  const saveAudioDevices = async (next: AudioDeviceInfo) => {
    setAudioBusy(true);
    try {
      const saved = await invoke<AudioDeviceInfo>("save_audio_devices", {
        inputDevice: next.input_device,
        inputDeviceName: next.input_device_name,
        outputDevice: next.output_device,
        outputDeviceName: next.output_device_name,
      });
      setAudioDevices(saved);
      setAudioMessage("");
    } catch (error) {
      setAudioMessage(`Couldn't save audio device settings: ${String(error)}`);
    } finally {
      setAudioBusy(false);
    }
  };

  const setProvider = async (provider: "local" | "google") => {
    setBusy(true);
    try {
      const status = await invoke<CalendarStatus>("calendar_set_provider", { provider });
      setCalendar((current) => ({ ...current, ...status }));
    } catch (error) {
      setTestResult(String(error));
    } finally {
      setBusy(false);
    }
  };

  const connectGoogle = async () => {
    setBusy(true);
    try {
      const status = await invoke<CalendarStatus>("calendar_connect_google");
      setCalendar((current) => ({ ...current, ...status }));
    } catch (error) {
      setTestResult(String(error));
    } finally {
      setBusy(false);
    }
  };

  const disconnectGoogle = async () => {
    setBusy(true);
    try {
      const status = await invoke<CalendarStatus>("calendar_disconnect");
      setCalendar((current) => ({ ...current, ...status }));
      setTestResult("Disconnected and removed saved sign-in.");
    } catch (error) {
      setTestResult(String(error));
    } finally {
      setBusy(false);
    }
  };

  const saveCalendarPermissions = async (
    accessLevel: CalendarAccessLevel,
    permissions: CalendarStatus["permissions"],
  ) => {
    const previousAccessLevel = savedAccessLevel;
    setCalendar((current) => ({ ...current, access_level: accessLevel, permissions }));
    setBusy(true);
    try {
      const saved = await invoke<{ access_level: CalendarAccessLevel; permissions: Record<string, string> }>("calendar_save_permissions", {
        accessLevel,
        permissions,
      });
      setCalendar((current) => ({
        ...current,
        access_level: saved.access_level,
        permissions: saved.permissions,
      }));
      setSavedAccessLevel(saved.access_level);
    } catch (error) {
      setCalendar((current) => ({
        ...current,
        access_level: previousAccessLevel,
      }));
      setTestResult(`Couldn't save calendar permissions: ${String(error)}`);
    } finally {
      setBusy(false);
    }
  };

  const setAccessLevel = (accessLevel: CalendarAccessLevel) => {
    void saveCalendarPermissions(accessLevel, calendar.permissions);
  };

  const setPermission = (action: string, rule: "always" | "ask" | "block") => {
    const permissions = {
      ...calendar.permissions,
      [action]: rule === "always" && (action === "move_event" || action === "delete_event") ? "ask" : rule,
    };
    void saveCalendarPermissions(calendar.access_level, permissions);
  };

  const setMailProvider = async (provider: "local" | "gmail") => {
    setMailBusy(true);
    setMailMessage("");
    try {
      const status = await invoke<MailStatus>("mail_set_provider", { provider });
      setMail(status);
    } catch (error) {
      setMailMessage(`Couldn't change mail source: ${String(error)}`);
    } finally {
      setMailBusy(false);
    }
  };

  const connectGmail = async () => {
    setMailBusy(true);
    setMailConnecting(true);
    setMailMessage("");
    setMail((current) => ({ ...current, gmailStatus: "Connecting", statusReason: null }));
    try {
      const status = await invoke<MailStatus>("mail_connect_gmail");
      setMail(status);
    } catch (error) {
      const reason = String(error);
      setMailMessage(reason);
      try {
        const status = await invoke<MailStatus>("mail_status");
        setMail({ ...status, statusReason: reason });
      } catch {
        setMail((current) => ({ ...current, gmailStatus: "Not connected", statusReason: reason }));
      }
    } finally {
      setMailConnecting(false);
      setMailBusy(false);
    }
  };

  const cancelGmailConnect = async () => {
    setMailMessage("Cancelling Gmail sign-in...");
    try {
      const status = await invoke<MailStatus>("mail_cancel_connect");
      setMail(status);
    } catch (error) {
      setMailMessage(`Couldn't cancel Gmail sign-in: ${String(error)}`);
    }
  };

  const disconnectGmail = async () => {
    setMailBusy(true);
    setMailMessage("");
    try {
      const status = await invoke<MailStatus>("mail_disconnect");
      setMail(status);
      setMailMessage("Gmail disconnected. Calendar sign-in was left unchanged.");
    } catch (error) {
      setMailMessage(`Couldn't disconnect Gmail: ${String(error)}`);
    } finally {
      setMailBusy(false);
    }
  };

  const saveMailPermissions = async (accessLevel: MailAccessLevel, permissions: MailStatus["permissions"]) => {
    const previous = mail;
    setMail((current) => ({ ...current, accessLevel, permissions }));
    setMailBusy(true);
    setMailMessage("");
    try {
      const status = await invoke<MailStatus>("mail_save_permissions", { accessLevel, permissions });
      setMail(status);
    } catch (error) {
      setMail(previous);
      setMailMessage(`Couldn't save mail permissions: ${String(error)}`);
    } finally {
      setMailBusy(false);
    }
  };

  const setMailPermission = (action: MailPermissionKey, rule: "always" | "ask" | "block") => {
    const permissions = {
      ...mail.permissions,
      [action]: action === "send" && rule === "always" ? "ask" : rule,
    };
    void saveMailPermissions(mail.accessLevel, permissions);
  };

  const disconnectAllGoogle = async () => {
    if (!window.confirm("Disconnect both Calendar and Gmail and revoke Google access?")) return;
    setMailBusy(true);
    setMailMessage("");
    try {
      const status = await invoke<{ calendar: CalendarStatus; mail: MailStatus }>("mail_disconnect_all");
      setCalendar(status.calendar);
      setMail(status.mail);
      setMailMessage("Calendar and Gmail disconnected.");
    } catch (error) {
      setMailMessage(`Couldn't disconnect Google accounts: ${String(error)}`);
    } finally {
      setMailBusy(false);
    }
  };

  const statusChip = (label: string, tone: "green" | "yellow" | "red" | "gray") => {
    return <span className={`connection-status is-${tone}`}><span aria-hidden="true" />{label}</span>;
  };

  const googleTone = calendar.google_status === "Connected"
    ? "green"
    : calendar.google_status === "Connecting"
      ? "yellow"
      : calendar.google_status === "Setup needed" || calendar.google_status === "Needs reconnect"
        ? "red"
        : "gray";

  const mailTone = mail.gmailStatus === "Connected"
    ? "green"
    : mail.gmailStatus === "Connecting"
      ? "yellow"
      : mail.gmailStatus === "Needs reconnect" || mail.gmailStatus === "Setup needed"
        ? "red"
        : "gray";

  const mailActions: Array<[MailPermissionKey, string]> = [
    ["list", "List email"],
    ["read", "Read email"],
    ["search", "Search email"],
    ["draft", "Draft email"],
    ["send", "Send email"],
  ];

  const actions = [
    ["list_events", "List events"],
    ["find_free_slot", "Find free time"],
    ["add_event", "Add event"],
    ["move_event", "Move event"],
    ["delete_event", "Delete event"],
  ] as const;

  return (
    <div className="connections-page">
      <header className="connections-header">
        <button type="button" onClick={onBack} className="connections-back">
          <svg aria-hidden="true" viewBox="0 0 24 24"><path d="M19 12H5m7 7-7-7 7-7" /></svg>
          <span>Home</span>
        </button>
        <div className="connections-title">
          <span className="connections-eyebrow">PREFERENCES</span>
          <h1>Connections</h1>
          <p>Choose which services Crowkey can use and what it can do.</p>
        </div>
      </header>

      <div className="connections-layout">
      <section className="connections-card audio-devices-card" aria-label="Audio device settings">
        <div className="connection-heading-copy">
          <h2>Audio devices</h2>
          <p>Choose the microphone and speaker independently. Earbud triple-tap remains available through its separate Bluetooth link.</p>
        </div>
        <div className="connection-settings-grid">
          <label className="connection-field">
            <span>Input device</span>
            <span className="connection-select-wrap">
              <select
                className="connection-select"
                value={audioDevices?.input_device || "laptop_microphone"}
                disabled={audioBusy || !audioDevices}
                onChange={(event) => {
                  if (!audioDevices) return;
                  const inputDevice = event.currentTarget.value;
                  const inputDeviceName = inputDevice === "named"
                    ? audioDevices.input_device_name || audioDevices.available_inputs[0] || ""
                    : audioDevices.input_device_name;
                  void saveAudioDevices({ ...audioDevices, input_device: inputDevice, input_device_name: inputDeviceName });
                }}
              >
                <option value="laptop_microphone">Laptop microphone</option>
                <option value="windows_default">Windows default input</option>
                <option value="earbuds">Earbuds microphone</option>
                <option value="named">Choose a named device</option>
              </select>
            </span>
            <small>Using the laptop microphone can keep Bluetooth earbuds out of hands-free call mode.</small>
          </label>
          {audioDevices?.input_device === "named" && (
            <label className="connection-field">
              <span>Named input device</span>
              <span className="connection-select-wrap">
                <select
                  className="connection-select"
                  value={audioDevices.input_device_name}
                  disabled={audioBusy}
                  onChange={(event) => void saveAudioDevices({ ...audioDevices, input_device_name: event.currentTarget.value })}
                >
                  {audioDevices.available_inputs.map((name) => <option value={name} key={name}>{name}</option>)}
                </select>
              </span>
            </label>
          )}
          <label className="connection-field">
            <span>Output device</span>
            <span className="connection-select-wrap">
              <select
                className="connection-select"
                value={audioDevices?.output_device || "windows_default"}
                disabled={audioBusy || !audioDevices}
                onChange={(event) => {
                  if (!audioDevices) return;
                  const outputDevice = event.currentTarget.value;
                  const outputDeviceName = outputDevice === "named"
                    ? audioDevices.output_device_name || audioDevices.available_outputs[0] || ""
                    : audioDevices.output_device_name;
                  void saveAudioDevices({ ...audioDevices, output_device: outputDevice, output_device_name: outputDeviceName });
                }}
              >
                <option value="windows_default">Windows default output</option>
                <option value="earbuds">Earbuds (Nord Buds)</option>
                <option value="named">Choose a named device</option>
              </select>
            </span>
          </label>
          {audioDevices?.output_device === "named" && (
            <label className="connection-field">
              <span>Named output device</span>
              <span className="connection-select-wrap">
                <select
                  className="connection-select"
                  value={audioDevices.output_device_name}
                  disabled={audioBusy}
                  onChange={(event) => void saveAudioDevices({ ...audioDevices, output_device_name: event.currentTarget.value })}
                >
                  {audioDevices.available_outputs.map((name) => <option value={name} key={name}>{name}</option>)}
                </select>
              </span>
            </label>
          )}
        </div>
        {audioDevices && (
          <p className="audio-device-current">
            Current: input {audioDevices.current_input} · output {audioDevices.current_output}
          </p>
        )}
        {audioMessage && <p className="calendar-message" role="alert">{audioMessage}</p>}
      </section>
      <section className="connections-card" aria-label="Calendar connection settings">
        <div className="connections-calendar-heading">
          <span className="connection-icon" aria-hidden="true">
            <svg viewBox="0 0 28 28"><rect x="3" y="5" width="22" height="20" rx="2" /><path d="M8 3v5m12-5v5M3 11h22M8 15h2m4 0h2m4 0h1M8 19h2m4 0h2" /></svg>
          </span>
          <div className="connection-heading-copy">
            <h2>Calendar</h2>
            <p>Manage calendar access and actions.</p>
          </div>
          {calendar.provider === "google"
            ? statusChip(calendar.google_status, googleTone)
            : statusChip("On this PC", "gray")}
        </div>

        <div className="connection-settings-grid">
          <label className="connection-field">
            <span>Calendar provider</span>
            <span className="connection-select-wrap">
              <select
                className="connection-select"
                value={calendar.provider}
                disabled={busy}
                onChange={(event) => {
                  if (event.currentTarget.value === "local" || event.currentTarget.value === "google") {
                    void setProvider(event.currentTarget.value);
                  }
                }}
              >
                <option value="local">Local calendar</option>
                <option value="google">Google Calendar</option>
              </select>
            </span>
            <small>
              {calendar.provider === "google"
                ? calendar.google_email || (calendar.google_status === "Connected" ? "Google account connected" : "No account connected")
                : "Demo calendar stored on this PC"}
            </small>
          </label>

          <label className="connection-field">
            <span>Access level</span>
            <span className="connection-select-wrap">
              <select
                className="connection-select"
                value={calendar.access_level}
                disabled={busy}
                onChange={(event) => {
                  const level = event.currentTarget.value;
                  if (level === "read_only" || level === "read_add" || level === "full") setAccessLevel(level);
                }}
              >
                <option value="read_only">Read only</option>
                <option value="read_add">Read and add events</option>
                <option value="full">Full access</option>
              </select>
            </span>
            <small>
              {calendar.access_level === "read_only" && "View events and find free time."}
              {calendar.access_level === "read_add" && "View and create calendar events."}
              {calendar.access_level === "full" && "View, create, move, rename, and delete events."}
            </small>
          </label>
        </div>
        {calendar.setup_needed && <p className="connection-warning">Setup needed: add GOOGLE_CLIENT_ID to desktop/.env.local. See README.</p>}
        {calendar.google_status === "Needs reconnect" && calendar.access_level !== "read_only" && (
          <p className="connection-warning">Google will ask for approval again for the wider calendar access.</p>
        )}

        <div className="connection-permissions">
          <h3>What Crowkey may do</h3>
          <p className="connection-permission-intro">Set a default for each calendar action.</p>
          <div className="connection-permission-list">
            {actions.map(([action, label]) => (
              <div className="connection-permission-row" key={action}>
                <span className="connection-permission-name">{label}</span>
                <span className="connection-select-wrap connection-permission-select">
                  <select
                    className="connection-select"
                    aria-label={`${label} permission`}
                    value={calendar.permissions[action] || "ask"}
                    disabled={busy}
                    onChange={(event) => {
                      const rule = event.currentTarget.value;
                      if (rule === "always" || rule === "ask" || rule === "block") setPermission(action, rule);
                    }}
                  >
                    <option value="always" disabled={action === "move_event" || action === "delete_event"}>Always allow</option>
                    <option value="ask">Ask every time</option>
                    <option value="block">Block</option>
                  </select>
                </span>
              </div>
            ))}
          </div>
          <p className="connection-permission-note">Sensitive actions like moving or deleting events always require your approval.</p>
        </div>

        <div className="connection-actions">
          {calendar.google_status === "Connected" ? (
            <button type="button" disabled={busy} onClick={() => void disconnectGoogle()} className="connection-button">Disconnect</button>
          ) : (
            <button type="button" disabled={busy} onClick={() => void connectGoogle()} className="connection-button">Connect Google Calendar</button>
          )}
        </div>
        {testResult && <p className="connection-result" role="status">{testResult}</p>}
      </section>

      <section className="connections-card mail-card" aria-label="Mail connection settings">
        <div className="connections-calendar-heading">
          <span className="connection-icon" aria-hidden="true">
            <svg viewBox="0 0 28 28"><rect x="3" y="5" width="22" height="18" rx="2" /><path d="m4 7 10 8 10-8" /></svg>
          </span>
          <div className="connection-heading-copy">
            <h2>Mail</h2>
            <p>Choose an inbox and set safe defaults.</p>
          </div>
          {mail.provider === "gmail"
            ? statusChip(mail.gmailStatus, mailTone)
            : statusChip("On this PC", "gray")}
        </div>

        <div className="connection-settings-grid">
          <label className="connection-field">
            <span>Mail provider</span>
            <span className="connection-select-wrap">
              <select
                className="connection-select"
                value={mail.provider}
                disabled={mailBusy}
                onChange={(event) => {
                  if (event.currentTarget.value === "local" || event.currentTarget.value === "gmail") {
                    void setMailProvider(event.currentTarget.value);
                  }
                }}
              >
                <option value="local">Local mail</option>
                <option value="gmail">Gmail</option>
              </select>
            </span>
            <small>
              {mail.provider === "gmail"
                ? mail.gmailEmail || (mail.gmailStatus === "Connected" ? "Google account connected" : "No account connected")
                : "Demo mail stored on this PC"}
            </small>
          </label>

          <label className="connection-field">
            <span>Access level</span>
            <span className="connection-select-wrap">
              <select
                className="connection-select"
                value={mail.accessLevel}
                disabled={mailBusy}
                onChange={(event) => {
                  const level = MAIL_ACCESS_LEVELS.find((item) => item.key === event.currentTarget.value);
                  if (level) void saveMailPermissions(level.key, mail.permissions);
                }}
              >
                {MAIL_ACCESS_LEVELS.map((level) => <option key={level.key} value={level.key}>{level.label}</option>)}
              </select>
            </span>
            <small>Choose the amount of mail access Crowkey should request.</small>
          </label>
        </div>
        {mail.statusReason && <p className="connection-warning">{mail.statusReason}</p>}

        <div className="connection-permissions">
          <h3>What Crowkey may do</h3>
          <p className="connection-permission-intro">Control individual mail actions.</p>
          <div className="connection-permission-list">
            {mailActions.map(([action, label]) => (
              <div className="connection-permission-row" key={action}>
                <span className="connection-permission-name">{label}</span>
                <span className="connection-select-wrap connection-permission-select">
                  <select
                    className="connection-select"
                    aria-label={`${label} permission`}
                    value={mail.permissions[action] || "ask"}
                    disabled={mailBusy}
                    onChange={(event) => {
                      const rule = event.currentTarget.value;
                      if (rule === "always" || rule === "ask" || rule === "block") setMailPermission(action, rule);
                    }}
                  >
                    <option value="always" disabled={action === "send"}>Always allow</option>
                    <option value="ask">Ask every time</option>
                    <option value="block">Block</option>
                  </select>
                </span>
              </div>
            ))}
          </div>
          <p className="connection-permission-note">Sending always asks you to approve the full message.</p>
        </div>

        <div className="connection-actions mail-actions">
          {mail.gmailStatus === "Connected" ? (
            <button type="button" disabled={mailBusy} onClick={() => void disconnectGmail()} className="connection-button">Disconnect</button>
          ) : (
            <button type="button" disabled={mailBusy || mailConnecting} onClick={() => void connectGmail()} className="connection-button">Connect Gmail</button>
          )}
          {mailConnecting && <button type="button" onClick={() => void cancelGmailConnect()} className="connection-button">Cancel</button>}
        </div>
        {mailMessage && <p className="connection-result" role="status">{mailMessage}</p>}
      </section>

      <section className="connections-card payments-card" aria-label="Simulated payments">
        <div className="connections-calendar-heading">
          <div className="connection-heading-copy">
            <h2>Payments</h2>
            <p>Simulated payments, no real money</p>
          </div>
          {statusChip("Local only", "gray")}
        </div>
        <div className="payments-list" aria-live="polite">
          {bills.length ? bills.map((bill) => (
            <div className="payments-row" key={bill.id}>
              <span>{bill.payee}</span>
              <span>{bill.amount.toLocaleString("en-IN")} rupees</span>
              <time>{new Date(`${bill.due_date}T00:00:00`).toLocaleDateString([], { day: "numeric", month: "long", year: "numeric" })}</time>
              <span className={`payments-status is-${bill.status}`}>{bill.status}</span>
            </div>
          )) : !billsMessage ? <p className="home-bills-empty">No bills saved.</p> : null}
        </div>
        <div className="connection-permissions payments-rules">
          <h3>Action rules</h3>
          <div className="connection-permission-list">
            {([
              ["List bills", "Always allow"],
              ["Add bill", "Ask every time"],
              ["Pay bill", "Ask every time (cannot be changed)"],
              ["Cancel bill", "Ask every time"],
            ] as const).map(([label, rule]) => (
              <div className="connection-permission-row" key={label}>
                <span className="connection-permission-name">{label}</span>
                <span>{rule}</span>
              </div>
            ))}
          </div>
        </div>
        <div className="connection-actions">
          <button type="button" className="connection-button" disabled={billsBusy} onClick={() => void resetDemoBills()}>
            Reset demo bills
          </button>
        </div>
        {billsMessage && <p className="connection-result" role="status">{billsMessage}</p>}
      </section>

      <button type="button" className="disconnect-all-button" disabled={mailBusy} onClick={() => void disconnectAllGoogle()}>
        Disconnect all Google accounts
      </button>

      </div>
    </div>
  );
}

export default App;
