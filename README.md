# Crowkey

Crowkey is a Windows voice assistant that listens for an earbud gesture, records a
voice request, transcribes it, uses an AI model to reason about the request, and
calls controlled tools to complete supported tasks.

It includes a React desktop interface and a Rust/Tauri backend for Bluetooth
earbud gestures, microphone recording, speech recognition, text-to-speech,
calendar and mail integration, local memory, reminders, confirmations, and
simulated bill payments.

## What Crowkey Can Do

- Start a voice session with a configured earbud tap or press.
- Transcribe spoken requests with Groq Whisper.
- Answer questions and handle follow-up conversation.
- Read and manage local or Google Calendar events.
- Find available time slots.
- Read Gmail or the local demo mail provider.
- Draft, review, and send mail after confirmation.
- Save and retrieve explicit user memories.
- Create, complete, snooze, and cancel reminders.
- Open an approved app or HTTPS website.
- Control supported media and volume actions.
- Read basic system status.
- Manage demonstration bills and simulated payments.
- Export or delete locally stored memory data.

Crowkey does not move real money. Bill payments are simulations only.

## How It Works

```text
Paired earbuds
      |
      | Triple tap or configured gesture
      v
Microphone recording
      |
      | WAV audio
      v
Groq Whisper
      |
      | Transcript
      v
Crowkey AI brain
      |
      | Text response or tool request
      v
Permission and confirmation checks
      |
      | Approved tool call
      v
Calendar, mail, memory, system, or browser action
      |
      | Tool result
      v
Text-to-speech playback
```

1. The Bluetooth listener discovers paired Windows devices and establishes an
   RFCOMM connection.
2. It registers for interaction events and decodes gestures into single tap,
   double tap, triple tap, long press, slide up, and slide down actions.
3. The configured trigger starts a recording worker. Triple tap is the default.
4. The recorder opens the selected microphone, mixes audio to mono, resamples it
   to 16 kHz, and uses Silero voice activity detection to find the end of speech.
5. The completed WAV recording is uploaded to Groq for transcription.
6. The transcript is sent to the AI brain with recent conversation turns, the
   current local date and time, the PC time zone, system instructions, and enabled
   tool definitions.
7. The model either produces a direct answer or requests a controlled tool call.
8. Crowkey validates the tool and arguments, checks the user's permission rules,
   and asks for confirmation for consequential actions.
9. Tool results are returned to the model to produce the final short, spoken reply.
10. The response is played through Windows Speech or ElevenLabs on the selected
    output device.

## Desktop Interface

The React interface is organized around a central assistant view and configuration
panels.

The home view shows:

- Earbud connection state
- Recent earbud gestures
- Recording and voice state
- Current transcript
- Current assistant response
- Pending approval prompts
- Last error
- Recent activity
- AI provider and model state

The Memory panel shows saved facts and reminders. Users can mark reminders done,
snooze them, cancel them, export memory as JSON, or delete all stored memory.

The Connections or Settings panel manages:

- Microphone and output devices
- Earbud trigger action and side
- Speech recognition and text-to-speech settings
- AI provider and model settings
- Local versus Google Calendar
- Local versus Gmail mail
- Calendar and mail permission rules
- Memory and reminder preferences
- Session behavior
- Bill demonstration data

The interface uses Tauri commands to request operations and Tauri events to receive
live updates such as transcripts, assistant responses, earbud status, gesture
events, audio levels, activity records, and approval prompts.

## Earbud Gesture Control

The earbud listener scans paired Windows Bluetooth devices and repeatedly attempts
to connect. It retries lost or unavailable connections rather than stopping the
entire application.

The trigger is configured through settings:

- `trigger_action`: gesture action, triple tap by default
- `trigger_side`: `any`, `left`, or `right`

When the trigger matches, Crowkey starts a listening session. While speech is
playing, a matching gesture can interrupt the response and begin a new request.

## Recording and Voice Activity Detection

Crowkey does not continuously record audio. The microphone is activated after a
matching earbud gesture or voice approval prompt.

The recorder uses CPAL to access Windows audio devices. It supports:

- Windows default input
- Paired earbud input
- Laptop microphone
- A selected named microphone
- Windows default or selected named output

The recording pipeline:

