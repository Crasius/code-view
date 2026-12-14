# Code View

Code View is a desktop app for reviewing pull requests on GitHub, GitLab and Azure DevOps. It shows the pull requests of all your accounts in one window, and even huge diffs scroll as smoothly as in a text editor. It runs on Windows, macOS and Linux.

**[Download Code View](https://github.com/Crasius/code-view/releases)** · [Website](https://codeview.northbyte.sh)

![Code View showing a pull request with 356 changed files: the file tree on the left and a C# diff side by side with the changed words marked](docs/media/code-view.webp)

## All your pull requests in one list

Connect your GitHub, GitLab and Azure DevOps accounts, and Code View shows their pull requests together, one card per account, with your starred repositories on top. You no longer need a browser tab for each of them. GitHub Enterprise Server, GitLab self-managed and Azure DevOps Server work as well.

![The pull request list scrolling from the Azure DevOps card to the GitHub and GitLab cards, each with its pull requests](docs/media/pull-request-lists.webp)

## Keep your hands on the keyboard

<kbd>F11</kbd> hides everything except the diff. <kbd>J</kbd> and <kbd>K</kbd> move between files, <kbd>N</kbd> and <kbd>P</kbd> between changes, and on the last change of a file <kbd>N</kbd> carries on into the next file. <kbd>Ctrl</kbd>+<kbd>B</kbd> shows or hides the file tree. You can read a diff side by side, inline or as the new code only, and every changed word is marked.

![A keyboard-only review: F11 focus mode, N between changes and on into the next file, J to the next file, Ctrl+B toggles the file tree](docs/media/keyboard.webp)

## Jump to any pull request

<kbd>Ctrl</kbd>+<kbd>K</kbd> searches all your lists at once, by title, number, author, repository or label. Got a link instead? Paste it, and the pull request opens.

![Ctrl+K finds an Azure DevOps and a GitLab pull request by a word of their titles, then a pasted GitLab link opens its pull request](docs/media/search.webp)

## Comments live next to the code

Every comment thread opens inside the diff, at the lines it is about. You write your reply in rich text or Markdown and check it in the preview, and a draft stays saved until you post it. When the code has changed since a comment was written, you can open the version the comment was made on.

![A review thread with four comments open inside the diff, scrolling through the replies](docs/media/comments.webp)

## Ask questions about the code

Ask about the whole pull request, or select a few lines and press <kbd>Alt</kbd>+<kbd>A</kbd> to ask about just those. The question goes to your own Claude Code or Codex, which reads the code of the branch and answers with links to the exact files and lines. The assistant never posts anything on your behalf. You can also check the branch out into its own worktree and open a terminal, Claude Code or Codex there.

![Six lines selected in the diff, Alt+A, a question about those lines, and an answer that links to the declaration and its use by file and line](docs/media/ask-about-code.webp)

## Read Markdown as a document

A documentation change is easier to review when you see the result. Code View renders the old and the new version of a Markdown file side by side, marks every changed word and draws Mermaid diagrams before and after. One click switches back to the source diff.

![The source diff of a Markdown file switches to the rendered diff with one click, then to inline, new only and back to side by side](docs/media/markdown.webp)

## See what changed in an image

When an image changes, compare both versions side by side, with a swipe slider or blended together. Pull request descriptions appear the way their author wrote them, with headings, tables and lists.

![A changed diagram compared side by side, then with a swipe slider, then blended in onion skin mode](docs/media/image-diff.webp)

## Read a big pull request in parts

Filter the file tree to show only the code, only the tests, only the docs or only the configuration. Or open a folder and read all of its changed files on one page.

![The file tree's category menu with the counts of code, tests, docs and config files, then Only Tests and Only Code narrow the tree of a 356-file pull request](docs/media/file-filters.webp)

## Check the pipeline in the same window

The Pipelines tab shows the run as a graph of its stages and jobs. Click a job to read its log, search it or copy from it. When a build fails, you find the reason without opening another site.

![A pipeline run as a graph of eight stages, zooming into the Deploy stage, then opening a job and scrolling its log](docs/media/pipelines.webp)

## Approve and merge when you are done

Approve the pull request, choose how to merge it and decide whether the branch stays. Merging asks for a second click, so it never happens by accident.

![A GitLab merge request approved, a merge commit picked in the merge menu, and the merge button clicked twice until the page shows Merged](docs/media/approve-merge.webp)

## Also good to know

- Pull request links from your email, chat or tickets can open straight in Code View. The browser extension for Chrome and Edge that does this comes with the app.
- Your access tokens are kept in the secure store of your operating system.
- Code View collects no telemetry and sends no crash reports. [What Code View does on your machine](docs/on-your-machine.md) has the details.

## Download

Download Code View from [GitHub Releases](https://github.com/Crasius/code-view/releases) or [Creative Downloads](https://creative-downloads.com/s/SSknYmWQ). It runs on Windows 10 or newer (x64 and Arm64), macOS 12 or newer (Apple silicon and Intel) and Linux with glibc 2.31 or newer (x64 and Arm64).

Windows SmartScreen and macOS Gatekeeper show a warning the first time you open Code View. The [Windows](docs/windows.md#running-it) and [macOS](docs/macos.md#trying-it-without-building) pages explain how to start it.

## Build from source

You need git and [rustup](https://rustup.rs), plus what the page for your system lists: [Windows](docs/windows.md), [macOS](docs/macos.md) or [Linux](docs/linux.md). Then run `cargo run -p review-app --bin CodeView` from the repository root.

## Contributing

Issues and pull requests are welcome on [GitHub](https://github.com/Crasius/code-view). [CONTRIBUTING.md](CONTRIBUTING.md) explains how to get started, and every contribution needs the contributor license agreement in [CLA.md](CLA.md). Please report a security problem as [SECURITY.md](SECURITY.md) describes instead of opening a public issue.

## License

Code View is licensed under the [Functional Source License, Version 1.1, ALv2 Future License](LICENSE) (`FSL-1.1-ALv2`). You may use, change and share it for any purpose except offering a competing product or service, and each version becomes available under the Apache License 2.0 two years after its release. Copyright 2026 Northbyte.
