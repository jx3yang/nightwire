# Discord output

Rust splits long messages, formats tables and renders supported Mermaid and math expressions locally. Mermaid uses mermaid-rs-renderer, math uses mathra, and resvg rasterizes the resulting SVG. Unsupported expressions may appear as source. The bot needs Attach Files permission to deliver rendered images.

Local file controls are scoped to the owner's thread. Browser previews bind to loopback for up to one hour and end when the worker stops. Original files and Explorer actions run on the Windows host. On a phone, use the attachment when available.

HTML pages in your Windows Videos, Pictures and Music folders support **Quick preview** and **Open original**. Keep referenced videos beside the page for local playback. For media linked from your Windows Videos, Pictures or Music folders outside the workspace, tap **Attach file** to upload a copy to Discord. Use `/resend` to refresh expired buttons or replay a saved answer after updating. Discord upload limits still apply.

For incoming files, send one message or use `!add`, `!send` and `!clearfiles` for batches. Optional voice transcription uses `ffmpeg.exe` and `whisper-cli.exe` on PATH. Set `voice_model` in config.toml to the absolute path of a Whisper ggml .bin model. A previous faster-whisper model directory needs a compatible model file.