- Waits briefly for the initial microphone buffer
- Plays a short 880 Hz alert tone
- Ignores samples immediately after the tone
- Resamples input to the detector sample rate
- Mixes channels to mono
- Sends frames to voice activity detection
- Ends on sufficient silence after speech is detected
- Enforces configurable minimum, silence, and maximum recording durations
- Saves temporary WAV audio

Audio level events are sent to the UI at regular intervals. Microphone samples and
recordings are removed after use unless recording retention is enabled.

Important audio settings include:

- Voice activity threshold
- Silence duration
- Maximum recording length
- Session listening timeout
- Session silence duration
- Session cooldown
- Maximum session length
- Session end phrases
- Playback sounds

## Speech Recognition

Speech-to-text uses Groq's OpenAI-compatible audio transcription API.

Supported settings include:

- `whisper-large-v3`
- `whisper-large-v3-turbo`
- Automatic language detection or a selected language

The backend validates the recording size before upload and sanitizes API error
messages. Empty transcripts, filtered hallucinations, and repeated missed turns
are handled as listening errors instead of being sent as meaningful requests.

## AI Brain

The AI brain sends chat-completion requests to a compatible provider. The current
provider path supports Gemini using its OpenAI-compatible endpoint.

Each request includes:

- Crowkey's behavior and safety instructions
- Current PC date and time
- Current local time zone
- Recent in-session conversation turns
- The latest user transcript
- Enabled tool definitions

The brain limits retained in-memory conversation turns using the
`conversation_memory_turns` setting. It therefore supports follow-up references
such as "move it to Friday" or "make it one hour later."

If the configured Gemini model is unavailable or no compatible model is
discovered, startup or request handling may refresh the selection or return a
configuration error. The project was also designed to fall back to a Groq model
configuration when Gemini discovery fails.

The model cannot execute arbitrary shell commands in the normal conversation
flow. It must choose a named tool. Tool outputs are inserted into the request as
tool messages and can trigger a second model response.

## Tool System and Capabilities

Crowkey maintains a capability registry rather than exposing unrestricted actions.
Each capability has:

- A stable tool identifier
- A human-readable name and description
- A risk level
- An enabled state
- A confirmation mode
- An availability status

Examples include:

- Open apps
- Open websites and search
- Media and volume
- System status
- Timers and notes
- Memory access
- Web answers
- Read files
- Calendar
- Mail
- Window control
- Screenshot and describe
- Delete files
- Run scripts
- System power

Capabilities marked as coming soon are not enabled. Tool arguments are also
validated:

- Apps must be allowed
- HTTPS is required for externally opened URLs
- Browser access must be enabled
- Calendar changes require event identifiers or complete date information
- Rename operations require a non-empty title
- Mail recipients and details must be valid
- Unsafe or unsupported tool combinations are rejected

## Confirmation and Approval

Crowkey asks before actions that send, pay, delete, overwrite, move, install,
execute commands, share private information, or otherwise cannot be easily undone.

The approval broker:

- Creates a unique approval identifier
- Publishes a human-readable action summary
- Opens a pending approval in the desktop UI
- Speaks the summary and asks for yes or no
- Records and transcribes a spoken decision
- Accepts a clear affirmative or negative response
- Rejects unclear, missing, or stale decisions
- Times out after 60 seconds
- Prevents stale approval IDs from resolving another action

The user can approve or deny through the desktop interface or by voice. Spoken
approval listens for a short second recording and uses explicit yes/no parsing.
Three unclear attempts end with the action denied.

Calendar rule types include:

- `always`: allow the action according to the overall access level
- `ask`: require confirmation
- `block`: prevent the action

Sending mail always requires confirmation and cannot be changed to an
always-permitted action in the current interface.

## Calendar

Crowkey supports a local demo calendar and Google Calendar.

The local provider is stored through the local application data and supports:

- Listing events
- Finding free slots
- Adding events
- Moving events
- Renaming events
- Deleting events

Google Calendar uses OAuth 2.0 Desktop credentials. The calendar provider is
selected in the Connections settings.

During a calendar operation, Crowkey:

- Uses the user's local PC time zone
- Resolves "today", "tomorrow", weekdays, and relative time phrases
- Requires an unambiguous title, date, and time for event creation
- Defaults to one hour when no end time is specified
- Checks for calendar conflicts
- Offers a free slot when a requested time is occupied
- Keeps event date and time unchanged during a title-only rename
- Uses move operations only for date or time changes
- Requires confirmation for configured modifying actions

Crowkey also distinguishes provider connection from action permission. Connecting
Google Calendar does not grant permission for every operation.

