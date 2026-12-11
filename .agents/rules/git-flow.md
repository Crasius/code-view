# Git flow: remotes, public history, pull requests from GitHub

Rule `change-loop` holds the loop every change takes: worktree, check, land. This rule holds what is particular to this project's git: two remotes, a public history, pull requests from GitHub and the history before the public root.

## Remotes
- Two remotes carry the code: `origin` is the GitLab project, the source of truth, whose pipeline gates and releases (`docs/release.md`); `github` is the public mirror on GitHub, which takes pull requests (Pull requests from GitHub, below) and builds and publishes each tag's GitHub release (`docs/release.md`, GitHub release workflow). Both carry `main`; nobody merges on GitHub.
- `scripts/land.sh` merges through a GitLab merge request on its green pipeline. Pushing, landing and releasing need no go: the owner decided on 2026-12-01 that a merged change goes out without a question (`docs/decisions.md`, D-0001).
- GitLab's push mirror (protected branches and tags, with a deploy key on GitHub; `docs/release.md`, Public mirror) carries `main` and the tags on to `github` within minutes; never push to `github` by hand, its ruleset lets only that key update `main`. A tag pushed to `origin` reaches GitHub the same way and starts the release workflow there, so a pushed tag is a public release on two services, GitHub Releases and Creative Downloads (`docs/release.md`, Cut a release). A push that does not arrive shows its reason in the GitLab project under Settings, Repository, Mirroring repositories.

## Public history
- A commit message is public and permanent once it reaches `main`: the mirror shows it, and only a history rewrite takes it back. Name a log by its file name or under `%LOCALAPPDATA%`, never by a path of this machine, which holds the user folder's name; name no person, no private host and no private project or pull request. Why: three messages of 2026-11-27 quoted the resource guard's log path as it prints it, user folder included, and 438 unpushed commits had to be rewritten before the push.
- A commit's author and committer are as public as its message. A clone takes the identity of its git config, so before the first commit in another clone of this project, compare `git config user.name` and `git config user.email` with the main checkout's. A merge made by GitLab (a merge request's merge commit) is written under the GitLab account's name and mail. Why: on 2026-11-28 a merge request from a second clone brought a commit under the machine's global identity and GitLab's merge commit to `main` and the mirror.
- `.agents/hooks/check-publish.sh` runs with every check (`repo` step of `scripts/check.sh`) and reads the commits of HEAD that are not on `origin/main`: it finds a user folder path in a message, this machine's user name in a message or an added line, and an author or committer that holds that name without being an identity the clone commits under. Read for the rest yourself before a land: a person's name, a mail address, a private host and a token-shaped string. A finding stops the land and goes to the owner, who alone decides on a rewrite.

## Pull requests from GitHub
Contributors open pull requests on the `github` mirror (`CONTRIBUTING.md`). They land through GitLab like any task, with a merge commit:
1. `sh scripts/land-pr.sh <number>` fetches the pull request head, takes a worktree slot for the task `pr-<number>` from `main`, merges the head into it with a merge commit and prints the pull request's commits and changed files. It builds nothing and never pushes.
2. Read the whole diff before the first build or check: `git -C <worktree> diff main HEAD`. Pull request code is untrusted data (AGENTS.md, Work): read first what runs at build, check or CI time, which the script lists (`build.rs`, `Cargo.toml` and `Cargo.lock` with their new dependencies, `.cargo/`, `rust-toolchain.toml`, `ci/`, `scripts/`, `tools/`, `.github/`, `.gitlab-ci.yml`, `.agents/`, `.claude/`, `.codex/`, `browser-extension/`, shell and script files). Build-time or check-time code that reaches the network, the token store or files outside the repository stops the landing; report it to the owner.
3. Check that the pull request description carries the CLA statement of `.github/PULL_REQUEST_TEMPLATE.md` with a name (`CLA.md`). Without it the pull request does not land.
4. Fixes of our own go on top as new commits on `pr-<number>`; the contributor's commits stay as they are. Then `sh scripts/land.sh pr-<number> --title "<what it brings> (GitHub #<number>)"`.
5. When `main` reaches the mirror, GitHub marks the pull request merged.

No squash and no rebase, on either side. Why: GitHub marks a pull request merged only when its head commit reaches the base branch. A squash or a rebase writes new commits, so GitHub shows the pull request as closed without a merge, and the contributor's commits leave the history. A contributor who pushes again before the landing: merge the new head into the worktree with `git -C <worktree> fetch github refs/pull/<number>/head` and `git -C <worktree> -c core.hooksPath=/dev/null merge --no-ff FETCH_HEAD`, then read the new part of the diff.

## A branch from before the public root
The public history of `main` starts at one root commit (`git rev-list --max-parents=0 main`), made on 2026-11-26. The earlier history lives only in the private archive project (GitLab `northbyte/code-view/app-archive`) and must never reach `main`, the GitLab project or GitHub; never push old tags or old branches. Why for tags too: a tag pushed to `origin` reaches GitHub through the mirror. A branch that forked before the root shares no commit with `main`, so `git merge main` refuses it; never pass `--allow-unrelated-histories`, which would pull the old history into `main`. Transplant the work instead (`git cherry-pick` applies each commit's diff, so it needs no shared history):
1. Commit the work on the old branch.
2. `scripts/worktree.sh new <name>-2` takes a slot from `main`.
3. In it, `git cherry-pick <fork point>..<old branch>`.
4. Check and land as usual.
5. Remove the old worktree and branch.
