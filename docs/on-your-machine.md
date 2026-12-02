# What Code View does on your machine

Every connection Code View makes, every program it starts and everything it writes, with the source file that does it.

## Network

- It talks to the hosts of the connections you add: their REST and GraphQL APIs (for example `api.github.com`, `crates/provider-github/src/client.rs`), for Azure DevOps also `vssps.dev.azure.com` for identities (`crates/provider-azure/src/client.rs`), and git over HTTPS for the repository mirrors it keeps (`crates/review-git/src/mirror.rs`).
- Images and videos that pull request text embeds are downloaded from where they are hosted. Credentials go only to the connection's own hosts; other hosts are asked anonymously (`crates/cv-media/src/images.rs`).
- Links such as the documentation, the help post or the support page open in your browser; the app does not fetch them (`crates/cv-shell/src/nav_rail.rs`, `crates/review-store/src/token_vault.rs`, `crates/cv-pr-assistant/src/view.rs`).
- There is no telemetry, no crash reporting and no self-update.

## Processes it starts

- `git`, for mirrors, diffs and checkouts (`crates/review-git/src/command.rs`).
- Itself: as the Mermaid diagram renderer (`--mermaid-worker`, `crates/cv-media/src/mermaid/worker.rs`), and, when the browser extension asks, as its native messaging host, which may start the app with a link (`crates/cv-shell/src/browser/host.rs`).
- `ffmpeg` and `ffprobe` to play videos, when they are beside the app or on `PATH` (`crates/cv-media/src/video/mod.rs`).
- `gh auth token` or `az account get-access-token`, only when you choose "Use my GitHub CLI / Azure CLI sign-in" in the setup (`crates/cv-settings/src/onboarding/cli.rs`).
- The `claude` or `codex` CLI for the pull request assistant, when you use it, in a checkout of the pull request (`crates/review-agent/src/claude/mod.rs`, `crates/review-agent/src/codex/mod.rs`, `crates/review-agent/src/process.rs`). Read only, the default, lets it only read, with the hosts' access tokens removed from its environment; Auto runs the CLI's own auto mode with your settings and environment and your rights on this computer, so it can change files and your git configuration (git filter drivers set there run when Code View checks out a commit) and reach your accounts, for example with `gh` or `git push`. In both modes the pull request's own CLAUDE.md, AGENTS.md, `.claude` and `.codex` folders and `.mcp.json` are not loaded, Codex's modes are built from its published protocol, and the instructions the agent starts with can be edited in Settings, Assistant.
- Platform helpers when you ask for them: the file manager (`explorer`, `open`, `xdg-open`), a terminal, and on macOS and Linux the system's dialogs and font settings (`osascript`, `zenity` or `kdialog`, `gsettings`, `fc-match`) (`crates/cv-base/src/platform/`).

## What it writes

- Its settings and connections in the config folder and its mirrors, logs and caches in the cache folder (Windows: `%APPDATA%\ReviewApp` and `%LOCALAPPDATA%\ReviewApp`; macOS and Linux: [macos.md](macos.md#what-is-implemented) and [linux.md](linux.md#what-is-implemented)) (`crates/review-store/src/paths.rs`, `crates/review-store/src/platform/`).
- A journal of the pull request lists' loads, `logs/lists.log` in the cache folder: one line per list load and per load it held back, with the time, the connection's name, the list's label, the outcome or the reason, the row count and the duration. It holds no token, header or URL query; a web address in a connection's name keeps only its host. At 1 MiB it moves aside to `lists.1.log`, replacing the one before (`crates/cv-services/src/lists/journal.rs`).
- Access tokens only through the system's store: encrypted with DPAPI for your Windows user, in the login Keychain on macOS, in the Secret Service on Linux (`crates/review-store/src/token_vault.rs`). They are never written in plain text or logged.
- Only when you click **Register** for the browser extension (Settings, Links): the native messaging manifest `de.crasius.codeview.json` and, on Windows, the registry keys `HKCU\Software\Google\Chrome\NativeMessagingHosts\de.crasius.codeview` and `HKCU\Software\Microsoft\Edge\NativeMessagingHosts\de.crasius.codeview` that name it; **Unregister** removes them (`crates/cv-shell/src/browser/registration.rs`, `crates/cv-shell/src/browser/platform/windows.rs`, [browser-extension.md](browser-extension.md#registration)).
- No autostart entry, no URL protocol handler, no service, and it never asks for administrator rights.