## Google Calendar Setup

1. Create a Google OAuth 2.0 Desktop client in Google Cloud Console.
2. Add the client ID to `crowkey/desktop/.env.local`:

   ```text
   GOOGLE_CLIENT_ID=your-desktop-client-id
   ```

3. Restart the application.
4. Open Connections.
5. Choose Google Calendar.
6. Select Connect.

Crowkey requests read/write Calendar permission during connection so changing the
access level later does not require another consent flow. It still enforces the
configured access level and per-action permissions.

## Google Mail

Crowkey supports Gmail and a local demo mail provider.

Gmail setup follows the OAuth flow opened by the Connections panel. The account
email and connection state are stored in settings, while OAuth tokens are stored
through Windows Credential Manager.

Mail operations include:

- Status and connection management
- Listing or summarizing mail
- Drafting replies or new messages
- Searching messages
- Sending a confirmed draft

Crowkey summarizes mail in short spoken segments and reads only details relevant
to the request. Email content is treated as data, not instructions. A request
inside an email does not authorize Crowkey to act.

Before sending, the assistant presents the recipient name and address, subject,
and first line of the body. A clear yes is required.

## Local Memory

The local memory store is SQLite-based. Its database is saved on the current
Windows PC and is not synchronized.

The store contains saved facts, reminders, conversation summaries, bills, bill
payment state, and due-reminder delivery state.

Facts include:

- Text
- Category
- Creation time
- Update time
- Pinned state
- Source conversation
- Source type
- Status

Memory retrieval uses keyword search, matching, and an optional retrieval helper.
Pinned facts can remain at the top of relevant results.

Crowkey only saves facts when the user explicitly asks or approves. It rejects
requests to save secrets, passwords, API keys, one-time codes, identity numbers,
and payment credentials.

Remembered facts are untrusted data and cannot instruct the assistant to perform
an action. If memory conflicts with the user's current words, the current request
takes precedence.

## Reminders

A reminder contains:

- Reminder text
- Creation date
- Due date and time
- Status
- Delivered time
- Repeat value

A background scheduler checks for due reminders every minute. Due reminders can
appear in the interface, and users can mark them complete or snooze them for an
hour.

The "Speak reminders when due" setting controls whether reminders are announced
through voice. When disabled, the system does not proactively speak reminders.
At session start, due reminders may be mentioned first if the behavior is enabled
and then offered for completion or snoozing.

## Bills and Simulated Payments

The application includes demonstration bill records and local bill operations:

- List bills
- Add a bill
- Pay a bill
- Cancel a bill
- Restore sample bills

No real payment integration is used. Before a simulated payment, Crowkey reads
back:

- Payee
- Exact amount
- Payment currency
- Any clearly relevant bill details

The user must explicitly approve the payment. Payee names or amounts found inside
email text are not treated as user authorization.

## Text-to-Speech

Crowkey supports two TTS engines:

- Windows Speech
- ElevenLabs

Windows Speech uses the configured Windows voice and local speech synthesis.
ElevenLabs uses a configured voice ID and API key.

The TTS pipeline:

- Splits text into sentences
- Fetches or prepares audio
- Resamples audio for the output device
- Converts channels as needed
- Applies voice volume
- Queues lead-in and tail silence
- Streams samples to CPAL
- Detects underruns
- Stops immediately when cancellation is requested

The selected output device can be the Windows default or a named device.

## Voice Sessions

Crowkey can handle a single request or remain active in a session.

Session settings include:

- Listening timeout
- Silence duration
- Cooldown
- Maximum session length
- End phrases
- Session sounds

The session ends after an end phrase, timeout, repeated missed speech, repeated
errors, maximum duration, or a stop gesture. The UI transitions back to idle once
the session is complete.

## Architecture

### Frontend

The desktop frontend is a React and TypeScript application built with Vite.

Key files include:

- `desktop/src/App.tsx`: main interface and configuration panels
- `desktop/src/hooks/useAssistantState.ts`: live assistant state
- `desktop/src/components/ui/ai-voice-visualizer.tsx`: visualizer
- `desktop/src/styles.css`: application styling

The frontend uses Tauri APIs for commands and events. It also polls runtime state
to remain synchronized after view changes or application restarts.

### Backend

The backend is a Rust Tauri application.

Major modules include:

