# Windows host

This project runs on Windows. Agents and project scripts use one shell: Git Bash (POSIX sh). Each rule names its reason.

## Shell
- **POSIX sh only.** Every command and script is POSIX sh in Git Bash: `&&`, `2>/dev/null`, heredocs, `$X`. Why: the project scripts are `sh`, and one dialect runs the same on Linux CI and macOS.
- **`bash` means Git Bash.** Outside Git Bash, `bash` can resolve to WSL (`System32`) or a Store alias (`WindowsApps`); `where bash` shows which. Then Git Bash is called by its full path. Why: WSL cannot open the Windows checkout paths, and its missing tools look like missing project tools.
- **No wait loops that start processes.** Never wait with `until ...; do sleep N; done` or any loop that starts a process per round. A background job is awaited through its completion notification, a log line through the harness monitor; shell builtins and one `awk` replace a chain of tools. Why: on Git for Windows hosts with git-for-windows#6471, every Git Bash process start leaks kernel memory; a polling loop grows it by gigabytes per day.
- **`.cmd` shims spawn through a shell.** Most npm and pip command-line tools are `.cmd` shims on Windows. Node `spawn` needs `shell: true` on `win32` and an `error` handler. Why: without them the spawn fails with `ENOENT` or crashes the parent script.

## Files and paths
- **File tools, not shell reads.** Files are read, searched and edited with the harness file tools, not with `cat`, `head`, `sed -n`, `grep`, `find` or `sed -i`. Why: each shell call starts a new shell process, which is slow on Windows, and a recursive shell search walks ignored folders such as `node_modules`. The shell is for builds, tests, git and real pipelines.
- **Absolute paths.** Agent shells reset the working directory between calls. A `cd` in one call binds neither the next call nor the file tools. Every path is given in full.
- **No path rewriting.** Git Bash turns an argument that starts with `/` into a Windows path: `/api/items` becomes `C:/Program Files/Git/api/items`. Native Windows tools and slash-leading arguments get `MSYS_NO_PATHCONV=1`, or the payload comes from a file.
- **No `:` in file names.** On NTFS, `name: title.md` creates an empty file with a hidden data stream. A file name built from a title has `:` mapped to `_`.
- **Junctions when symlinks need admin rights.** Creating a symlink on Windows needs admin rights or developer mode, and Git Bash `ln -s` copies instead. Folder links are junctions: `MSYS_NO_PATHCONV=1 cmd /c mklink /J <link> <folder>` with Windows paths (`cygpath -w`). A junction links local folders only.

## Command-line length
- Windows caps one command line at 32,767 characters. An oversized call dies with `ENAMETOOLONG` before anything runs. This cap sets the inline-write limit in rule `execution`.

## Hooks
- Hooks run through `sh`. Git's `bin` folder (for example `C:\Program Files\Git\bin`) must be on PATH for the harness process. Why: without it, every hook call fails before the hook runs.

## Line endings
- `.gitattributes` sets the line endings: LF for text, CRLF for `.ps1`, `.cmd` and `.bat`. `core.autocrlf` decides nothing.
- Code normalizes CRLF to LF before it matches text. Why: Windows tools write CRLF, and an anchor with `\n` then finds nothing.

## Processes and ports
- Stopping a background `npm run dev` or `pnpm run dev` task can leave its node child on the port. The listener's process ID comes from `netstat -ano | awk '$2 ~ /:<port>$/ && $3 ~ /:0$/ { print $5 }'`, and `taskkill //PID <pid> //T //F` frees the port for the next start. Why the foreign port 0: Windows translates the state word (`ABHÖREN` in German).
- Dev servers start with a strict port option, and a probe targets only a listener of its own checkout. Never stop another session's server.
- A held file can block worktree cleanup. Identify the holder and release only your own processes.
- **Keep detached helpers independent of job teardown.** Detached helpers started from a managed runner must survive parent job teardown; when `CREATE_BREAKAWAY_FROM_JOB` is disallowed, launch outside the job via WMI `Win32_Process.Create` and verify the child runs outside the job (`in_job=false`) with the expected executable path.
- **Stay within session GDI limits.** Automated browsers must never exhaust Windows' per-session GDI/USER object limits or destabilize `explorer.exe`; prefer lightweight headless Chromium builds over heavy Edge instances.
- **Keep background PTY shells silent.** Background agent terminals must never steal focus or flash console windows on the desktop; enable the bundled ConPTY DLL when the PTY backend exposes it (such as `useConptyDll: true`).

## This app
- The one exception to POSIX sh: `scripts/ship.ps1` and `scripts/start-background.ps1` run in PowerShell 7, as `pwsh -NoProfile -File <script>`. Why: the start without focus steal needs Win32 calls that sh cannot make.
- A running `CodeView.exe` locks its file: a release build fails while `target/release/CodeView.exe` runs, and a copy to `dist/` fails while `dist/CodeView.exe` runs. `scripts/ship.ps1` waits for each stopped instance to exit before it copies (rule `rust`, Ship).
- A test binary that hangs keeps `target/` locked for the next build. It is stopped by process id, never by name: the test executables of all worktrees share one name pattern (`CodeView-<hash>.exe`), and a cleanup by name once stopped another session's test run.
