# Windows host

This project runs on Windows. Agents and project scripts use one shell: Git Bash (POSIX sh). Each rule names its reason.

## Shell
- **POSIX sh only.** Write every command and script for POSIX sh in Git Bash: `&&`, `2>/dev/null`, heredocs, `$X`. Why: the project scripts are `sh`, and one dialect runs the same on Linux CI and macOS.
- **Resolve bash before you use it.** Outside Git Bash, `bash` can resolve to WSL (`System32`) or a Store alias (`WindowsApps`). Check with `where bash`. When it resolves there, call Git Bash by its full path. Why: WSL cannot open the Windows checkout paths, and its missing tools look like missing project tools.
- **No wait loops that start processes.** Never wait with `until ...; do sleep N; done` or any loop that starts a process per round. Wait for a background job through its completion notification and for a log line through the harness monitor. Prefer shell builtins and one `awk` over a chain of tools. Why: on Git for Windows hosts with git-for-windows#6471, every Git Bash process start leaks kernel memory; a polling loop grows it by gigabytes per day.
- **Spawn `.cmd` shims through a shell.** Most npm and pip command-line tools are `.cmd` shims on Windows. Node `spawn` needs `shell: true` on `win32` and an `error` handler. Why: without them the spawn fails with `ENOENT` or crashes the parent script.

## Files and paths
- **File tools over shell reads.** Read, search and edit files with the harness file tools, not with `cat`, `head`, `sed -n`, `grep`, `find` or `sed -i`. Why: each shell call starts a new shell process, which is slow on Windows, and a recursive shell search walks ignored folders such as `node_modules`. Use the shell for builds, tests, git and real pipelines.
- **Absolute paths.** Agent shells reset the working directory between calls. A `cd` in one call binds neither the next call nor the file tools. Give every path in full.
- **Stop path rewriting.** Git Bash turns an argument that starts with `/` into a Windows path: `/api/items` becomes `C:/Program Files/Git/api/items`. Prefix native Windows tools and slash-leading arguments with `MSYS_NO_PATHCONV=1`, or send the payload from a file.
- **No `:` in file names.** On NTFS, `name: title.md` creates an empty file with a hidden data stream. Map `:` to `_` when you build a file name from a title.
- **Junctions when symlinks need admin rights.** Creating a symlink on Windows needs admin rights or developer mode, and Git Bash `ln -s` copies instead. Link folders with a junction: `MSYS_NO_PATHCONV=1 cmd /c mklink /J <link> <folder>` with Windows paths (`cygpath -w`). A junction links local folders only.

## Command-line length
- Windows caps one command line at 32,767 characters. An oversized call dies with `ENAMETOOLONG` before anything runs. This cap sets the inline-write limit in rule `execution`.

## Hooks
- Hooks run through `sh`. Git's `bin` folder (for example `C:\Program Files\Git\bin`) must be on PATH for the harness process. Why: without it, every hook call fails before the hook runs.

## Line endings
- `.gitattributes` sets the line endings: LF for text, CRLF for `.ps1`, `.cmd` and `.bat`. Do not rely on `core.autocrlf`.
- Normalize CRLF to LF before you match text in code. Why: Windows tools write CRLF, and an anchor with `\n` then finds nothing.

## Processes and ports
- Stopping a background `npm run dev` or `pnpm run dev` task can leave its node child on the port. Find the listener's process ID with `netstat -ano | awk '$2 ~ /:<port>$/ && $3 ~ /:0$/ { print $5 }'` and stop it with `taskkill //PID <pid> //T //F` before you start the server again. Why the foreign port 0: Windows translates the state word (`ABHÖREN` in German).
- Stopping a background shell that runs `dotnet run` leaves the app executable running: it holds the port and locks the build output. For live runs, build first, then start the built executable directly, so stopping the task stops the app.
- Start dev servers with a strict port option. Check that the listener belongs to your checkout before you probe it. Never stop another session's server.
- A held file (running app, build node, scanner) stops `land` from parking its slot: exit 4. Stop that process by its id, then run `worktree.sh sweep`.

## This app
- The one exception to POSIX sh: `scripts/ship.ps1` and `scripts/start-background.ps1` run in PowerShell 7, as `pwsh -NoProfile -File <script>`. Why: the start without focus steal needs Win32 calls that sh cannot make.
- A running `CodeView.exe` locks its file: a release build fails while `target/release/CodeView.exe` runs, and a copy to `dist/` fails while `dist/CodeView.exe` runs. `scripts/ship.ps1` stops every instance, waits for each to exit, then copies and starts the copy (rule `rust`, Ship); copy by hand after a kill only when you wait for the process to exit first.
- A test binary that hangs keeps `target/` locked for the next build. Stop it by process id, never by name: the test executables of all worktrees share one name pattern (`CodeView-<hash>.exe`), and a cleanup by name once stopped another session's test run.