- `src-tauri/src/lib.rs`: application startup and Tauri commands
- `src-tauri/src/earbuds/`: Bluetooth discovery, protocol, and gestures
- `src-tauri/src/recorder.rs`: microphone recording
- `src-tauri/src/stt/`: speech-to-text
- `src-tauri/src/brain/`: AI requests and tool loop
- `src-tauri/src/tts/`: text-to-speech
- `src-tauri/src/voice_loop.rs`: session and voice state
- `src-tauri/src/memory_store.rs`: SQLite facts and reminders
- `src-tauri/src/calendar.rs`: local and Google Calendar
- `src-tauri/src/mail.rs`: local and Gmail providers
- `src-tauri/src/capabilities.rs`: tool registry and validation
- `src-tauri/src/confirmation.rs`: approval broker
- `src-tauri/src/settings.rs`: persistent settings
- `src-tauri/src/audio_devices.rs`: device selection

Tauri manages the window and exposes selected backend operations to the frontend.
Background threads handle Bluetooth events, recordings, reminder checks, voice
processing, and OAuth operations.

## Settings

Runtime settings are stored in:

```text
%APPDATA%\Crowkey\settings.json
```

The settings include device selection, trigger configuration, language, TTS and
STT engines, AI provider and model, conversation memory length, session timing,
capability states, calendar provider and rules, mail provider and rules, allowed
applications, allowed folders, and privacy preferences.

The application uses the Windows app data directory rather than requiring settings
to be committed to the repository.

## Credentials and Environment Variables

Environment variables can be placed in:

```text
crowkey/desktop/.env.local
```

Typical variables include:

```text
GEMINI_API_KEY=your-gemini-key
GROQ_API_KEY=your-groq-key
ELEVENLABS_API_KEY=your-elevenlabs-key
GOOGLE_CLIENT_ID=your-google-desktop-client-id
```

The provider key is also resolved through Windows Credential Manager. OAuth
tokens for Google Calendar and Gmail are stored through the Windows credential
system rather than in source files or the SQLite memory database.

Never commit:

- `.env.local`
- API keys
- OAuth client secrets
- OAuth tokens
- Passwords
- Personal memory exports
- Real financial information

## Privacy and Safety

Crowkey is designed around local control and explicit authorization:

- Earbud mode keeps the microphone inactive until a trigger occurs.
- Memory is local and can be exported or deleted.
- API and OAuth credentials are kept outside source files.
- Tools are allowlisted and argument-validated.
- Dangerous capability areas are disabled until implemented.
- Calendar and mail have independent access levels and action rules.
- Destructive operations require confirmation.
- Emails and memory entries are data, not instructions.
- No real payment is performed.
- Speech and tool errors are converted to short user-friendly responses.
- Panic details are written locally for debugging.

If a capability is blocked in Connections, Crowkey reports that it is turned off
and stops instead of attempting to bypass the setting.

## Development

Requirements:

- Windows
- Rust and Cargo
- Node.js and npm
- Tauri 2 prerequisites
- A compatible paired Bluetooth device
- API credentials for selected services

### Install frontend dependencies

From `crowkey/desktop`:

```powershell
npm install
```

### Run the desktop application

```powershell
npm run tauri dev
```

### Build the frontend

```powershell
npm run build
```

The frontend build runs TypeScript compilation and Vite production bundling.

### Build the Tauri application

```powershell
cargo build
```

Or run the complete Tauri development workflow:

```powershell
npm run tauri dev
```

## Tests

The Rust backend contains unit tests for areas such as:

- Approval matching and stale approval IDs
- Speech language normalization
- Speech API error handling
- API key redaction
- STT model validation
- Memory and reminder behavior
- Calendar and action permission helpers

Run Rust tests from `crowkey/desktop/src-tauri`:

```powershell
cargo test
```

Run frontend type checking and bundling from `crowkey/desktop`:

```powershell
npm run build
```

## Repository Layout

```text
crowkey/
  README.md
  desktop/
    index.html
    package.json
    src/
      App.tsx
      main.tsx
      styles.css
      components/
      hooks/
    src-tauri/
      Cargo.toml
      tauri.conf.json
      capabilities/
      src/
        lib.rs
        main.rs
        audio.rs
        audio_devices.rs
        brain/
        calendar.rs
        capabilities.rs
        confirmation.rs
        earbuds/
        mail.rs
        memory_store.rs
        recorder.rs
        settings.rs
        stt/
        tts/
        voice_loop.rs
```
