# Crowkey

## Google Calendar

1. Create a Google OAuth 2.0 Desktop client in Google Cloud.
2. Add `GOOGLE_CLIENT_ID=your-desktop-client-id` to `desktop/.env.local`.
3. Restart Crowkey and open Connections.
4. Choose Google Calendar, then Connect.

Crowkey requests Google Calendar event read/write permission during connection so changing the access level later does not require another consent flow. Crowkey still enforces the selected access level and per-action permissions before calendar operations.

Do not commit `.env.local` or OAuth tokens. Crowkey stores Google tokens in the Windows Credential Manager.
