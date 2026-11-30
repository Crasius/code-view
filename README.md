# Code View

Code View is a native desktop app for reviewing pull requests on GitHub, GitLab and Azure DevOps, written in Rust with [egui](https://github.com/emilk/egui). The pull requests of all your accounts share one window, and each one shows its changed files with the comment threads right below the lines they are about. Downloads for Windows, macOS and Linux are on [GitHub Releases](https://github.com/Crasius/code-view/releases), and [codeview.northbyte.sh](https://codeview.northbyte.sh) shows the app in short recordings.

## Features

- **Three diff views.** Read a diff side by side, inline or as the new code only, with every changed word marked.
- **One list for every account.** Your GitHub, GitLab and Azure DevOps accounts show together, one card per account, with your starred repositories on top. GitHub Enterprise Server, self-managed GitLab and Azure DevOps Server work as well.
- **Keyboard navigation.** J and K move between files, N and P between changes, and N on the last change of a file carries on into the next file. Ctrl+K finds a pull request in your lists by title, number, author, repository or label, and pasting a pull request link opens it.
- **Comments in the diff.** Every thread opens right below the lines it is about, and you write replies in rich text or Markdown with a preview.
- **Rendered Markdown and images.** A changed Markdown file can be read rendered, old and new side by side, with Mermaid diagrams drawn. A changed image can be compared 2-up, with a swipe slider or as an onion skin.
- **Pipelines, approval and merge.** The Pipelines tab shows the runs and jobs of the pull request with their logs, and you can approve and merge without leaving the app.
- **Questions about the code.** You can ask your own Claude Code or Codex CLI about the pull request or about selected lines, and it answers with links to the files and lines it cites.
- **Browser extension.** An extension for Chrome and Edge comes with the app and opens pull request links from your accounts in Code View.
- **Privacy.** Code View sends no telemetry or crash reports and protects your access tokens with your system's secure storage. [What Code View does on your machine](docs/on-your-machine.md) has the details.

## Download

Download Code View from [GitHub Releases](https://github.com/Crasius/code-view/releases) or [Creative Downloads](https://creative-downloads.com/s/SSknYmWQ). Builds are available for Windows 10 or newer (x64 and Arm64), macOS 12 or newer (Apple silicon and Intel) and Linux with glibc 2.31 or newer (x64 and Arm64). [Verify a download](docs/release.md#verify-a-download) shows how to check that a file came from this repository.

Windows SmartScreen and macOS Gatekeeper show a warning the first time you open Code View. The [Windows](docs/windows.md#running-it) and [macOS](docs/macos.md#trying-it-without-building) pages explain how to start it.

## Build from source

You need git and Rust, installed through [rustup](https://rustup.rs). What else your system needs is on its own page: [Windows](docs/windows.md), [macOS](docs/macos.md) and [Linux](docs/linux.md). Then build and start the app from the repository root:

```sh
cargo run -p review-app --bin CodeView
```

## Contributing

Issues and pull requests are welcome on [GitHub](https://github.com/Crasius/code-view). [CONTRIBUTING.md](CONTRIBUTING.md) explains how to get started, and every contribution needs the contributor license agreement in [CLA.md](CLA.md). Please report a security problem as [SECURITY.md](SECURITY.md) describes instead of opening a public issue.

## License

Code View is licensed under the [Functional Source License, Version 1.1, ALv2 Future License](LICENSE) (`FSL-1.1-ALv2`). You may use, change and share it for any purpose except offering a competing product or service, and each version becomes available under the Apache License 2.0 two years after its release. Copyright 2026 Northbyte.
