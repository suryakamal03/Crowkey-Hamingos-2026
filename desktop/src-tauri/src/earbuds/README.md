# Earbud listener

This Windows-only listener connects to paired OnePlus Nord Buds 3 earbuds over
Bluetooth Classic RFCOMM/SPP and logs gesture events. The protocol knowledge in
this module comes from the QuickBuds project's `docs/PROTOCOL.md` documentation.

The listener is intentionally read-only with respect to gesture settings. It
does not write gesture configuration, start audio, invoke a microphone, or call
an LLM.
